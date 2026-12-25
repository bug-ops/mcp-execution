//! Lowercase hex text of digests, shared so that every digest reads the same.

use std::fmt::Write as _;

/// `bytes` as lowercase hex, two characters per byte.
///
/// `sha2`'s digest output type does not implement [`std::fmt::LowerHex`], so `format!("{:x}",
/// ...)` is not available for it.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::lower_hex;
///
/// assert_eq!(lower_hex(&[0x00, 0x0f, 0xab]), "000fab");
/// ```
#[must_use]
pub fn lower_hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Infallible: `String`'s `fmt::Write` impl never returns `Err`.
        let _ = write!(text, "{byte:02x}");
    }
    text
}
