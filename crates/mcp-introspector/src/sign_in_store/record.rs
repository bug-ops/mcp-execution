//! Names of the stored records: which server, which slot, which part.

use std::fmt;

use mcp_execution_core::lower_hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use url::Url;

/// Identifies the sign-in data of one server: the digest of its URL without the fragment, and
/// its origin.
///
/// `Debug` never shows the path or the query, which can be secret.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::RecordKey;
///
/// let key = |url: &str| url::Url::parse(url).map(|url| RecordKey::new(&url));
/// assert_eq!(key("https://example.com/mcp")?, key("https://example.com/mcp#top")?);
/// assert_ne!(key("https://example.com/mcp")?, key("https://example.com/mcp?team=a")?);
/// # Ok::<(), url::ParseError>(())
/// ```
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RecordKey {
    digest: [u8; 32],
    origin: String,
}

impl RecordKey {
    /// The key of the server at `url`.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::RecordKey;
    ///
    /// let url = url::Url::parse("https://user:password@example.com/mcp")?;
    /// assert!(!format!("{:?}", RecordKey::new(&url)).contains("password"));
    /// # Ok::<(), url::ParseError>(())
    /// ```
    #[must_use]
    pub fn new(url: &Url) -> Self {
        let mut url = url.clone();
        url.set_fragment(None);
        Self {
            digest: Sha256::digest(url.as_str()).into(),
            origin: url.origin().ascii_serialization(),
        }
    }

    /// Name of the files of this server, without extension.
    pub(super) fn file_stem(&self) -> String {
        lower_hex(&self.digest)
    }

    pub(super) fn origin(&self) -> &str {
        &self.origin
    }
}

impl fmt::Debug for RecordKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecordKey")
            .field("origin", &self.origin)
            .field("digest", &self.file_stem())
            .finish()
    }
}

/// One of the two places a secret is written to, so that a save never overwrites the live one.
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::Slot;
///
/// assert_ne!(Slot::A, Slot::B);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Slot {
    /// The first slot.
    A,
    /// The second slot.
    B,
}

impl Slot {
    pub(super) const fn other(self) -> Self {
        match self {
            Self::A => Self::B,
            Self::B => Self::A,
        }
    }
}

/// Position of a part within a slot, below [`PartIndex::COUNT`].
///
/// # Examples
///
/// ```
/// use mcp_execution_introspector::PartIndex;
///
/// assert_eq!(PartIndex::new(0), Some(PartIndex::FIRST));
/// assert_eq!(PartIndex::new(PartIndex::COUNT), None);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PartIndex(u8);

impl PartIndex {
    /// The part that describes the others.
    pub const FIRST: Self = Self(0);
    /// Number of parts of a slot.
    pub const COUNT: u8 = 32;

    /// The part at `index`, or `None` from [`PartIndex::COUNT`] on.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::PartIndex;
    ///
    /// assert!(PartIndex::new(31).is_some());
    /// ```
    #[must_use]
    pub const fn new(index: u8) -> Option<Self> {
        if index < Self::COUNT {
            Some(Self(index))
        } else {
            None
        }
    }

    /// The position of the part.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_execution_introspector::PartIndex;
    ///
    /// assert_eq!(PartIndex::FIRST.get(), 0);
    /// ```
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }
}
