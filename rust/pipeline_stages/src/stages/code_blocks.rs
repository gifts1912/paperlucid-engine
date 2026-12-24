//! Finds program listings and numbered algorithms, which stay exactly as printed.
//!
//! Joining their lines into a paragraph destroys them, and translating keywords or identifiers
//! makes them wrong.

use babeldoc_ir::BoundingBox;
use regex::Regex;
use std::sync::LazyLock;

static NUMBERED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d{1,3})\s*([:：]?)\s*(.*)$").expect("literal numbered line regex")
});
static STATEMENT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(for|foreach|while|if|else|elif|return|end|endfor|endif|endwhile|repeat|until|inputs?|outputs?|require|ensure|function|procedure|def|initiali[sz]e|break|continue|parfor|do)\b",
    )
    .expect("literal statement regex")
});
static MONOSPACE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(mono|courier|cmtt|lmtt|sftt|ectt|txtt|consol|menlo|monaco|inconsol|typewriter|sourcecode|firacode|hack-|letgoth|andale)",
    )
    .expect("literal monospace font regex")
});

pub fn is_monospace_font(name: &str) -> bool {
    MONOSPACE.is_match(name)
}

/// One printed line of a paragraph.
#[derive(Clone, Debug)]
pub struct CodeLine {
    pub paragraph: usize,
    pub text: String,
    pub bounding_box: BoundingBox,
    pub glyphs: usize,
    pub monospace: usize,
}

fn symbols(text: &str) -> usize {
    text.chars()
        .filter(|c| "(){}[]=;_<>#/\\|&*+\"".contains(*c))
        .count()
}

fn overlap_x(a: &BoundingBox, b: &BoundingBox) -> bool {
    a.x < b.x2 && b.x < a.x2
}

/// Marks the paragraphs of `lines` that are code. `rules` are long horizontal rules on the page.
pub fn find(paragraphs: usize, lines: &[CodeLine], rules: &[BoundingBox]) -> Vec<bool> {
    let mut code = vec![false; paragraphs];
    listings(lines, &mut code);
    algorithms(lines, rules, &mut code);
    code
}

fn listings(lines: &[CodeLine], code: &mut [bool]) {
    let glyphs: usize = lines.iter().map(|l| l.glyphs).sum();
    let monospace: usize = lines.iter().map(|l| l.monospace).sum();
    // A manuscript typed in a monospace font is not a program.
    if monospace == 0 || monospace * 10 > glyphs * 7 {
        return;
    }
    let mut candidate = vec![None::<BoundingBox>; code.len()];
    for (paragraph, mark) in code.iter_mut().enumerate() {
        let own: Vec<&CodeLine> = lines.iter().filter(|l| l.paragraph == paragraph).collect();
        let glyphs: usize = own.iter().map(|l| l.glyphs).sum();
        let monospace: usize = own.iter().map(|l| l.monospace).sum();
        if glyphs < 4 || monospace * 10 < glyphs * 6 {
            continue;
        }
        let mut b = own[0].bounding_box;
        for line in &own[1..] {
            let c = line.bounding_box;
            b = BoundingBox {
                x: b.x.min(c.x),
                y: b.y.min(c.y),
                x2: b.x2.max(c.x2),
                y2: b.y2.max(c.y2),
            };
        }
        candidate[paragraph] = Some(b);
        let numbered = own.iter().filter(|l| NUMBERED.is_match(&l.text)).count();
        let signs: usize = own.iter().map(|l| symbols(&l.text)).sum();
        *mark = glyphs >= 8 && (signs * 20 >= glyphs || numbered >= 3);
    }
    // Comments and blank-looking lines between code lines belong to the listing.
    loop {
        let mut changed = false;
        for i in 0..code.len() {
            let (false, Some(a)) = (code[i], candidate[i]) else {
                continue;
            };
            let near = (0..code.len()).any(|j| {
                code[j]
                    && candidate[j].is_some_and(|b| {
                        let gap = (a.y - b.y2).max(b.y - a.y2);
                        overlap_x(&a, &b) && gap < 1.5 * (a.y2 - a.y).min(14.)
                    })
            });
            if near {
                code[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

fn algorithms(lines: &[CodeLine], rules: &[BoundingBox], code: &mut [bool]) {
    struct Numbered<'a> {
        number: u32,
        colon: bool,
        statement: bool,
        line: &'a CodeLine,
    }
    let mut numbered: Vec<Numbered<'_>> = lines
        .iter()
        .filter_map(|line| {
            let parts = NUMBERED.captures(&line.text)?;
            let rest = parts.get(3)?.as_str();
            if rest.starts_with(['.', ')', ',', '%', '-', '–']) {
                return None;
            }
            // The statement may be a separate paragraph on the same printed line.
            let middle = (line.bounding_box.y + line.bounding_box.y2) / 2.;
            let statement = STATEMENT.is_match(rest)
                || (rest.is_empty()
                    && lines.iter().any(|other| {
                        let b = other.bounding_box;
                        b.y < middle
                            && middle < b.y2
                            && b.x > line.bounding_box.x2
                            && b.x < line.bounding_box.x2 + 60.
                            && STATEMENT.is_match(&other.text)
                    }));
            Some(Numbered {
                number: parts[1].parse().ok()?,
                colon: !parts[2].is_empty(),
                statement,
                line,
            })
        })
        .collect();
    numbered.sort_by(|a, b| b.line.bounding_box.y2.total_cmp(&a.line.bounding_box.y2));

    let mut used = vec![false; numbered.len()];
    for first in 0..numbered.len() {
        if used[first] {
            continue;
        }
        let mut run = vec![first];
        for next in first + 1..numbered.len() {
            let last = &numbered[*run.last().unwrap()];
            let item = &numbered[next];
            let (a, b) = (last.line.bounding_box, item.line.bounding_box);
            if !used[next]
                && item.number == last.number + 1
                && item.colon == last.colon
                && (a.x - b.x).abs() < 14.
                && a.y - b.y2 < 60.
            {
                run.push(next);
            }
        }
        let statements = run.iter().filter(|&&i| numbered[i].statement).count();
        let enough = if numbered[first].colon {
            statements >= 1
        } else {
            statements >= 3 && statements * 10 >= run.len() * 3
        };
        if run.len() < 3 || !enough {
            continue;
        }
        for &i in &run {
            used[i] = true;
        }
        let mut area = numbered[first].line.bounding_box;
        for &i in &run {
            let b = numbered[i].line.bounding_box;
            area = BoundingBox {
                x: area.x.min(b.x),
                y: area.y.min(b.y),
                x2: area.x2.max(b.x2),
                y2: area.y2.max(b.y2),
            };
        }
        // The rules around an algorithm give its width and its end.
        let spans = |r: &&BoundingBox| r.x < area.x + 8. && r.x2 > area.x + 60.;
        if let Some(rule) = rules
            .iter()
            .filter(spans)
            .filter(|r| r.y >= area.y2 - 2. && r.y < area.y2 + 60.)
            .min_by(|a, b| a.y.total_cmp(&b.y))
        {
            area.x2 = area.x2.max(rule.x2);
        }
        if let Some(rule) = rules
            .iter()
            .filter(spans)
            .filter(|r| r.y <= area.y + 2. && r.y > area.y - 60.)
            .max_by(|a, b| a.y.total_cmp(&b.y))
        {
            area.x2 = area.x2.max(rule.x2);
            area.y = area.y.min(rule.y);
        }
        let mut inside = vec![(0usize, 0usize); code.len()];
        for line in lines {
            let b = line.bounding_box;
            let (x, y) = ((b.x + b.x2) / 2., (b.y + b.y2) / 2.);
            let entry = &mut inside[line.paragraph];
            entry.1 += 1;
            if x > area.x - 2. && x < area.x2 + 2. && y > area.y - 1. && y < area.y2 + 1. {
                entry.0 += 1;
            }
        }
        for (mark, (hits, total)) in code.iter_mut().zip(inside) {
            if hits > 0 && hits * 2 > total {
                *mark = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(paragraph: usize, x: f64, y: f64, text: &str, monospace: bool) -> CodeLine {
        let glyphs = text.chars().filter(|c| !c.is_whitespace()).count();
        CodeLine {
            paragraph,
            text: text.into(),
            bounding_box: BoundingBox {
                x,
                y,
                x2: x + 5. * text.len() as f64,
                y2: y + 9.,
            },
            glyphs,
            monospace: if monospace { glyphs } else { 0 },
        }
    }

    #[test]
    fn finds_listings_and_algorithms() {
        let lines = [
            at(
                0,
                50.,
                700.,
                "This sentence introduces the solver and is long enough to dominate the page of text.",
                false,
            ),
            at(1, 50., 680., "def solve(graph):", true),
            at(2, 50., 669., "walk over every node", true),
            at(3, 50., 658., "return best[node]", true),
            at(4, 50., 600., "1: Input: feasible set", false),
            at(5, 62., 589., "matrix W", false),
            at(6, 50., 578., "2: for t = 1 to T do", false),
            at(7, 50., 567., "3: observe the loss", false),
            at(8, 50., 520., "The text goes on after the algorithm.", false),
        ];
        assert_eq!(
            find(9, &lines, &[]),
            [false, true, true, true, true, true, true, true, false]
        );
    }

    #[test]
    fn ignores_lists_and_line_numbers() {
        let lines = [
            at(0, 50., 700., "1. Input data are collected", false),
            at(1, 50., 690., "2. For each patient we", false),
            at(2, 50., 680., "3. Return visits", false),
            at(3, 20., 600., "1 We study a model of growth", false),
            at(4, 20., 590., "2 if the rate is constant and", false),
            at(5, 20., 580., "3 the cells divide", false),
        ];
        assert!(find(6, &lines, &[]).iter().all(|c| !c));
    }
}
