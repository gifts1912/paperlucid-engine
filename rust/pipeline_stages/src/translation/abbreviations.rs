//! Abbreviations that the document itself defines, such as `mechanical angular momentum (MAM)`.
//!
//! Term extraction works on small batches of text. A batch that uses an abbreviation without its
//! definition makes the model guess a meaning, and the guess is then applied to the whole
//! document. An abbreviation that the document defines therefore keeps its original spelling.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

static PARENTHESIZED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[(（]\s*([A-Za-z][A-Za-z0-9]*(?:[-–&/][A-Za-z0-9]+)*)\s*(?:[,;，；][^()（）]{0,60})?[)）]")
        .expect("literal abbreviation regex")
});

/// Place names have settled translations, so they are not frozen.
const TRANSLATED_ANYWAY: &[&str] = &["US", "USA", "UK", "EU", "UN", "UAE", "PRC", "USSR"];

fn singular(token: &str) -> &str {
    match token.strip_suffix('s') {
        Some(stem)
            if stem
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_uppercase()) =>
        {
            stem
        }
        _ => token,
    }
}

/// Two or more capitals and no ordinary word shape, for example `MAM`, `D-ROGD`, `mRNA` or `GPT4`.
pub fn looks_like_abbreviation(token: &str) -> bool {
    let token = singular(token);
    let capitals = token.chars().filter(char::is_ascii_uppercase).count();
    let lowercase = token.chars().filter(char::is_ascii_lowercase).count();
    let length = token.chars().count();
    (2..=12).contains(&length)
        && capitals >= 2
        && lowercase <= capitals
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '–' | '&' | '/'))
}

/// Schwartz-Hearst check: every letter of the abbreviation occurs in order in the words before
/// it, and its first letter starts one of those words.
fn is_defined_by(abbreviation: &str, before: &str) -> bool {
    let short: Vec<char> = abbreviation
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let limit = (short.len() + 5).min(short.len() * 2);
    let words: Vec<&str> = before.split_whitespace().collect();
    let window = words[words.len().saturating_sub(limit)..].join(" ");
    let long: Vec<char> = window.chars().map(|c| c.to_ascii_lowercase()).collect();
    let mut position = long.len();
    for (index, wanted) in short.iter().enumerate().rev() {
        loop {
            if position == 0 {
                return false;
            }
            position -= 1;
            let starts_word = position == 0 || !long[position - 1].is_alphanumeric();
            if long[position] == *wanted && (index > 0 || starts_word) {
                break;
            }
        }
    }
    // `(MAM)` written after `MAM` itself is a mention, not a definition.
    !window
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == abbreviation)
}

/// Collects the abbreviations that `text` defines in parentheses.
pub fn defined_in(text: &str, found: &mut BTreeSet<String>) {
    for capture in PARENTHESIZED.captures_iter(text) {
        let (Some(whole), Some(token)) = (capture.get(0), capture.get(1)) else {
            continue;
        };
        let abbreviation = singular(token.as_str());
        if looks_like_abbreviation(abbreviation)
            && !TRANSLATED_ANYWAY.contains(&abbreviation)
            && is_defined_by(abbreviation, &text[..whole.start()])
        {
            found.insert(abbreviation.to_owned());
        }
    }
}

fn mentions<'a>(text: &str, abbreviations: &'a BTreeSet<String>) -> Option<&'a String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '–' | '&' | '/')))
        .flat_map(|token| std::iter::once(token).chain(token.split(['-', '–', '/'])))
        .find_map(|token| abbreviations.get(singular(token)))
}

/// Keeps every defined abbreviation as it is written: guessed translations of terms that contain
/// one are dropped, and the abbreviation itself maps to its own spelling.
pub fn freeze(
    raw_terms: &[(String, String)],
    abbreviations: &BTreeSet<String>,
) -> Vec<(String, String)> {
    let mut terms: Vec<(String, String)> = raw_terms
        .iter()
        .filter(|(source, target)| match mentions(source, abbreviations) {
            Some(name) => {
                singular(source.trim()) != name.as_str() && target.contains(name.as_str())
            }
            None => true,
        })
        .cloned()
        .collect();
    for name in abbreviations {
        terms.push((name.clone(), name.clone()));
        terms.push((format!("{name}s"), name.clone()));
    }
    terms
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(text: &str) -> Vec<String> {
        let mut found = BTreeSet::new();
        defined_in(text, &mut found);
        found.into_iter().collect()
    }

    #[test]
    fn finds_definitions_only() {
        assert_eq!(
            collect("the mechanical angular momentum (MAM) of phonons"),
            ["MAM"]
        );
        assert_eq!(collect("large language models (LLMs) are"), ["LLM"]);
        assert_eq!(
            collect("Distributed Riemannian Online Gradient Descent (D-ROGD)"),
            ["D-ROGD"]
        );
        assert_eq!(
            collect("density functional theory (DFT, see Ref. 3)"),
            ["DFT"]
        );
        assert!(collect("shown in the panel (IV) and in the United States (US)").is_empty());
        assert!(collect("we follow the authors (Smith) and Table (A)").is_empty());
        assert!(collect("MAM (MAM)").is_empty());
    }

    #[test]
    fn drops_guesses_and_keeps_good_terms() {
        let names = BTreeSet::from(["MAM".to_owned()]);
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        let kept = freeze(
            &[
                pair("MAM", "乳腺"),
                pair("MAMs", "乳腺"),
                pair("phonon MAM", "声子乳腺"),
                pair("total MAM", "总MAM"),
                pair("phonon", "声子"),
            ],
            &names,
        );
        assert_eq!(
            kept,
            [
                pair("total MAM", "总MAM"),
                pair("phonon", "声子"),
                pair("MAM", "MAM"),
                pair("MAMs", "MAM"),
            ]
        );
    }
}
