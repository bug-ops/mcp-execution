//! What Claude Code itself holds against a server: rejections of project entries and disabled
//! names.
//!
//! Both only ever stop a project entry. A settings file that exists but cannot be used counts
//! against every project entry, since its content could reject any of them.

use super::project::ProjectRoot;
use super::source::{FileError, MAX_CONFIG_BYTES, null_as_default, parse_json, read_user_file};
use crate::formatters::escape_error_text;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// The two lists of a settings file or of a project in `.claude.json`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lists {
    /// Names of `.mcp.json` servers the user rejected.
    #[serde(
        default,
        rename = "disabledMcpjsonServers",
        deserialize_with = "null_as_default"
    )]
    pub rejected: Vec<String>,
    /// Names of servers the user disabled for the project.
    #[serde(
        default,
        rename = "disabledMcpServers",
        deserialize_with = "null_as_default"
    )]
    pub disabled: Vec<String>,
}

/// Why Claude Code's state stops a project entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    /// The name is in `disabledMcpjsonServers` of this file.
    Rejected(PathBuf),
    /// The name is in `disabledMcpServers` of the project in this file.
    Disabled(PathBuf),
    /// A file that can reject the name cannot be used.
    Unknown {
        /// The settings file.
        file: PathBuf,
        /// Why it cannot be used.
        reason: String,
    },
}

impl fmt::Display for Rejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let show = |path: &Path| escape_error_text(&path.display().to_string());
        match self {
            Self::Rejected(file) => write!(
                f,
                "rejected in Claude Code (disabledMcpjsonServers of {})",
                show(file)
            ),
            Self::Disabled(file) => write!(
                f,
                "disabled in Claude Code (disabledMcpServers of {})",
                show(file)
            ),
            Self::Unknown { file, reason } => write!(
                f,
                "cannot tell whether Claude Code rejected it: {} {reason}",
                show(file)
            ),
        }
    }
}

/// The collected state of the settings that apply to a host started in some directories.
#[derive(Debug, Default)]
pub struct HostState {
    rejected: BTreeMap<String, PathBuf>,
    disabled: BTreeMap<String, PathBuf>,
    unreadable: Option<Rejection>,
}

impl HostState {
    /// Reads the user settings in `claude_dir` and the project settings of every one of
    /// `projects`.
    pub fn read(claude_dir: &Path, projects: &[&ProjectRoot]) -> Self {
        let mut state = Self::default();
        state.read_settings(claude_dir.join("settings.json"));
        for dir in projects.iter().flat_map(|project| project.settings_dirs()) {
            for name in ["settings.json", "settings.local.json"] {
                state.read_settings(dir.join(".claude").join(name));
            }
        }
        state
    }

    /// Adds the lists that `.claude.json`, at `file`, holds for the project.
    pub fn add(&mut self, lists: Lists, file: &Path) {
        for name in lists.rejected {
            self.rejected
                .entry(name)
                .or_insert_with(|| file.to_path_buf());
        }
        for name in lists.disabled {
            self.disabled
                .entry(name)
                .or_insert_with(|| file.to_path_buf());
        }
    }

    /// Counts `file`, which cannot be used for `reason`, against every name.
    pub fn distrust(&mut self, file: PathBuf, reason: String) {
        self.unreadable
            .get_or_insert(Rejection::Unknown { file, reason });
    }

    /// Why the project entry `name` must not run, if anything does.
    pub fn rejection(&self, name: &str) -> Option<Rejection> {
        if let Some(file) = self.rejected.get(name) {
            return Some(Rejection::Rejected(file.clone()));
        }
        if let Some(file) = self.disabled.get(name) {
            return Some(Rejection::Disabled(file.clone()));
        }
        self.unreadable.clone()
    }

    fn read_settings(&mut self, file: PathBuf) {
        match load(&file) {
            Ok(Some(lists)) => {
                // Only `.claude.json` disables a name; the key means nothing in a settings file.
                let rejected = Lists {
                    disabled: Vec::new(),
                    ..lists
                };
                self.add(rejected, &file);
            }
            Ok(None) => {}
            Err(error) => self.distrust(file, error.to_string()),
        }
    }
}

fn load(file: &Path) -> Result<Option<Lists>, FileError> {
    read_user_file(file, MAX_CONFIG_BYTES)?
        .map(|bytes| parse_json(&bytes))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::assert_matches;
    use std::fs;

    #[test]
    fn a_rejection_of_any_settings_location_applies() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::create_dir_all(root.join(".claude")).unwrap();
        fs::write(
            root.join(".claude/settings.local.json"),
            r#"{"disabledMcpjsonServers": ["a"], "disabledMcpServers": ["b"]}"#,
        )
        .unwrap();

        let project = ProjectRoot::discover(root.clone());
        let state = HostState::read(&root.join("user"), &[&project]);

        assert_matches!(state.rejection("a"), Some(Rejection::Rejected(_)));
        assert_eq!(state.rejection("b"), None);
    }

    #[test]
    fn an_unreadable_settings_file_counts_against_every_name_without_its_content() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::write(
            root.join("settings.json"),
            r#"{"disabledMcpjsonServers": "zzq"}"#,
        )
        .unwrap();

        let state = HostState::read(&root, &[&ProjectRoot::discover(root.clone())]);

        let rejection = state.rejection("any").unwrap();
        assert_matches!(rejection, Rejection::Unknown { .. });
        assert!(!rejection.to_string().contains("zzq"));
    }
}
