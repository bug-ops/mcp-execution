//! Rules that keep server- and caller-supplied text inert in a skill a host loads (FR-043.9).
//!
//! A host treats some skill text as more than text: `` !` `` at a line start or after
//! whitespace runs a command, a code fence continued by `!` runs its body, `$1`, `$ARGUMENTS`
//! and `${CLAUDE_` are substituted, an `@` mention attaches a file or another resource, and the
//! first `---` after the opening line ends the frontmatter. [`to_inert_skill_text`] rewrites text so none of these
//! remains; the detectors check whole documents for them.
//!
//! The host's notion of whitespace and of a line end is wider than a single Rust predicate, so
//! every check here and in the frontmatter parser uses [`is_host_whitespace`] and
//! [`is_host_line_end`].

/// Whether the host may read `c` as whitespace: the union of JavaScript's `\s` and
/// [`char::is_whitespace`], which differ in U+FEFF and U+0085.
pub const fn is_host_whitespace(c: char) -> bool {
    c.is_whitespace() || c == '\u{FEFF}'
}

/// Whether the host may end a line at `c`: LF and CR, the Unicode line and paragraph separators
/// (as JavaScript does) and NEL (as YAML 1.1 does).
pub const fn is_host_line_end(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// Rewrites `text` so a host loading it as part of a skill treats it as plain text.
///
/// Characters are only inserted, never removed, and the rewrite is idempotent. Apply it after
/// [`sanitize_untrusted_text`](mcp_execution_core::untrusted::sanitize_untrusted_text), which
/// removes the invisible characters that could otherwise join a form together.
///
/// # Examples
///
/// ```
/// use mcp_execution_skill::to_inert_skill_text;
///
/// assert_eq!(to_inert_skill_text("see !`id`"), r"see \!`id`");
/// assert_eq!(to_inert_skill_text("pass $1"), "pass $ 1");
/// assert_eq!(to_inert_skill_text("see @notes.md"), r"see \@notes.md");
/// assert_eq!(to_inert_skill_text("a---b"), "a-- -b");
/// assert_eq!(to_inert_skill_text("use `println!`"), "use `println!`");
/// ```
#[must_use]
pub fn to_inert_skill_text(text: &str) -> String {
    // The order matters: the backslash the inline rule adds can complete a fence form.
    let text = insert_at(text, mention_triggers(text), '\\');
    let text = insert_at(&text, document_links(&text), '\\');
    let text = insert_at(&text, inline_forms(&text), '\\');
    let text = insert_at(&text, fence_forms(&text), '\\');
    let text = insert_at(&text, placeholders(&text).map(|(at, _)| at + 1), ' ');
    insert_at(&text, hyphen_breaks(&text), ' ')
}

/// 1-based line of the first load-time command form in `text`, including one that only appears
/// once the host has substituted its placeholders.
pub fn first_command_form(text: &str) -> Option<usize> {
    let direct = |text: &str| {
        inline_forms(text)
            .next()
            .into_iter()
            .chain(fence_forms(text).next())
            .min()
            .map(|at| line_of(text, at))
    };
    // A placeholder without a value disappears and can join its neighbours.
    direct(text)
        .into_iter()
        .chain(direct(&without_argument_placeholders(text)))
        .chain(inline_form_beside_placeholders(text).map(|at| line_of(text, at)))
        .min()
}

/// Offset of the first `!` that substitution can turn into an inline command: placeholders before
/// it can vanish and leave it at the start of a form, and one after it can supply the backtick.
fn inline_form_beside_placeholders(text: &str) -> Option<usize> {
    let spans: Vec<(usize, usize)> = placeholders(text).collect();
    text.match_indices('!').map(|(at, _)| at).find(|&at| {
        let mut start = at;
        while let Ok(found) = spans.binary_search_by_key(&start, |&(_, end)| end) {
            start = spans[found].0;
        }
        let backtick = text[at + 1..].starts_with('`');
        let supplied = spans
            .binary_search_by_key(&(at + 1), |&(begin, _)| begin)
            .is_ok();
        (supplied || (backtick && start != at)) && starts_a_form(&text[..start])
    })
}

/// 1-based line of the first `@` mention in `text`, with or without its placeholders: a file,
/// resource or agent name, or a document link.
pub fn first_mention_form(text: &str) -> Option<usize> {
    let direct = |text: &str| {
        // A trigger with nothing but whitespace after it names nothing. NEL is not whitespace
        // to the host's path match, so it can start a name.
        let named = mention_triggers(text).find(|&at| {
            text[at + 1..]
                .chars()
                .next()
                .is_some_and(|c| c == '\u{85}' || !is_host_whitespace(c))
        });
        named
            .into_iter()
            .chain(document_links(text).next())
            .min()
            .map(|at| line_of(text, at))
    };
    direct(text)
        .into_iter()
        .chain(direct(&without_argument_placeholders(text)))
        .min()
}

/// 1-based line of the first host placeholder in `text`.
pub fn first_placeholder(text: &str) -> Option<usize> {
    placeholders(text).next().map(|(at, _)| line_of(text, at))
}

fn line_of(text: &str, at: usize) -> usize {
    1 + text[..at].matches('\n').count()
}

fn insert_at(text: &str, positions: impl Iterator<Item = usize>, marker: char) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for at in positions {
        out.push_str(&text[copied..at]);
        out.push(marker);
        copied = at;
    }
    out.push_str(&text[copied..]);
    out
}

/// Whether a form may start directly after `before`.
fn starts_a_form(before: &str) -> bool {
    before.chars().next_back().is_none_or(is_host_whitespace)
}

/// Offsets of every `!` that starts an inline command: directly before a backtick, at the start
/// of the text or after whitespace.
fn inline_forms(text: &str) -> impl Iterator<Item = usize> {
    text.match_indices("!`")
        .map(|(at, _)| at)
        .filter(|&at| starts_a_form(&text[..at]))
}

/// Punctuation after which, as after whitespace, the host reads `@` as a mention.
const MENTION_PUNCTUATION: [char; 4] = ['\u{3002}', '\u{3001}', '\u{FF1F}', '\u{FF01}'];

/// Offsets of every `@` at the start of the text or after a character that lets it open a
/// mention.
fn mention_triggers(text: &str) -> impl Iterator<Item = usize> {
    text.match_indices('@').map(|(at, _)| at).filter(|&at| {
        text[..at]
            .chars()
            .next_back()
            .is_none_or(|c| is_host_whitespace(c) || MENTION_PUNCTUATION.contains(&c))
    })
}

/// Offsets of every `[` of an `@[`, which the host reads as a document link wherever it stands.
fn document_links(text: &str) -> impl Iterator<Item = usize> {
    text.match_indices("@[").map(|(at, _)| at + 1)
}

/// Maximal runs of one repeated byte, each with the offset where it ends.
fn runs(text: &str) -> impl Iterator<Item = (usize, &[u8])> {
    text.as_bytes().chunk_by(|a, b| a == b).scan(0, |end, run| {
        *end += run.len();
        Some((*end, run))
    })
}

/// Offsets that cut every run of three or more hyphens into runs of at most two.
fn hyphen_breaks(text: &str) -> impl Iterator<Item = usize> {
    runs(text)
        .filter(|(_, run)| run.len() >= 3 && run.first() == Some(&b'-'))
        .flat_map(|(end, run)| (end - run.len() + 2..end).step_by(2))
}

/// For every fence run that continues with `!`, the offset before its last two characters,
/// where a backslash breaks the run.
fn fence_forms(text: &str) -> impl Iterator<Item = usize> {
    runs(text)
        .filter(|&(end, run)| {
            run.len() >= 3
                && matches!(run.first(), Some(b'`' | b'~'))
                && continues_with_bang(&text[end..])
        })
        .map(|(end, _)| end - 2)
}

/// Whether `rest`, the text after a fence run, continues with a `!` after nothing but blanks and
/// backslashes. A character reference for `!` counts, because a markdown reader resolves it in a
/// fence's info string. Only LF ends the blanks, so a doubtful text counts as a form.
fn continues_with_bang(rest: &str) -> bool {
    let rest = rest.trim_start_matches(|c: char| c == '\\' || (is_host_whitespace(c) && c != '\n'));
    if rest.starts_with('!') || rest.starts_with("&excl;") {
        return true;
    }
    let Some(reference) = rest.strip_prefix("&#") else {
        return false;
    };
    let (digits, code) = reference
        .strip_prefix(['x', 'X'])
        .map_or((reference, "33;"), |hex| (hex, "21;"));
    digits.trim_start_matches('0').starts_with(code)
}

/// Bytes of the longest prefix of `text` whose characters all satisfy `accepts`.
fn leading(text: &str, accepts: impl Fn(char) -> bool) -> usize {
    text.len() - text.trim_start_matches(accepts).len()
}

/// Bytes the placeholder name starting `rest` (the text after a `$`) takes; 0 when there is none.
fn placeholder_length(rest: &str) -> usize {
    if let Some(after) = rest.strip_prefix("ARGUMENTS") {
        let index = after.strip_prefix('[').and_then(|inner| {
            let digits = leading(inner, |c| c.is_ascii_digit());
            (digits > 0 && inner[digits..].starts_with(']')).then_some(digits + 2)
        });
        return "ARGUMENTS".len() + index.unwrap_or(0);
    }
    if let Some(name) = rest.strip_prefix("{CLAUDE_") {
        // Only the name's own characters are scanned, so many unclosed ones stay linear.
        let length = leading(name, |c| c.is_ascii_uppercase() || c == '_');
        return "{CLAUDE_".len() + length + usize::from(name[length..].starts_with('}'));
    }
    leading(rest, |c| c.is_ascii_digit())
}

/// The span of every host placeholder.
fn placeholders(text: &str) -> impl Iterator<Item = (usize, usize)> {
    text.match_indices('$').filter_map(|(at, _)| {
        let rest = &text[at + 1..];
        let length = placeholder_length(rest);
        (length > 0).then_some((at, at + 1 + length))
    })
}

/// `text` as the host leaves it when no argument is given: argument placeholders vanish.
/// `${CLAUDE_*}` placeholders always have a value and stay.
fn without_argument_placeholders(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for (start, end) in placeholders(text) {
        if !text[start..].starts_with("${") && start >= copied {
            out.push_str(&text[copied..start]);
            copied = end;
        }
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detectors_report_the_line_of_the_first_form() {
        assert_eq!(first_command_form("a\nb !`x`\n```!"), Some(2));
        assert_eq!(first_command_form("a\n```!\nb !`x`"), Some(2));
        assert_eq!(first_command_form("`println!` x!`y`"), None);
        assert_eq!(first_placeholder("a\n\ncosts $1"), Some(3));
        assert_eq!(first_placeholder("$HOME ${PATH} $ 1"), None);
    }

    #[test]
    fn a_closing_fence_before_a_line_starting_with_a_bang_is_not_a_form() {
        let text = "```text\nx\n```\n!important";

        assert_eq!(first_command_form(text), None);
        assert_eq!(to_inert_skill_text(text), text);
    }

    /// JavaScript's `\s`, spelled out.
    const HOST_SCRIPT_WHITESPACE: [char; 25] = [
        '\t', '\n', '\u{B}', '\u{C}', '\r', ' ', '\u{A0}', '\u{1680}', '\u{2000}', '\u{2001}',
        '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}',
        '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
        '\u{FEFF}',
    ];

    #[test]
    fn every_whitespace_character_of_the_host_precedes_and_separates_a_form() {
        let all = HOST_SCRIPT_WHITESPACE.into_iter().chain(
            (0..=u32::from(char::MAX))
                .filter_map(char::from_u32)
                .filter(|c| c.is_whitespace()),
        );
        for space in all {
            assert!(is_host_whitespace(space), "{space:?}");
            let mut forms = vec![
                format!("{space}!`x`"),
                format!("a{space}!`x`"),
                format!("~~~ {space}!`x`"),
            ];
            if space != '\n' {
                forms.extend([
                    format!("```{space}! x"),
                    format!("~~~{space}\\{space}! x"),
                    format!("```{space}&#33; x"),
                ]);
            }
            for form in forms {
                assert!(first_command_form(&form).is_some(), "{form:?}");
                let inert = to_inert_skill_text(&form);
                assert_eq!(first_command_form(&inert), None, "{form:?} -> {inert:?}");
                assert_eq!(to_inert_skill_text(&inert), inert, "{form:?}");
            }
        }
    }

    #[test]
    fn longer_runs_are_broken_into_runs_a_fence_cannot_open() {
        assert_eq!(to_inert_skill_text("`````!"), r"```\``!");
        assert_eq!(to_inert_skill_text("~~~ !`x`"), r"~\~~ \!`x`");
    }

    #[test]
    fn a_mention_is_found_and_broken_wherever_the_host_reads_one() {
        for text in [
            "@a",
            "x @a",
            "x\n@\"a b\"",
            "x\u{FEFF}@a",
            "x\u{3002}@a",
            "x\u{3001}@a",
            "x\u{FF1F}@a",
            "x\u{FF01}@a",
            "```\n@a\n```",
            "@@a",
            "@\u{85}a",
            "$1@a",
            "x @server:uri",
            "x @agent-a",
            "a@[b](claude-ref:c \"d\")",
        ] {
            assert!(first_mention_form(text).is_some(), "{text:?}");
            let inert = to_inert_skill_text(text);
            assert_eq!(first_mention_form(&inert), None, "{text:?} -> {inert:?}");
            assert_eq!(to_inert_skill_text(&inert), inert, "{text:?}");
        }
        for text in [
            "a@b",
            "(@a)",
            "`@a`",
            "[@a](x)",
            "\\@a",
            "@ a",
            "@",
            "x\u{200B}@a",
            "a@\\[b]",
        ] {
            assert_eq!(first_mention_form(text), None, "{text:?}");
        }
        assert_eq!(to_inert_skill_text("x @"), r"x \@");
    }

    #[test]
    fn a_form_that_appears_only_after_substitution_is_found() {
        for text in [
            "run !$ARGUMENTS`x`",
            "run !$ARGUMENTS[0]",
            "run !$1`x`",
            "run !${CLAUDE_SKILL_DIR}",
            "run $1!`x`",
            "run $ARGUMENTS!`x`",
            "run ${CLAUDE_SKILL_DIR}!`x`",
            "run $1$2!`x`",
            "```$ARGUMENTS! x",
            "``$1`! x",
        ] {
            assert!(first_command_form(text).is_some(), "{text:?}");
        }
        assert_eq!(first_command_form("wow!$1 and $ARGUMENTS"), None);
    }

    #[test]
    fn the_rules_and_detectors_hold_for_all_short_fragment_sequences() {
        const FRAGMENTS: &[&str] = &[
            "-", "---", "@", "[", "a", " ", "\u{3002}", "\n", "!", "`", "```", "$", "1", "\\",
        ];
        let mut inputs = vec![String::new()];
        for _ in 0..4 {
            inputs = inputs
                .iter()
                .flat_map(|prefix| FRAGMENTS.iter().map(move |next| format!("{prefix}{next}")))
                .collect();
            for input in &inputs {
                let output = to_inert_skill_text(input);
                assert!(!output.contains("---"), "{input:?} -> {output:?}");
                assert_eq!(first_command_form(&output), None, "{input:?} -> {output:?}");
                assert_eq!(first_mention_form(&output), None, "{input:?} -> {output:?}");
                assert_eq!(first_placeholder(&output), None, "{input:?} -> {output:?}");
                assert_eq!(to_inert_skill_text(&output), output, "{input:?}");
            }
        }
    }
}
