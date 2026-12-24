//! Finds the lines of text that stand inside a table or a figure.

use babeldoc_ir::{BoundingBox, StylesAndFormulasLayoutRegion};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Region {
    /// The number of the table on its page, and the place of the line in points from the top
    /// left corner of the table.
    Table {
        number: usize,
        x: i64,
        y: i64,
    },
    Figure,
}

/// The label of single lines that belong to no paragraph, as in tables and figures.
const SINGLE_LINE: &str = "fallback_line";
const MARGIN: f64 = 3.0;

pub fn region_of(
    layouts: &[StylesAndFormulasLayoutRegion],
    label: Option<&str>,
    line: Option<BoundingBox>,
    text: &str,
) -> Option<Region> {
    let regions = layouts
        .iter()
        .map(|region| (region.class_name().as_str(), *region.bounding_box()));
    find(regions, label, line, text)
}

fn find<'a>(
    regions: impl Iterator<Item = (&'a str, BoundingBox)> + Clone,
    label: Option<&str>,
    line: Option<BoundingBox>,
    text: &str,
) -> Option<Region> {
    let line = line.filter(|_| label == Some(SINGLE_LINE))?;
    let (x, y) = ((line.x + line.x2) / 2.0, (line.y + line.y2) / 2.0);
    let holds = |b: &BoundingBox| {
        (b.x - MARGIN..=b.x2 + MARGIN).contains(&x) && (b.y - MARGIN..=b.y2 + MARGIN).contains(&y)
    };
    let table = regions
        .clone()
        .enumerate()
        .find(|(_, (class, b))| *class == "table" && holds(b));
    if let Some((number, (_, b))) = table {
        return Some(Region::Table {
            number,
            x: (line.x - b.x).round() as i64,
            y: (b.y2 - line.y2).round() as i64,
        });
    }
    let in_figure = regions
        .into_iter()
        .any(|(class, b)| class == "figure" && holds(&b));
    (in_figure && !is_part_caption(text)).then_some(Region::Figure)
}

/// "(a) Results on the test set" under a part of a figure is a caption, not a label.
fn is_part_caption(text: &str) -> bool {
    let text = crate::stages::typesetting::without_placeholders(text);
    let mut rest = text.trim_start().chars();
    rest.next() == Some('(')
        && rest.next().is_some_and(char::is_alphabetic)
        && rest.next() == Some(')')
        && rest.filter(|c| c.is_alphabetic()).count() >= 3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(x: f64, y: f64, x2: f64, y2: f64) -> BoundingBox {
        BoundingBox { x, y, x2, y2 }
    }

    #[test]
    fn finds_the_table_or_figure_around_a_line() {
        let regions = [
            ("figure", area(0.0, 0.0, 300.0, 300.0)),
            ("table", area(50.0, 400.0, 300.0, 600.0)),
        ];
        let region = |label, line, text| find(regions.into_iter(), Some(label), Some(line), text);
        let (low, high) = (area(10.0, 10.0, 90.0, 20.0), area(60.0, 580.0, 90.0, 590.0));
        let table = Region::Table {
            number: 1,
            x: 10,
            y: 10,
        };
        assert_eq!(region("fallback_line", high, "Total"), Some(table));
        assert_eq!(
            region("fallback_line", low, "Time (s)"),
            Some(Region::Figure)
        );
        assert_eq!(region("fallback_line", low, "(b) Float cases"), None);
        assert_eq!(
            region("fallback_line", area(10.0, 700.0, 90.0, 710.0), "Total"),
            None
        );
        assert_eq!(region("plain text", low, "A paragraph"), None);
    }
}
