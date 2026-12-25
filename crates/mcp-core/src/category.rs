//! Grouping of tools by category, shared so that `index.ts` and `SKILL.md` group alike.

use std::cmp::Ordering;

/// The group of a tool without a category.
///
/// # Examples
///
/// ```
/// assert_eq!(mcp_execution_core::UNCATEGORIZED, "uncategorized");
/// ```
pub const UNCATEGORIZED: &str = "uncategorized";

/// Orders category names alphabetically, with [`UNCATEGORIZED`] last.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::compare_categories;
///
/// let mut names = ["zeta", "uncategorized", "alpha"];
/// names.sort_by(|a, b| compare_categories(a, b));
/// assert_eq!(names, ["alpha", "zeta", "uncategorized"]);
/// ```
#[must_use]
pub fn compare_categories(a: &str, b: &str) -> Ordering {
    (a == UNCATEGORIZED, a).cmp(&(b == UNCATEGORIZED, b))
}

#[cfg(test)]
mod tests {
    use super::{Ordering, UNCATEGORIZED, compare_categories};

    #[test]
    fn categories_sort_by_name_with_uncategorized_last() {
        assert_eq!(compare_categories("alpha", "zeta"), Ordering::Less);
        assert_eq!(compare_categories("zeta", "alpha"), Ordering::Greater);
        assert_eq!(compare_categories("zeta", UNCATEGORIZED), Ordering::Less);
        assert_eq!(compare_categories(UNCATEGORIZED, "zeta"), Ordering::Greater);
        assert_eq!(
            compare_categories(UNCATEGORIZED, UNCATEGORIZED),
            Ordering::Equal
        );
    }
}
