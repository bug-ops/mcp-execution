//! Detection of a `SKILL.md` that no longer matches its server.
//!
//! Regenerating the package of a server that now lists no tools replaces the generated files,
//! but not the skill written earlier. The CLI `generate` command and the server's
//! `save_categorized_tools` tool share this check, so both report it in the same words.

use mcp_execution_core::ServerId;
use std::fmt;
use std::path::{Path, PathBuf};

/// A `SKILL.md` that outlived every tool of its server.
///
/// Its [`Display`](fmt::Display) form is the warning shown to the user: it names the file and
/// says to delete it.
///
/// # Examples
///
/// ```no_run
/// use mcp_execution_core::{ServerId, SkillsDir};
/// use mcp_execution_skill::stale_skill;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let skills = SkillsDir::resolve(None)?;
/// if let Some(stale) = stale_skill(skills.as_path(), &ServerId::new("github")?) {
///     eprintln!("{stale}");
/// }
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleSkill(PathBuf);

impl fmt::Display for StaleSkill {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the skill file {} is stale: it may still name tools that the server no longer \
             lists; delete it",
            self.0.display()
        )
    }
}

/// Returns the skill of `server` under `skills_dir`, if `<skills_dir>/<server>/SKILL.md` exists.
///
/// The existence of the file is all that is checked. Call this only for a server whose package
/// has no tools, where any skill written earlier is stale.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::ServerId;
/// use mcp_execution_skill::stale_skill;
/// use std::path::Path;
///
/// let server = ServerId::new("github")?;
/// assert!(stale_skill(Path::new("/nonexistent"), &server).is_none());
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[must_use]
pub fn stale_skill(skills_dir: &Path, server: &ServerId) -> Option<StaleSkill> {
    let skill_file = skills_dir.join(server.as_str()).join("SKILL.md");
    skill_file.exists().then_some(StaleSkill(skill_file))
}
