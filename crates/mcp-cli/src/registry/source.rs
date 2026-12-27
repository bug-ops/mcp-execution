//! The files that declare servers, their scopes, and the bounded read of each.
//!
//! A read never repeats a value of the file in its error: these files hold credentials.

use crate::runtime::policy::open_followed_file;
use mcp_execution_core::{BoundedBytes, RegularFileError, open_regular_file, read_bounded};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::error::Category;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Largest `.claude.json` that is read. Claude Code keeps its whole user state in it.
pub const MAX_GLOBAL_CONFIG_BYTES: u64 = 64 * 1024 * 1024;

/// Largest size of every other configuration file.
pub const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Where a server is declared, in the order of precedence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceScope {
    /// A registration of Claude Code for one project, in `.claude.json`.
    Local,
    /// A `.mcp.json` file of the working directory or of a directory above it.
    Project,
    /// A registration of Claude Code for the user, in `.claude.json`.
    User,
    /// `~/.claude/mcp.json`, the file of this project.
    McpJson,
}

impl SourceScope {
    /// Whether Claude Code defines the scope, which decides how an entry is read.
    pub const fn is_host(self) -> bool {
        !matches!(self, Self::McpJson)
    }
}

impl fmt::Display for SourceScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Local => "local scope",
            Self::Project => "project scope",
            Self::User => "user scope",
            Self::McpJson => "mcp.json",
        })
    }
}

/// One source of servers: a scope and the file that holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceRef {
    /// The scope of the entries.
    pub scope: SourceScope,
    /// The file that declares them.
    pub file: PathBuf,
}

/// Why a configuration file cannot be used. No variant holds a value of the file.
#[derive(Debug)]
pub enum FileError {
    /// The file cannot be opened or read.
    Read(io::Error),
    /// The path is a symbolic link, which is not followed for a project file.
    Link,
    /// The path is not a regular file.
    NotRegular,
    /// The file is larger than its bound.
    TooLarge(u64),
    /// The content is not the JSON this file holds.
    Parse(ParseError),
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(error) => write!(f, "cannot be read: {error}"),
            Self::Link => f.write_str("is a symbolic link"),
            Self::NotRegular => f.write_str("is not a regular file"),
            Self::TooLarge(limit) => write!(f, "is larger than {limit} bytes"),
            Self::Parse(error) => write!(f, "cannot be parsed: {error}"),
        }
    }
}

impl std::error::Error for FileError {}

impl From<io::Error> for FileError {
    fn from(error: io::Error) -> Self {
        Self::Read(error)
    }
}

/// Why a file is not the JSON it should be, without any of its text.
#[derive(Debug)]
pub enum ParseError {
    /// Serde's type errors quote values, so only the position is kept.
    Type {
        /// Line of the value.
        line: usize,
        /// Column of the value.
        column: usize,
    },
    /// A syntax error; serde's texts for these are fixed.
    Syntax(serde_json::Error),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // A value taken out of a parsed document has no position.
            Self::Type { line: 0, .. } => f.write_str("unexpected value type"),
            Self::Type { line, column } => {
                write!(f, "unexpected value type at line {line} column {column}")
            }
            Self::Syntax(error) => error.fmt(f),
        }
    }
}

impl From<serde_json::Error> for ParseError {
    fn from(error: serde_json::Error) -> Self {
        if error.classify() == Category::Data {
            Self::Type {
                line: error.line(),
                column: error.column(),
            }
        } else {
            Self::Syntax(error)
        }
    }
}

/// Reads `null` as the field's absent value, as Claude Code does for its own lists.
///
/// # Errors
///
/// Returns the error of `T` for any other value.
pub fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Option::unwrap_or_default)
}

/// Parses `bytes` as the JSON document `T`.
///
/// # Errors
///
/// Returns [`FileError::Parse`] when the bytes are not that document.
pub fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, FileError> {
    serde_json::from_slice(bytes).map_err(|error| FileError::Parse(error.into()))
}

/// Reads a file the user owns, following links. `Ok(None)` means that there is no file.
///
/// # Errors
///
/// Returns a [`FileError`] when there is something at `path` that cannot be read as a file of at
/// most `limit` bytes.
pub fn read_user_file(path: &Path, limit: u64) -> Result<Option<Vec<u8>>, FileError> {
    let file = match open_followed_file(path) {
        Ok(Some((file, _))) => file,
        Ok(None) => return Err(FileError::NotRegular),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    bounded(read_bounded(file, limit)?, limit).map(Some)
}

/// What is at the place of a `.mcp.json`, which a project controls.
#[derive(Debug)]
pub enum ProjectFile {
    /// Nothing.
    Missing,
    /// The directory cannot be searched, so whether it holds a file is unknown.
    Unsearchable,
    /// The content of a regular file.
    Content(Vec<u8>),
}

/// Reads a `.mcp.json` without following a link at it.
///
/// # Errors
///
/// Returns a [`FileError`] when there is something at `path` that cannot be read as a regular file
/// of at most [`MAX_CONFIG_BYTES`] bytes.
pub fn read_project_file(path: &Path) -> Result<ProjectFile, FileError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            return Ok(ProjectFile::Unsearchable);
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(ProjectFile::Missing);
        }
        Err(error) => return Err(error.into()),
    }
    let file = match open_regular_file(path) {
        Ok(file) => file,
        Err(RegularFileError::NotFound) => return Ok(ProjectFile::Missing),
        Err(RegularFileError::Link) => return Err(FileError::Link),
        Err(RegularFileError::NotRegularFile) => return Err(FileError::NotRegular),
        Err(RegularFileError::Io(error)) => return Err(error.into()),
        Err(error) => return Err(io::Error::other(error).into()),
    };
    bounded(read_bounded(file, MAX_CONFIG_BYTES)?, MAX_CONFIG_BYTES).map(ProjectFile::Content)
}

fn bounded(bytes: BoundedBytes, limit: u64) -> Result<Vec<u8>, FileError> {
    match bytes {
        BoundedBytes::Complete(bytes) => Ok(bytes),
        BoundedBytes::Truncated(_) => Err(FileError::TooLarge(limit)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::collections::BTreeMap;

    #[test]
    fn parse_errors_report_the_position_and_never_a_value() {
        for (content, kind) in [
            (r#"{"mcpServers":"dummy-secret"}"#, "unexpected value type"),
            (r#""dummy-secret""#, "unexpected value type"),
            (r#"{"mcpServers": dummy-secret}"#, "expected value"),
            (r#"{"mcpServers": "#, "EOF while parsing"),
        ] {
            let message =
                parse_json::<BTreeMap<String, BTreeMap<String, Value>>>(content.as_bytes())
                    .unwrap_err()
                    .to_string();

            assert!(message.contains(kind), "{message}");
            assert!(message.contains("at line 1 column"), "{message}");
            assert!(!message.contains("dummy-secret"), "{message}");
        }
    }

    #[test]
    fn a_type_error_without_a_position_names_none() {
        let error = serde_json::from_value::<u8>(Value::from("x")).unwrap_err();

        assert_eq!(ParseError::from(error).to_string(), "unexpected value type");
    }

    #[test]
    fn an_absent_file_is_not_an_error_and_an_oversized_one_is() {
        let temp = tempfile::TempDir::new().unwrap();
        let file = temp.path().join("config.json");
        assert!(read_user_file(&file, 4).unwrap().is_none());
        assert!(matches!(
            read_project_file(&file).unwrap(),
            ProjectFile::Missing
        ));

        std::fs::write(&file, "12345").unwrap();

        assert!(matches!(
            read_user_file(&file, 4),
            Err(FileError::TooLarge(4))
        ));
        assert!(matches!(
            read_project_file(&file).unwrap(),
            ProjectFile::Content(bytes) if bytes == b"12345"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_followed_for_a_user_file_only() {
        let temp = tempfile::TempDir::new().unwrap();
        let target = temp.path().join("target.json");
        std::fs::write(&target, "{}").unwrap();
        let link = temp.path().join("link.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert!(read_user_file(&link, 16).unwrap().is_some());
        assert!(matches!(read_project_file(&link), Err(FileError::Link)));
        assert!(matches!(
            read_user_file(&target.join("below"), 16),
            Err(FileError::Read(_))
        ));
    }
}
