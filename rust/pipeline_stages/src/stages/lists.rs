//! Finds the items of numbered and dashed lists, so that each item becomes its own paragraph.
//!
//! Lines that merely wrap at a number, such as `(2) and (3)` or `2.16 %`, are not items: a list
//! needs consecutive numbers at the same left edge, each after a finished line.

use regex::Regex;
use std::sync::LazyLock;

static MARKER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\s*(?:(\d{1,2})\.|(\d{1,2})\)|\((\d{1,2})\)|\(([a-z])\)|([a-z])\)|\(([ivx]{1,5})\)|([ivx]{1,5})\))\s*[^\s\d.,;:)]",
    )
    .expect("literal list marker regex")
});
static DASH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*[-–—−*](?:\s+[^\s\d]|[A-Z])").expect("literal dash regex"));

/// One printed line of a paragraph.
#[derive(Clone, Debug)]
pub struct ListLine {
    pub text: String,
    pub x: f64,
    pub x2: f64,
}

/// `(style, number)` for each way to read the marker of a line. `(i)` is a letter and a roman.
fn numbers(text: &str) -> Vec<(usize, u32)> {
    let mut out = Vec::new();
    let Some(parts) = MARKER.captures(text) else {
        return out;
    };
    for style in 1..=7 {
        let Some(value) = parts.get(style).map(|m| m.as_str()) else {
            continue;
        };
        match style {
            1..=3 => out.push((style, value.parse().unwrap_or(0))),
            4 | 5 => {
                out.push((style, value.as_bytes()[0] as u32));
                out.extend(roman(value).map(|n| (style + 2, n)));
            }
            _ => out.extend(roman(value).map(|n| (style, n))),
        }
    }
    out
}

fn roman(text: &str) -> Option<u32> {
    const NUMERALS: [&str; 12] = [
        "i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix", "x", "xi", "xii",
    ];
    let at = NUMERALS.iter().position(|n| *n == text)?;
    Some(at as u32 + 1)
}

/// Returns the lines at which a new paragraph starts, in ascending order.
pub fn breaks(lines: &[ListLine]) -> Vec<usize> {
    let right = lines.iter().map(|l| l.x2).fold(f64::NEG_INFINITY, f64::max);
    let left = lines.iter().map(|l| l.x).fold(f64::INFINITY, f64::min);
    // The line before an item is finished: it ends a clause or stops short of the right edge.
    let finished = |i: usize| {
        let Some(previous) = i.checked_sub(1).map(|p| &lines[p]) else {
            return true;
        };
        let text = previous.text.trim_end();
        previous.x2 < right - 0.12 * (right - left)
            || text.ends_with(['.', ';', ':', ',', '?', '!', '。', '；', '：'])
            || text.ends_with(" and")
            || text.ends_with(" or")
    };
    let mut start = vec![false; lines.len()];
    let marked: Vec<Vec<(usize, u32)>> = lines.iter().map(|l| numbers(&l.text)).collect();
    let mut runs: Vec<Vec<usize>> = Vec::new();
    for first in 0..lines.len() {
        for &(style, number) in &marked[first] {
            let mut run = vec![first];
            let mut expected = number + 1;
            for next in first + 1..lines.len() {
                // Numerals are often aligned at their right edge.
                if marked[next].contains(&(style, expected))
                    && (lines[next].x - lines[first].x).abs() < 9.
                    && finished(next)
                {
                    run.push(next);
                    expected += 1;
                }
            }
            if run.len() >= 2 && finished(first) {
                runs.push(run);
            }
        }
    }
    let dashes: Vec<usize> = (0..lines.len())
        .filter(|&i| DASH.is_match(&lines[i].text) && finished(i))
        .collect();
    for &first in &dashes {
        let run: Vec<usize> = dashes
            .iter()
            .copied()
            .filter(|&i| i >= first && (lines[i].x - lines[first].x).abs() < 2.)
            .collect();
        if run.len() >= 2 {
            runs.push(run);
        }
    }
    for run in runs {
        for &i in &run {
            start[i] = true;
        }
        // With hanging items, a line back at the edge of the markers is no longer in the list.
        let (first, last) = (run[0], run[run.len() - 1]);
        let edge = run
            .iter()
            .map(|&i| lines[i].x)
            .fold(f64::INFINITY, f64::min);
        let inner: Vec<usize> = (first..last)
            .filter(|i| !start[*i] && !run.contains(i))
            .collect();
        if !inner.is_empty() && inner.iter().all(|&i| lines[i].x > edge + 4.) {
            if let Some(after) = (last + 1..lines.len()).find(|&i| lines[i].x < edge + 2.) {
                start[after] |= finished(after);
            }
        }
    }
    (1..lines.len()).filter(|&i| start[i]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(values: &[(f64, f64, &str)]) -> Vec<ListLine> {
        values
            .iter()
            .map(|(x, x2, text)| ListLine {
                text: (*text).into(),
                x: *x,
                x2: *x2,
            })
            .collect()
    }

    #[test]
    fn splits_numbered_roman_and_dashed_lists() {
        let numbered = lines(&[
            (50., 290., "The rules have two parts:"),
            (54., 296., "1. Matcher: an algebraic pattern that matches"),
            (62., 296., "the nodes it can perform."),
            (54., 296., "2. Applier: a mapping of the node"),
            (62., 150., "to hardware."),
            (54., 296., "Both parts are written by hand."),
        ]);
        assert_eq!(breaks(&numbered), [1, 3, 5]);
        let roman = lines(&[
            (53., 524., "(i) (Attainment) For every D there is one."),
            (50., 462., "(ii) (Capacity) The optimal selection."),
            (48., 430., "(iii) (Integrability) The expectation."),
        ]);
        assert_eq!(breaks(&roman), [1, 2]);
        let dashed = lines(&[
            (75., 480., "- Before: did A occur before B?"),
            (75., 465., "-After: did A occur after B?"),
        ]);
        assert_eq!(breaks(&dashed), [1]);
    }

    #[test]
    fn leaves_wrapped_numbers_in_their_sentence() {
        let wrapped = lines(&[
            (72., 540., "The estimates in Columns (3)-"),
            (72., 540., "(4) similarly show no significant change and"),
            (72., 540., "(5) reports the same for the sample with"),
            (72., 540., "2.16 %), while we do not"),
            (72., 300., "- 0.200 when including it"),
        ]);
        assert!(breaks(&wrapped).is_empty());
    }
}
