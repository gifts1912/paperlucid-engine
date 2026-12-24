//! Keeps an inline formula in one piece.
//!
//! The character classifier only recognises the unmistakable parts of a formula: operators, Greek
//! letters, subscripts, and glyphs in a mathematics font. Many papers set variables in the italic
//! text font, so `f_{i,t}(x̄_t)` used to become a dozen fragments with ordinary letters between
//! them, and typesetting lost accents, fraction bars and subscripts. Here every unmistakable part
//! grows over the neighbouring variables, brackets and operators, and the whole expression is
//! replayed exactly as it was drawn.

/// What the grouping needs to know about one character of a line, in stream order.
#[derive(Clone, Debug)]
pub struct Glyph {
    pub text: String,
    pub x: f64,
    pub x2: f64,
    /// Bottom of the character box; equal for all characters on one baseline.
    pub y: f64,
    pub size: f64,
    pub italic: bool,
    /// Classified as part of a formula.
    pub formula: bool,
    /// Unmistakably mathematical, as opposed to a digit or a bracket in the text font.
    pub strong: bool,
}

const GLUED: f64 = 0.15;
const LINKED: f64 = 0.6;
/// Justified lines stretch the space around an operator more than any other space.
const STRETCHED: f64 = 1.1;
/// TeX puts a thin space (0.167em) after a comma inside a formula and a word space (0.25em or
/// more) after a comma in a sentence.
pub const SENTENCE_COMMA_GAP: f64 = 0.24;

const FUNCTIONS: &[&str] = &[
    "arccos", "arcsin", "arctan", "arg", "argmax", "argmin", "cos", "cosh", "cot", "cov", "Cov",
    "Corr", "deg", "det", "diag", "dim", "dist", "div", "erf", "exp", "Exp", "gcd", "grad", "Hom",
    "Im", "inf", "ker", "KL", "lim", "liminf", "limsup", "ln", "log", "Log", "logit", "max", "min",
    "mod", "Pr", "prox", "rank", "Re", "relu", "ReLU", "sgn", "sign", "sin", "sinh", "softmax",
    "span", "std", "sup", "supp", "tan", "tanh", "Tr", "tr", "Var", "var", "vec", "vol",
];

pub fn is_spacing_accent(text: &str) -> bool {
    combining_accent(text).is_some()
}

/// The combining form of an accent that TeX fonts draw as a separate glyph.
pub fn combining_accent(text: &str) -> Option<char> {
    Some(match text {
        "`" | "\u{2cb}" => '\u{300}',
        "\u{b4}" | "\u{2ca}" => '\u{301}',
        "^" | "\u{2c6}" => '\u{302}',
        "~" | "\u{2dc}" => '\u{303}',
        "\u{af}" | "\u{2c9}" => '\u{304}',
        "\u{2d8}" => '\u{306}',
        "\u{2d9}" => '\u{307}',
        "\u{a8}" => '\u{308}',
        "\u{2da}" | "\u{b0}" => '\u{30a}',
        "\u{2dd}" => '\u{30b}',
        "\u{2c7}" => '\u{30c}',
        "\u{b8}" => '\u{327}',
        _ => return None,
    })
}

fn is_letter(text: &str) -> bool {
    !text.is_empty() && text.chars().all(char::is_alphabetic)
}

fn is_open(text: &str) -> bool {
    matches!(text, "(" | "[" | "{" | "⟨" | "〈")
}

fn is_close(text: &str) -> bool {
    matches!(text, ")" | "]" | "}" | "⟩" | "〉")
}

/// Relations and binary operators. A hyphen or a dash is not one of them.
pub fn is_operator(text: &str) -> bool {
    let mut chars = text.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return false;
    };
    matches!(
        c,
        '=' | '<' | '>' | '+' | '±' | '×' | '÷' | '·' | '∗' | '−' | '¬' | '~'
    ) || matches!(c as u32, 0x2190..=0x21ff | 0x2200..=0x22ff | 0x27f5..=0x27ff | 0x2a7d..=0x2aff)
}

/// Whether the next character starts a new printed line.
pub fn starts_new_line(x: f64, y: f64, next_x: f64, next_y: f64, size: f64) -> bool {
    next_x < x - 3. * size && (y - next_y).abs() > 0.9 * size
}

struct Line<'a> {
    glyphs: Vec<&'a Glyph>,
    /// Horizontal distance to the next character in units of the text size; infinite at the end
    /// of a printed line.
    gaps: Vec<f64>,
    /// Letters that belong to an ordinary word.
    prose: Vec<bool>,
    base: f64,
}

impl Line<'_> {
    fn full_size(&self, k: usize) -> bool {
        self.glyphs[k].size > 0.85 * self.base
    }

    fn colon_equals(&self, k: usize) -> bool {
        k + 1 < self.glyphs.len()
            && self.glyphs[k].text == ":"
            && self.glyphs[k + 1].text == "="
            && self.gaps[k] < LINKED
    }

    /// How far apart character `k` and the next one may be inside one formula.
    fn reach(&self, k: usize) -> f64 {
        if is_operator(&self.glyphs[k].text) || is_operator(&self.glyphs[k + 1].text) {
            STRETCHED
        } else {
            LINKED
        }
    }

    fn token_end(&self, mut k: usize) -> usize {
        while k + 1 < self.glyphs.len() && self.gaps[k] < GLUED {
            k += 1;
        }
        k
    }

    fn token_start(&self, mut k: usize) -> usize {
        while k > 0 && self.gaps[k - 1] < GLUED {
            k -= 1;
        }
        k
    }

    fn unmatched_open(&self, start: usize, end: usize) -> bool {
        let mut depth = 0i32;
        for k in start..=end {
            if is_open(&self.glyphs[k].text) {
                depth += 1;
            } else if is_close(&self.glyphs[k].text) && depth > 0 {
                depth -= 1;
            }
        }
        depth > 0
    }

    /// `a`, `A` and `I` standing alone in the upright font are words.
    fn lone_word(&self, start: usize, end: usize) -> bool {
        start == end
            && !self.glyphs[start].italic
            && !self.glyphs[start].formula
            && matches!(self.glyphs[start].text.as_str(), "a" | "A" | "I")
    }

    fn grow_right(&self, start: usize, end: usize) -> Option<usize> {
        let next = end + 1;
        if next >= self.glyphs.len() {
            return None;
        }
        let operator = is_operator(&self.glyphs[end].text);
        if self.gaps[end] >= self.reach(end) {
            return None;
        }
        let token_end = self.token_end(next);
        let last = (next..=token_end).take_while(|&k| !self.prose[k]).last()?;
        if self.gaps[end] < GLUED {
            return Some(last);
        }
        let (a, b) = (self.glyphs[end], self.glyphs[next]);
        let linked = operator
            || is_operator(&b.text)
            || self.unmatched_open(start, end)
            || self.colon_equals(next)
            // The thin space after a big operator with limits, or before a subscript.
            || ((!self.full_size(end) || !self.full_size(next))
                && self.gaps[end] < SENTENCE_COMMA_GAP)
            || (matches!(a.text.as_str(), "," | "." | ";") && self.gaps[end] < SENTENCE_COMMA_GAP);
        // `= x-axis` is not a formula, `= 3.12nm` is one followed by a unit.
        let whole = last == token_end
            || self.glyphs[last].text.chars().all(|c| c.is_ascii_digit())
            || self.glyphs[last].strong;
        (linked && whole && (operator || !self.lone_word(next, last))).then_some(last)
    }

    fn grow_left(&self, start: usize) -> Option<usize> {
        let previous = start.checked_sub(1)?;
        if self.gaps[previous] >= self.reach(previous) {
            return None;
        }
        let token_start = self.token_start(previous);
        let first = (token_start..=previous)
            .rev()
            .take_while(|&k| !self.prose[k])
            .last()?;
        if self.gaps[previous] < GLUED {
            return Some(first);
        }
        let (a, b) = (self.glyphs[previous], self.glyphs[start]);
        let operator = is_operator(&b.text);
        let linked = operator
            || is_operator(&a.text)
            || self.unmatched_open(first, previous)
            || self.colon_equals(previous)
            || (matches!(a.text.as_str(), "," | ".") && self.gaps[previous] < SENTENCE_COMMA_GAP);
        let whole = first == token_start || self.glyphs[first].strong;
        (linked && whole && (operator || !self.lone_word(first, previous))).then_some(first)
    }

    /// Gives sentence punctuation and unpaired brackets at either end back to the text.
    fn trim(&self, mut start: usize, mut end: usize) -> Option<(usize, usize)> {
        let punctuation = |k: usize| {
            self.full_size(k)
                && !self.colon_equals(k)
                && matches!(
                    self.glyphs[k].text.as_str(),
                    "," | "." | ";" | ":" | "-" | "–" | "—" | "'" | "’" | "“" | "”" | "?" | "/"
                )
        };
        loop {
            if punctuation(start)
                || (is_close(&self.glyphs[start].text) && self.full_size(start))
                || (is_open(&self.glyphs[start].text)
                    && self.full_size(start)
                    && !self.closes(start, end))
            {
                if start == end {
                    return None;
                }
                start += 1;
            } else if punctuation(end)
                || (is_open(&self.glyphs[end].text) && self.full_size(end))
                || (matches!(self.glyphs[end].text.as_str(), ")" | "]" | "}")
                    && self.full_size(end)
                    && !self.opens(start, end))
            {
                if start == end {
                    return None;
                }
                end -= 1;
            } else {
                return Some((start, end));
            }
        }
    }

    fn closes(&self, start: usize, end: usize) -> bool {
        let mut depth = 0i32;
        for k in start..=end {
            if is_open(&self.glyphs[k].text) {
                depth += 1;
            } else if is_close(&self.glyphs[k].text) {
                depth -= 1;
                if depth == 0 {
                    return true;
                }
            }
        }
        false
    }

    fn opens(&self, start: usize, end: usize) -> bool {
        let mut depth = 0i32;
        for k in (start..=end).rev() {
            if is_close(&self.glyphs[k].text) {
                depth += 1;
            } else if is_open(&self.glyphs[k].text) {
                depth -= 1;
                if depth == 0 {
                    return true;
                }
            }
        }
        false
    }
}

fn dominant_size(glyphs: &[&Glyph]) -> f64 {
    let mut counts: Vec<(f64, usize)> = Vec::new();
    for glyph in glyphs {
        match counts
            .iter_mut()
            .find(|(size, _)| (size - glyph.size).abs() < 0.05)
        {
            Some((_, count)) => *count += 1,
            None => counts.push((glyph.size, 1)),
        }
    }
    // Subscripts can outnumber the text in a short line, so a larger size wins from one third.
    let most = counts.iter().map(|(_, count)| *count).max().unwrap_or(0);
    counts
        .iter()
        .filter(|(_, count)| count * 3 >= most)
        .map(|(size, _)| *size)
        .fold(0., f64::max)
}

/// Returns, for every glyph, whether it belongs to a formula.
pub fn group(glyphs: &[Glyph]) -> Vec<bool> {
    let mut tags: Vec<bool> = glyphs.iter().map(|g| g.formula).collect();
    let solid: Vec<usize> = (0..glyphs.len())
        .filter(|&k| !glyphs[k].text.trim().is_empty())
        .collect();
    if !solid.iter().any(|&k| glyphs[k].strong) {
        return tags;
    }
    let items: Vec<&Glyph> = solid.iter().map(|&k| &glyphs[k]).collect();
    let base = dominant_size(&items);
    if !(base > 0.) {
        return tags;
    }
    let mut gaps = vec![f64::INFINITY; items.len()];
    for k in 0..items.len() - 1 {
        let (a, b) = (items[k], items[k + 1]);
        if !starts_new_line(a.x, a.y, b.x, b.y, base) {
            gaps[k] = (b.x - a.x2) / base;
        }
    }
    let mut prose = vec![false; items.len()];
    let mut k = 0;
    while k < items.len() {
        if items[k].formula || !is_letter(&items[k].text) {
            k += 1;
            continue;
        }
        let first = k;
        let mut word = items[k].text.clone();
        while k + 1 < items.len()
            && gaps[k] < GLUED
            && (items[k].size - items[k + 1].size).abs() < 0.1 * base
            && (items[k].y - items[k + 1].y).abs() < 0.1 * base
            && !items[k + 1].formula
            && is_letter(&items[k + 1].text)
        {
            k += 1;
            word.push_str(&items[k].text);
        }
        if word.chars().count() > 1 && !FUNCTIONS.contains(&word.as_str()) {
            prose[first..=k].fill(true);
        }
        k += 1;
    }
    let line = Line {
        glyphs: items,
        gaps,
        prose,
        base,
    };

    let mut cluster: Vec<usize> = vec![0; line.glyphs.len()];
    let mut clusters = 0;
    let mut k = 0;
    while k < line.glyphs.len() {
        if !line.glyphs[k].strong {
            k += 1;
            continue;
        }
        let (mut start, mut end) = (k, k);
        loop {
            let before = (start, end);
            if let Some(last) = line.grow_right(start, end) {
                end = last;
            }
            if let Some(first) = line.grow_left(start)
                && (first..start).all(|j| cluster[j] == 0)
            {
                start = first;
            }
            if before == (start, end) {
                break;
            }
        }
        k = end + 1;
        let Some((from, to)) = line.trim(start, end) else {
            continue;
        };
        clusters += 1;
        cluster[from..=to].fill(clusters);
        for j in (start..from).chain(to + 1..=end) {
            // Punctuation inside a detected formula box belongs to the sentence too.
            tags[solid[j]] = false;
        }
        for j in from..=to {
            tags[solid[j]] = true;
        }
    }

    for pair in 0..solid.len().saturating_sub(1) {
        for between in solid[pair] + 1..solid[pair + 1] {
            tags[between] = tags[solid[pair]]
                && tags[solid[pair + 1]]
                && (cluster[pair] == cluster[pair + 1])
                && (cluster[pair] != 0 || glyphs[between].formula);
        }
    }
    if let Some(&last) = solid.last() {
        for tag in &mut tags[last + 1..] {
            *tag = false;
        }
    }
    tags
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a line: `_` makes the next character a subscript, a space is a word gap, `~` a
    /// mathematical space; italic letters are the ones between `$`.
    fn line(source: &str) -> Vec<Glyph> {
        let (mut x, mut sub, mut italic) = (0., false, false);
        let mut out: Vec<Glyph> = Vec::new();
        for c in source.chars() {
            match c {
                ' ' => x += 3.,
                '~' => x += 2.5,
                '$' => italic = !italic,
                '_' => sub = true,
                _ => {
                    let size = if sub { 7. } else { 10. };
                    let width = size * 0.5;
                    let greek = ('\u{370}'..'\u{400}').contains(&c);
                    let strong = sub || greek || is_operator(&c.to_string()) || c == '¯';
                    let x0 = if c == '¯' { x } else { x };
                    out.push(Glyph {
                        text: c.to_string(),
                        x: x0,
                        x2: x0 + width,
                        y: if sub { -2. } else { 0. },
                        size,
                        italic,
                        formula: strong || c.is_ascii_digit() || matches!(c, '[' | ']'),
                        strong,
                    });
                    if c != '¯' {
                        x += width;
                    }
                    sub = false;
                }
            }
        }
        out
    }

    fn formulas(source: &str) -> Vec<String> {
        let glyphs = line(source);
        let tags = group(&glyphs);
        let mut out: Vec<String> = Vec::new();
        let mut open = false;
        for (glyph, tag) in glyphs.iter().zip(tags) {
            if tag {
                if !open {
                    out.push(String::new());
                }
                out.last_mut().unwrap().push_str(&glyph.text);
            }
            open = tag;
        }
        out
    }

    #[test]
    fn keeps_an_expression_whole() {
        assert_eq!(formulas("subtract $f$_t($¯x$_t) and"), ["ft(¯xt)"]);
        assert_eq!(
            formulas("both $f$_i_,_t($x$_i_,_t)~−~$f$_t($x$). Next"),
            ["fi,t(xi,t)−ft(x)"]
        );
        assert_eq!(formulas("so ($μ$~=~0 in the case"), ["μ=0"]);
        assert_eq!(formulas("for σ~∈~[0,1) yields"), ["σ∈[0,1)"]);
        assert_eq!(formulas("where n~=~5 mice"), ["n=5"]);
        assert_eq!(formulas("Let σ~:~=~$W$_2 and"), ["σ:=W2"]);
    }

    #[test]
    fn leaves_sentences_alone() {
        assert_eq!(formulas("the method_1 of TGF-β in a cell"), ["1", "β"]);
        assert_eq!(formulas("choose $x$_i, a point"), ["xi"]);
        assert_eq!(formulas("in 2020 a 3D scan [12] of"), ["2020", "3", "[12]"]);
        assert_eq!(formulas("$x$_i-dependent"), ["xi"]);
    }
}
