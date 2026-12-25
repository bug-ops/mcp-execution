//! The commands of a generated skill, of the `Examples:` blocks of the long help and of the
//! `setup` output work as printed (#832). Hints inside warnings and errors are not run.
//!
//! The commands are read from the binary and its output, never listed here. Names that stand for
//! something outside the sandbox go through [`SUBSTITUTIONS`] onto the fixture server.
//!
//! The skill part also covers the `mcp.json` entry the skill asks for (#791), the MCP tool names
//! `call` takes (#790), the saved-script header and commands (#794), and a script saved with CRLF
//! line endings and a byte order mark (#793).

#![cfg(feature = "test-fixtures")]
#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test, bench and example code may panic on failure"
)]

mod common;
#[path = "common/shell.rs"]
mod shell;

use std::collections::BTreeSet;

use common::{FIXTURE_BIN, KillOnDrop, Out, Sandbox, require_node, spawn_http_fixture};
use serde_json::{Value, json};
use shell::{Token, tokenize};

/// How every shipped command starts.
const BINARY: &str = "mcp-execution-cli ";

/// The server every command ends up naming. It has no `mcp.json` entry until the test adds one.
const ID: &str = "manual1";

/// The name of the saved script.
const RECIPE: &str = "triage";

/// What a name in a printed command is replaced with.
#[derive(Debug, Clone, Copy)]
enum Target {
    ServerId,
    FixtureBin,
    HttpUrl,
    /// A file, or the stem of one, below the sandbox root.
    ScriptPath(&'static str),
    Text(&'static str),
}

/// Every name a printed command may hold that does not work literally in a sandbox. A
/// `<placeholder>` is replaced wherever it stands; any other name only as a whole word, the value
/// of a `--flag=`, or a component of a `~/` path.
const SUBSTITUTIONS: &[(&str, Target)] = &[
    ("github", Target::ServerId),
    ("docker", Target::FixtureBin),
    ("github-mcp-server", Target::FixtureBin),
    ("https://api.githubcopilot.com/mcp/", Target::HttpUrl),
    ("script.ts", Target::ScriptPath("script.ts")),
    ("<script>", Target::ScriptPath("script")),
    ("<server>", Target::ServerId),
    ("<tool>", Target::Text("create_item")),
    ("create_issue", Target::Text("create_item")),
    ("list_issues", Target::Text("list_items")),
    ("<json params>", Target::Text("{}")),
    ("<name>", Target::Text(RECIPE)),
];

/// Stands for placeholder `index` while the line is tokenized, so `<` is not read as a redirect.
fn sentinel(index: usize) -> String {
    format!("\u{1}{index}\u{1}")
}

struct Harness {
    node: bool,
    _http: KillOnDrop,
    http_url: String,
    used: BTreeSet<&'static str>,
}

impl Harness {
    fn new(test: &str) -> Self {
        let (http, http_url) = spawn_http_fixture(None);
        Self {
            node: require_node(test),
            _http: http,
            http_url,
            used: BTreeSet::new(),
        }
    }

    fn value(&mut self, sb: &Sandbox, name: &'static str, target: Target) -> String {
        self.used.insert(name);
        match target {
            Target::ServerId => ID.to_string(),
            Target::FixtureBin => FIXTURE_BIN.to_string(),
            Target::HttpUrl => self.http_url.clone(),
            Target::ScriptPath(file) => sb.root.join(file).display().to_string(),
            Target::Text(text) => text.to_string(),
        }
    }

    /// `word` with a whole-word name replaced.
    fn named(&mut self, sb: &Sandbox, word: &str) -> String {
        SUBSTITUTIONS
            .iter()
            .find(|(name, _)| !name.starts_with('<') && *name == word)
            .map_or_else(
                || word.to_string(),
                |&(name, target)| self.value(sb, name, target),
            )
    }

    /// The arguments `command` gives the binary, after substitution.
    fn arguments(&mut self, sb: &Sandbox, command: &str) -> Result<Vec<String>, String> {
        let line = command
            .strip_prefix(BINARY)
            .ok_or_else(|| format!("`{command}` does not start with the binary name"))?;
        let mut line = line.to_string();
        let mut placeholders = Vec::new();
        for (index, &(name, target)) in SUBSTITUTIONS.iter().enumerate() {
            if name.starts_with('<') && line.contains(name) {
                line = line.replace(name, &sentinel(index));
                placeholders.push((sentinel(index), self.value(sb, name, target)));
            }
        }
        let mut arguments = Vec::new();
        for token in tokenize(&line)? {
            let Token::Word(word) = token else {
                return Err(format!(
                    "`{command}` holds an unknown placeholder or shell syntax"
                ));
            };
            let mut argument = if let Some(path) = word.text.strip_prefix("~/") {
                let parts: Vec<String> = path.split('/').map(|p| self.named(sb, p)).collect();
                format!("{}/{}", sb.home.display(), parts.join("/"))
            } else if let Some((flag, value)) = word.text.split_once('=')
                && flag.starts_with("--")
            {
                format!("{flag}={}", self.named(sb, value))
            } else {
                self.named(sb, &word.text)
            };
            for (sentinel, value) in &placeholders {
                argument = argument.replace(sentinel, value);
            }
            if argument.contains('<') && argument.contains('>') {
                return Err(format!("`{command}` holds an unknown placeholder"));
            }
            if argument.starts_with('{') && !word.single_quoted {
                return Err(format!(
                    "`{command}`: a JSON argument must be single-quoted"
                ));
            }
            arguments.push(argument);
        }
        Ok(arguments)
    }

    /// Runs `command` as printed and requires exit 0; `None` when it needs a missing Node.js.
    fn run(&mut self, sb: &Sandbox, command: &str) -> Result<Option<Out>, String> {
        let arguments = self.arguments(sb, command)?;
        let needs_node = matches!(arguments.first().map(String::as_str), Some("run" | "setup"));
        if needs_node && !self.node {
            return Ok(None);
        }
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        let out = sb.cli(&arguments);
        if out.code == Some(0) {
            Ok(Some(out))
        } else {
            Err(format!(
                "`{command}` run as {arguments:?} exited {:?}: {}{}",
                out.code, out.stdout, out.stderr
            ))
        }
    }

    fn must_run(&mut self, sb: &Sandbox, command: &str) -> Option<Out> {
        self.run(sb, command).unwrap_or_else(|e| panic!("{e}"))
    }
}

/// The commands `text` prints: at the start of a line, in a code span, or after a `label:`.
fn commands_in(text: &str) -> Vec<String> {
    text.lines()
        .flat_map(|line| {
            line.match_indices(BINARY).filter_map(|(at, _)| {
                let before = line[..at].trim_end();
                (before.is_empty() || before.ends_with(['`', ':']))
                    .then(|| line[at..].split('`').next().unwrap().trim_end().to_string())
            })
        })
        .collect()
}

/// The script every printed script path names.
fn script_body() -> String {
    format!("import {{ createItem }} from \"mcp:{ID}\";\nconsole.log(await createItem({{}}));\n")
}

fn write_scripts(sb: &Sandbox, text: &str) {
    for file in ["script.ts", "script.mts"] {
        sb.script(file, text);
    }
}

/// A sandbox holding what a printed command may refer to: the `mcp.json` entry and the package of
/// [`ID`], and the script files.
fn prepared_sandbox() -> Sandbox {
    let sb = Sandbox::new();
    sb.write_mcp_json(&json!({ ID: sb.fixture_entry() }));
    sb.generate_server(ID);
    write_scripts(&sb, &script_body());
    sb
}

fn generate_skill(sb: &Sandbox, extra: &[&str]) -> (Vec<String>, String) {
    let mut args = vec!["--format", "json", "skill", "--server", ID, "--overwrite"];
    args.extend_from_slice(extra);
    let out = sb.cli(&args);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let result: Value = serde_json::from_str(&out.stdout).unwrap();
    let warnings = result["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w.as_str().unwrap().to_string())
        .collect();
    let text = std::fs::read_to_string(sb.skills.join(ID).join("SKILL.md")).unwrap();
    (warnings, text)
}

/// Generates the package of a server that has no `mcp.json` entry, adds the entry its skill shows
/// and returns the skill.
fn skill_with_the_shown_entry(sb: &Sandbox) -> String {
    let out = sb.cli(&["generate", FIXTURE_BIN, "--name", ID]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);

    let (warnings, skill) = generate_skill(sb, &[]);
    let entry = skill
        .lines()
        .find(|line| line.starts_with(r#"{"mcpServers":"#))
        .expect("the skill shows the mcp.json entry");
    assert!(warnings.iter().any(|w| w.contains(entry)), "{warnings:?}");

    let mut config: Value = serde_json::from_str(entry).unwrap();
    config["mcpServers"][ID]["command"] = json!(FIXTURE_BIN);
    sb.write_mcp_json(&config["mcpServers"]);
    let (warnings, skill) = generate_skill(sb, &[]);
    assert_eq!(warnings, Vec::<String>::new());
    assert!(
        skill.contains("`createItem` (MCP name `create_item`)"),
        "{skill}"
    );
    skill
}

/// The script with the header the skill shows, saved with a byte order mark and CRLF.
fn script_with_header(skill: &str) -> String {
    let start = skill.find("/*! mcp-script").unwrap();
    let end = start + skill[start..].find("\n*/").unwrap() + 3;
    let header = skill[start..end]
        .replace("<name>", RECIPE)
        .replace("<what it does>", "Creates one item")
        .replace("<MCP tool name>", "create_item");
    format!("\u{feff}{header}\n{}", script_body()).replace('\n', "\r\n")
}

fn check_skill_commands(harness: &mut Harness) {
    let sb = Sandbox::new();
    let skill = skill_with_the_shown_entry(&sb);
    write_scripts(&sb, &script_with_header(&skill));

    let mut commands = commands_in(&skill);
    for start in ["call ", "run --save ", "scripts list ", "run ~/"] {
        let start = format!("{BINARY}{start}");
        assert!(
            commands.iter().any(|c| c.starts_with(&start)),
            "no `{start}` command in:\n{skill}"
        );
    }
    // The saved script must exist before the commands that list and run it.
    commands.sort_by_key(|command| !command.contains(" --save "));
    for command in &commands {
        let Some(out) = harness.must_run(&sb, command) else {
            continue;
        };
        let expected = if command.contains(" scripts list ") {
            harness.node.then_some(RECIPE)
        } else if command.contains(" call ") || command.contains(" run ~/") {
            Some("created")
        } else {
            None
        };
        if let Some(expected) = expected {
            assert!(out.stdout.contains(expected), "{command}: {}", out.stdout);
        }
    }
    if harness.node {
        let out = sb.cli(&["scripts", "check", "--server", ID]);
        assert_eq!(out.code, Some(0), "{}", out.stdout);
    }

    let (_, at_load) = generate_skill(&sb, &["--catalog", "at-load"]);
    for command in commands_in(&at_load) {
        if !commands.contains(&command) {
            harness.must_run(&sb, &command);
        }
    }
}

/// The subcommands a `--help` text lists.
fn subcommands(help: &str) -> impl Iterator<Item = &str> {
    help.lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.strip_prefix("  ")?.split_whitespace().next())
        .filter(|word| word.starts_with(|c: char| c.is_ascii_lowercase()) && *word != "help")
}

/// The lines of the `Examples:` block of `path` and of every subcommand below it.
fn help_examples(sb: &Sandbox, path: &[&str], found: &mut BTreeSet<String>) {
    let out = sb.cli(&[path, &["--help"]].concat());
    assert_eq!(out.code, Some(0), "{path:?}: {}", out.stderr);
    if let Some((_, examples)) = out.stdout.split_once("\nExamples:\n") {
        for line in examples.lines().map(str::trim).filter(|l| !l.is_empty()) {
            assert!(line.starts_with(BINARY), "{path:?}: not a command: {line}");
            found.insert(line.to_string());
        }
    }
    for name in subcommands(&out.stdout) {
        help_examples(sb, &[path, &[name]].concat(), found);
    }
}

fn check_help_examples(harness: &mut Harness) {
    let mut commands = BTreeSet::new();
    help_examples(&Sandbox::new(), &[], &mut commands);
    assert!(!commands.is_empty(), "no help example was found");
    for command in &commands {
        harness.must_run(&prepared_sandbox(), command);
    }
}

fn check_setup_commands(harness: &mut Harness) {
    if !harness.node {
        return;
    }
    let sb = Sandbox::new();
    // Without a servers directory `setup` also prints how to create one.
    std::fs::remove_dir(&sb.servers).unwrap();
    let out = sb.cli(&["setup"]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    let commands = commands_in(&out.stdout);
    assert!(!commands.is_empty(), "{}", out.stdout);
    for command in &commands {
        harness.must_run(&prepared_sandbox(), command);
    }
}

#[test]
fn every_shipped_command_works_as_printed() {
    let mut harness = Harness::new("every_shipped_command_works_as_printed");

    check_skill_commands(&mut harness);
    check_help_examples(&mut harness);
    check_setup_commands(&mut harness);

    // `setup`, which needs Node.js, is the only source of some names.
    if harness.node {
        let unused: Vec<&str> = SUBSTITUTIONS
            .iter()
            .map(|(name, _)| *name)
            .filter(|name| !harness.used.contains(name))
            .collect();
        assert!(unused.is_empty(), "unused substitutions: {unused:?}");
    }
}

#[test]
fn the_harness_rejects_broken_commands() {
    let mut harness = Harness::new("the_harness_rejects_broken_commands");
    let sb = prepared_sandbox();
    for command in [
        "mcp-execution-cli introspect --from-config github --no-such-flag",
        "mcp-execution-cli nonsense",
        "mcp-execution-cli stats <unknown>",
        "mcp-execution-cli stats '<unknown>'",
        "mcp-execution-cli stats github | head",
        "mcp-execution-cli call --from-config github -- <tool> \"{}\"",
        "mcp-execution-cli stats not-a-server",
    ] {
        assert!(harness.run(&sb, command).is_err(), "accepted `{command}`");
    }
}
