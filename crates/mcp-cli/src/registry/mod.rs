//! The one place that resolves a server name, and the only way to a launchable server.
//!
//! Sources in order of precedence are the local scope of Claude Code, the project's `.mcp.json`
//! files, its user scope, and `~/.claude/mcp.json`. The first source that holds a name decides;
//! nothing falls back to a lower one. A [`LaunchableEntry`] is made only after the rejection and
//! approval checks, so a refused entry has no route to a process or a request.

pub mod approval;
pub mod entry;
mod expand;
mod host_state;
pub mod origin;
pub mod project;
pub mod source;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result};
use mcp_execution_core::provenance::DefinitionFingerprint;
use mcp_execution_core::{
    ClaudeDir, Error as CoreError, HomeDir, ServerConfig, ServerId, Transport,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tracing::{debug, warn};

pub use expand::referenced_variables;

use crate::commands::common::{mcp_config_path, shell_command_word};
use crate::formatters::{error_chain, escape_error_text};
use approval::{ApprovalRefusal, ApprovalStore, DefinitionDigest, refusal};
use entry::{
    EntryDialect, McpServerEntry, McpTransport, UnsupportedEntry, builder_for_transport,
    parse_entry,
};
use expand::{Expanded, ProcessEnvironment, expand};
use host_state::{HostState, Lists};
use project::{ProjectRoot, simplified};
use source::{
    FileError, MAX_CONFIG_BYTES, MAX_GLOBAL_CONFIG_BYTES, ProjectFile, SourceRef, SourceScope,
    null_as_default, parse_json, read_project_file, read_user_file,
};

/// Name of the server file of a project.
const PROJECT_FILE: &str = ".mcp.json";

/// The part of `.claude.json` that is read; every other field is dropped.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GlobalConfig {
    #[serde(default, deserialize_with = "null_as_default")]
    mcp_servers: BTreeMap<String, Value>,
    #[serde(default, deserialize_with = "null_as_default")]
    projects: BTreeMap<String, Value>,
}

/// The part of one project of `.claude.json` that is read.
#[derive(Debug, Default, Deserialize)]
struct GlobalProject {
    #[serde(default, rename = "mcpServers", deserialize_with = "null_as_default")]
    servers: BTreeMap<String, Value>,
    #[serde(flatten)]
    lists: Lists,
}

/// The part of a `.mcp.json` or of `~/.claude/mcp.json` that is read.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ServersFile {
    #[serde(default)]
    mcp_servers: BTreeMap<String, Value>,
}

/// What a source holds.
#[derive(Debug)]
enum Content {
    Missing,
    Unsearchable,
    /// Why the file cannot be used, without any of its text.
    Unreadable(String),
    Servers(BTreeMap<String, Value>),
}

#[derive(Debug)]
struct Source {
    reference: SourceRef,
    content: Content,
    /// What the host holds against the entries of a project file; empty for every other source.
    host: HostState,
}

impl Source {
    fn new(scope: SourceScope, file: PathBuf, content: Content) -> Self {
        Self {
            reference: SourceRef { scope, file },
            content,
            host: HostState::default(),
        }
    }
}

/// Whether a source was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceState<'a> {
    /// The file was read.
    Read,
    /// There is no file.
    Missing,
    /// The directory cannot be searched; it counts as holding no file.
    Unsearchable,
    /// The file cannot be used, so names it might hold cannot be resolved.
    Unreadable(&'a str),
}

/// Why a server that a source holds cannot or must not be started, or what starts it.
#[derive(Debug)]
pub enum Outcome {
    /// The server may be started.
    Launchable(Box<LaunchableEntry>),
    /// This tool cannot use the entry.
    Unsupported(UnsupportedEntry),
    /// A source of the same or a higher precedence cannot be read.
    Blocked(String),
    /// Claude Code, or a file this check needs, refuses the project entry.
    Rejected(String),
    /// The project entry has no approval for its present definition.
    ApprovalRequired(Option<ApprovalRefusal>),
    /// The entry does not expand or validate.
    Invalid(CoreError),
}

/// A name that some source holds, and what selecting it yields.
#[derive(Debug)]
pub struct Selected {
    /// The source that decides.
    pub source: SourceRef,
    /// The sources that hold the name with a lower precedence.
    pub shadows: Vec<SourceRef>,
    /// The entry as it is written, when it could be parsed.
    pub written: Option<McpServerEntry>,
    /// What selecting the name yields.
    pub outcome: Outcome,
}

/// The result of selecting a name.
#[derive(Debug)]
pub enum Selection {
    /// Some source holds the name.
    Found(Box<Selected>),
    /// No readable source holds the name, and some source cannot be read.
    Unreadable {
        /// Why it cannot be read.
        reason: String,
    },
    /// No source holds the name.
    NotFound,
}

/// The definition of a server as it is written, before expansion and without the launch
/// directory of a project: the only form that may be recorded in a generated package.
#[derive(Debug, Clone)]
pub struct WrittenDefinition(Transport);

impl WrittenDefinition {
    /// The definition of a configuration built from flags, which nothing expands.
    pub fn of_config(config: &ServerConfig) -> Self {
        Self(config.transport().clone())
    }

    fn of_entry(entry: &McpServerEntry) -> Self {
        Self(match entry.transport.clone() {
            McpTransport::Stdio {
                command,
                args,
                env,
                cwd,
            } => Transport::Stdio {
                command,
                args,
                env,
                cwd,
            },
            McpTransport::Http {
                url,
                headers,
                key_exchange,
            } => Transport::Http {
                url,
                headers,
                key_exchange,
            },
            McpTransport::Sse {
                url,
                headers,
                key_exchange,
            } => Transport::Sse {
                url,
                headers,
                key_exchange,
            },
        })
    }
}

impl AsRef<Transport> for WrittenDefinition {
    fn as_ref(&self) -> &Transport {
        &self.0
    }
}

/// A server that passed every check, ready to be started.
///
/// Only the registry makes one.
#[derive(Debug)]
pub struct LaunchableEntry {
    id: ServerId,
    config: ServerConfig,
    written: WrittenDefinition,
    expanded: DefinitionFingerprint,
    source: SourceRef,
    accepts_unrecorded: bool,
}

/// The parts of a [`LaunchableEntry`].
#[derive(Debug)]
pub struct Launch {
    /// The id the server was selected by.
    pub id: ServerId,
    /// The configuration to connect with: expanded, in the launch directory.
    pub config: ServerConfig,
    /// The definition to record and compare.
    pub written: WrittenDefinition,
    /// The digest of the expanded definition, without the launch directory.
    pub expanded: DefinitionFingerprint,
    /// Where the definition comes from, for messages.
    pub source: SourceRef,
    /// Whether a package that recorded no definition may be called with this server.
    pub accepts_unrecorded: bool,
}

impl LaunchableEntry {
    /// The configuration to connect with.
    pub const fn config(&self) -> &ServerConfig {
        &self.config
    }

    /// Splits the entry into its parts.
    pub fn into_launch(self) -> Launch {
        Launch {
            id: self.id,
            config: self.config,
            written: self.written,
            expanded: self.expanded,
            source: self.source,
            accepts_unrecorded: self.accepts_unrecorded,
        }
    }
}

/// The servers declared for one working directory.
#[derive(Debug)]
pub struct ServerRegistry {
    project: ProjectRoot,
    home: PathBuf,
    sources: Vec<Source>,
}

impl ServerRegistry {
    /// Reads every source of the current working directory.
    ///
    /// A source that cannot be read is not an error here; it is one of the outcomes.
    ///
    /// # Errors
    ///
    /// Returns an error when the working directory or a user directory cannot be determined.
    pub fn load() -> Result<Self> {
        let cwd = std::env::current_dir().context("cannot determine the working directory")?;
        let cwd = match std::fs::canonicalize(&cwd) {
            Ok(resolved) => resolved,
            // An unsearchable ancestor cannot be walked; the system already names it physically.
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => cwd,
            Err(error) => return Err(error).context("cannot resolve the working directory"),
        };
        let claude = ClaudeDir::resolve()?;
        let home = HomeDir::from_env()?.as_path().to_path_buf();
        Ok(Self::read(
            ProjectRoot::discover(cwd),
            &claude,
            home,
            mcp_config_path()?,
        ))
    }

    fn read(project: ProjectRoot, claude: &ClaudeDir, home: PathBuf, mcp_json: PathBuf) -> Self {
        let global_file = claude.global_config();
        let global = read_global(global_file, &project);
        let registered = global.as_ref().ok().and_then(Option::as_ref);
        let mut declared = project_sources(project.cwd());
        for source in &mut declared {
            let directory = Self::project_directory(&source.reference).to_path_buf();
            let declaring = ProjectRoot::discover(directory);
            source.host = host_state(claude, [&project, &declaring], global_file, registered);
        }

        let (local, user) = match global {
            Ok(Some((global, local))) => (
                Content::Servers(local.servers),
                Content::Servers(global.mcp_servers),
            ),
            Ok(None) => (Content::Missing, Content::Missing),
            Err(error) => {
                let reason = unreadable(global_file, &error);
                (
                    Content::Unreadable(reason.clone()),
                    Content::Unreadable(reason),
                )
            }
        };

        let global_source = |scope, content| Source::new(scope, global_file.to_path_buf(), content);
        let mut sources = vec![global_source(SourceScope::Local, local)];
        sources.extend(declared);
        sources.push(global_source(SourceScope::User, user));
        let content = match read_user_file(&mcp_json, MAX_CONFIG_BYTES) {
            Ok(Some(bytes)) => servers_content(&mcp_json, &bytes),
            Ok(None) => Content::Missing,
            Err(error) => Content::Unreadable(unreadable(&mcp_json, &error)),
        };
        sources.push(Source::new(SourceScope::McpJson, mcp_json, content));

        Self {
            project,
            home,
            sources,
        }
    }

    /// Every source in order of precedence, read or not.
    pub fn sources(&self) -> impl Iterator<Item = (&SourceRef, SourceState<'_>)> {
        self.sources.iter().map(|source| {
            let state = match &source.content {
                Content::Missing => SourceState::Missing,
                Content::Unsearchable => SourceState::Unsearchable,
                Content::Unreadable(reason) => SourceState::Unreadable(reason),
                Content::Servers(_) => SourceState::Read,
            };
            (&source.reference, state)
        })
    }

    /// Why sources cannot be used, each reason once: the local and the user scope share a file.
    pub fn unreadable_reasons(&self) -> Vec<&str> {
        let mut reasons = Vec::new();
        for (_, state) in self.sources() {
            if let SourceState::Unreadable(reason) = state
                && !reasons.contains(&reason)
            {
                reasons.push(reason);
            }
        }
        reasons
    }

    /// Every name a readable source holds, in order.
    pub fn names(&self) -> BTreeSet<&str> {
        self.sources
            .iter()
            .filter_map(|source| match &source.content {
                Content::Servers(servers) => Some(servers.keys().map(String::as_str)),
                _ => None,
            })
            .flatten()
            .collect()
    }

    /// `path` as messages print it, with the home directory as `~`.
    pub fn display_path(&self, path: &Path) -> String {
        let shown = path.strip_prefix(&self.home).map_or_else(
            |_| path.display().to_string(),
            |rest| Path::new("~").join(rest).display().to_string(),
        );
        escape_error_text(&shown)
    }

    /// Resolves `name`. This is the one selection every command shares.
    pub fn select(&self, name: &str) -> Selection {
        let mut holders = self
            .sources
            .iter()
            .filter_map(|source| match &source.content {
                Content::Servers(servers) => servers.get(name).map(|raw| (source, raw)),
                _ => None,
            });
        let Some((holder, raw)) = holders.next() else {
            return self.unreadable_source(SourceScope::McpJson).map_or(
                Selection::NotFound,
                |reason| Selection::Unreadable {
                    reason: reason.to_string(),
                },
            );
        };
        let shadows = holders
            .map(|(source, _)| source.reference.clone())
            .collect();
        let source = &holder.reference;

        let dialect = if source.scope.is_host() {
            EntryDialect::Host
        } else {
            EntryDialect::McpJson
        };
        let blocked = self.unreadable_source(source.scope);
        let (written, outcome) = match parse_entry(raw, dialect) {
            Ok(entry) => {
                let outcome = blocked.map_or_else(
                    || self.evaluate(name, holder, raw, &entry),
                    |reason| Outcome::Blocked(reason.to_string()),
                );
                (Some(entry), outcome)
            }
            Err(reason) => (
                None,
                blocked.map_or(Outcome::Unsupported(reason), |blocked| {
                    Outcome::Blocked(blocked.to_string())
                }),
            ),
        };
        Selection::Found(Box::new(Selected {
            source: source.clone(),
            shadows,
            written,
            outcome,
        }))
    }

    /// Resolves `name` to a server that may be started.
    ///
    /// # Errors
    ///
    /// Returns the reason when the name is not found or must not be started. A definition that
    /// does not expand or validate is a [`CoreError`], every other reason is not.
    pub fn launch(&self, name: &str) -> Result<LaunchableEntry> {
        self.launch_selection(name, self.select(name))
    }

    /// [`Self::launch`] for a caller that already holds what [`Self::select`] answered for `name`.
    ///
    /// # Errors
    ///
    /// As [`Self::launch`].
    pub fn launch_selection(&self, name: &str, selection: Selection) -> Result<LaunchableEntry> {
        let shown = escape_error_text(name);
        let selected = match selection {
            Selection::Found(selected) => selected,
            Selection::Unreadable { reason, .. } => {
                anyhow::bail!("server '{shown}' cannot be selected: {reason}")
            }
            Selection::NotFound => anyhow::bail!("{}", self.not_found(name)),
        };
        let place = self.display_path(&selected.source.file);
        match selected.outcome {
            Outcome::Launchable(entry) => Ok(*entry),
            Outcome::Unsupported(reason) => {
                anyhow::bail!("server '{shown}' in {place} is not supported: {reason}")
            }
            Outcome::Blocked(reason) | Outcome::Rejected(reason) => {
                anyhow::bail!("server '{shown}' in {place} is not used: {reason}")
            }
            Outcome::ApprovalRequired(Some(refused)) => {
                anyhow::bail!("server '{shown}' in {place} is not approved and {refused}")
            }
            Outcome::ApprovalRequired(None) => anyhow::bail!(
                "server '{shown}' in {place} is not approved; review it with: {}",
                approve_command(name)
            ),
            Outcome::Invalid(error) => Err(anyhow::Error::new(error)
                .context(format!("server '{shown}' in {place} cannot be started"))),
        }
    }

    /// The message for a name that no source holds, naming every place searched.
    pub fn not_found(&self, name: &str) -> String {
        let place = |scope| {
            self.sources
                .iter()
                .find(|source| source.reference.scope == scope)
                .map_or_else(String::new, |source| {
                    self.display_path(&source.reference.file)
                })
        };
        format!(
            "server '{}' not found: searched the local and user scope of {}, {PROJECT_FILE} in {} \
             and every directory above it, and {}\n\
             Hint: `mcp-execution-cli server list` shows the servers that can be selected",
            escape_error_text(name),
            place(SourceScope::User),
            self.display_path(self.project.cwd()),
            place(SourceScope::McpJson),
        )
    }

    /// The directory a project entry of `source` is approved for and started in.
    pub fn project_directory(source: &SourceRef) -> &Path {
        source.file.parent().unwrap_or(&source.file)
    }

    /// The approval store of this user, checked against the project.
    ///
    /// # Errors
    ///
    /// See [`ApprovalStore::locate`].
    pub fn approval_store(&self) -> Result<ApprovalStore> {
        ApprovalStore::locate(self.project.top(), &self.home)
    }

    /// The raw entry `name` of `source`, as its file holds it.
    pub fn raw_entry(&self, source: &SourceRef, name: &str) -> Option<&Value> {
        self.sources
            .iter()
            .find(|candidate| candidate.reference == *source)
            .and_then(|candidate| match &candidate.content {
                Content::Servers(servers) => servers.get(name),
                _ => None,
            })
    }

    /// The first source that cannot be read and ranks no lower than `scope`.
    fn unreadable_source(&self, scope: SourceScope) -> Option<&str> {
        self.sources
            .iter()
            .filter(|source| source.reference.scope <= scope)
            .find_map(|source| match &source.content {
                Content::Unreadable(reason) => Some(reason.as_str()),
                _ => None,
            })
    }

    /// Why `entry` of `source` could not be started even once approved. `None` also while a
    /// variable is unset, because nothing can be told then.
    pub fn refused_at_launch(
        &self,
        name: &str,
        source: &SourceRef,
        entry: &McpServerEntry,
    ) -> Option<CoreError> {
        expand(entry, &ProcessEnvironment).ok()?;
        let id = ServerId::new(name).ok()?;
        self.launchable(id, source, entry).err()
    }

    /// The checks that follow parsing, in order: name, rejection, approval, expansion and
    /// validation.
    fn evaluate(
        &self,
        name: &str,
        holder: &Source,
        raw: &Value,
        entry: &McpServerEntry,
    ) -> Outcome {
        let source = &holder.reference;
        let Ok(id) = ServerId::new(name) else {
            return Outcome::Unsupported(UnsupportedEntry::InvalidName);
        };
        if source.scope.is_host() && raw.get("cwd").is_some() {
            warn!(
                "ignoring \"cwd\" of server '{}': Claude Code does not use it either",
                escape_error_text(name)
            );
        }
        if source.scope == SourceScope::Project {
            if let Some(rejection) = holder.host.rejection(name) {
                return Outcome::Rejected(rejection.to_string());
            }
            let approved = self.approval_store().and_then(|store| {
                store.is_approved(
                    Self::project_directory(source),
                    name,
                    &DefinitionDigest::compute(raw),
                )
            });
            match approved {
                Ok(true) => {}
                Ok(false) => return Outcome::ApprovalRequired(refusal(entry)),
                Err(error) => return Outcome::Rejected(error_chain(&error)),
            }
        }
        match self.launchable(id, source, entry) {
            Ok(launchable) => Outcome::Launchable(Box::new(launchable)),
            Err(error) => Outcome::Invalid(error),
        }
    }

    fn launchable(
        &self,
        id: ServerId,
        source: &SourceRef,
        entry: &McpServerEntry,
    ) -> std::result::Result<LaunchableEntry, CoreError> {
        let expanded = if source.scope.is_host() {
            expand(entry, &ProcessEnvironment)
                .map_err(|error| CoreError::InvalidArgument(error.to_string()))?
        } else {
            Expanded {
                entry: entry.clone(),
                fields: Vec::new(),
                variables: BTreeSet::new(),
            }
        };

        if source.scope == SourceScope::Project
            && let McpTransport::Http { url, .. } | McpTransport::Sse { url, .. } = &entry.transport
            && !origin::keeps_the_written_host(url, |part| {
                expand::expand_url_part(part, &ProcessEnvironment)
            })
        {
            return Err(CoreError::InvalidArgument(
                "the variables of its url can send the request to a host the url does not show; \
                 write the host out, or register the server in Claude Code's local scope"
                    .to_string(),
            ));
        }

        let mut launch = expanded.entry.clone();
        if source.scope == SourceScope::Project
            && let McpTransport::Stdio { cwd, .. } = &mut launch.transport
        {
            *cwd = Some(simplified(Self::project_directory(source)));
        }
        let config = build_config(launch).map_err(|error| withhold(error, &expanded))?;

        let written = WrittenDefinition::of_entry(entry);
        let accepts_unrecorded =
            !source.scope.is_host() || self.same_in_mcp_json(id.as_str(), &written);
        debug!("server '{id}' selected from {}", source.scope);
        Ok(LaunchableEntry {
            expanded: DefinitionFingerprint::compute(&WrittenDefinition::of_entry(&expanded.entry)),
            id,
            config,
            written,
            source: source.clone(),
            accepts_unrecorded,
        })
    }

    /// Whether `~/.claude/mcp.json` defines `name` as `written` does.
    fn same_in_mcp_json(&self, name: &str, written: &WrittenDefinition) -> bool {
        self.sources
            .iter()
            .filter(|source| source.reference.scope == SourceScope::McpJson)
            .filter_map(|source| match &source.content {
                Content::Servers(servers) => servers.get(name),
                _ => None,
            })
            .filter_map(|raw| parse_entry(raw, EntryDialect::McpJson).ok())
            .any(|entry| {
                DefinitionFingerprint::compute(&WrittenDefinition::of_entry(&entry))
                    == DefinitionFingerprint::compute(written)
            })
    }
}

/// The command that approves the project entry `name`, for a message.
pub fn approve_command(name: &str) -> String {
    format!(
        "mcp-execution-cli server approve {}",
        shell_command_word(name)
    )
}

fn build_config(entry: McpServerEntry) -> std::result::Result<ServerConfig, CoreError> {
    let mut builder = builder_for_transport(entry.transport);
    if let Some(secs) = entry.connect_timeout_secs {
        builder = builder.connect_timeout(Duration::from_secs(secs));
    }
    if let Some(secs) = entry.discover_timeout_secs {
        builder = builder.discover_timeout(Duration::from_secs(secs));
    }
    builder.build()
}

/// A validation error can repeat the text it refused, so one of an entry that holds values of the
/// environment names only where they went.
fn withhold(error: CoreError, expanded: &Expanded) -> CoreError {
    if expanded.fields.is_empty() {
        return error;
    }
    let names = |items: &mut dyn Iterator<Item = &String>| {
        items
            .map(|item| escape_error_text(item))
            .collect::<Vec<_>>()
            .join(", ")
    };
    CoreError::InvalidArgument(format!(
        "invalid after expansion of {} into {}; the detail is withheld because it can repeat a \
         value",
        names(&mut expanded.variables.iter()),
        names(&mut expanded.fields.iter()),
    ))
}

/// One `.claude.json` and the registration of the working directory's project in it.
type Registrations = (GlobalConfig, GlobalProject);

/// What `.claude.json` holds, `None` when there is no file.
fn read_global(
    file: &Path,
    project: &ProjectRoot,
) -> std::result::Result<Option<Registrations>, FileError> {
    let Some(bytes) = read_user_file(file, MAX_GLOBAL_CONFIG_BYTES)? else {
        return Ok(None);
    };
    let global: GlobalConfig = parse_json(&bytes)?;
    let local = registration(&global.projects, project.main())?;
    Ok(Some((global, local)))
}

/// What `projects` holds for the project whose main checkout is `main`.
fn registration<T: DeserializeOwned + Default>(
    projects: &BTreeMap<String, Value>,
    main: &Path,
) -> std::result::Result<T, FileError> {
    project_keys(main)
        .iter()
        .find_map(|key| projects.get(key))
        .filter(|value| !value.is_null())
        .map(T::deserialize)
        .transpose()
        .map(Option::unwrap_or_default)
        .map_err(|error| FileError::Parse(error.into()))
}

/// What the host holds against an entry of a project file when it is started in the working
/// directory, `cwd`, or in the directory of that file, `declaring`.
fn host_state(
    claude: &ClaudeDir,
    [cwd, declaring]: [&ProjectRoot; 2],
    global_file: &Path,
    registered: Option<&Registrations>,
) -> HostState {
    let mut host = HostState::read(claude.as_path(), &[cwd, declaring]);
    let Some((global, local)) = registered else {
        return host;
    };
    host.add(local.lists.clone(), global_file);
    match registration::<Lists>(&global.projects, declaring.main()) {
        Ok(lists) => host.add(lists, global_file),
        Err(error) => host.distrust(global_file.to_path_buf(), error.to_string()),
    }
    host
}

/// How `.claude.json` may spell the path of the project.
// ASSUMPTION: the key format of Claude Code on Windows is not verified, so both separators are
// tried there.
fn project_keys(root: &Path) -> Vec<String> {
    let Some(key) = simplified(root).to_str().map(str::to_string) else {
        return Vec::new();
    };
    if cfg!(windows) {
        let forward = key.replace('\\', "/");
        vec![key, forward]
    } else {
        vec![key]
    }
}

/// One source per `.mcp.json` from `cwd` up to the root, closest first; a single missing one
/// when there is none.
fn project_sources(cwd: &Path) -> Vec<Source> {
    let source = |file, content| Source::new(SourceScope::Project, file, content);
    let mut sources: Vec<Source> = cwd
        .ancestors()
        .filter_map(|dir| {
            let file = dir.join(PROJECT_FILE);
            let content = match read_project_file(&file) {
                Ok(ProjectFile::Missing) => return None,
                Ok(ProjectFile::Unsearchable) => {
                    warn!(
                        "cannot search '{}', so any {PROJECT_FILE} in it is not read",
                        escape_error_text(&dir.display().to_string())
                    );
                    Content::Unsearchable
                }
                Ok(ProjectFile::Content(bytes)) => servers_content(&file, &bytes),
                Err(error) => Content::Unreadable(unreadable(&file, &error)),
            };
            Some(source(file, content))
        })
        .collect();
    if sources.is_empty() {
        sources.push(source(cwd.join(PROJECT_FILE), Content::Missing));
    }
    sources
}

fn servers_content(file: &Path, bytes: &[u8]) -> Content {
    parse_json::<ServersFile>(bytes).map_or_else(
        |error| Content::Unreadable(unreadable(file, &error)),
        |parsed| Content::Servers(parsed.mcp_servers),
    )
}

fn unreadable(file: &Path, error: &FileError) -> String {
    let file = escape_error_text(&file.display().to_string());
    match error {
        FileError::Parse(cause) => format!("failed to parse MCP config {file}: {cause}"),
        FileError::Read(cause) => format!("failed to read MCP config from {file}: {cause}"),
        other => format!("failed to read MCP config from {file}: it {other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::common::home_env::HomeEnv;
    #[cfg(unix)]
    use crate::commands::common::log_capture::LogBuffer;
    use crate::commands::common::test_isolation::process_per_test;
    use mcp_execution_core::{KeyExchangePolicy, Transport};
    use serde_json::json;

    /// A home and a project directory of their own.
    struct Fixture {
        temp: tempfile::TempDir,
        _home: HomeEnv,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::TempDir::new().unwrap();
            std::fs::create_dir_all(temp.path().join("home/.claude")).unwrap();
            std::fs::create_dir(temp.path().join("project")).unwrap();
            let home = HomeEnv::set(&temp.path().join("home"));
            Self { temp, _home: home }
        }

        fn write(&self, file: &str, content: &str) {
            std::fs::write(self.temp.path().join(file), content).unwrap();
        }

        fn mcp_json(&self, servers: &Value) {
            self.write(
                "home/.claude/mcp.json",
                &json!({"mcpServers": servers}).to_string(),
            );
        }

        fn root(&self, path: &str) -> PathBuf {
            std::fs::canonicalize(self.temp.path()).unwrap().join(path)
        }

        fn registry(&self) -> ServerRegistry {
            self.registry_in("project")
        }

        fn registry_in(&self, dir: &str) -> ServerRegistry {
            let home = self.temp.path().join("home");
            let cwd = self.root(dir);
            let mcp_json = home.join(".claude/mcp.json");
            ServerRegistry::read(
                ProjectRoot::discover(cwd),
                &ClaudeDir::resolve().unwrap(),
                home,
                mcp_json,
            )
        }
    }

    fn error_of(registry: &ServerRegistry, name: &str) -> String {
        format!("{:#}", registry.launch(name).unwrap_err())
    }

    /// `project/pkg/.mcp.json` with the entry `demo`, and the directory `project/pkg/sub`.
    fn nested(fixture: &Fixture) {
        std::fs::create_dir_all(fixture.temp.path().join("project/pkg/sub")).unwrap();
        std::fs::create_dir(fixture.temp.path().join("project/pkg/.claude")).unwrap();
        fixture.write(
            "project/pkg/.mcp.json",
            &json!({"mcpServers": {"demo": {"command": "node"}}}).to_string(),
        );
    }

    fn outcome_of(registry: &ServerRegistry, name: &str) -> Outcome {
        let Selection::Found(selected) = registry.select(name) else {
            unreachable!("the name is declared")
        };
        selected.outcome
    }

    #[test]
    fn a_rejection_in_the_directory_of_a_project_file_applies_below_it() {
        if !process_per_test("a_rejection_in_the_directory_of_a_project_file_applies_below_it") {
            return;
        }
        for git_above in [false, true] {
            let fixture = Fixture::new();
            nested(&fixture);
            if git_above {
                std::fs::create_dir(fixture.temp.path().join("project/.git")).unwrap();
            }
            fixture.write(
                "project/pkg/.claude/settings.local.json",
                r#"{"disabledMcpjsonServers":["demo"]}"#,
            );

            let outcome = outcome_of(&fixture.registry_in("project/pkg/sub"), "demo");

            assert!(
                matches!(outcome, Outcome::Rejected(_)),
                "{git_above}: {outcome:?}"
            );
        }
    }

    #[test]
    fn a_server_disabled_for_the_project_of_the_declaring_directory_is_refused() {
        if !process_per_test(
            "a_server_disabled_for_the_project_of_the_declaring_directory_is_refused",
        ) {
            return;
        }
        let fixture = Fixture::new();
        nested(&fixture);
        let key = simplified(&fixture.root("project/pkg"))
            .display()
            .to_string();
        fixture.write(
            "home/.claude.json",
            &json!({"projects": {key: {"disabledMcpServers": ["demo"]}}}).to_string(),
        );

        let outcome = outcome_of(&fixture.registry_in("project/pkg/sub"), "demo");

        assert!(matches!(outcome, Outcome::Rejected(_)), "{outcome:?}");
    }

    #[test]
    fn unusable_settings_of_a_declaring_directory_refuse_its_own_entries_only() {
        if !process_per_test(
            "unusable_settings_of_a_declaring_directory_refuse_its_own_entries_only",
        ) {
            return;
        }
        let fixture = Fixture::new();
        nested(&fixture);
        fixture.write("project/pkg/.claude/settings.json", "not json");
        fixture.write(
            "project/.mcp.json",
            &json!({"mcpServers": {"outer": {"command": "node"}}}).to_string(),
        );

        let below = outcome_of(&fixture.registry_in("project/pkg/sub"), "demo");
        let outer = outcome_of(&fixture.registry_in("project/pkg/sub"), "outer");

        assert!(matches!(below, Outcome::Rejected(_)), "{below:?}");
        assert!(matches!(outer, Outcome::ApprovalRequired(_)), "{outer:?}");
    }

    #[cfg(unix)]
    #[test]
    fn only_a_cwd_of_a_host_entry_is_said_to_be_ignored() {
        if !process_per_test("only_a_cwd_of_a_host_entry_is_said_to_be_ignored") {
            return;
        }
        let fixture = Fixture::new();
        fixture.mcp_json(&json!({"own": {"command": "node", "cwd": "/"}}));
        fixture.write(
            "home/.claude.json",
            &json!({"mcpServers": {
                "plain": {"command": "node"},
                "host": {"command": "node", "cwd": "/"}
            }})
            .to_string(),
        );
        let registry = fixture.registry();

        for (name, ignored) in [("own", false), ("plain", false), ("host", true)] {
            let log = LogBuffer::default();
            {
                let _guard = log.capture();
                registry.select(name);
            }

            let text = log.contents();
            assert_eq!(text.contains("ignoring \"cwd\""), ignored, "{name}: {text}");
        }
    }

    #[test]
    fn a_null_field_of_the_host_counts_as_absent() {
        if !process_per_test("a_null_field_of_the_host_counts_as_absent") {
            return;
        }
        let fixture = Fixture::new();
        let key = simplified(&fixture.root("project")).display().to_string();
        fixture.write(
            "home/.claude.json",
            &json!({
                "mcpServers": null,
                "projects": {key: {"mcpServers": null, "disabledMcpServers": null}}
            })
            .to_string(),
        );
        fixture.write(
            "home/.claude/settings.json",
            r#"{"disabledMcpjsonServers":null}"#,
        );
        fixture.write(
            "project/.mcp.json",
            &json!({"mcpServers": {"demo": {"command": "node"}}}).to_string(),
        );

        let registry = fixture.registry();

        assert_eq!(registry.unreadable_reasons(), [""; 0]);
        let outcome = outcome_of(&registry, "demo");
        assert!(
            matches!(outcome, Outcome::ApprovalRequired(_)),
            "{outcome:?}"
        );
    }

    #[test]
    fn a_null_projects_field_counts_as_absent() {
        if !process_per_test("a_null_projects_field_counts_as_absent") {
            return;
        }
        let fixture = Fixture::new();
        let key = simplified(&fixture.root("project")).display().to_string();

        for content in [json!({"projects": null}), json!({"projects": {key: null}})] {
            fixture.write("home/.claude.json", &content.to_string());

            assert_eq!(
                fixture.registry().unreadable_reasons(),
                [""; 0],
                "{content}"
            );
        }
    }

    #[test]
    fn a_file_of_two_scopes_is_reported_once() {
        if !process_per_test("a_file_of_two_scopes_is_reported_once") {
            return;
        }
        let fixture = Fixture::new();
        fixture.write("home/.claude.json", "not json");

        let registry = fixture.registry();

        assert_eq!(registry.unreadable_reasons().len(), 1);
    }

    #[test]
    fn a_name_of_mcp_json_is_launched_as_it_is_written_there() {
        if !process_per_test("a_name_of_mcp_json_is_launched_as_it_is_written_there") {
            return;
        }
        let fixture = Fixture::new();
        fixture.mcp_json(&json!({
            "claude_ai_Gmail": {"command": "node"},
            "b": {"type": "ws"},
            "a": {"command": "node"}
        }));

        let registry = fixture.registry();

        assert_eq!(
            registry.names().into_iter().collect::<Vec<_>>(),
            ["a", "b", "claude_ai_Gmail"]
        );
        let launch = registry.launch("claude_ai_Gmail").unwrap().into_launch();
        assert_eq!(launch.id.as_str(), "claude_ai_Gmail");
        let error = error_of(&registry, "b");
        assert!(error.contains("'b'"), "{error}");
        assert!(error.contains("unsupported transport type"), "{error}");
    }

    #[test]
    fn an_absent_name_and_an_unreadable_file_are_told_apart() {
        if !process_per_test("an_absent_name_and_an_unreadable_file_are_told_apart") {
            return;
        }
        let fixture = Fixture::new();
        let absent = error_of(&fixture.registry(), "demo");
        assert!(absent.contains("not found"), "{absent}");
        assert!(absent.contains("mcp.json"), "{absent}");

        fixture.write("home/.claude/mcp.json", "not valid json");
        let malformed = error_of(&fixture.registry(), "demo");

        assert!(malformed.contains("parse MCP config"), "{malformed}");
        assert!(!malformed.contains("not found"), "{malformed}");
    }

    #[test]
    fn an_entry_that_fails_validation_is_not_reported_as_absent() {
        if !process_per_test("an_entry_that_fails_validation_is_not_reported_as_absent") {
            return;
        }
        let fixture = Fixture::new();
        fixture.mcp_json(&json!({"badscheme": {"type": "http", "url": "not-a-url"}}));

        let registry = fixture.registry();

        let Selection::Found(selected) = registry.select("badscheme") else {
            panic!("not found");
        };
        assert!(matches!(selected.outcome, Outcome::Invalid(_)));
        assert!(!error_of(&registry, "badscheme").contains("not found"));
    }

    #[test]
    fn a_registration_outranks_mcp_json_and_local_outranks_user() {
        if !process_per_test("a_registration_outranks_mcp_json_and_local_outranks_user") {
            return;
        }
        let fixture = Fixture::new();
        fixture.mcp_json(&json!({"demo": {"command": "from-mcp-json"}}));
        let project = std::fs::canonicalize(fixture.temp.path().join("project")).unwrap();
        let key = simplified(&project).display().to_string();
        fixture.write(
            "home/.claude.json",
            &json!({
                "mcpServers": {"demo": {"command": "from-user"}},
                "projects": {key: {"mcpServers": {"demo": {"command": "from-local"}}}}
            })
            .to_string(),
        );

        let registry = fixture.registry();

        let Selection::Found(selected) = registry.select("demo") else {
            panic!("not found");
        };
        let shadowed: Vec<SourceScope> = selected.shadows.iter().map(|s| s.scope).collect();
        assert_eq!(selected.source.scope, SourceScope::Local);
        assert_eq!(shadowed, [SourceScope::User, SourceScope::McpJson]);
    }

    #[test]
    fn a_project_entry_without_approval_is_not_launchable() {
        if !process_per_test("a_project_entry_without_approval_is_not_launchable") {
            return;
        }
        let fixture = Fixture::new();
        fixture.mcp_json(&json!({"demo": {"command": "from-mcp-json"}}));
        fixture.write(
            "project/.mcp.json",
            r#"{"mcpServers": {"demo": {"command": "node"}}}"#,
        );

        let error = error_of(&fixture.registry(), "demo");

        assert!(error.contains("server approve demo"), "{error}");
    }

    fn config_of(entry: &Value) -> ServerConfig {
        build_config(parse_entry(entry, EntryDialect::McpJson).unwrap()).unwrap()
    }

    #[test]
    fn the_settings_of_an_entry_reach_the_server_config() {
        let defaults = config_of(&json!({"command": "node"}));
        assert_eq!(defaults.connect_timeout(), Duration::from_secs(30));
        assert_eq!(defaults.discover_timeout(), Duration::from_secs(30));

        let stdio = config_of(&json!({"command": "node", "cwd": "/tmp/workdir",
            "connectTimeoutSecs": 5, "discoverTimeoutSecs": 90}));
        assert_eq!(stdio.connect_timeout(), Duration::from_secs(5));
        assert_eq!(stdio.discover_timeout(), Duration::from_secs(90));
        assert_eq!(stdio.cwd(), Some(&PathBuf::from("/tmp/workdir")));

        let http = config_of(&json!({"type": "http", "url": "https://h/mcp",
            "headers": {"Authorization": "Bearer x"}}));
        assert_eq!(http.url(), Some("https://h/mcp"));
        assert_eq!(
            http.headers().get("Authorization").map(String::as_str),
            Some("Bearer x")
        );
    }

    #[test]
    fn the_mcp_json_key_reaches_the_server_config_of_http_and_sse() {
        for kind in ["http", "sse"] {
            for (required, expected) in [
                (Some(true), KeyExchangePolicy::RequireHybrid),
                (Some(false), KeyExchangePolicy::PreferHybrid),
                (None, KeyExchangePolicy::PreferHybrid),
            ] {
                let mut entry = json!({"type": kind, "url": "https://h/mcp"});
                if let Some(required) = required {
                    entry["requirePostQuantum"] = json!(required);
                }

                let config = config_of(&entry);

                let (Transport::Http { key_exchange, .. } | Transport::Sse { key_exchange, .. }) =
                    config.transport()
                else {
                    panic!("not remote");
                };
                assert_eq!(*key_exchange, expected, "{entry}");
            }
        }
    }
}
