//! Acceptance test of #924: `SecretBytes` has a `Drop` of its own, the place that wipes it.
//!
//! That the bytes are zero after the drop cannot be observed without reading freed memory.

#![expect(
    drop_bounds,
    reason = "the bound asks for an explicit Drop implementation, which is what is tested"
)]

use mcp_execution_introspector::SecretBytes;

const fn has_own_drop<T: Drop>() {}

#[test]
fn secret_bytes_implements_drop() {
    has_own_drop::<SecretBytes>();
}
