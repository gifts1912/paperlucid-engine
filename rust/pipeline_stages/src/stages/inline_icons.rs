//! Small drawings that stand between the words of a line, such as the ORCID sign or the
//! envelope behind the name of an author.
//!
//! The words move when the text is translated. Such a drawing used to stay in its place, on top
//! of other words. It becomes a formula, together with the raised number behind it, because
//! formulas take their drawings with them.
use babeldoc_ir::BoundingBox;

/// Largest distance to the word before the drawing, as a share of the letter height. A drawing
/// that only starts a line, such as a drawn bullet, already stands where the text begins.
const MAX_GAP: f64 = 0.6;
/// More drawings than this near one line are a chart.
pub const MAX_PARTS: usize = 200;

/// A letter as this module sees it.
#[derive(Clone, Copy)]
pub struct Letter {
    pub bounds: BoundingBox,
    pub space: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Piece {
    /// Letters `from..to`
    Text(usize, usize),
    /// Icons by index, and the letters `from..to` behind them that belong to them
    Icon(Vec<usize>, usize, usize),
}

fn width(b: &BoundingBox) -> f64 {
    b.x2 - b.x
}

fn height(b: &BoundingBox) -> f64 {
    b.y2 - b.y
}

pub fn union(a: &BoundingBox, b: &BoundingBox) -> BoundingBox {
    BoundingBox {
        x: a.x.min(b.x),
        y: a.y.min(b.y),
        x2: a.x2.max(b.x2),
        y2: a.y2.max(b.y2),
    }
}

/// Join the parts that touch each other: `(box of the icon, its parts)`, from left to right.
pub fn join_parts(parts: &[BoundingBox]) -> Vec<(BoundingBox, Vec<usize>)> {
    let mut icons: Vec<(BoundingBox, Vec<usize>)> = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let mut icon = (*part, vec![i]);
        loop {
            let near = |b: &BoundingBox| {
                b.x <= icon.0.x2 + 0.3
                    && icon.0.x <= b.x2 + 0.3
                    && b.y <= icon.0.y2 + 0.3
                    && icon.0.y <= b.y2 + 0.3
            };
            let Some(found) = icons.iter().position(|(b, _)| near(b)) else {
                break;
            };
            let (b, others) = icons.remove(found);
            icon.0 = union(&icon.0, &b);
            icon.1.extend(others);
        }
        icon.1.sort_unstable();
        icons.push(icon);
    }
    icons.sort_by(|a, b| a.0.x.total_cmp(&b.0.x));
    icons
}

/// Height of the letters before `end`; a raised number does not count.
fn letter_height(letters: &[Letter], end: usize) -> Option<f64> {
    letters[..end]
        .iter()
        .rev()
        .filter(|l| !l.space)
        .take(10)
        .map(|l| height(&l.bounds))
        .reduce(f64::max)
        .filter(|h| *h > 0.0)
}

/// Where the icon stands in the line: behind the letters `..n`.
fn position(letters: &[Letter], icon: &BoundingBox) -> Option<usize> {
    let middle = (icon.x + icon.x2) / 2.0;
    let before = |l: &Letter| (l.bounds.x + l.bounds.x2) / 2.0 < middle;
    let solid: Vec<usize> = (0..letters.len()).filter(|i| !letters[*i].space).collect();
    let n = solid.iter().take_while(|i| before(&letters[**i])).count();
    if n == 0 || solid[n..].iter().any(|i| before(&letters[*i])) {
        return None;
    }
    let previous = &letters[solid[n - 1]].bounds;
    let size = letter_height(letters, solid[n - 1] + 1)?;
    let (w, h, gap) = (width(icon), height(icon), icon.x - previous.x2);
    let line = letters[..=solid[n - 1]]
        .iter()
        .rev()
        .find(|l| !l.space && height(&l.bounds) > 0.9 * size)
        .map_or(*previous, |l| l.bounds);
    let y = (icon.y + icon.y2) / 2.0;
    let fits = (0.3 * size..=1.8 * size).contains(&w)
        && (0.35 * size..=1.3 * size).contains(&h)
        && (-0.1 * size..=MAX_GAP * size).contains(&gap)
        && line.y - 0.1 * size < y
        && y < line.y2 + 0.2 * size
        && solid
            .get(n)
            .is_none_or(|i| letters[*i].bounds.x >= icon.x2 - 0.1 * size);
    fits.then_some(solid[n - 1] + 1)
}

/// Cut a line at its icons. `None` when it has none.
pub fn split_line(letters: &[Letter], icons: &[BoundingBox]) -> Option<Vec<Piece>> {
    let mut found: Vec<(usize, usize)> = icons
        .iter()
        .enumerate()
        .filter_map(|(i, b)| position(letters, b).map(|at| (at, i)))
        .collect();
    if found.is_empty() {
        return None;
    }
    found.sort_by(|a, b| a.0.cmp(&b.0).then(icons[a.1].x.total_cmp(&icons[b.1].x)));
    let mut pieces = Vec::new();
    let (mut from, mut next) = (0, 0);
    while next < found.len() {
        let at = found[next].0;
        let size = letter_height(letters, at)?;
        if at > from {
            pieces.push(Piece::Text(from, at));
        }
        let (mut own, mut end, mut right) = (Vec::new(), at, f64::NEG_INFINITY);
        loop {
            // The next icon, when only letters of this group stand before it
            if let Some((_, i)) = found.get(next).filter(|(p, _)| *p <= end) {
                own.push(*i);
                right = right.max(icons[*i].x2);
                next += 1;
                continue;
            }
            // The raised number or sign behind it
            let Some(i) = (end..letters.len()).find(|i| !letters[*i].space) else {
                break;
            };
            let b = &letters[i].bounds;
            if height(b) < 0.85 * size && b.x - right < 0.25 * size {
                end = i + 1;
                right = right.max(b.x2);
            } else {
                break;
            }
        }
        pieces.push(Piece::Icon(own, at, end));
        from = end;
    }
    if from < letters.len() {
        pieces.push(Piece::Text(from, letters.len()));
    }
    Some(pieces)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b(x: f64, y: f64, x2: f64, y2: f64) -> BoundingBox {
        BoundingBox { x, y, x2, y2 }
    }

    /// Letters 5 wide and 10 high; `^` makes the next one raised, 3 wide; `_` is a hole of 9.
    fn line(text: &str) -> (Vec<Letter>, Vec<BoundingBox>) {
        let (mut x, mut raised) = (0.0, false);
        let (mut letters, mut holes) = (Vec::new(), Vec::new());
        for c in text.chars() {
            match c {
                '^' => raised = true,
                '_' => {
                    holes.push(b(x + 0.5, 1.0, x + 8.5, 9.0));
                    x += 9.0;
                }
                _ => {
                    let (w, y, h) = if raised {
                        (3.0, 5.0, 6.0)
                    } else {
                        (5.0, 0.0, 10.0)
                    };
                    raised = false;
                    letters.push(Letter {
                        bounds: b(x, y, x + w, y + h),
                        space: c == ' ',
                    });
                    x += w;
                }
            }
        }
        (letters, holes)
    }

    #[test]
    fn takes_the_icon_and_the_raised_number_behind_it() {
        let (letters, holes) = line("Cai_^2, Li");
        assert_eq!(
            split_line(&letters, &holes),
            Some(vec![
                Piece::Text(0, 3),
                Piece::Icon(vec![0], 3, 4),
                Piece::Text(4, 8)
            ])
        );
        // Two icons around the number, at the end of the line
        let (letters, holes) = line("Song_^1_");
        assert_eq!(
            split_line(&letters, &holes),
            Some(vec![Piece::Text(0, 4), Piece::Icon(vec![0, 1], 4, 5)])
        );
        // The number stands before the icon
        let (letters, holes) = line("Song^1_, Li");
        assert_eq!(
            split_line(&letters, &holes),
            Some(vec![
                Piece::Text(0, 5),
                Piece::Icon(vec![0], 5, 5),
                Piece::Text(5, 9)
            ])
        );
    }

    #[test]
    fn leaves_other_drawings_alone() {
        let (letters, holes) = line("_Cai");
        assert_eq!(split_line(&letters, &holes), None); // a drawn bullet
        let (letters, _) = line("Cai Li");
        for other in [
            b(0.0, 0.0, 30.0, 10.0),   // a frame around the words
            b(14.0, 0.0, 21.0, 0.5),   // a line
            b(5.0, 1.0, 13.0, 9.0),    // a mark on a letter
            b(60.0, 1.0, 68.0, 9.0),   // the box at the end of a proof
            b(31.0, 14.0, 39.0, 22.0), // on the line above
        ] {
            assert_eq!(split_line(&letters, &[other]), None);
        }
    }

    #[test]
    fn joins_the_parts_of_an_icon() {
        let parts = [
            b(0.0, 0.0, 8.0, 8.0),
            b(20.0, 0.0, 28.0, 8.0),
            b(2.0, 2.0, 3.0, 6.0),
        ];
        let icons = join_parts(&parts);
        assert_eq!(icons.len(), 2);
        assert_eq!(icons[0], (parts[0], vec![0, 2]));
    }
}
