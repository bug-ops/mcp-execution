//! Names of the stored records: which server, which slot, which part.

use std::fmt;

use url::Url;

/// Identifies the sign-in data of one server: the digest of its URL without the fragment, and
/// its origin.
///
/// `Debug` never shows the path or the query, which can be secret.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RecordKey {
    digest: [u8; 32],
    origin: String,
}

impl RecordKey {
    /// The key of the server at `url`.
    #[must_use]
    pub fn new(url: &Url) -> Self {
        todo!()
    }
}

impl fmt::Debug for RecordKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        todo!()
    }
}

/// One of the two places a secret is written to, so that a save never overwrites the live one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Slot {
    /// The first slot.
    A,
    /// The second slot.
    B,
}

/// Position of a part within a slot, below [`PartIndex::COUNT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PartIndex(u8);

impl PartIndex {
    /// The part that describes the others.
    pub const FIRST: Self = Self(0);
    /// Number of parts of a slot.
    pub const COUNT: u8 = 32;

    /// The part at `index`, or `None` from [`PartIndex::COUNT`] on.
    #[must_use]
    pub const fn new(index: u8) -> Option<Self> {
        todo!()
    }

    /// The position of the part.
    #[must_use]
    pub const fn get(self) -> u8 {
        todo!()
    }
}
