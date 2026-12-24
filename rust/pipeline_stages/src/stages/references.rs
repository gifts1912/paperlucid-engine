//! Finds the entries of the reference list, which stay exactly as printed.
//!
//! A reader needs the original wording of an entry to look it up, and joining the entries into
//! one translated paragraph makes them useless.

use regex::Regex;
use std::sync::LazyLock;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("literal reference regex")
}

static HEADING: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^\W*((\d{1,2}|[A-Z]|[IVX]{1,4})[.\s]\s*)?((supplementary|additional)\s*)?(references?(\s*(and\s*notes|cited))?|bibliography|(literature|works)\s*cited)\W*$",
    )
});
static NUMBER: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*(?:\[(\d{1,3})\]|(\d{1,3})\.)\s*\D"));
/// Each pattern is one kind of evidence for a bibliographic entry.
static CUES: LazyLock<[Regex; 7]> = LazyLock::new(|| {
    [
        re(r"(?:^|\D)(?:19|20)\d{2}(?:\D|$)"),
        re(r"(?i)doi|arxiv|https?:|www\.|PMID|ISBN"),
        re(r"(?i)\bet\s?al\b|\(eds?\.\)"),
        re(
            r"\d\s*\(\d+[^)]{0,6}\)|\d\s*[:,]\s*[A-Za-z]?\d+\s*[-–−]\s*[A-Za-z]?\d+|\bpp?\.\s*\d|pages?\s*\d+",
        ),
        re(r"\b[A-Z]\.\s?(?:[A-Z]\.|-?[A-Z][a-z]|,|&|and\b)|[a-z] [A-Z]{1,3}(?:,|\.| \()"),
        re(
            r"Proceedings|Conference|Journal|Transactions|Symposium|Advances|Association|Workshop|Preprint|Springer|Elsevier|Press\b|\b(?:Proc|Trans|Lett|Rev|Adv|Nat|Phys|Sci)\b",
        ),
        re(r"[a-z]\.\s*(?:19|20)\d{2}[a-z]?\."),
    ]
});

/// One paragraph of the document, in reading order.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub page: usize,
    pub label: String,
    pub lines: Vec<String>,
    /// Left, bottom, right, top.
    pub bounds: [f64; 4],
}

impl Candidate {
    fn text(&self) -> String {
        self.lines.join(" ")
    }
}

/// How many kinds of evidence the text has, and how many characters there are for each find.
fn evidence(text: &str) -> (usize, usize) {
    let counts: Vec<usize> = CUES.iter().map(|cue| cue.find_iter(text).count()).collect();
    if counts[0] + counts[1] == 0 {
        return (0, usize::MAX);
    }
    let kinds = counts.iter().filter(|&&n| n > 0).count();
    (kinds, text.chars().count() / counts.iter().sum::<usize>())
}

/// Whether the text reads like entries of a reference list. Long prose that cites a few papers
/// has the same evidence, but spread thinly.
fn is_entry(text: &str) -> bool {
    let (kinds, spread) = evidence(text);
    kinds >= 2 && spread <= 200
}

fn is_caption(label: &str) -> bool {
    label.contains("caption") || label.contains("table") || label.contains("figure")
}

/// Marks the paragraphs that belong to a reference list.
pub fn find(candidates: &[Candidate]) -> Vec<bool> {
    let mut marks = vec![false; candidates.len()];
    let mut start = 0;
    let mut found = false;
    for i in 0..candidates.len() {
        if i < start {
            continue;
        }
        let first = candidates[i].lines.first().map_or("", String::as_str);
        if !HEADING.is_match(first) {
            continue;
        }
        // The heading is translated, unless it is printed in one paragraph with the entries.
        let alone = HEADING.is_match(&candidates[i].text());
        let from = if alone { i + 1 } else { i };
        start = mark_region(candidates, from, &mut marks).max(i + 1);
        found |= marks[i..start].contains(&true);
    }
    if !found && let Some(from) = first_numbered_entry(candidates) {
        mark_region(candidates, from, &mut marks);
    }
    marks
}

/// Follows the entries from `from` on and returns where the list ends.
fn mark_region(candidates: &[Candidate], from: usize, marks: &mut [bool]) -> usize {
    let mut last_page = candidates.get(from).map_or(0, |c| c.page);
    // Short pieces of an entry carry no evidence. They count when an entry follows on the page.
    let mut pending: Vec<usize> = Vec::new();
    // One long paragraph without evidence may be an unusual entry, two are prose.
    let mut prose: Option<usize> = None;
    for i in from..candidates.len() {
        let c = &candidates[i];
        let text = c.text();
        let length = text.chars().count();
        if c.page > last_page + 1 {
            return i;
        }
        if is_entry(&text) && (c.label != "abandon" || length > 200) && !is_caption(&c.label) {
            for p in pending.drain(..) {
                marks[p] |= candidates[p].page == c.page;
            }
            marks[i] = true;
            last_page = c.page;
            prose = None;
            continue;
        }
        if c.label == "abandon" || is_caption(&c.label) {
            continue;
        }
        let letters = text.chars().filter(|c| c.is_alphabetic()).count();
        if c.label == "title" && letters >= 4 {
            return prose.unwrap_or(i);
        }
        if length > 200 {
            if let Some(first) = prose {
                return first;
            }
            prose = Some(i);
            pending.push(i);
            continue;
        }
        let continues = i > 0
            && marks[i - 1]
            && candidates[i - 1].page == c.page
            && text
                .trim_start()
                .starts_with(|c: char| c.is_lowercase() || c.is_ascii_digit());
        if continues {
            marks[i] = true;
        } else {
            pending.push(i);
        }
    }
    candidates.len()
}

/// Some journals print no heading. The entries 1, 2, 3, 4, 5 then show where the list starts.
fn first_numbered_entry(candidates: &[Candidate]) -> Option<usize> {
    let mut start = 0;
    let mut expected = 1;
    let mut from_page = 0;
    let last_page = candidates.last().map_or(0, |c| c.page);
    for (i, c) in candidates.iter().enumerate() {
        for line in &c.lines {
            let Some(parts) = NUMBER.captures(line) else {
                continue;
            };
            let number: u32 = parts
                .get(1)
                .or(parts.get(2))
                .and_then(|m| m.as_str().parse().ok())
                .unwrap_or(0);
            if number == 1 {
                (start, expected, from_page) = (i, 2, c.page);
            } else if number == expected && c.page <= from_page + 1 {
                expected += 1;
                if expected > 5 {
                    let certain = |k: usize| {
                        let (kinds, spread) = evidence(&candidates[k].text());
                        kinds >= 3 && spread <= 60
                    };
                    if from_page * 3 >= last_page && (start..=i).all(certain) {
                        return Some(start);
                    }
                    expected = u32::MAX;
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(page: usize, label: &str, text: &str) -> Candidate {
        Candidate {
            page,
            label: label.into(),
            lines: text.split('\n').map(str::to_owned).collect(),
            bounds: [0.; 4],
        }
    }

    #[test]
    fn marks_entries_until_the_next_heading() {
        let doc = [
            at(8, "plain text", "The method follows Smith et al. (2020)."),
            at(9, "title", "References\n."),
            at(
                9,
                "plain text",
                "Abdelrahman Abdallah, Bhawna Piryani, Jonas Wallat, Avishek Anand, and Adam Jatowt. 2026. Tempretriever: Fusion-based temporal dense passage retrieval for questions that depend on time and that need more than one document to be answered. In Proceedings of the 46th International Conference.",
            ),
            at(
                9,
                "plain text",
                "Chen, Y., Li, Y., and Weller, A. Scalable learning. arXiv preprint, 2021.",
            ),
            at(9, "plain text", "[3]"),
            at(
                9,
                "plain text",
                "[3] Du, Y. and Pham, A. T. Slow walks. Journal of X, 12(3):1-9, 1983.",
            ),
            at(9, "abandon", "Article"),
            at(10, "title", "A. Technical Appendix"),
            at(
                10,
                "plain text",
                "We follow Chen, Y. (2021) in Journal of X, 12(3):1-9.",
            ),
        ];
        assert_eq!(
            find(&doc),
            [false, false, true, true, true, true, false, false, false]
        );
    }

    #[test]
    fn finds_a_list_without_a_heading() {
        let entry = |n: u32| {
            format!("[{n}] L. Zhang and Q. Niu, Phonons, Phys. Rev. Lett. 115, 115502 (2015).")
        };
        let mut doc = vec![at(
            1,
            "plain text",
            "1. We show that phonons are chiral.\n2. We measure them.",
        )];
        doc.extend((1..=6).map(|n| at(8, "plain text", &entry(n))));
        assert_eq!(find(&doc), [false, true, true, true, true, true, true]);
    }

    #[test]
    fn leaves_a_numbered_list_of_people_alone() {
        let doc = [at(
            12,
            "plain text",
            "1. Otto Wallach (1910 Chemistry)\n2. Jacobus H. van 't Hoff (1901 Chemistry)\n3. E. Rutherford (1908 Chemistry)\n4. W. Ostwald (1909 Chemistry)\n5. A. Kossel (1910 Medicine)",
        )];
        assert_eq!(find(&doc), [false]);
    }

    #[test]
    fn leaves_prose_after_the_heading_alone() {
        let doc = [
            at(1, "plain text", "References"),
            at(
                1,
                "plain text",
                "This table of contents entry is followed by an introduction that is long enough to be prose, mentions the year 2020 once, and goes on for a while about the method and what the reader will find in the next sections of the paper.",
            ),
        ];
        assert_eq!(find(&doc), [false, false]);
    }
}
