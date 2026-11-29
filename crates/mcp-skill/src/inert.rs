//! Rules that keep server- and caller-supplied text inert in a skill a host loads (FR-043.9).

/// Rewrites `text` so a host loading it as part of a skill treats it as plain text.
#[must_use]
pub fn to_inert_skill_text(text: &str) -> String {
    todo!("FR-043.9: neutralise {} bytes", text.len())
}
