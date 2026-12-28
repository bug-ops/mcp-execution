//! The index file of one server: which slot holds its secret.
//!
//! The file names the origin of the server (scheme, host, port) and never its userinfo, path or
//! query, which can be secret.

use std::io;
use std::path::Path;

use mcp_execution_core::state_dir::replace_private_file;
use mcp_execution_core::{BoundedBytes, RegularFileError, open_regular_file, read_bounded};
use serde::{Deserialize, Serialize};

use super::{RecordKey, SignInStoreError, Slot};

/// Format version of the index file.
const VERSION: u32 = 1;

/// Larger than any index of this version, whose only free field is the origin.
const MAX_LEN: u64 = 64 * 1024;

/// What the index says about a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum EntryState {
    /// A save started and did not finish.
    Incomplete,
    SignedIn {
        slot: Slot,
    },
    /// The parts of the named slot were missing or altered.
    Unreadable,
}

#[derive(Serialize, Deserialize)]
struct IndexFile<'a> {
    version: u32,
    state: EntryState,
    #[serde(borrow)]
    origin: std::borrow::Cow<'a, str>,
}

/// The part of the file every version has.
#[derive(Deserialize)]
struct VersionOnly {
    version: u32,
}

/// The state recorded at `path`, `None` without a file. A file that is not an index of ours is
/// [`EntryState::Unreadable`].
pub(super) fn read(path: &Path) -> Result<Option<EntryState>, SignInStoreError> {
    let file = match open_regular_file(path) {
        Ok(file) => file,
        Err(RegularFileError::NotFound) => return Ok(None),
        Err(error) => return Err(SignInStoreError::Index(io::Error::other(error))),
    };
    let BoundedBytes::Complete(bytes) =
        read_bounded(file, MAX_LEN).map_err(SignInStoreError::Index)?
    else {
        return Ok(Some(EntryState::Unreadable));
    };
    let Ok(VersionOnly { version }) = serde_json::from_slice(&bytes) else {
        return Ok(Some(EntryState::Unreadable));
    };
    if version != VERSION {
        return Err(SignInStoreError::UnsupportedIndex { version });
    }
    Ok(Some(
        serde_json::from_slice::<IndexFile<'_>>(&bytes)
            .map_or(EntryState::Unreadable, |index| index.state),
    ))
}

/// Replaces the file at `path` with the entry of `key` in `state`.
pub(super) fn write(
    path: &Path,
    key: &RecordKey,
    state: EntryState,
) -> Result<(), SignInStoreError> {
    let index = IndexFile {
        version: VERSION,
        state,
        origin: key.origin().into(),
    };
    serde_json::to_vec(&index)
        .map_err(io::Error::from)
        .and_then(|bytes| replace_private_file(path, &bytes))
        .map_err(SignInStoreError::Index)
}
