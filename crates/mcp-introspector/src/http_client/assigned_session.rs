//! The session that a server assigned to the client, noted until its deletion is owed to
//! someone: `rmcp` deletes none after a handshake that fails (issue #926).

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use http::{HeaderName, HeaderValue};

/// What the deletion of a session needs besides its id.
pub(super) struct Deletion {
    pub(super) uri: Arc<str>,
    pub(super) auth_header: Option<String>,
    pub(super) custom_headers: HashMap<HeaderName, HeaderValue>,
}

impl Deletion {
    pub(super) fn new(
        uri: &Arc<str>,
        auth_header: Option<&str>,
        custom_headers: &HashMap<HeaderName, HeaderValue>,
    ) -> Self {
        Self {
            uri: Arc::clone(uri),
            auth_header: auth_header.map(str::to_owned),
            custom_headers: custom_headers.clone(),
        }
    }
}

impl fmt::Debug for Deletion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The URL and the headers may carry credentials.
        f.debug_struct("Deletion").finish_non_exhaustive()
    }
}

#[derive(Default)]
enum State {
    #[default]
    Unassigned,
    Assigned {
        id: Arc<str>,
        deletion: Deletion,
    },
    /// The deletion of this session was handed out.
    Claimed(Arc<str>),
}

/// The noted session of a client, shared by its clones. Each deletion is handed out once.
#[derive(Clone, Default)]
pub(super) struct AssignedSession(Arc<Mutex<State>>);

impl fmt::Debug for AssignedSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The session id is a credential of the session.
        f.debug_struct("AssignedSession").finish_non_exhaustive()
    }
}

impl AssignedSession {
    fn state(&self) -> MutexGuard<'_, State> {
        // Every change is a single assignment, so a poisoned state is still whole.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes the session `id` in place of an earlier one.
    pub(super) fn note(&self, id: &str, deletion: Deletion) {
        *self.state() = State::Assigned {
            id: id.into(),
            deletion,
        };
    }

    /// Takes over the headers of a later message of the noted session, which carry the
    /// negotiated protocol version.
    pub(super) fn refresh(
        &self,
        id: &str,
        auth_header: Option<&str>,
        custom_headers: &HashMap<HeaderName, HeaderValue>,
    ) {
        if let State::Assigned {
            id: noted,
            deletion,
        } = &mut *self.state()
            && **noted == *id
        {
            deletion.auth_header = auth_header.map(str::to_owned);
            deletion.custom_headers.clone_from(custom_headers);
        }
    }

    /// The noted session, whose deletion the caller now owes.
    pub(super) fn take(&self) -> Option<(Arc<str>, Deletion)> {
        let mut state = self.state();
        match std::mem::take(&mut *state) {
            State::Assigned { id, deletion } => {
                *state = State::Claimed(Arc::clone(&id));
                Some((id, deletion))
            }
            other => {
                *state = other;
                None
            }
        }
    }

    /// Whether the caller, who is about to delete the session `id`, is the one to do it.
    pub(super) fn claim(&self, id: &str) -> bool {
        let mut state = self.state();
        match &*state {
            State::Claimed(claimed) => **claimed != *id,
            State::Assigned { id: noted, .. } if **noted == *id => {
                *state = State::Claimed(Arc::clone(noted));
                true
            }
            State::Unassigned | State::Assigned { .. } => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deletion() -> Deletion {
        let uri: Arc<str> = "http://example.test/mcp".into();
        Deletion::new(&uri, Some("token-value"), &HashMap::new())
    }

    fn version_header() -> HashMap<HeaderName, HeaderValue> {
        HashMap::from([(
            HeaderName::from_static("mcp-protocol-version"),
            HeaderValue::from_static("2025-06-18"),
        )])
    }

    #[test]
    fn a_taken_session_is_not_claimed_again() {
        let session = AssignedSession::default();
        session.note("one", deletion());

        assert!(session.take().is_some());

        assert!(session.take().is_none());
        assert!(!session.claim("one"));
    }

    #[test]
    fn a_claimed_session_is_not_taken() {
        let session = AssignedSession::default();
        session.note("one", deletion());

        assert!(session.claim("one"));

        assert!(session.take().is_none());
        assert!(!session.claim("one"));
    }

    #[test]
    fn a_session_that_was_not_noted_is_the_callers_to_delete() {
        let session = AssignedSession::default();
        assert!(session.claim("other"));
        session.note("one", deletion());

        assert!(session.claim("other"));

        assert!(session.take().is_some());
    }

    #[test]
    fn only_a_message_of_the_noted_session_replaces_its_headers() {
        let session = AssignedSession::default();
        session.note("one", deletion());

        session.refresh("other", None, &version_header());
        session.refresh("one", Some("newer"), &version_header());
        session.refresh("other", None, &HashMap::new());

        let (id, noted) = session.take().unwrap();
        assert_eq!(&*id, "one");
        assert_eq!(noted.auth_header.as_deref(), Some("newer"));
        assert_eq!(noted.custom_headers, version_header());
    }

    #[test]
    fn debug_shows_neither_the_session_nor_its_credentials() {
        let session = AssignedSession::default();
        session.note("session-value", deletion());

        let text = format!("{session:?} {:?}", deletion());

        for value in ["session-value", "token-value", "example.test"] {
            assert!(!text.contains(value), "{text}");
        }
    }
}
