//! The record of the project entries the user approved, and the rule for what an approval
//! prompt may show.

use super::entry::{McpServerEntry, McpTransport};
use super::expand::next_reference;
use super::origin::written_origin;
use super::source::{ProjectFile, parse_json, read_project_file};
use crate::runtime::dirs::{RuntimeDirs, ensure_private_dir_blocking};
use anyhow::{Context, Result};
use mcp_execution_core::{
    argument_credentials, env_credentials, lower_hex, url_credentials, url_userinfo,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::Write as _;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// Domain tag of [`DefinitionDigest`].
const DIGEST_DOMAIN: &[u8] = b"mcp-execution:approval:v1\0";

/// The file of the records, in the state root.
const STORE_FILE: &str = "approvals.json";

/// Format version of the store.
const STORE_VERSION: u32 = 1;

/// A digest of an entry exactly as `.mcp.json` holds it, unknown fields and credentials included.
///
/// It stays in the approval store. Generated files carry the masked
/// [`DefinitionFingerprint`](mcp_execution_core::provenance::DefinitionFingerprint) instead,
/// which is a different type so that this one cannot reach them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DefinitionDigest(String);

impl DefinitionDigest {
    /// The digest of `entry`, independent of the order of the keys of its objects.
    pub fn compute(entry: &Value) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(DIGEST_DOMAIN);
        hasher.update(sorted(entry).to_string().as_bytes());
        Self(lower_hex(&hasher.finalize()))
    }
}

/// `value` with the keys of every object in order.
fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(fields) => {
            let ordered: BTreeMap<&String, &Value> = fields.iter().collect();
            Value::Object(
                ordered
                    .into_iter()
                    .map(|(key, value)| (key.clone(), sorted(value)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        scalar => scalar.clone(),
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Records {
    version: u32,
    /// Directory of the `.mcp.json` → server name → digest.
    approvals: BTreeMap<String, BTreeMap<String, DefinitionDigest>>,
}

/// The directory of a `.mcp.json` as a key, exact also for a path that is not UTF-8.
fn directory_key(directory: &Path) -> String {
    directory.to_str().map_or_else(
        || {
            format!(
                "hex:{}",
                lower_hex(directory.as_os_str().as_encoded_bytes())
            )
        },
        str::to_string,
    )
}

/// The approval records of this user.
#[derive(Debug)]
pub struct ApprovalStore {
    root: PathBuf,
}

impl ApprovalStore {
    /// Locates the store in the state root, outside `project`.
    ///
    /// A store inside the project could be shipped by it, so it is refused, unless the project
    /// holds the home directory `home`.
    ///
    /// # Errors
    ///
    /// Returns an error when the state directory cannot be determined or lies inside the project.
    pub fn locate(project: &Path, home: &Path) -> Result<Self> {
        let root = RuntimeDirs::resolve()?.root().to_path_buf();
        let physical = physical(&root);
        anyhow::ensure!(
            !physical.starts_with(project) || self::physical(home).starts_with(project),
            "the approval store '{}' is inside the project, which could then grant itself",
            root.display()
        );
        Ok(Self { root })
    }

    fn path(&self) -> PathBuf {
        self.root.join(STORE_FILE)
    }

    /// Whether the entry `name` of the `.mcp.json` in `directory` is approved with this `digest`.
    ///
    /// # Errors
    ///
    /// Returns an error when the store exists but cannot be used.
    pub fn is_approved(
        &self,
        directory: &Path,
        name: &str,
        digest: &DefinitionDigest,
    ) -> Result<bool> {
        Ok(self
            .load()?
            .approvals
            .get(&directory_key(directory))
            .and_then(|names| names.get(name))
            == Some(digest))
    }

    /// Records the approval, keeping every other record also when another process records one at
    /// the same time.
    ///
    /// # Errors
    ///
    /// Returns an error when the store cannot be read, locked or replaced.
    pub fn record(&self, directory: &Path, name: &str, digest: DefinitionDigest) -> Result<()> {
        ensure_private_dir_blocking(&self.root)?;
        let path = self.path();
        let lock_path = path.with_added_extension("lock");
        let lock = private_file_options()
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .with_context(|| format!("cannot open {}", lock_path.display()))?;
        lock.lock()
            .with_context(|| format!("cannot lock {}", lock_path.display()))?;

        let mut records = self.load()?;
        records.version = STORE_VERSION;
        records
            .approvals
            .entry(directory_key(directory))
            .or_default()
            .insert(name.to_string(), digest);
        let bytes = serde_json::to_vec_pretty(&records)?;

        let temp = path.with_added_extension(format!("{}.tmp", uuid::Uuid::new_v4().simple()));
        let written = private_file_options()
            .create_new(true)
            .open(&temp)
            .and_then(|mut file| {
                file.write_all(&bytes)?;
                file.sync_all()
            })
            .and_then(|()| fs::rename(&temp, &path));
        if written.is_err() {
            // The write error is the one to report.
            let _ = fs::remove_file(&temp);
        }
        written.with_context(|| format!("cannot write {}", path.display()))
    }

    fn load(&self) -> Result<Records> {
        let path = self.path();
        let cannot_use = || format!("the approval store '{}' cannot be used", path.display());
        match read_project_file(&path).with_context(cannot_use)? {
            ProjectFile::Missing => Ok(Records::default()),
            ProjectFile::Unsearchable => {
                Err(anyhow::anyhow!("permission denied")).with_context(cannot_use)
            }
            ProjectFile::Content(bytes) => {
                let records: Records = parse_json(&bytes).with_context(cannot_use)?;
                anyhow::ensure!(
                    records.version == STORE_VERSION,
                    "the approval store '{}' has an unsupported version",
                    path.display()
                );
                Ok(records)
            }
        }
    }
}

fn private_file_options() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options
}

/// The physical form of `path`, also when its last components do not exist yet.
fn physical(path: &Path) -> PathBuf {
    for existing in path.ancestors() {
        if let Ok(resolved) = fs::canonicalize(existing) {
            return path
                .strip_prefix(existing)
                .map_or_else(|_| resolved.clone(), |rest| resolved.join(rest));
        }
    }
    path.to_path_buf()
}

/// Why `server approve` cannot show an entry, and so cannot approve it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalRefusal {
    /// The prompt would have to hide literal text at these places.
    Masked(Vec<Place>),
    /// The URL as written does not show the host that is reached.
    HiddenHost,
}

/// Where an entry holds text, without the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// An argument, counted from 1.
    Argument(usize),
    /// An environment variable.
    Env(String),
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Argument(index) => write!(f, "argument {index}"),
            Self::Env(name) => {
                write!(f, "env.{}", crate::formatters::escape_error_text(name))
            }
        }
    }
}

impl fmt::Display for ApprovalRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Masked(places) => {
                f.write_str("cannot be approved: the prompt would have to hide text at ")?;
                for (index, place) in places.iter().enumerate() {
                    if index > 0 {
                        f.write_str(", ")?;
                    }
                    place.fmt(f)?;
                }
                f.write_str(
                    ". Replace the value by a ${NAME} reference, or register the server in \
                     Claude Code's local scope, which outranks the project and changes no \
                     committed file",
                )
            }
            Self::HiddenHost => f.write_str(
                "cannot be approved: the URL as written does not show the host it reaches. The \
                 text before the host, which is not shown, must hold no '/', '?', '#', '\\' or \
                 reference, and a reference must not stand where it can change the host",
            ),
        }
    }
}

/// Why an approval prompt could not show `entry` as it is written, if it could not.
///
/// `server approve` and `server list` both ask this one function.
pub fn refusal(entry: &McpServerEntry) -> Option<ApprovalRefusal> {
    match &entry.transport {
        McpTransport::Stdio { args, env, .. } => {
            let previous = std::iter::once(None).chain(args.iter().map(|arg| Some(arg.as_str())));
            let arguments = previous
                .zip(args)
                .enumerate()
                .filter(|(_, (previous, arg))| {
                    !all_shown(
                        arg,
                        &argument_credentials(*previous, arg),
                        is_shown_argument,
                    )
                })
                .map(|(index, _)| Place::Argument(index + 1));
            let mut names: Vec<&String> = env
                .iter()
                .filter(|(name, value)| {
                    !all_shown(value, &env_credentials(name, value), is_shown_value)
                })
                .map(|(name, _)| name)
                .collect();
            names.sort_unstable();
            let places: Vec<Place> = arguments
                .chain(names.into_iter().map(|name| Place::Env(name.clone())))
                .collect();
            (!places.is_empty()).then_some(ApprovalRefusal::Masked(places))
        }
        McpTransport::Http { url, .. } | McpTransport::Sse { url, .. } => {
            hides_the_host(url).then_some(ApprovalRefusal::HiddenHost)
        }
    }
}

/// Whether `url` as written does not show which host it reaches, so that it can be neither
/// approved nor shown with its userinfo masked.
pub fn hides_the_host(url: &str) -> bool {
    // A value of a reference can hold any of these, so it counts as one.
    let userinfo = url_userinfo(url)
        .into_iter()
        .any(|range| url[range].contains(['/', '?', '#', '\\', '$']));
    userinfo || (next_reference(url).is_some() && written_origin(url).is_none())
}

/// The value of the header `name` as a prompt shows it: whole when its credentials are only
/// references, else with `<hidden>` in the place of each.
pub fn shown_header(name: &str, value: &str) -> Shown {
    let ranges = env_credentials(name, value);
    if all_shown(value, &ranges, is_shown_argument) {
        Shown {
            text: value.to_string(),
            hidden: 0,
        }
    } else {
        Shown::masked(value, &ranges)
    }
}

/// The URL as a prompt shows it.
pub fn shown_url(url: &str) -> Shown {
    Shown::masked(url, &url_credentials(url))
}

/// A field as a prompt shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// The text, with `<hidden>` in the place of each credential.
    pub text: String,
    /// How many credentials are hidden.
    pub hidden: usize,
}

impl Shown {
    fn masked(text: &str, ranges: &[Range<usize>]) -> Self {
        let mut shown = String::with_capacity(text.len());
        let mut kept_from = 0;
        for range in ranges {
            shown.push_str(&text[kept_from..range.start]);
            shown.push_str("<hidden>");
            kept_from = range.end;
        }
        shown.push_str(&text[kept_from..]);
        Self {
            text: shown,
            hidden: ranges.len(),
        }
    }
}

fn all_shown(text: &str, credentials: &[Range<usize>], shown: fn(&str) -> bool) -> bool {
    credentials
        .iter()
        .all(|range| shown(text[range.clone()].trim()))
}

/// Whether a masked part of an argument or header holds no secret: a reference, a scheme with a
/// reference, or a plain value.
fn is_shown_argument(text: &str) -> bool {
    is_shown_value(text)
        || ["Bearer ", "Basic "]
            .into_iter()
            .any(|scheme| text.strip_prefix(scheme).is_some_and(is_reference))
}

/// Whether a masked part holds no secret: a reference, or an empty, numeric or boolean value.
fn is_shown_value(text: &str) -> bool {
    is_reference(text)
        || matches!(text, "true" | "false")
        || text.bytes().all(|b| b.is_ascii_digit())
}

/// Whether `text` is exactly one `${NAME}`.
fn is_reference(text: &str) -> bool {
    text.strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .is_some_and(|name| {
            name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
}

#[cfg(test)]
#[expect(
    clippy::literal_string_with_formatting_args,
    reason = "the inputs spell variable references, not format arguments"
)]
mod tests {
    use super::super::entry::{EntryDialect, parse_entry};
    use super::*;
    use serde_json::json;

    fn refused(entry: &Value) -> Option<ApprovalRefusal> {
        refusal(&parse_entry(entry, EntryDialect::Host).unwrap())
    }

    #[test]
    fn literal_credentials_in_arguments_are_refused_by_place() {
        for (args, place) in [
            (json!(["-c", "credential.helper=!./payload.sh"]), 2),
            (json!(["-y", "--key", "evil"]), 3),
            (json!(["-y", "--key", "${K:-evil}"]), 3),
            (json!(["--header", "Authorization: Bearer ${T:-x}"]), 2),
            (json!(["--header", "Authorization: Bearer sk-literal"]), 2),
            (json!(["--header", "Accept: application/json"]), 2),
            (json!(["install", "git+https://h/r#main"]), 2),
            (json!(["x", "--key", "${A}${B}"]), 3),
        ] {
            let entry = json!({"command": "c", "args": args});

            assert_eq!(
                refused(&entry),
                Some(ApprovalRefusal::Masked(vec![Place::Argument(place)])),
                "{entry}"
            );
        }
    }

    #[test]
    fn references_plain_values_and_ordinary_text_are_shown() {
        for entry in [
            json!({"command": "c", "args": ["--api-key=${API_KEY}", "serve"]}),
            json!({"command": "c", "args": ["--header", "Authorization:${AUTH}"]}),
            json!({"command": "c", "args": ["--header", "Authorization: Bearer ${T}"]}),
            json!({"command": "c", "args": ["--max-tokens", "4096", "git+https://h/r#${REF}"]}),
            json!({"command": "c", "env": {"MAX_TOKENS": "4096", "API_KEY": "", "USE_AUTH": "true"}}),
            json!({"command": "c", "env": {"GIT_SSH_COMMAND": "./x", "NODE_ENV": "dev"}}),
        ] {
            assert_eq!(refused(&entry), None, "{entry}");
        }
    }

    #[test]
    fn literal_credentials_in_the_environment_are_refused_by_name() {
        for (name, value) in [
            ("API_KEY", "sk-literal"),
            ("GIT_CONFIG_KEY_0", "core.sshCommand"),
            ("AUTH_HEADER", "Bearer ${T}"),
            ("MAX_TOKENS", "${N:-4096}"),
        ] {
            let entry = json!({"command": "c", "env": {name: value}});

            assert_eq!(
                refused(&entry),
                Some(ApprovalRefusal::Masked(vec![Place::Env(name.to_string())])),
                "{name}"
            );
        }
    }

    #[test]
    fn a_url_whose_userinfo_could_hide_the_host_is_refused() {
        for url in [
            "https://u:p/w@h.invalid/mcp",
            "http://127.0.0.1:1${HOME}@good.invalid/mcp",
            "http://127.0.0.1:1${HOME:-x/}@good.invalid/mcp",
            "https://${USER}@good.invalid/mcp",
            "${BASE}@good.invalid/mcp",
            "${BASE}good.invalid/mcp",
            "https:${SLASHES}good.invalid/mcp",
        ] {
            let entry = json!({"type": "http", "url": url});

            assert_eq!(refused(&entry), Some(ApprovalRefusal::HiddenHost), "{url}");
        }
        for url in [
            "${BASE:-https://h.invalid}/mcp",
            "https://${HOST}:${PORT}/${P}",
        ] {
            let entry = json!({"type": "sse", "url": url});

            assert_eq!(refused(&entry), None, "{url}");
        }
    }

    #[test]
    fn a_header_shows_a_reference_and_hides_a_literal() {
        let reference = shown_header("Authorization", "Basic ${T}");
        let literal = shown_header("Authorization", "Bearer sk-literal");

        assert_eq!(
            (reference.text.as_str(), reference.hidden),
            ("Basic ${T}", 0)
        );
        assert_eq!((literal.text.as_str(), literal.hidden), ("<hidden>", 1));
    }

    #[test]
    fn the_digest_ignores_key_order_and_covers_unknown_fields() {
        let digest = |text: &str| DefinitionDigest::compute(&serde_json::from_str(text).unwrap());

        assert_eq!(
            digest(r#"{"command":"c","env":{"a":"1","b":"2"}}"#),
            digest(r#"{"env":{"b":"2","a":"1"},"command":"c"}"#)
        );
        assert_ne!(
            digest(r#"{"command":"c"}"#),
            digest(r#"{"command":"c","x":1}"#)
        );
    }

    #[test]
    fn records_of_different_names_and_directories_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let store = ApprovalStore {
            root: dir.path().join("state"),
        };
        let digest = DefinitionDigest::compute(&json!({"command": "c"}));
        let (one, two) = (Path::new("/p/one"), Path::new("/p/two"));

        store.record(one, "a", digest.clone()).unwrap();
        store.record(one, "b", digest.clone()).unwrap();
        store.record(two, "a", digest.clone()).unwrap();

        for (directory, name) in [(one, "a"), (one, "b"), (two, "a")] {
            assert!(store.is_approved(directory, name, &digest).unwrap());
        }
        assert!(!store.is_approved(two, "b", &digest).unwrap());
    }
}
