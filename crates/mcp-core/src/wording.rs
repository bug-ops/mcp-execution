//! Wording of human-readable text shared by the workspace crates.

/// `count` with the noun that agrees with it: `singular` for one, `plural` otherwise.
///
/// Shared so that generated files, reports and logs never read `1 tools`.
///
/// # Examples
///
/// ```
/// use mcp_execution_core::counted;
///
/// assert_eq!(counted(1, "tool", "tools"), "1 tool");
/// assert_eq!(counted(0, "tool", "tools"), "0 tools");
/// ```
#[must_use]
pub fn counted(count: usize, singular: &str, plural: &str) -> String {
    let noun = if count == 1 { singular } else { plural };
    format!("{count} {noun}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_count_of_one_takes_the_singular() {
        for (count, expected) in [
            (0, "0 categories"),
            (1, "1 category"),
            (2, "2 categories"),
            (11, "11 categories"),
        ] {
            assert_eq!(counted(count, "category", "categories"), expected);
        }
    }
}
