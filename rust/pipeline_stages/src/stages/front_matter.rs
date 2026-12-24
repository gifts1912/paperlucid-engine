//! Finds the names of the authors and their affiliations, which stay exactly as printed.
//!
//! A translated name is often wrong (there are many ways to write "Mei Yang" in Chinese), and a
//! reader needs the original spelling to look up a person or a laboratory.

use super::references::Candidate;
use regex::Regex;
use std::sync::LazyLock;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("literal front matter regex")
}

static ABSTRACT: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^\W*(abstract|summary)\b"));
/// Titles of sections. The title of the paper is the largest title that is none of these.
static HEADING: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^\W*((\d{1,2}|[IVX]{1,4})[.\s]\s*)?(abstract|summary|introduction|background|contents|keywords|highlights)\b",
    )
});
/// Notes about the paper, which a reader wants to have translated.
static NOTE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^\W*(received|accepted|published|revised|available|citation|cite|copyright|key\s?words|index terms|funding|proceedings|academic editor|editor)\b",
    )
});
static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:\{[^{}@]*\}|[\w.+-]+)\s?@\s?[\w-]+(?:\.[\w-]+)+"));
static ORGANIZATION: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"Universi|Universität|Department|Dept\b|Institut|Laborator|Hospital|School|Facult|College|Cent(?:er|re)\b|Academ|Foundation|Polytech|École|Clinic|Infirmary|Corporation|\b(?:Inc|Ltd|GmbH|LLC)\b",
    )
});
/// A mark such as a raised number that ties an affiliation to the names.
static MARKED: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*(?:[*†‡§¶∗+]|\d{1,2}|[a-z]\b)"));
/// A name followed by the number of an affiliation.
static NUMBERED_NAME: LazyLock<Regex> =
    LazyLock::new(|| re(r"\p{Lu}[\p{L}.'’-]*\s*\p{Lu}[\p{L}'’-]+\s?\d{1,2}\b"));
static WORD: LazyLock<Regex> = LazyLock::new(|| re(r"\p{L}[\p{L}'’\-]*"));
static PROSE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(?:is|are|was|were|be|been|has|have|had|can|may|we|our|it|its|this|that|these|which|who|with|by|from|as|to|not|than|but|appears?)\b",
    )
});
/// Small words inside of names and between them.
const PARTICLES: [&str; 20] = [
    "and", "de", "da", "do", "dos", "del", "della", "der", "den", "di", "du", "la", "le", "van",
    "von", "bin", "ibn", "el", "et", "al",
];
/// Words that show that a line with capitals is not a list of names.
const NOT_NAMES: [&str; 40] = [
    "abstract",
    "access",
    "analysis",
    "approach",
    "article",
    "author",
    "authors",
    "case",
    "communication",
    "conference",
    "edition",
    "evidence",
    "group",
    "highlights",
    "international",
    "journal",
    "letter",
    "letters",
    "method",
    "model",
    "models",
    "note",
    "open",
    "original",
    "paper",
    "part",
    "preprint",
    "protocol",
    "report",
    "research",
    "review",
    "series",
    "study",
    "survey",
    "supplementary",
    "technical",
    "thesis",
    "trial",
    "volume",
    "working",
];

/// The space after "and" is often missing in the text of the PDF.
static GLUED_AND: LazyLock<Regex> = LazyLock::new(|| re(r"\band(\p{Lu})"));

fn text_of(c: &Candidate) -> String {
    GLUED_AND
        .replace_all(&c.lines.join(" "), "and $1")
        .into_owned()
}

/// Long text that is made of sentences.
fn is_prose(text: &str) -> bool {
    let words = WORD.find_iter(text).count();
    let small = PROSE.find_iter(text).count();
    small >= 3 && small * 100 >= words * 6
}

fn is_name_word(word: &str) -> bool {
    word.chars().count() == 1
        || word.starts_with(char::is_uppercase)
        || PARTICLES.contains(&word.to_lowercase().as_str())
}

/// Whether every word can belong to a name, and there are at least two of them.
fn has_only_names(text: &str) -> bool {
    let text = EMAIL.replace_all(text, " ");
    let mut names = 0;
    for word in WORD.find_iter(&text) {
        if !is_name_word(word.as_str()) {
            return false;
        }
        names += usize::from(word.as_str().chars().count() > 1);
    }
    names >= 2
}

fn mentions_other_things(text: &str) -> bool {
    WORD.find_iter(text)
        .any(|w| NOT_NAMES.contains(&w.as_str().to_lowercase().as_str()))
}

fn is_artwork(label: &str) -> bool {
    label.contains("caption") || label.contains("table") || label.contains("figure")
}

/// Names with the numbers of affiliations. The name of a study group may stand between them.
fn has_numbered_names(text: &str) -> bool {
    let words = WORD.find_iter(text).count();
    let names = WORD
        .find_iter(text)
        .filter(|w| is_name_word(w.as_str()))
        .count();
    NUMBERED_NAME.find_iter(text).count() >= 4 && names * 10 >= words * 9
}

/// A list of affiliations, or of names with the numbers of affiliations, anywhere in the paper.
fn is_marked_list(c: &Candidate, text: &str) -> bool {
    let length = text.chars().count();
    if is_artwork(&c.label) || length < 60 || is_prose(text) || NOTE.is_match(text) {
        return false;
    }
    let organizations = ORGANIZATION.find_iter(text).count();
    let affiliations = MARKED.is_match(text)
        && organizations >= 2
        && organizations * 130 >= length
        && text.contains([',', '@']);
    affiliations || has_numbered_names(text)
}

fn line_height(c: &Candidate) -> f64 {
    (c.bounds[3] - c.bounds[1]) / c.lines.len().max(1) as f64
}

/// The names and affiliations between the title and the abstract.
fn mark_byline(candidates: &[Candidate], page: usize, marks: &mut [bool]) {
    let on_page: Vec<usize> = (0..candidates.len())
        .filter(|&i| candidates[i].page == page)
        .collect();
    let title = on_page
        .iter()
        .map(|&i| &candidates[i])
        .filter(|c| c.label == "title" && !HEADING.is_match(&text_of(c)))
        .max_by(|a, b| line_height(a).total_cmp(&line_height(b)));
    let Some(title) = title else {
        return;
    };
    let top = title.bounds[1] + line_height(title) * 0.3;
    let below: Vec<(usize, String)> = on_page
        .into_iter()
        .filter(|&i| {
            let b = candidates[i].bounds;
            b[3] <= top && b[0] < title.bounds[2] && b[2] > title.bounds[0]
        })
        .map(|i| (i, text_of(&candidates[i])))
        .collect();
    // The abstract has a heading, or it is the first long text.
    let bottom = below
        .iter()
        .filter(|(_, text)| {
            ABSTRACT.is_match(text) || text.chars().count() >= 200 && is_prose(text)
        })
        .map(|&(i, _)| candidates[i].bounds[3])
        .fold(f64::NEG_INFINITY, f64::max);
    let mut certain = false;
    let mut bare = Vec::new();
    for (i, text) in &below {
        let c = &candidates[*i];
        // The box of a line may reach a little into the line below.
        if (c.bounds[1] + c.bounds[3]) / 2. <= bottom
            || is_artwork(&c.label)
            || is_prose(text)
            || NOTE.is_match(text)
            || ABSTRACT.is_match(text)
        {
            continue;
        }
        let names = has_only_names(text) && !mentions_other_things(text);
        let address = EMAIL.is_match(text) || ORGANIZATION.is_match(text);
        let listed = text.contains([',', '@']);
        if address && (listed || !mentions_other_things(text)) || is_marked_list(c, text) {
            marks[*i] = true;
            certain = true;
        } else if names && text.contains([',', '&', '*', '†', '1']) {
            marks[*i] = true;
            certain = true;
        } else if names {
            bare.push(*i);
        }
    }
    // Two words with capitals can be anything, unless there are other signs of the authors.
    if certain {
        for i in bare {
            marks[i] = true;
        }
    }
}

/// Marks the paragraphs with names of authors and affiliations.
pub fn find(candidates: &[Candidate]) -> Vec<bool> {
    let mut marks = vec![false; candidates.len()];
    mark_byline(candidates, 0, &mut marks);
    // A cover is followed by a second page with the title, the names and the abstract.
    let has_text = |c: &Candidate| {
        let text = text_of(c);
        c.page == 0 && text.chars().count() >= 200 && is_prose(&text)
    };
    if !candidates.iter().any(has_text) {
        mark_byline(candidates, 1, &mut marks);
    }
    // Without spaces, which are often missing between the words of a page head.
    let known: String = candidates
        .iter()
        .zip(&marks)
        .filter(|(_, mark)| **mark)
        .flat_map(|(c, _)| {
            WORD.find_iter(&text_of(c))
                .map(|w| w.as_str().to_lowercase())
                .collect::<Vec<_>>()
        })
        .collect();
    for (c, mark) in candidates.iter().zip(&mut marks) {
        let text = text_of(c);
        // The names of the authors come back in the head of the pages.
        let head = c.label == "abandon"
            && has_only_names(&text)
            && WORD.find_iter(&text).all(|w| {
                let word = w.as_str().to_lowercase();
                word.chars().count() == 1
                    || known.contains(word.as_str())
                    || PARTICLES.contains(&word.as_str())
            });
        *mark |= head || is_marked_list(c, &text);
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(page: usize, label: &str, y: f64, y2: f64, text: &str) -> Candidate {
        Candidate {
            page,
            label: label.into(),
            lines: text.split('\n').map(str::to_owned).collect(),
            bounds: [100., y, 500., y2],
        }
    }

    const TEXT: &str = "Obesity among college students may be accompanied by early metabolic abnormalities before overt disease is found. This trial has two arms, and we compare them with the usual activity of the students, which is not changed by the study.";

    #[test]
    fn keeps_names_and_affiliations_between_title_and_abstract() {
        let doc = [
            at(0, "title", 665., 673., "STUDY PROTOCOL"),
            at(
                0,
                "title",
                620.,
                660.,
                "High-intensity swimming in\nobese college students",
            ),
            at(
                0,
                "plain text",
                551.,
                562.,
                "Mei Yang1*, Jingjing Wang1, Xiaoyun Su2,3",
            ),
            at(
                0,
                "plain text",
                511.,
                541.,
                "1 Department of Physical Education, Shanxi University, Taiyuan, Shanxi, China, 2 Faculty of Health and Wellness",
            ),
            at(0, "plain text", 490., 498., "* yangm28@example.net"),
            at(0, "plain text", 475., 485., "Received: 27 March 2025"),
            at(0, "title", 453., 463., "Abstract"),
            at(0, "plain text", 310., 410., TEXT),
            at(0, "plain text", 200., 300., "Shanxi University, Taiyuan"),
        ];
        assert_eq!(
            find(&doc),
            [false, false, true, true, true, false, false, false, false]
        );
    }

    #[test]
    fn follows_a_cover_to_the_second_page() {
        let doc = [
            at(0, "title", 468., 544., "Reducing Prescription Errors"),
            at(
                0,
                "plain text",
                377.,
                407.,
                "Xiaodan Shao\nNanyang Business School",
            ),
            at(0, "plain text", 283., 310., "Arnab Majumdar\nHealthPlix"),
            at(
                0,
                "plain text",
                200.,
                214.,
                "Business School Research Paper",
            ),
            at(1, "title", 696., 709., "Reducing Prescription Errors"),
            at(
                1,
                "plain text",
                671.,
                684.,
                "A Field Experiment in Healthcare Operations",
            ),
            at(
                1,
                "plain text",
                646.,
                659.,
                "Xiaodan Shao (xiaodan001@example.edu.sg)",
            ),
            at(1, "plain text", 610., 623., "Arnab Majumdar"),
            at(1, "title", 581., 589., "Abstract"),
            at(1, "plain text", 459., 567., TEXT),
        ];
        assert_eq!(
            find(&doc),
            [
                false, true, true, false, false, false, true, true, false, false
            ]
        );
    }

    #[test]
    fn keeps_affiliations_in_footnotes_and_names_in_page_heads() {
        let doc = [
            at(0, "title", 700., 730., "Boron nitride stabilizes diodes"),
            at(
                0,
                "plain text",
                660.,
                680.,
                "Jindi Wang1, Hongdan Ren1 and Bo Cai2",
            ),
            at(0, "plain text", 400., 600., TEXT),
            at(
                0,
                "abandon",
                49.,
                79.,
                "1Key Laboratory of Materials Physics, School of Physics, Zhengzhou University, Zhengzhou 450052, China. e-mail: wang@example.cn",
            ),
            at(
                0,
                "abandon",
                30.,
                45.,
                "A full list of affiliations appears at the end of the paper. e-mail: wang@example.cn",
            ),
            at(1, "abandon", 736., 746., "JindiWang, H. Ren, andBo Cai"),
            at(1, "abandon", 736., 746., "Boron Nitride Diodes"),
        ];
        assert_eq!(find(&doc), [false, true, false, true, false, true, false]);
    }

    #[test]
    fn leaves_other_text_alone() {
        let doc = [
            at(0, "title", 700., 730., "Attention"),
            at(0, "title", 670., 690., "Large Language Models"),
            at(0, "plain text", 650., 660., "Original Investigation"),
            at(0, "plain text", 400., 600., TEXT),
            at(
                3,
                "plain text",
                400.,
                600.,
                "1. The University Hospital is the largest school of its kind, and we have data from the Department of Surgery that was collected by the Institute.",
            ),
            at(
                3,
                "table_caption",
                300.,
                310.,
                "1 University Hospital, 2 College Hospital, 3 Department of Surgery",
            ),
        ];
        assert_eq!(find(&doc), [false; 6]);
    }

    #[test]
    fn keeps_names_with_a_study_group_and_an_open_university() {
        let doc = [
            at(0, "title", 700., 730., "Early vitrectomy"),
            at(
                0,
                "plain text",
                660.,
                690.,
                "Mahiul Muqit1,2, Carlos Pavesio1, Yanzhong Wang3, Stephen Cobb4, Intravitreal Antibiotics for Endophthalmitis Study Group & James Bainbridge1",
            ),
            at(
                0,
                "plain text",
                620.,
                650.,
                "Akihito Kato,1 1Division of Natural Sciences, The Open University of Japan, Chiba, Japan (Dated: September 9, 2026)",
            ),
            at(0, "plain text", 400., 600., TEXT),
        ];
        assert_eq!(find(&doc), [false, true, true, false]);
    }

    #[test]
    fn needs_a_title() {
        let doc = [at(0, "plain text", 700., 730., "Mei Yang, Jingjing Wang")];
        assert_eq!(find(&doc), [false]);
    }
}
