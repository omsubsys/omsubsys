//! Deterministic comparison of contract `image_version` strings for
//! update/rollback state.
//!
//! The contract allows `[A-Za-z0-9.+_-]`, not only semver. Versions are
//! tokenized on non-alphanumeric separators (`2026.12.0`, `2026-12-0+build7`);
//! numeric tokens compare numerically (ignoring leading zeros), numeric tokens
//! sort after non-numeric tokens, other tokens compare ASCII bytewise, and a
//! longer token list sorts after an equal prefix.

use std::cmp::Ordering;

/// Compare two contract image versions deterministically.
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    let left_tokens = tokenize(left);
    let right_tokens = tokenize(right);
    for (a, b) in left_tokens.iter().zip(right_tokens.iter()) {
        let ordering = match (a, b) {
            (Token::Number(x), Token::Number(y)) => compare_numeric(x, y),
            (Token::Number(_), Token::Text(_)) => Ordering::Greater,
            (Token::Text(_), Token::Number(_)) => Ordering::Less,
            (Token::Text(x), Token::Text(y)) => x.cmp(y),
        };
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    left_tokens.len().cmp(&right_tokens.len())
}

enum Token {
    Number(String),
    Text(String),
}

fn tokenize(version: &str) -> Vec<Token> {
    version
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(|part| {
            if part.bytes().all(|byte| byte.is_ascii_digit()) {
                Token::Number(part.to_owned())
            } else {
                Token::Text(part.to_owned())
            }
        })
        .collect()
}

fn compare_numeric(left: &str, right: &str) -> Ordering {
    let left = left.trim_start_matches('0');
    let right = right.trim_start_matches('0');
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_segments_compare_numerically() {
        assert_eq!(compare_versions("2026.12.0", "2026.9.0"), Ordering::Greater);
        assert_eq!(compare_versions("2026.12.0", "2026.12.0"), Ordering::Equal);
        assert_eq!(compare_versions("2026.12.0", "2026.12.1"), Ordering::Less);
        assert_eq!(compare_versions("2026.12.0", "2026.12"), Ordering::Greater);
    }

    #[test]
    fn separators_and_suffixes_are_deterministic() {
        assert_eq!(compare_versions("2026-12-0", "2026.12.0"), Ordering::Equal);
        assert_eq!(
            compare_versions("2026.12.0+2", "2026.12.0+10"),
            Ordering::Less
        );
        assert_eq!(compare_versions("0001.02", "1.2"), Ordering::Equal);
        assert_eq!(compare_versions("1.0", "1.0-rc"), Ordering::Less);
        assert_eq!(compare_versions("1.0", "1.a"), Ordering::Greater);
    }
}
