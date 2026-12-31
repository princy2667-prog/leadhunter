//! Small rules shared by the API and the CLI.

/// 3-32 characters from letters, digits, `.`, `_`, `-`.
pub fn valid_username(name: &str) -> bool {
    (3..=32).contains(&name.chars().count()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames() {
        assert!(valid_username("ravi.k_01"));
        assert!(!valid_username("ab"));
        assert!(!valid_username("ravi kumar"));
        assert!(!valid_username(&"x".repeat(33)));
    }
}
