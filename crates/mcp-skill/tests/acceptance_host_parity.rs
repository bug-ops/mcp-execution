//! Differential test of FR-043.9 against a port of how the host reads a `SKILL.md`: where it
//! splits off the frontmatter, what it substitutes, which commands it extracts and what it attaches.
//!
//! The port is pinned to host version 2.1.332; a host update can change any of these rules.
#![expect(
    clippy::unwrap_used,
    reason = "test, bench and example code may panic on failure"
)]

use std::path::PathBuf;
use std::sync::LazyLock;

use mcp_execution_core::{ServerId, ServerSlug};
use mcp_execution_skill::{
    CatalogInsertion, ParsedParameter, ParsedToolFile, ServersDirText, build_skill_context,
    extract_skill_metadata, render_skill_md, to_inert_skill_text,
};
use regex::Regex;

/// The host script's `\s`.
const S: &str = r"[\t\n\x0B\x0C\r \u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}]";

const SPACES: [char; 25] = [
    '\t', '\n', '\u{B}', '\u{C}', '\r', ' ', '\u{A0}', '\u{1680}', '\u{2000}', '\u{2001}',
    '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}',
    '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}', '\u{FEFF}',
];

const FRAGMENTS: &[&str] = &[
    "a",
    " ",
    "\n",
    "\r\n",
    "\u{2028}",
    "\u{FEFF}",
    "\u{FFFE}",
    "\u{FFFF}",
    "-",
    "--",
    "---",
    "`",
    "```",
    "~~~",
    "!",
    "`x`",
    "!`x`",
    "```!\nx\n```",
    "&excl;",
    "&#33;",
    "&#x21;",
    "\\",
    "$",
    "1",
    "ARGUMENTS",
    "{CLAUDE_",
    "SESSION_ID}",
];

const TRUSTED: &str = "mcp-execution-cli catalog --server=acme";

fn pattern(text: &str) -> Regex {
    Regex::new(&text.replace("{S}", S)).unwrap()
}

/// The host's split: the frontmatter block, if it finds one, and the body.
fn host_split(content: &str) -> (Option<&str>, &str) {
    static FRONTMATTER: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"\A---{S}*\n((?s:.)*?)---{S}*\n?"));
    let content = content.trim_prefix('\u{FEFF}');
    if !content.get(3..).is_some_and(|rest| rest.contains("---")) {
        return (None, content);
    }
    FRONTMATTER
        .captures(content)
        .map_or((None, content), |found| {
            let end = found.get(0).unwrap().end();
            (Some(found.get(1).unwrap().as_str()), &content[end..])
        })
}

/// Spans the host would replace with the user's own values.
fn host_placeholders(text: &str) -> Vec<(usize, usize)> {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices('$')
        .filter_map(|(at, _)| {
            let rest = &text[at + 1..];
            if let Some(name) = rest.strip_prefix("{CLAUDE_") {
                let length = name.find(|c: char| !(c.is_ascii_uppercase() || c == '_'))?;
                return name[length..]
                    .starts_with('}')
                    .then_some((at, at + "${CLAUDE_}".len() + length));
            }
            if text[..at].ends_with('\\') {
                return None;
            }
            if let Some(after) = rest.strip_prefix("ARGUMENTS") {
                let index = after
                    .strip_prefix('[')
                    .and_then(|inner| inner.split_once(']'))
                    .filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                    .map_or(0, |(n, _)| n.len() + 2);
                return Some((at, at + "$ARGUMENTS".len() + index));
            }
            let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            (digits > 0 && !rest[digits..].starts_with(word)).then_some((at, at + 1 + digits))
        })
        .collect()
}

/// The host's substitution when the skill is invoked without arguments.
fn host_substitute(content: &str) -> String {
    let content = content.replace(['\u{FFFE}', '\u{FFFF}'], "\u{FFFD}");
    let mut out = String::with_capacity(content.len());
    let mut copied = 0;
    for (start, end) in host_placeholders(&content) {
        out.push_str(&content[copied..start]);
        if content[start..].starts_with("${") {
            out.push('x');
        }
        copied = end;
    }
    out.push_str(&content[copied..]);
    out
}

/// The host blanks code spans before looking for inline commands.
fn blank_code_spans(text: &str) -> String {
    static SPAN: LazyLock<Regex> = LazyLock::new(|| pattern(r"`[^`\n]+`"));
    SPAN.replace_all(text, |found: &regex::Captures<'_>| {
        let span = found.get(0).unwrap();
        if text[..span.start()].ends_with(['!', '`']) {
            span.as_str().to_string()
        } else {
            format!("`{}`", " ".repeat(span.as_str().chars().count() - 2))
        }
    })
    .into_owned()
}

/// Every command the host extracts from already substituted content.
fn extract(content: &str) -> Vec<String> {
    static FENCE: LazyLock<Regex> = LazyLock::new(|| pattern(r"```!{S}*\n?((?s:.)*?)\n?```"));
    static INLINE: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?m)(?:^|{S})!`([^`]+)`"));
    let mut commands: Vec<String> = FENCE
        .captures_iter(content)
        .map(|found| found[1].to_string())
        .collect();
    if content.contains("!`") {
        commands.extend(
            INLINE
                .captures_iter(&blank_code_spans(content))
                .map(|found| found[1].to_string()),
        );
    }
    commands
}

/// The commands a host runs when it loads `document`.
fn host_commands(document: &str) -> Vec<String> {
    let (_, body) = host_split(document);
    extract(&host_substitute(&format!(
        "Base directory for this skill: /s\n\n{body}"
    )))
}

/// Every sequence of up to three fragments, then each host space in the places that matter.
fn texts() -> Vec<String> {
    let mut all = Vec::new();
    let mut last = vec![String::new()];
    for _ in 0..3 {
        last = last
            .iter()
            .flat_map(|prefix| FRAGMENTS.iter().map(move |next| format!("{prefix}{next}")))
            .collect();
        all.extend(last.iter().cloned());
    }
    for space in SPACES {
        for (before, after) in [
            ("", "!`x`"),
            ("a", "!`x`"),
            ("a---", "!`x`"),
            ("---", "!`x`"),
            ("```", "!\nx\n```"),
            ("```!", "x```"),
            ("~~~", "!"),
            ("--", "-!`x`"),
            ("a-", "--!`x`"),
        ] {
            all.push(format!("{before}{space}{after}"));
        }
    }
    all
}

fn tool(text: &str) -> ParsedToolFile {
    let mut tool = ParsedToolFile::new(
        format!("get{text}"),
        text.to_string(),
        ServerId::new("acme").unwrap(),
        vec![text.to_string()],
        vec![ParsedParameter::new(
            text.to_string(),
            format!("'{text}'"),
            true,
        )],
    );
    tool.category = Some(text.to_string());
    tool.description = Some(text.to_string());
    tool
}

fn render(text: &str, mode: CatalogInsertion) -> Result<String, String> {
    let hints = [text.to_string()];
    let context = build_skill_context(
        &ServerSlug::new("acme").unwrap(),
        &[tool(text)],
        Some(&hints),
        None,
        None,
    );
    render_skill_md(&context, mode).map_err(|error| error.to_string())
}

/// Documents with `text` in each place a saved skill can carry it.
fn documents(text: &str) -> [String; 5] {
    [
        format!("---\nname: acme\ndescription: d\n---\n{text}\n"),
        format!("---\nname: acme\ndescription: d\n---{text}\n"),
        format!("---\nname: acme\ndescription: a{text}\n---\n\nbody\n"),
        format!("---\nname: acme\ndescription: d\nnote: {text}\n---\n\nbody\n"),
        format!("---{text}\nname: acme\ndescription: d\n---\n\nbody\n"),
    ]
}

#[track_caller]
fn assert_none(failures: &[String]) {
    assert!(
        failures.is_empty(),
        "{} failures, first: {:#?}",
        failures.len(),
        &failures[..failures.len().min(8)]
    );
}

#[test]
fn the_port_agrees_with_the_cases_checked_against_the_host_script() {
    for (text, expected) in [
        ("x\u{FEFF}!`id`", 1),
        ("x\u{85}!`id`", 0),
        ("x\\!`id`", 0),
        ("x !`id`", 1),
        ("(!`id`", 0),
        ("a\u{3000}!`id`", 1),
        ("```!\nid\n```", 1),
        ("`\\``!\nid\n```", 0),
        ("````!\nid\n```", 1),
        ("~~~!\nid\n~~~", 0),
    ] {
        assert_eq!(extract(text).len(), expected, "{text:?}");
    }
    assert_eq!(
        host_split("---\nd: a---!`x`\n---\n"),
        (Some("d: a"), "!`x`\n---\n")
    );
}

/// Renders every `step`th text from `first` in both modes: the host runs only the trusted command
/// of each render, and a static one holds no placeholder.
#[track_caller]
fn assert_renders_are_inert(first: usize, step: usize) {
    let mut failures = Vec::new();
    for text in texts().into_iter().skip(first).step_by(step) {
        for (mode, expected) in [
            (CatalogInsertion::Static, &[][..]),
            (CatalogInsertion::AtLoad, &[TRUSTED][..]),
        ] {
            match render(&text, mode) {
                Ok(rendered) => {
                    let found = host_commands(&rendered);
                    if found != expected {
                        failures.push(format!("{mode:?} {text:?}: {found:?}"));
                    }
                    if mode == CatalogInsertion::Static && !host_placeholders(&rendered).is_empty()
                    {
                        failures.push(format!("{mode:?} {text:?}: a placeholder"));
                    }
                }
                Err(error) => failures.push(format!("{mode:?} {text:?}: {error}")),
            }
        }
    }
    assert_none(&failures);
}

/// One test per shard of [`texts`], so the renders run in parallel. The shard count is the number
/// of names listed.
macro_rules! render_shards {
    ($($name:ident = $shard:literal),+) => {
        const RENDER_SHARDS: &[usize] = &[$($shard),+];

        $(
            #[test]
            fn $name() {
                assert_renders_are_inert($shard, RENDER_SHARDS.len());
            }
        )+
    };
}

render_shards!(
    renders_are_inert_for_the_host_0 = 0,
    renders_are_inert_for_the_host_1 = 1,
    renders_are_inert_for_the_host_2 = 2,
    renders_are_inert_for_the_host_3 = 3,
    renders_are_inert_for_the_host_4 = 4,
    renders_are_inert_for_the_host_5 = 5,
    renders_are_inert_for_the_host_6 = 6,
    renders_are_inert_for_the_host_7 = 7
);

/// A shard left out or listed twice would leave texts unrendered.
#[test]
fn the_render_shards_cover_every_text() {
    assert!(
        RENDER_SHARDS.iter().copied().eq(0..RENDER_SHARDS.len()),
        "{RENDER_SHARDS:?}"
    );
}

/// Placeholders are left out here: the join with a live one is the next test.
#[test]
fn content_with_a_host_command_is_not_accepted_for_saving() {
    let mut failures = Vec::new();
    for text in texts() {
        for document in documents(&text) {
            if host_placeholders(&document).is_empty()
                && !host_commands(&document).is_empty()
                && extract_skill_metadata(&document).is_ok()
            {
                failures.push(format!("{document:?}"));
            }
        }
    }
    assert_none(&failures);
}

#[test]
fn content_whose_placeholder_completes_a_command_is_not_accepted_for_saving() {
    let mut failures = Vec::new();
    for text in texts() {
        for document in documents(&text) {
            if !host_placeholders(&document).is_empty()
                && !host_commands(&document).is_empty()
                && extract_skill_metadata(&document).is_ok()
            {
                failures.push(format!("{document:?}"));
            }
        }
    }
    for token in ["$ARGUMENTS", "$ARGUMENTS[0]", "$1"] {
        let document = format!("---\nname: acme\ndescription: d\n---\n\nrun !{token}`x`\n");
        assert!(!host_commands(&document).is_empty(), "{document:?}");
        if extract_skill_metadata(&document).is_ok() {
            failures.push(format!("{document:?}"));
        }
    }
    assert_none(&failures);
}

/// The block between the opening line and the first line that is exactly the delimiter, and the
/// text after it.
fn line_split(content: &str) -> Option<(&str, &str)> {
    let delimiter = |line: &str| {
        line.trim_end_matches('\n')
            .trim_end_matches('\r')
            .trim_end_matches([' ', '\t'])
            == "---"
    };
    let mut lines = content.split_inclusive('\n');
    let opening = lines.next().filter(|line| delimiter(line))?.len();
    let mut end = opening;
    for line in lines {
        if delimiter(line) {
            return Some((&content[opening..end], &content[end + line.len()..]));
        }
        end += line.len();
    }
    None
}

#[test]
fn accepted_content_is_split_where_the_host_splits_it() {
    let space = |c: char| SPACES.contains(&c);
    let mut failures = Vec::new();
    let mut accepted = 0_usize;
    for text in texts() {
        for document in documents(&text) {
            if extract_skill_metadata(&document).is_err() {
                continue;
            }
            accepted += 1;
            let (host_block, host_body) = host_split(&document);
            let agrees = line_split(&document).is_some_and(|(block, body)| {
                host_block.is_some_and(|host| host.trim_matches(space) == block.trim_matches(space))
                    && host_body.trim_start_matches(space) == body.trim_start_matches(space)
            });
            if !agrees {
                failures.push(format!("{document:?}"));
            }
        }
    }
    assert!(accepted > 1_000, "the property needs accepted documents");
    assert_none(&failures);
}

/// Characters besides the start and the host script's `\s` after which `@` opens a reference.
const REFERENCE_PREFIXES: [char; 4] = ['\u{3002}', '\u{3001}', '\u{FF1F}', '\u{FF01}'];

/// What the host would attach from `content`: files, MCP resources and agents are all named with
/// `@`, so one superset covers their extraction.
fn host_references(content: &str) -> Vec<&str> {
    content
        .match_indices('@')
        .filter(|&(at, _)| {
            content[..at]
                .chars()
                .next_back()
                .is_none_or(|c| SPACES.contains(&c) || REFERENCE_PREFIXES.contains(&c))
        })
        .filter_map(|(at, _)| {
            let rest = &content[at + 1..];
            if let Some(quoted) = rest.strip_prefix('"') {
                return quoted
                    .split_once('"')
                    .map(|(name, _)| name)
                    .filter(|name| !name.is_empty());
            }
            // An unquoted token loses its trailing punctuation and needs something left.
            let token = rest.split(|c| SPACES.contains(&c)).next().unwrap();
            token
                .contains(|c: char| c.is_ascii_alphanumeric() || c == '_')
                .then_some(token)
        })
        .collect()
}

/// Every sequence of up to three reference fragments, then each host space before a reference.
fn reference_texts() -> Vec<String> {
    const PARTS: &[&str] = &[
        "@",
        "\"",
        "a",
        "_",
        ".",
        "/etc/hosts",
        " ",
        "\n",
        "\u{3002}",
        "\u{3001}",
        "\u{FF1F}",
        "\u{FF01}",
        "\u{FEFF}",
        "\u{200B}",
        "`",
        "!",
        "\\",
        "---",
        "$",
        "1",
    ];
    let mut all = Vec::new();
    let mut last = vec![String::new()];
    for _ in 0..3 {
        last = last
            .iter()
            .flat_map(|prefix| PARTS.iter().map(move |next| format!("{prefix}{next}")))
            .collect();
        all.extend(last.iter().cloned());
    }
    for space in SPACES.into_iter().chain(REFERENCE_PREFIXES) {
        all.push(format!("{space}@a"));
        all.push(format!("a{space}@\"b c\""));
    }
    all
}

#[test]
fn the_reference_port_follows_the_host_preconditions() {
    for (text, expected) in [
        ("@/etc/hosts", 1),
        ("see @a.", 1),
        ("see\u{3002}@a", 1),
        ("\u{FEFF}@a", 1),
        ("see @\"a b\"", 1),
        ("a@b.com", 0),
        ("\\@a", 0),
        ("@ a", 0),
        ("@./", 0),
        ("\u{85}@a", 0),
    ] {
        assert_eq!(host_references(text).len(), expected, "{text:?}");
    }
}

#[test]
fn inert_text_names_nothing_the_host_would_attach() {
    let mut failures = Vec::new();
    for text in reference_texts() {
        let inert = to_inert_skill_text(&text);
        if !host_references(&inert).is_empty() {
            failures.push(format!("{text:?} -> {inert:?}"));
        }
    }
    assert_none(&failures);
}

#[test]
fn a_render_names_nothing_the_host_would_attach() {
    let mut failures = Vec::new();
    for text in reference_texts() {
        for mode in [CatalogInsertion::Static, CatalogInsertion::AtLoad] {
            match render(&text, mode) {
                Ok(rendered) => {
                    let (_, body) = host_split(&rendered);
                    if !host_references(body).is_empty() {
                        failures.push(format!("{mode:?} {text:?}"));
                    }
                }
                Err(error) => failures.push(format!("{mode:?} {text:?}: {error}")),
            }
        }
    }
    assert_none(&failures);
}

/// A model may write mentions into a skill it saves; only server text is rewritten.
#[test]
fn content_with_a_mention_is_accepted_for_saving() {
    for mention in [
        "see @src/lib.rs",
        "@\"a b\"",
        "ask @agent-reviewer",
        "@server:resource",
        "@[x](claude-ref:a \"t\")",
        "@[x](https://docs.google.com/document/d/0123456789abcdef)",
    ] {
        let document = format!("---\nname: acme\ndescription: d\n---\n\n{mention}\n");
        let body = host_split(&document).1;
        assert!(
            !host_references(body).is_empty() || has_document_mention(body),
            "{mention:?}"
        );

        let saved = extract_skill_metadata(&document);

        assert!(saved.is_ok(), "{mention:?}: {saved:?}");
    }
}

/// Whether `content` holds a document mention, which the host reads at any position; its label
/// may not hold a bracket or a line break.
fn has_document_mention(content: &str) -> bool {
    static MENTION: LazyLock<Regex> = LazyLock::new(|| {
        pattern(concat!(
            r"@\[[^\[\]\n]{1,200}\]\((?:",
            r#"claude-ref:[A-Za-z0-9:_.=;-]{0,161} "[^"\n]{1,200}""#,
            r"|https://docs\.google\.com/(?:document|spreadsheets|presentation)/d/",
            r"[A-Za-z0-9_-]{16,})\)",
        ))
    });
    MENTION.is_match(content)
}

/// Document mentions assembled part by part, with and without the characters a rewrite or the
/// sanitiser could remove or join.
fn mention_texts() -> Vec<String> {
    const OPENERS: &[&str] = &[
        "@[",
        "a@[",
        "\\@[",
        "@@[",
        "@\\[",
        "@ [",
        "@\u{200B}[",
        "@\u{FEFF}[",
        "!`@[",
        "$1@[",
    ];
    const LABELS: &[&str] = &["x", "a b", "!`y`", "$1", "---", "`", "@", "@[z", "\\"];
    const MIDDLES: &[&str] = &["](", "]\u{200B}(", "] (", "\\]("];
    const TARGETS: &[&str] = &[
        "claude-ref:a \"t\"",
        "claude-ref: \"t\"",
        "claude-ref:a.b=c;d \"@[t](\"",
        "https://docs.google.com/document/d/0123456789abcdef",
        "https://docs.google.com/spreadsheets/d/0123456789_-cdef",
        "https://docs.google.com/presentation/d/0123456789abcdef",
        "https://docs.google.com/document/d/01234567\u{200B}89abcdef",
    ];
    let mut all = Vec::new();
    for opener in OPENERS {
        for label in LABELS {
            for middle in MIDDLES {
                for target in TARGETS {
                    all.push(format!("{opener}{label}{middle}{target})"));
                    all.push(format!("see {opener}{label}{middle}{target}) end"));
                }
            }
        }
    }
    all
}

#[test]
fn the_mention_port_matches_both_target_kinds_at_any_position() {
    for (text, expected) in [
        ("a@[x](claude-ref:a \"t\")", true),
        (
            "\\@[x](https://docs.google.com/document/d/0123456789abcdef)",
            true,
        ),
        (
            "@[x](https://docs.google.com/drawings/d/0123456789abcdef)",
            false,
        ),
        ("@[x](https://docs.google.com/document/d/short)", false),
        ("@\\[x](claude-ref:a \"t\")", false),
        ("@[x\n](claude-ref:a \"t\")", false),
    ] {
        assert_eq!(has_document_mention(text), expected, "{text:?}");
    }
    let assembled = mention_texts()
        .iter()
        .filter(|text| has_document_mention(text))
        .count();
    assert!(
        assembled > 500,
        "only {assembled} assembled texts are mentions"
    );
}

#[test]
fn inert_text_holds_no_document_mention() {
    let failures: Vec<String> = mention_texts()
        .iter()
        .map(|text| (text, to_inert_skill_text(text)))
        .filter(|(_, inert)| has_document_mention(inert))
        .map(|(text, inert)| format!("{text:?} -> {inert:?}"))
        .collect();
    assert_none(&failures);
}

#[test]
fn a_render_holds_no_document_mention() {
    let mut failures = Vec::new();
    for text in mention_texts() {
        for mode in [CatalogInsertion::Static, CatalogInsertion::AtLoad] {
            match render(&text, mode) {
                Ok(rendered) => {
                    if has_document_mention(host_split(&rendered).1) {
                        failures.push(format!("{mode:?} {text:?}"));
                    }
                }
                Err(error) => failures.push(format!("{mode:?} {text:?}: {error}")),
            }
        }
    }
    assert_none(&failures);
}

/// A servers directory that is absolute on the host running the test.
fn servers_dir(name: &str) -> PathBuf {
    let root = if cfg!(windows) { r"C:\srv" } else { "/srv" };
    PathBuf::from(root).join(name)
}

/// The static render naming the directory `name`, or `None` when the directory is refused.
fn render_naming(name: &str) -> Option<String> {
    let text = ServersDirText::new(&servers_dir(name)).ok()?;
    let context = build_skill_context(
        &ServerSlug::new("acme").unwrap(),
        &[tool("thing")],
        None,
        None,
        Some(&text),
    );
    Some(render_skill_md(&context, CatalogInsertion::Static).unwrap())
}

#[test]
fn a_servers_directory_is_refused_only_for_an_at_that_is_a_mention() {
    for name in [
        "jdoe@corp.example.com/servers",
        "@scope",
        "a/@b",
        "a.@b",
        "(@b)",
    ] {
        let Some(rendered) = render_naming(name) else {
            panic!("{name:?} is refused");
        };

        let dir = servers_dir(name).display().to_string();
        assert!(rendered.contains(&dir), "{name:?}: {rendered}");
        let body = host_split(&rendered).1;
        assert_eq!(host_references(body), Vec::<&str>::new(), "{name:?}");
        assert!(!has_document_mention(body), "{name:?}");
        extract_skill_metadata(&rendered).unwrap();
    }
    for name in [
        "a @b",
        "a\u{3000}@b",
        "a\u{3002}@b",
        "a\u{3001}@b",
        "a\u{FF1F}@b",
        "a\u{FF01}@b",
        "a@[b](claude-ref:a \"t\")",
        "@[x]",
    ] {
        assert!(render_naming(name).is_none(), "{name:?} is accepted");
    }
}

#[test]
fn no_accepted_servers_directory_names_anything_the_host_would_attach() {
    const PARTS: &[&str] = &[
        "@", "a", " ", "/", ".", "(", "[", "]", "\"", "\u{3002}", "\u{FF01}",
    ];
    let mut accepted_with_at = 0_usize;
    let mut failures = Vec::new();
    for first in PARTS {
        for second in PARTS {
            for third in PARTS {
                let name = format!("x{first}{second}{third}y");
                let Some(rendered) = render_naming(&name) else {
                    continue;
                };
                accepted_with_at += usize::from(name.contains('@'));
                let body = host_split(&rendered).1;
                if !host_references(body).is_empty() || has_document_mention(body) {
                    failures.push(name);
                }
            }
        }
    }
    assert!(accepted_with_at > 0, "no path holding '@' is accepted");
    assert_none(&failures);
}

#[test]
fn the_refusal_names_what_is_refused() {
    let message = ServersDirText::new(&servers_dir("it's"))
        .unwrap_err()
        .to_string();

    assert!(message.contains("single quote"), "{message}");
    assert!(message.contains("mention"), "{message}");
}
