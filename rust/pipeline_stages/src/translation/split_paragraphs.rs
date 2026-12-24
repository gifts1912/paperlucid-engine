//! Finds paragraphs that a column or page break cut in the middle of a sentence.

use super::llm_only::{ParagraphFacts, ParagraphId};
use crate::stages::typesetting::without_placeholders;

/// The pieces of one paragraph can go on over several columns. Longer chains are requested in parts.
const MAX_PIECES: usize = 6;
/// How many paragraphs after the break may be something else, such as a caption or a footnote.
const LOOK_AHEAD: usize = 3;
/// A shorter text is rather a label or a heading than a line that goes on.
const MIN_LETTERS: usize = 40;
const COLUMN_JUMP: f64 = 20.0;

/// Words that no sentence ends with, so a name or a number can follow them after the break.
/// "is", "as", "by" and "to" are not here, because a formula often follows them.
const OPEN_WORDS: &[&str] = &[
    "a", "an", "and", "at", "between", "both", "but", "can", "each", "for", "from", "has", "have",
    "if", "in", "into", "its", "may", "of", "on", "or", "our", "over", "such", "than", "that",
    "the", "their", "these", "this", "under", "using", "when", "which", "while", "with",
];

#[derive(Clone, Copy, PartialEq)]
enum Ending {
    Closed,
    /// The sentence can go on with a small letter.
    Open,
    /// The sentence must go on, also with a capital or a number.
    MustGoOn,
}

fn ending(text: &str) -> Ending {
    let text = without_placeholders(text);
    let text = text.trim_end();
    if text.chars().filter(|c| c.is_alphabetic()).count() < MIN_LETTERS {
        return Ending::Closed;
    }
    let last = text.chars().next_back().unwrap_or('.');
    let word = text
        .rsplit(|c: char| !c.is_alphabetic())
        .next()
        .unwrap_or_default();
    if matches!(last, '-' | ',' | '\u{2010}' | '\u{ad}') || OPEN_WORDS.contains(&word) {
        Ending::MustGoOn
    } else if matches!(last, '.' | '!' | '?' | ':' | '。' | '！' | '？' | '：') {
        Ending::Closed
    } else {
        Ending::Open
    }
}

fn goes_on(end: Ending, next: &str) -> bool {
    let next = without_placeholders(next);
    let next = next.trim_start();
    // "where" explains the symbols of a formula between the two paragraphs.
    if ["http", "www.", "doi", "where "]
        .iter()
        .any(|s| next.starts_with(s))
    {
        return false;
    }
    match next.chars().next() {
        Some(first) if first.is_lowercase() => end != Ending::Closed,
        Some(first) => {
            end == Ending::MustGoOn
                && (first.is_alphanumeric() || matches!(first, '(' | '[' | '…'))
                && next.chars().filter(|c| c.is_alphabetic()).count() >= MIN_LETTERS
        }
        None => false,
    }
}

/// A link, a label or a page number between the pieces of a paragraph.
fn is_no_sentence(text: &str) -> bool {
    let text = without_placeholders(text);
    ["http", "www.", "doi"]
        .iter()
        .any(|s| text.trim_start().starts_with(s))
        || text.chars().filter(|c| c.is_alphabetic()).count() < MIN_LETTERS
}

/// Every result is a list of pieces that belong together, in reading order. `body` holds the
/// paragraphs of normal text for each page.
pub fn find(pages: &[Vec<ParagraphFacts>], body: &[Vec<ParagraphId>]) -> Vec<Vec<ParagraphId>> {
    let facts = |id: ParagraphId| &pages[id.page][id.index];
    let text = |id: ParagraphId| facts(id).unicode.as_deref().unwrap_or_default();
    let jumps = |from: ParagraphId, to: ParagraphId| matches!((facts(from).box_y2, facts(to).box_y2), (Some(a), Some(b)) if b - a > COLUMN_JUMP);
    let mut next_piece = std::collections::HashMap::new();
    let mut taken = std::collections::HashSet::new();
    for (page, ids) in body.iter().enumerate() {
        for (position, &id) in ids.iter().enumerate() {
            let end = ending(text(id));
            let after = &ids[position + 1..];
            // Text further down in the same column stands behind a formula or a figure.
            if end == Ending::Closed || after.first().is_some_and(|&next| !jumps(id, next)) {
                continue;
            }
            // In the last column the text goes on at the top of the next page.
            let candidates = if after.is_empty() {
                body.get(page + 1).map_or(&[][..], Vec::as_slice)
            } else {
                after
            };
            let found = candidates
                .iter()
                .take(LOOK_AHEAD)
                .copied()
                .find(|&next| goes_on(end, text(next)) || !is_no_sentence(text(next)))
                .filter(|&next| !taken.contains(&next) && goes_on(end, text(next)));
            if let Some(next) = found {
                taken.insert(next);
                next_piece.insert(id, next);
            }
        }
    }
    let mut chains = Vec::new();
    for &start in body.iter().flatten().filter(|id| !taken.contains(id)) {
        let mut chain = vec![start];
        while let Some(&next) = next_piece.get(&chain[chain.len() - 1]) {
            chain.push(next);
        }
        chains.extend(
            chain
                .chunks(MAX_PIECES)
                .filter(|pieces| pieces.len() > 1)
                .map(<[ParagraphId]>::to_vec),
        );
    }
    chains
}

/// Drops the end of a word that the break cut, as in "prop-" and "erties", when the translator
/// copied it to the start of `output`. `before` and `next` are the original pieces.
pub fn drop_cut_word(before: &str, next: &str, output: &mut String) {
    let next = next.trim_start();
    let end = next
        .find(|c: char| !c.is_ascii_lowercase())
        .unwrap_or(next.len());
    let cut = before.trim_end().ends_with(['-', '\u{2010}', '\u{ad}']);
    if !cut || end == 0 {
        return;
    }
    if let Some(rest) = output.trim_start().strip_prefix(&next[..end]) {
        if !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-') {
            *output = rest.trim_start().to_owned();
        }
    }
}

/// Punctuation that ends a phrase belongs to the piece before the cut.
pub fn tidy_cut(before: &mut String, after: &mut String) {
    const ENDS: &[char] = &[
        '。', '，', '、', '；', '：', '！', '？', '）', '”', ',', ';',
    ];
    let rest = after.trim_start().trim_start_matches(ENDS);
    let marks = after.trim_start().trim_end_matches(rest).to_owned();
    if marks.is_empty() || rest.is_empty() || before.trim().is_empty() {
        return;
    }
    if !before.trim_end().ends_with(ENDS) {
        before.truncate(before.trim_end().len());
        before.push_str(&marks);
    }
    *after = rest.trim_start().to_owned();
}

/// Tells the translator what stands around a piece that is translated on its own.
pub fn neighbors_hint(before: Option<&str>, after: Option<&str>) -> String {
    const LETTERS: usize = 200;
    let mut hint = String::new();
    if let Some(before) = before {
        let text = without_placeholders(before);
        let start = text.chars().count().saturating_sub(LETTERS);
        let end: String = text.chars().skip(start).collect();
        hint.push_str(&format!("- The text before it ends with: \"{end}\"\n"));
    }
    if let Some(after) = after {
        let start: String = without_placeholders(after).chars().take(LETTERS).collect();
        hint.push_str(&format!("- The text after it starts with: \"{start}\"\n"));
    }
    if hint.is_empty() {
        return hint;
    }
    format!(
        "\n## Neighboring Text\nThe text to translate is a piece of a longer paragraph that a column or page break cut. Translate only this piece, but so that it reads on fluently with the text around it.\n{hint}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: &str = "This task becomes increasingly challenging for all designers as";
    const LAST: &str = "Here the paragraph ends, and nothing of its text is left over.";

    fn chains(pages: &[&[(&str, f64)]]) -> Vec<Vec<(usize, usize)>> {
        let facts: Vec<Vec<ParagraphFacts>> = pages
            .iter()
            .map(|page| {
                page.iter()
                    .map(|(text, top)| ParagraphFacts {
                        unicode: Some((*text).to_owned()),
                        box_y2: Some(*top),
                        ..Default::default()
                    })
                    .collect()
            })
            .collect();
        let body: Vec<Vec<ParagraphId>> = pages
            .iter()
            .enumerate()
            .map(|(page, texts)| {
                (0..texts.len())
                    .map(|index| ParagraphId { page, index })
                    .collect()
            })
            .collect();
        find(&facts, &body)
            .into_iter()
            .map(|chain| chain.into_iter().map(|id| (id.page, id.index)).collect())
            .collect()
    }

    #[test]
    fn follows_a_paragraph_over_columns_and_pages() {
        let middle = "target platforms grow, and one expression without evaluating how";
        assert_eq!(
            chains(&[
                &[(LAST, 700.0), (FIRST, 300.0), (middle, 700.0)],
                &[("they perform.", 700.0)]
            ]),
            [[(0, 1), (0, 2), (1, 0)]]
        );
    }

    #[test]
    fn describes_the_text_around_a_piece() {
        assert!(neighbors_hint(None, None).is_empty());
        let hint = neighbors_hint(
            Some(&"é".repeat(300)),
            Some("<style id='1'>next {v1}</style>"),
        );
        assert!(hint.contains(&format!("\"{}\"", "é".repeat(200))) && hint.contains("\"next …\""));
    }

    #[test]
    fn drops_the_rest_of_a_cut_word() {
        let drop = |before: &str, next: &str, output: &str| {
            let mut output = output.to_owned();
            drop_cut_word(before, next, &mut output);
            output
        };
        let next = "erties. Specifically, let c be a copula";
        assert_eq!(
            drop("dependence prop-", next, "erties。具体而言"),
            "。具体而言"
        );
        assert_eq!(drop("dependence prop-", next, "。具体而言"), "。具体而言");
        // A word that the translation keeps on purpose
        assert_eq!(drop("we call", "softmax twice", "softmax两次"), "softmax两次");
        assert_eq!(drop("pre-", "train it", "trained模型"), "trained模型");
    }

    #[test]
    fn moves_punctuation_before_the_cut() {
        let tidy = |before: &str, after: &str| {
            let (mut before, mut after) = (before.to_owned(), after.to_owned());
            tidy_cut(&mut before, &mut after);
            (before, after)
        };
        assert_eq!(
            tidy("有限下界", "。这种无关性"),
            ("有限下界。".into(), "这种无关性".into())
        );
        assert_eq!(
            tidy("有限下界。", "。这种"),
            ("有限下界。".into(), "这种".into())
        );
        assert_eq!(tidy("随着", "平台"), ("随着".into(), "平台".into()));
        assert_eq!(tidy("", "，平台"), ("".into(), "，平台".into()));
    }

    #[test]
    fn skips_other_text_after_the_break() {
        let link = "https://doi.org/10.1371/journal.pone.0360473.g004";
        assert_eq!(
            chains(&[
                &[(FIRST, 300.0)],
                &[(link, 700.0), ("target platforms grow.", 600.0)]
            ]),
            [[(0, 0), (1, 1)]]
        );
    }

    #[test]
    fn does_not_skip_a_whole_sentence() {
        assert!(
            chains(&[
                &[(FIRST, 300.0)],
                &[(LAST, 700.0), ("target platforms.", 600.0)]
            ])
            .is_empty()
        );
    }

    #[test]
    fn leaves_separate_paragraphs_alone() {
        let rest = "target platforms grow.";
        assert!(chains(&[&[(LAST, 300.0), (rest, 700.0)]]).is_empty());
        assert!(chains(&[&[(FIRST, 300.0), (rest, 200.0)]]).is_empty());
        let formula = "We can define the coupling Hamiltonian of electrons and phonons as";
        let capital = "Changing the variables gives the momentum of all electrons in a band.";
        assert!(chains(&[&[(formula, 300.0), (capital, 700.0)]]).is_empty());
        assert!(chains(&[&[("Training set as", 300.0), (rest, 700.0)]]).is_empty());
        assert!(chains(&[&[(FIRST, 300.0), ("Table 2", 700.0)]]).is_empty());
        assert!(
            chains(&[
                &[(FIRST, 300.0)],
                &[("where {v1} is the energy of a state.", 700.0)]
            ])
            .is_empty()
        );
    }
}
