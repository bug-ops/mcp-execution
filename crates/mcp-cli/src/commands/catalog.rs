//! `catalog`: prints a generated server's `catalog.ts` into a skill that asks for it when it
//! loads (`skill --catalog at-load`).
//!
//! The host inserts this command's stdout into the model's context, so the output is bounded,
//! holds the server's text as escaped data only, and the command succeeds even when there is no
//! catalog to show: a failing command would abort the skill invocation.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use clap::Args;
use mcp_execution_core::cli::ExitCode;
use mcp_execution_core::metadata::CATALOG_FILE_NAME;
use mcp_execution_core::untrusted::{sanitize_untrusted_text, wrap_untrusted_block};
use mcp_execution_core::{
    BoundedBytes, HomeDirError, ServerId, ServerSlug, ServersDir, open_regular_file, read_bounded,
    sanitize_path_for_error,
};
use mcp_execution_skill::to_inert_skill_text;

use super::stats::BYTES_PER_TOKEN_ESTIMATE;
use crate::cli::parse_server_slug;

/// Tokens of a skill the host keeps when it compacts a conversation.
const HOST_RETAINED_SKILL_TOKENS: u64 = 5_000;

/// Room left for the static text of the skill: the size of a typical body, not a bound.
const STATIC_BODY_RESERVE_BYTES: u64 = 4_096;

/// Most bytes `catalog` prints, and most bytes it reads.
#[expect(
    clippy::cast_possible_truncation,
    reason = "a constant below 20,000 fits every usize"
)]
const MAX_LOAD_TIME_CATALOG_BYTES: usize =
    (HOST_RETAINED_SKILL_TOKENS * BYTES_PER_TOKEN_ESTIMATE - STATIC_BODY_RESERVE_BYTES) as usize;

/// Line of `catalog.ts` after which the entries start.
const INTERFACE_LINE: &str = "export interface Catalog {";

/// What the wrapped block holds, as its preamble names it.
const BLOCK_CONTEXT: &str = "the tool catalog of an MCP server";

/// Options of the `catalog` command.
#[derive(Debug, Clone, Args)]
pub struct CatalogArgs {
    /// Server identifier of a generated server
    #[arg(long, value_parser = parse_server_slug)]
    pub server: ServerSlug,

    /// Base directory of generated servers (default: ~/.claude/servers)
    #[arg(long)]
    pub servers_dir: Option<PathBuf>,
}

/// The start of a catalog file, ending at a line boundary.
struct Excerpt {
    text: String,
    /// Whether the file continues past the excerpt.
    cut: bool,
}

/// Prints the catalog as text, whatever the output format, and always succeeds.
///
/// Stdout holds one escaped block of whole entries (followed by one line saying so when entries
/// were left out), or one line naming the file to read instead, and never more than
/// `MAX_LOAD_TIME_CATALOG_BYTES` bytes before the final newline. The command logs nothing itself;
/// log output requested through `RUST_LOG` would reach the inserted text.
#[must_use]
pub fn run(args: CatalogArgs) -> ExitCode {
    let server = ServerId::from(args.server);
    let output = ServersDir::resolve(args.servers_dir.clone()).map_or_else(
        |error| {
            // The default directory is not the one the variable asks for, so none is named.
            if matches!(error, HomeDirError::RelativeClaudeConfigDir) {
                return format!("No catalog could be inserted here: {error}.");
            }
            // An unresolved path is only named: opened, it would be relative to the working
            // directory.
            let named = args
                .servers_dir
                .unwrap_or_else(|| PathBuf::from("~/.claude/servers"))
                .join(server.as_str())
                .join(CATALOG_FILE_NAME);
            notice(&shown(&named))
        },
        |dir| load_time_catalog(&dir.server(&server).join(CATALOG_FILE_NAME)),
    );
    // The command always succeeds, and a reader that is gone needs no catalog.
    let _ = writeln!(std::io::stdout(), "{output}");
    ExitCode::SUCCESS
}

fn load_time_catalog(path: &Path) -> String {
    let shown = shown(path);
    read_excerpt(path)
        .and_then(|excerpt| render(&excerpt, &shown))
        .unwrap_or_else(|| notice(&shown))
}

fn shown(path: &Path) -> String {
    inert_line(&sanitize_path_for_error(path))
}

fn notice(shown_path: &str) -> String {
    format!("No catalog could be inserted here; read {shown_path}.")
}

/// Reads at most [`MAX_LOAD_TIME_CATALOG_BYTES`] of the regular file at `path`; `None` for
/// anything else, including a symlink and text that is not UTF-8.
fn read_excerpt(path: &Path) -> Option<Excerpt> {
    let file = open_regular_file(path).ok()?;
    let (mut bytes, cut) = match read_bounded(file, MAX_LOAD_TIME_CATALOG_BYTES as u64).ok()? {
        BoundedBytes::Complete(bytes) => (bytes, false),
        BoundedBytes::Truncated(bytes) => (bytes, true),
    };
    if cut {
        // Cut at a line end before decoding, so a character split by the bound is dropped.
        let end = bytes
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |at| at + 1);
        bytes.truncate(end);
    }
    let text = String::from_utf8(bytes).ok()?;
    Some(Excerpt { text, cut })
}

/// The block for `excerpt`, or `None` when not even the catalog's opening fits the bound.
fn render(excerpt: &Excerpt, shown_path: &str) -> Option<String> {
    let lines: Vec<&str> = excerpt.text.lines().collect();
    if !excerpt.cut {
        let whole = block(lines.iter().map(|line| inert_line(line)));
        if whole.len() <= MAX_LOAD_TIME_CATALOG_BYTES {
            return Some(whole);
        }
    }

    let notice =
        format!("\nThe catalog is cut at the load-time bound; read {shown_path} for every tool.");
    // Each line's escaped size is measured once, so the block is built only at the end.
    let empty = block(std::iter::empty()).len();
    let size_of = |line: &String| block(std::iter::once(line.clone())).len() - empty + 1;
    let closing = "}".len();
    let fits = |used: usize| empty + used + closing + notice.len() <= MAX_LOAD_TIME_CATALOG_BYTES;

    let opening = lines.iter().position(|line| *line == INTERFACE_LINE)? + 1;
    let mut kept: Vec<String> = lines[..opening]
        .iter()
        .map(|line| inert_line(line))
        .collect();
    let mut used: usize = kept.iter().map(size_of).sum();
    if !fits(used) {
        return None;
    }
    // An entry is its comment and signature, and ends with the line ending in `;`.
    let entries = lines[opening..]
        .split_inclusive(|line| line.ends_with(';'))
        .take_while(|entry| entry.last().is_some_and(|line| line.ends_with(';')));
    for entry in entries {
        let entry: Vec<String> = entry.iter().map(|line| inert_line(line)).collect();
        used += entry.iter().map(size_of).sum::<usize>();
        if !fits(used) {
            break;
        }
        kept.extend(entry);
    }
    kept.push("}".to_string());
    let mut output = block(kept.into_iter());
    output.push_str(&notice);
    Some(output)
}

fn inert_line(line: &str) -> String {
    to_inert_skill_text(&sanitize_untrusted_text(line, MAX_LOAD_TIME_CATALOG_BYTES))
}

fn block(lines: impl Iterator<Item = String>) -> String {
    wrap_untrusted_block(BLOCK_CONTEXT, &lines.collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bound_is_derived_from_the_retained_skill_tokens() {
        assert_eq!(MAX_LOAD_TIME_CATALOG_BYTES, 15_904);
    }

    #[test]
    fn a_cut_excerpt_without_the_interface_line_is_not_rendered() {
        let excerpt = Excerpt {
            text: "// only a header\n".to_string(),
            cut: true,
        };

        assert!(render(&excerpt, "catalog.ts").is_none());
    }

    #[test]
    fn a_cut_excerpt_drops_the_entry_without_a_signature() {
        let excerpt = Excerpt {
            text: format!("{INTERFACE_LINE}\n  a(): R;\n  /** half */\n"),
            cut: true,
        };

        let output = render(&excerpt, "catalog.ts").unwrap();

        assert!(
            output.contains("  a(): R;\n}\n</untrusted-data>"),
            "{output}"
        );
        assert!(!output.contains("half"), "{output}");
    }

    #[test]
    fn an_opening_that_exceeds_the_bound_only_after_escaping_is_not_rendered() {
        let header = "<".repeat(MAX_LOAD_TIME_CATALOG_BYTES / 2);
        for cut in [false, true] {
            let excerpt = Excerpt {
                text: format!("// {header}\n{INTERFACE_LINE}\n  a(): R;\n}}\n"),
                cut,
            };

            assert!(render(&excerpt, "catalog.ts").is_none(), "cut: {cut}");
        }
    }

    #[test]
    fn a_cut_output_fills_the_bound_to_within_one_entry() {
        let excerpt = Excerpt {
            text: format!("{INTERFACE_LINE}\n{}}}\n", "  a<&>(): R;\n".repeat(2_000)),
            cut: false,
        };

        let output = render(&excerpt, "catalog.ts").unwrap();

        assert!(output.len() <= MAX_LOAD_TIME_CATALOG_BYTES);
        let spare = MAX_LOAD_TIME_CATALOG_BYTES - output.len();
        assert!(spare < "  a&lt;&amp;&gt;(): R;\n".len(), "{spare}");
    }

    #[test]
    fn a_first_entry_that_does_not_fit_keeps_the_interface_line() {
        let entry = "x".repeat(MAX_LOAD_TIME_CATALOG_BYTES);
        let excerpt = Excerpt {
            text: format!("// h\n{INTERFACE_LINE}\n  {entry}(): R;\n}}\n"),
            cut: false,
        };

        let output = render(&excerpt, "catalog.ts").unwrap();

        assert!(
            output.contains(&format!("{INTERFACE_LINE}\n}}\n</untrusted-data>")),
            "{output}"
        );
        assert!(!output.contains("xxxx"), "{output}");
    }

    #[test]
    fn a_four_byte_character_across_the_bound_is_dropped_with_its_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("catalog.ts");
        for before_bound in 1..4 {
            let filler = "x".repeat(MAX_LOAD_TIME_CATALOG_BYTES - 2 - before_bound);
            std::fs::write(&path, format!("a\n{filler}\u{1D11E}\n")).unwrap();

            let excerpt = read_excerpt(&path).unwrap();

            assert!(excerpt.cut, "{before_bound}");
            assert_eq!(excerpt.text, "a\n", "{before_bound}");
        }
    }

    #[test]
    fn catalog_text_names_nothing_a_host_would_attach() {
        let excerpt = Excerpt {
            text: format!("{INTERFACE_LINE}\n  /** @a @[b](c) --- */\n  a(): R;\n}}\n"),
            cut: false,
        };

        let output = render(&excerpt, "catalog.ts").unwrap();

        assert!(output.contains(r"/** \@a \@\[b](c) -- - */"), "{output}");
    }
}
