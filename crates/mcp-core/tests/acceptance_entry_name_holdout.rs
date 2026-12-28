//! Holdout of #914: `EntryName::new` accepts exactly the names that are their single normal
//! component.

use std::ffi::OsStr;
use std::path::{Component, Path};

use mcp_execution_core::EntryName;
use proptest::prelude::*;

proptest! {
    #[test]
    fn entry_name_accepts_exactly_one_byte_equal_normal_component(
        text in "[a./\\\\ ~é-]{0,6}"
    ) {
        let mut components = Path::new(&text).components();
        let plain = matches!(
            (components.next(), components.next()),
            (Some(Component::Normal(only)), None) if only == OsStr::new(&text)
        );

        prop_assert_eq!(EntryName::new(text.as_str()).is_ok(), plain, "{:?}", text);
    }
}
