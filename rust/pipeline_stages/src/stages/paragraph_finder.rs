//! Serial paragraph construction over `babeldoc-ir`.
use super::code_blocks::{self, CodeLine};
use super::front_matter;
use super::inline_math::{combining_accent, starts_new_line};
use super::lists::{self, ListLine};
use super::references::{self, Candidate};
use super::paragraph_finder_inputs::{DebugIdSource, ParagraphFinderInputs};
use super::tree_metrics::*;
use crate::shared::layout_helper::{
    self as lh, CharacterLike, HEIGHT_NOT_USFUL_CHAR_IN_CHAR, Layout, LayoutIndex, SPACE_REGEX,
    UnicodePart,
};
use crate::shared::style::{INDIGO, PaletteColor};
use crate::{StageContext, StageError};
use babeldoc_ir::{
    BoundingBox, DebugId, DebugRectangleGeometry, FontPool, GraphicOpPool, GraphicStateId,
    GraphicStatePool, LayoutId, LayoutParserIrDocument, LayoutParserIrPage,
    ParagraphFinderCharacter, ParagraphFinderCharacterPayload, ParagraphFinderDebugRectangle,
    ParagraphFinderIrDocument, ParagraphFinderIrPage, ParagraphFinderLayoutRegion,
    ParagraphFinderLine, ParagraphFinderParagraph, ParagraphFinderParagraphContent, ParagraphId,
    ParagraphLayoutRole, ParagraphOrigin, RenderOrder, RenderScope, StylePool, UnicodeDecodeStatus,
};
use log::{error, warn};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

const LOG_TARGET: &str = "babeldoc.format.pdf.document_il.midend.paragraph_finder";
static CID_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\(cid:\d+\)$").expect("literal CID regex"));
static DOTS_PATTERN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.{20,}").expect("literal dots regex"));

fn median(xs: &[f64]) -> f64 {
    match xs.len() {
        0 => 0.,
        n if n % 2 == 1 => xs[n / 2],
        n => (xs[n / 2 - 1] + xs[n / 2]) / 2.,
    }
}

fn python_space(c: char) -> bool {
    matches!(
        c as u32,
        0x09..=0x0d
            | 0x1c..=0x20
            | 0x85
            | 0xa0
            | 0x1680
            | 0x2000..=0x200a
            | 0x2028..=0x2029
            | 0x202f
            | 0x205f
            | 0x3000
    )
}

fn space(s: &str) -> bool {
    !s.is_empty() && s.chars().all(python_space)
}

fn id(ids: &mut dyn DebugIdSource) -> Result<String, StageError> {
    let id = ids.next_id()?;
    if id.len() != 5
        || !id
            .chars()
            .all(|c| "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz".contains(c))
    {
        return Err(StageError::failed(
            "injected debug ID must be five Base58 characters",
        ));
    }
    Ok(id)
}

fn char_visual(c: &ParagraphFinderCharacter) -> Result<BoundingBox, StageError> {
    need(c.char_visual_bbox(), "character.visual_bbox")
}

fn char_scope(c: &ParagraphFinderCharacter) -> Option<&RenderScope> {
    match c.payload() {
        ParagraphFinderCharacterPayload::SourceGlyph { scope, .. } => Some(scope),
        ParagraphFinderCharacterPayload::SyntheticSpace { .. } => None,
    }
}

fn is_skipped_cid_122_125(c: &ParagraphFinderCharacter) -> bool {
    match c.payload() {
        ParagraphFinderCharacterPayload::SourceGlyph { decode, .. } => match decode {
            UnicodeDecodeStatus::FallbackCid { cid } => matches!(cid, 122..=125),
            UnicodeDecodeStatus::Decoded { text } => {
                matches!(
                    text.as_str(),
                    "(cid:122)" | "(cid:123)" | "(cid:124)" | "(cid:125)"
                )
            }
        },
        ParagraphFinderCharacterPayload::SyntheticSpace { .. } => false,
    }
}

fn is_cid_character(c: &ParagraphFinderCharacter) -> bool {
    match c.payload() {
        ParagraphFinderCharacterPayload::SourceGlyph { decode, .. } => match decode {
            UnicodeDecodeStatus::FallbackCid { .. } => true,
            UnicodeDecodeStatus::Decoded { text } => CID_PATTERN.is_match(text),
        },
        ParagraphFinderCharacterPayload::SyntheticSpace { .. } => false,
    }
}

fn text_chars(cs: &[ParagraphFinderCharacter]) -> String {
    let mut out = String::new();
    for c in cs {
        if let Some(s) = c.char_unicode_cow() {
            out.push_str(&s);
        }
    }
    out
}

fn layout_role_from_label(label: &str) -> ParagraphLayoutRole {
    match label {
        "title" => ParagraphLayoutRole::Title,
        "text" | "plain text" | "paragraph_hybrid" => ParagraphLayoutRole::LlmBody,
        _ => ParagraphLayoutRole::OtherText {
            label: label.to_owned(),
        },
    }
}

/// Stage-local working paragraph before freezing into `ParagraphFinderParagraph`.
#[derive(Clone)]
struct WorkingParagraph {
    debug_id: String,
    layout_id: LayoutId,
    raw_layout_label: String,
    direct_chars: Vec<ParagraphFinderCharacter>,
    lines: Vec<ParagraphFinderLine>,
    bounding_box: Option<BoundingBox>,
    scope: RenderScope,
    unicode: Option<String>,
    vertical: bool,
    first_line_indent: bool,
    render_order: Option<i64>,
}

impl WorkingParagraph {
    fn all_chars(&self) -> Vec<&ParagraphFinderCharacter> {
        let mut out = Vec::new();
        for line in &self.lines {
            out.extend(line.characters().iter());
        }
        out.extend(self.direct_chars.iter());
        out
    }

    fn update(&mut self, unicode: bool) -> Result<(), StageError> {
        if self.lines.is_empty() && self.direct_chars.is_empty() {
            return Ok(());
        }
        let (computed_unicode, b, vertical, scope, indent) = {
            let cs = self.all_chars();
            if cs.is_empty() {
                error!(
                    target: LOG_TARGET,
                    "Unexpected empty composition in WorkingParagraph."
                );
                return Ok(());
            }
            let computed_unicode = if unicode {
                let parts = cs
                    .iter()
                    .map(|c| UnicodePart::Character(*c))
                    .collect::<Vec<_>>();
                Some(lh::get_char_unicode_string(&parts)?)
            } else {
                None
            };
            let boxes = cs
                .iter()
                .map(|c| char_visual(c))
                .collect::<Result<Vec<_>, _>>()?;
            let b = union_boxes(&boxes)?;
            let first = cs[0];
            let vertical = *first.vertical();
            let scope = char_scope(first).cloned();
            let indent = if let Some(first_line) = self.lines.first() {
                match first_line.characters().first() {
                    Some(c) => char_visual(c)?.x - b.x > 1.,
                    None => false,
                }
            } else {
                false
            };
            (computed_unicode, b, vertical, scope, indent)
        };
        if let Some(u) = computed_unicode {
            self.unicode = Some(u);
        }
        self.vertical = vertical;
        if let Some(scope) = scope {
            self.scope = scope;
        }
        self.first_line_indent = indent;
        self.bounding_box = Some(b);
        Ok(())
    }

    fn split_lines(&mut self, styles: &StylePool) -> Result<(), StageError> {
        if self.direct_chars.is_empty() {
            return Ok(());
        }
        let mut cs = std::mem::take(&mut self.direct_chars);
        let mut bounds = cs
            .iter()
            .map(|c| {
                let b = char_visual(c)?;
                Ok((b.y, b.y2))
            })
            .collect::<Result<Vec<_>, StageError>>()?;
        // The hat of a letter floats above the line. It belongs beside its letter, although
        // the file may draw it several glyphs away.
        for i in 0..cs.len() {
            let Some(letter) = letter_under_hat(&cs, &bounds, i) else {
                continue;
            };
            bounds[i] = bounds[letter];
            let to = if letter > i { letter - 1 } else { letter };
            if i.abs_diff(letter) > 1 {
                let c = cs.remove(i);
                cs.insert(to, c);
                let b = bounds.remove(i);
                bounds.insert(to, b);
            }
        }
        let min = bounds.iter().map(|b| b.0).fold(f64::INFINITY, f64::min);
        let max = bounds.iter().map(|b| b.1).fold(f64::NEG_INFINITY, f64::max);
        let step = 0.25;
        let m = ((max - min) / step).ceil() as usize;
        let mut separators = vec![];
        if max - min >= 5. && m > 0 {
            let mut hist = vec![0i32; m + 1];
            for (lo, hi) in &bounds {
                let start = ((max as f32 - *hi as f32) / step as f32).floor() as i32;
                let end = (((max as f32 - *lo as f32) / step as f32).floor() as i32 + 1)
                    .clamp(0, m as i32);
                for (i, delta) in [(start, 1i32), (end, -1i32)] {
                    let i = if i < 0 { i + (m + 1) as i32 } else { i };
                    if i >= 0 && (i as usize) <= m {
                        hist[i as usize] = hist[i as usize].wrapping_add(delta);
                    }
                }
            }
            let mut sum = 0i32;
            let mut gap = None;
            for (i, h) in hist[..m].iter().enumerate() {
                sum = sum.wrapping_add(*h);
                if sum < 1 && gap.is_none() {
                    gap = Some(i);
                } else if sum >= 1 {
                    if let Some(start) = gap.take() {
                        separators.push(max - start as f64 * step);
                    }
                }
            }
            if let Some(start) = gap {
                separators.push(max - start as f64 * step);
            }
            separators.sort_by(|a, b| b.total_cmp(a));
        }
        let mut lists = vec![vec![]; separators.len() + 1];
        for (ch, b) in cs.into_iter().zip(bounds) {
            let center = (b.0 + b.1) / 2.;
            let mut slot = 0;
            for sep in &separators {
                if center > *sep {
                    break;
                }
                slot += 1;
            }
            lists[slot].push(ch);
        }
        // Deep subscripts leave no white gap between two printed lines. The return to the left
        // margin still separates them.
        let lists = lists
            .into_iter()
            .flat_map(|cs| split_at_line_returns(cs, styles))
            .collect::<Vec<_>>();
        let mut existing = std::mem::take(&mut self.lines);
        for cs in lists {
            if !cs.is_empty() {
                let b = union_boxes(
                    &cs.iter().map(char_visual).collect::<Result<Vec<_>, _>>()?,
                )?;
                self.lines.push(ParagraphFinderLine::new(b, cs));
            }
        }
        self.lines.append(&mut existing);
        self.update(false)
    }

    fn spacing(&mut self) -> Result<(), StageError> {
        let existing = std::mem::take(&mut self.lines);
        for line in existing {
            let cs = line.characters();
            let text = text_chars(cs);
            if text.trim_matches(python_space).is_empty() {
                continue;
            }
            let mut kept = vec![];
            for ch in cs {
                if !space(ch.char_unicode_cow().as_deref().unwrap_or("")) || !kept.is_empty() {
                    kept.push(ch.clone());
                }
            }
            while let Some(c) = kept.last() {
                if !space(c.char_unicode_cow().as_deref().unwrap_or("")) {
                    break;
                }
                kept.pop();
            }
            if !kept.is_empty() {
                let b = union_boxes(
                    &kept.iter().map(char_visual).collect::<Result<Vec<_>, _>>()?,
                )?;
                self.lines.push(ParagraphFinderLine::new(b, kept));
            }
        }
        self.update(false)
    }
}

fn dummy(source: &ParagraphFinderCharacter, b: BoundingBox) -> ParagraphFinderCharacter {
    ParagraphFinderCharacter::new(
        *source.style(),
        b,
        RenderOrder::OcrForeground { sub: 0 },
        b.x2 - b.x,
        *source.vertical(),
        *source.scale(),
        false,
        None,
        ParagraphFinderCharacterPayload::SyntheticSpace { visual_bbox: b },
    )
}

/// Inserts synthetic whitespace characters inside and across lines.
pub fn add_spaces_to_lines(lines: &mut [ParagraphFinderLine]) -> Result<(), StageError> {
    for line in lines.iter_mut() {
        let cs = line.characters();
        let gaps = cs
            .windows(2)
            .map(|pair| {
                let (a, b) = (pair[0].bounding_box(), pair[1].bounding_box());
                (b.x - a.x2, a.y2 - a.y)
            })
            .collect::<Vec<_>>();
        let med = lh::narrowest_space(&gaps);
        let mut out = Vec::with_capacity(cs.len());
        for (i, ch) in cs.iter().enumerate() {
            out.push(ch.clone());
            if let Some(next) = cs.get(i + 1) {
                let bb = *ch.bounding_box();
                let d = next.bounding_box().x - bb.x2;
                if d >= med || Layout::is_newline(Some(ch), next) {
                    let x = bb.x2;
                    out.push(dummy(
                        ch,
                        BoundingBox {
                            x,
                            y: bb.y,
                            x2: x + d.abs().min(med),
                            y2: bb.y2,
                        },
                    ));
                }
            }
        }
        line.set_characters(out);
    }
    for idx in 0..lines.len().saturating_sub(1) {
        let last = lines[idx].characters().last().cloned();
        let next = lines[idx + 1].characters().first().cloned();
        let (Some(last), Some(next)) = (last, next) else {
            continue;
        };
        let a = *last.bounding_box();
        let b = *next.bounding_box();
        let d = b.x - a.x2;
        if d > 1. {
            let x = a.x2;
            lines[idx].characters_mut().push(dummy(
                &last,
                BoundingBox {
                    x,
                    y: a.y,
                    x2: x + d,
                    y2: a.y2,
                },
            ));
        }
    }
    Ok(())
}

struct Palette {
    colors: HashMap<usize, GraphicStateId>,
}

impl Palette {
    fn graphic_state(
        &mut self,
        color: &'static PaletteColor,
        ops: &mut GraphicOpPool,
        pool: &mut GraphicStatePool,
    ) -> GraphicStateId {
        *self
            .colors
            .entry(color as *const _ as usize)
            .or_insert_with(|| color.push_graphic_state(ops, pool))
    }
}

pub fn process_with(
    inputs: &mut ParagraphFinderInputs<'_>,
    mut document: LayoutParserIrDocument,
    context: &mut StageContext<'_>,
) -> Result<ParagraphFinderIrDocument, StageError> {
    let mut graphic_ops = std::mem::take(document.graphic_ops_mut());
    let mut graphic_states = std::mem::take(document.graphic_states_mut());
    let raw_pages = std::mem::take(document.pages_mut());
    let total = raw_pages.len() as u64;
    let mut palette = Palette {
        colors: HashMap::new(),
    };
    let mut pf_pages = Vec::with_capacity(raw_pages.len());
    for page in raw_pages {
        context.check_cancelled()?;
        pf_pages.push(process_page(
            page,
            document.fonts(),
            &mut graphic_ops,
            &mut graphic_states,
            inputs,
            &mut palette,
        )?);
        context.report_progress(1, Some(total))?;
    }
    document.set_graphic_ops(graphic_ops);
    document.set_graphic_states(graphic_states);
    if total == 0 {
        return Ok(document.into_paragraph_finder(pf_pages));
    }
    babeldoc_ir::known_wrong!(
        id = "H2",
        stage = "ParagraphFinder",
        summary = "Skips (cid:122)..=(cid:125) characters and rejects documents where >80% of paragraphs exceed the 80% CID heuristic",
        stage2_note = "Separate decode failure status from extraction policy in M4",
    );
    let mut count = 0usize;
    let mut cid_count = 0usize;
    for page in &pf_pages {
        for p in page.paragraphs() {
            count += 1;
            let mut total_chars = 0usize;
            let mut n = 0usize;
            for comp in p.content() {
                let ParagraphFinderParagraphContent::Line { value } = comp;
                for c in value.characters() {
                    total_chars += 1;
                    if is_cid_character(c) {
                        n += 1;
                    }
                }
            }
            if n as f64 > total_chars as f64 * 0.8 {
                cid_count += 1;
            }
        }
    }
    if count == 0 {
        return Err(StageError::ExtractText(
            "The document contains no paragraphs.".into(),
        ));
    }
    if cid_count as f64 / count as f64 > 0.8 {
        return Err(StageError::ExtractText(
            "The document contains too many CID paragraphs.".into(),
        ));
    }
    keep_as_printed(&mut pf_pages);
    Ok(document.into_paragraph_finder(pf_pages))
}

fn process_page(
    mut lp_page: LayoutParserIrPage,
    fonts: &FontPool,
    graphic_ops: &mut GraphicOpPool,
    graphic_states: &mut GraphicStatePool,
    inputs: &mut ParagraphFinderInputs<'_>,
    palette: &mut Palette,
) -> Result<ParagraphFinderIrPage, StageError> {
    let mut pf_layouts: Vec<ParagraphFinderLayoutRegion> = std::mem::take(lp_page.layouts_mut())
        .into_iter()
        .map(babeldoc_ir::LayoutParserLayoutRegion::into_paragraph_finder)
        .collect();
    let (index, _) = LayoutIndex::build(&pf_layouts)?;
    let text_boxes = pf_layouts
        .iter()
        .filter(|l| lh::is_text_layout(Some(&Layout::new(*l.id(), l.class_name().clone()))))
        .map(|l| *l.bounding_box())
        .collect::<Vec<_>>();
    for l in &mut pf_layouts {
        if l.class_name() == "formula" && !text_boxes.is_empty() {
            let mut isolated = true;
            for b in &text_boxes {
                if lh::calculate_iou_for_boxes(l.bounding_box(), b)? >= 0.5 {
                    isolated = false;
                    break;
                }
            }
            if isolated {
                l.set_class_name("isolate_formula".into());
            }
        }
    }
    // Python layout_map reflects updated class_name in place.
    let (_, map) = LayoutIndex::build(&pf_layouts)?;
    crate::stages::invisible_text_filter::dedup_duplicate_tr3(&mut lp_page);
    let mut pre_skipped: HashSet<usize> = lp_page
        .case3_candidates()
        .iter()
        .map(|&idx| idx as usize)
        .collect();
    let companion_tr3_skip =
        crate::stages::invisible_text_filter::find_companion_tr3_skip_indices(
            &lp_page,
            inputs.config.is_ocr_on,
            &pre_skipped,
        );
    pre_skipped.extend(companion_tr3_skip);
    let raw_chars = lp_page.ungrouped_characters();
    let mut areas = raw_chars
        .iter()
        .enumerate()
        .filter(|(idx, _)| !pre_skipped.contains(idx))
        .map(|(_, c)| {
            let babeldoc_ir::LayoutParserCharacterPayload::SourceGlyph { visual_bbox: b, .. } =
                c.payload();
            (b.x2 - b.x) * (b.y2 - b.y)
        })
        .collect::<Vec<_>>();
    areas.sort_by(f64::total_cmp);
    let med = median(&areas);

    babeldoc_ir::known_wrong!(
        id = "H4",
        stage = "ParagraphFinder",
        summary = "Assigns characters to paragraphs using a single DEFAULT_LAYOUT_PRIORITY ordering and hard-coded TEXT layout whitelist",
        stage2_note = "Review multi-class layout priority and translatability policy in M4",
    );

    let mut paras: Vec<WorkingParagraph> = Vec::new();
    let mut current_layout = None::<Layout>;
    let mut skipped = Vec::new();
    let mut placed = Vec::with_capacity(raw_chars.len());
    for raw_ch in raw_chars.iter().cloned() {
        let ch_temp_payload = match raw_ch.payload().clone() {
            babeldoc_ir::LayoutParserCharacterPayload::SourceGlyph {
                cid,
                decode,
                visual_bbox,
                scope,
                render_mode,
                visibility,
            } => ParagraphFinderCharacterPayload::SourceGlyph {
                cid,
                decode,
                visual_bbox,
                scope,
                render_mode,
                visibility,
            },
        };
        let mut ch = raw_ch.into_paragraph_finder(None, ch_temp_payload);
        let layout = lh::get_character_layout(&ch, &index, &map)?;
        let fid = lh::is_character_in_formula_layout(&ch, &index, &map)?;
        ch.set_formula_layout_id(fid);
        placed.push((ch, layout));
    }
    rejoin_cut_lines(&mut placed, lp_page.styles());
    reclaim_stray_letters(&mut placed, lp_page.styles());
    compose_accents(&mut placed, lp_page.styles());
    for (idx, (ch, layout)) in placed.into_iter().enumerate() {
        if pre_skipped.contains(&idx)
            || !lh::is_text_layout(layout.as_ref())
            || is_skipped_cid_122_125(&ch)
        {
            skipped.push(ch);
            continue;
        }
        let layout = layout.unwrap();
        let b = char_visual(&ch)?;
        let area = (b.x2 - b.x) * (b.y2 - b.y);
        let mut new = paras.is_empty();
        if let (Some(p), Some(old)) = (paras.last(), &current_layout) {
            let comps_len = p.direct_chars.len();
            if !(area < med * 0.05 && comps_len > 0 && layout.id == old.id)
                && !HEIGHT_NOT_USFUL_CHAR_IN_CHAR
                    .iter()
                    .any(|s| *s == ch.char_unicode_cow().as_deref())
            {
                let different_xobj = p
                    .direct_chars
                    .last()
                    .is_some_and(|last| char_scope(last) != char_scope(&ch));
                let unicode = ch.char_unicode_cow();
                if (layout.id != old.id
                    && !SPACE_REGEX
                        .find(unicode.as_deref().unwrap_or(""))
                        .is_some_and(|m| m.start() == 0))
                    || different_xobj
                    || (lh::is_bullet_point(&ch) && comps_len == 0)
                {
                    new = true;
                }
            }
        }
        if new {
            let debug_id = id(inputs.debug_ids)?;
            let scope = char_scope(&ch).cloned().unwrap_or(RenderScope::PageMainStream);
            paras.push(WorkingParagraph {
                debug_id,
                layout_id: layout.id,
                raw_layout_label: layout.name.clone(),
                direct_chars: Vec::new(),
                lines: Vec::new(),
                bounding_box: None,
                scope,
                unicode: None,
                vertical: false,
                first_line_indent: false,
                render_order: None,
            });
            current_layout = Some(layout);
        }
        paras.last_mut().unwrap().direct_chars.push(ch);
    }

    for p in &mut paras {
        p.update(false)?;
    }

    // Retain Python font decoding / None-or-empty regex evaluation errors.
    for &font_id in lp_page.fonts() {
        if let Some(font) = fonts.try_get(font_id) {
            crate::shared::formula_helper::font_with_matcher(
                &font.name,
                inputs.config.formula_font_pattern_hits.as_ref(),
                inputs.config.formula_matcher.as_deref(),
            )?;
        }
    }
    for xobject in lp_page.xobjects() {
        for &font_id in xobject.fonts() {
            if let Some(font) = fonts.try_get(font_id) {
                crate::shared::formula_helper::font_with_matcher(
                    &font.name,
                    inputs.config.formula_font_pattern_hits.as_ref(),
                    inputs.config.formula_matcher.as_deref(),
                )?;
            }
        }
    }

    for p in &mut paras {
        p.split_lines(lp_page.styles())?;
    }
    keep_code_as_printed(&mut paras, &mut skipped, &lp_page, fonts);
    for p in &mut paras {
        add_spaces_to_lines(&mut p.lines)?;
        p.spacing()?;
        p.update(false)?;
    }
    split_list_items(&mut paras, inputs.debug_ids)?;

    let mut widths = vec![];
    for p in &paras {
        for l in &p.lines {
            let b = l.bounding_box();
            widths.push(b.x2 - b.x);
        }
    }
    widths.sort_by(f64::total_cmp);
    let width = median(&widths);

    let mut i = 0;
    while i < paras.len() {
        let lines_len = paras[i].lines.len();
        for j in 1..lines_len {
            let prev = &paras[i].lines[j - 1];
            let curr = &paras[i].lines[j];
            let b = *prev.bounding_box();
            let text = text_chars(prev.characters());
            let bullet = curr
                .characters()
                .first()
                .is_some_and(lh::is_bullet_point);
            let heading = j == 1
                && is_heading_line(
                    &paras[i].lines,
                    paras[i].bounding_box.map_or(b.x2, |p| p.x2),
                    lp_page.styles(),
                );
            if DOTS_PATTERN.is_match(&text)
                || heading
                || (inputs.config.split_short_lines
                    && b.x2 - b.x < width * inputs.config.short_line_split_factor)
                || bullet
            {
                let tail = paras[i].lines.split_off(j);
                let debug_id = id(inputs.debug_ids)?;
                let mut new_para = WorkingParagraph {
                    debug_id,
                    layout_id: paras[i].layout_id,
                    raw_layout_label: paras[i].raw_layout_label.clone(),
                    direct_chars: Vec::new(),
                    lines: tail,
                    bounding_box: Some(BoundingBox {
                        x: 0.,
                        y: 0.,
                        x2: 0.,
                        y2: 0.,
                    }),
                    scope: paras[i].scope.clone(),
                    unicode: Some(String::new()),
                    vertical: false,
                    first_line_indent: false,
                    render_order: None,
                };
                paras[i].update(false)?;
                new_para.update(false)?;
                paras.insert(i + 1, new_para);
                break;
            }
        }
        i += 1;
    }

    if inputs.config.merge_alternating_line_numbers.unwrap_or(true) {
        let mut i = 0;
        while i + 2 < paras.len() {
            let mut j = i + 1;
            while j < paras.len() {
                let mut is_line_number = true;
                for line in &paras[j].lines {
                    for character in line.characters() {
                        if !character
                            .char_unicode_cow()
                            .as_deref()
                            .unwrap_or_default()
                            .chars()
                            .all(|c| c.is_ascii_digit() || python_space(c))
                        {
                            is_line_number = false;
                        }
                    }
                }
                if is_line_number {
                    j += 1;
                } else {
                    break;
                }
            }
            if j > i + 1
                && j < paras.len()
                && paras[i].layout_id == paras[j].layout_id
                && paras[i].scope == paras[j].scope
            {
                let mut tail = paras.remove(j);
                paras[i].lines.append(&mut tail.lines);
                paras[i].update(false)?;
            } else {
                i += 1;
            }
        }
    }

    for p in &mut paras {
        p.update(true)?;
    }

    let final_skipped = skipped;

    fix_overlap(&mut paras, *lp_page.page_number())?;

    let mut debug_rects: Vec<ParagraphFinderDebugRectangle> =
        std::mem::take(lp_page.debug_rectangles_mut())
            .into_iter()
            .map(babeldoc_ir::LayoutParserDebugRectangle::into_paragraph_finder)
            .collect();

    for p in &mut paras {
        let mut order: Option<i64> = None;
        for l in &p.lines {
            if inputs.config.debug {
                let gs = palette.graphic_state(&INDIGO, graphic_ops, graphic_states);
                debug_rects.push(ParagraphFinderDebugRectangle::new(
                    DebugRectangleGeometry::Fixed {
                        bounding_box: *l.bounding_box(),
                    },
                    gs,
                    Some(0.2),
                    RenderScope::PageMainStream,
                    RenderOrder::OcrForeground { sub: 0 },
                ));
            }
            for ch in l.characters() {
                if let RenderOrder::Original { order: o, .. } = *ch.render_order() {
                    order = Some(order.map_or(o, |prev| prev.min(o)));
                }
            }
        }
        p.render_order = order;
    }

    let final_paragraphs = paras
        .into_iter()
        .enumerate()
        .map(|(idx, p)| {
            let id = ParagraphId((idx + 1) as u32);
            let origin = ParagraphOrigin::DocumentText {
                debug_id: DebugId(p.debug_id),
                layout_id: p.layout_id,
                layout_role: layout_role_from_label(&p.raw_layout_label),
                raw_layout_label: p.raw_layout_label,
            };
            let content = p
                .lines
                .into_iter()
                .map(|value| ParagraphFinderParagraphContent::Line { value })
                .collect();
            ParagraphFinderParagraph::new(
                id,
                origin,
                p.bounding_box,
                None,
                content,
                p.scope,
                p.unicode,
                p.vertical,
                p.first_line_indent,
                p.render_order,
                babeldoc_ir::ParagraphOcrState::VisibleVector,
                None,
            )
        })
        .collect();

    let xobjects = lp_page
        .xobjects()
        .iter()
        .cloned()
        .map(babeldoc_ir::LayoutParserFormXobject::into_paragraph_finder)
        .collect();
    let debug_labels = std::mem::take(lp_page.debug_labels_mut())
        .into_iter()
        .map(babeldoc_ir::LayoutParserDebugLabel::into_paragraph_finder)
        .collect();
    let curves = lp_page
        .curves()
        .iter()
        .cloned()
        .map(babeldoc_ir::LayoutParserCurve::into_paragraph_finder)
        .collect();
    let forms = lp_page
        .forms()
        .iter()
        .cloned()
        .map(babeldoc_ir::LayoutParserFormInstance::into_paragraph_finder)
        .collect();

    Ok(lp_page.into_paragraph_finder(
        xobjects,
        pf_layouts,
        debug_rects,
        debug_labels,
        final_paragraphs,
        final_skipped,
        curves,
        forms,
    ))
}

type PlacedCharacter = (ParagraphFinderCharacter, Option<Layout>);

/// The letter below glyph `i`, if that glyph is an accent.
fn letter_under_hat(
    cs: &[ParagraphFinderCharacter],
    bounds: &[(f64, f64)],
    i: usize,
) -> Option<usize> {
    let a = cs[i].bounding_box();
    // The wide hats of the TeX extension font have no text, but they are flat.
    let flat = !is_decoded(&cs[i]) && bounds[i].1 - bounds[i].0 < 0.3 * (a.y2 - a.y);
    if !flat && combining_accent(&glyph_text(&cs[i])).is_none() {
        return None;
    }
    let over = |j: usize| {
        let b = cs[j].bounding_box();
        // A wide hat starts above its letter and may reach over the indices.
        let at = if flat {
            a.x + 0.25 * (b.x2 - b.x)
        } else {
            (a.x + a.x2) / 2.
        };
        at > b.x - 1.
            && at < b.x2 + 1.
            && (a.y - b.y).abs() < 1.5 * (b.y2 - b.y)
            && is_decoded(&cs[j])
            && !glyph_text(&cs[j]).trim().is_empty()
            && combining_accent(&glyph_text(&cs[j])).is_none()
    };
    (1..=16).find_map(|d| {
        [i.checked_add(d), i.checked_sub(d)]
            .into_iter()
            .flatten()
            .find(|&j| j < cs.len() && over(j))
    })
}

fn is_decoded(c: &ParagraphFinderCharacter) -> bool {
    match c.payload() {
        ParagraphFinderCharacterPayload::SourceGlyph { decode, .. } => {
            matches!(decode, UnicodeDecodeStatus::Decoded { .. })
        }
        _ => true,
    }
}

fn glyph_text(c: &ParagraphFinderCharacter) -> String {
    c.char_unicode_cow()
        .map(|s| s.into_owned())
        .unwrap_or_default()
}

fn glyph_size(c: &ParagraphFinderCharacter, styles: &StylePool) -> f64 {
    styles.get(*c.style()).font_size.unwrap_or(0.).abs()
}

/// Whether the first line is a heading that stands in one box with the text below it: it has a
/// font of its own, which the next line does not use, and ends before the `right` edge.
fn is_heading_line(lines: &[ParagraphFinderLine], right: f64, styles: &StylePool) -> bool {
    let [first, second, ..] = lines else {
        return false;
    };
    let fonts = |line: &ParagraphFinderLine| {
        line.characters()
            .iter()
            .filter(|c| !space(&glyph_text(c)))
            .map(|c| styles.get(*c.style()).font_key.clone())
            .collect::<Vec<_>>()
    };
    let (heading, body) = (fonts(first), fonts(second));
    let Some(start) = first.characters().first() else {
        return false;
    };
    heading.len() > 3
        && body.len() > 3
        && heading.iter().all(|font| *font == heading[0])
        && !body.contains(&heading[0])
        && right - first.bounding_box().x2 > glyph_size(start, styles)
}

/// Distance from `a` to the next character `b` on the same baseline, in units of the text size.
/// Infinite when the two are not in one line of the same size.
fn gap_on_line(
    a: &ParagraphFinderCharacter,
    b: &ParagraphFinderCharacter,
    styles: &StylePool,
) -> f64 {
    let (sa, sb) = (glyph_size(a, styles), glyph_size(b, styles));
    let (ba, bb) = (a.bounding_box(), b.bounding_box());
    if char_scope(a) != char_scope(b)
        || (sa - sb).abs() > 0.1 * sa
        || (ba.y - bb.y).abs() > 0.1 * sa
        || bb.x < ba.x
    {
        return f64::INFINITY;
    }
    (bb.x - ba.x2) / sa.max(1.)
}

/// Gives the cut-off end of a line back to its paragraph. The box of a detected paragraph or
/// title may start or end in the middle of a line, even in the middle of a word; the rest of
/// that line was then translated on its own, as in "InfoAtlas: A Fou" and "ndation Model".
fn rejoin_cut_lines(placed: &mut [PlacedCharacter], styles: &StylePool) {
    const WORD_GAP: f64 = 0.4;
    let solid: Vec<usize> = (0..placed.len())
        .filter(|&i| !glyph_text(&placed[i].0).trim().is_empty())
        .collect();
    let undetected =
        |layout: &Option<Layout>| layout.as_ref().is_some_and(|l| l.name == "fallback_line");
    let mut start = 0;
    while start < solid.len() {
        let mut end = start;
        while end + 1 < solid.len()
            && placed[solid[end + 1]].1 == placed[solid[start]].1
            && gap_on_line(&placed[solid[end]].0, &placed[solid[end + 1]].0, styles) < 1.
        {
            end += 1;
        }
        if undetected(&placed[solid[start]].1) {
            let neighbour = |i: usize, left: usize, right: usize| {
                let gap = gap_on_line(&placed[solid[left]].0, &placed[solid[right]].0, styles);
                let layout = placed[solid[i]].1.clone();
                (gap < WORD_GAP && lh::is_text_layout(layout.as_ref()) && !undetected(&layout))
                    .then_some((gap, layout))
            };
            let before = (start > 0)
                .then(|| neighbour(start - 1, start - 1, start))
                .flatten();
            let after = (end + 1 < solid.len())
                .then(|| neighbour(end + 1, end, end + 1))
                .flatten();
            let owner = match (before, after) {
                (Some(a), Some(b)) => Some(if b.0 < a.0 { b.1 } else { a.1 }),
                (a, b) => a.or(b).map(|side| side.1),
            };
            if let Some(owner) = owner {
                // The spaces in between belong to the line as well.
                for place in &mut placed[solid[start]..=solid[end]] {
                    place.1 = owner.clone();
                }
            }
        }
        start = end + 1;
    }
}

/// Returns a tall letter to its own line when the box of a neighbouring formula, table or figure
/// reaches over the top or the bottom of that line. Without this, single letters of a sentence
/// stay behind in the original position.
fn reclaim_stray_letters(placed: &mut [PlacedCharacter], styles: &StylePool) {
    const LONGEST_RUN: usize = 3;
    let solid: Vec<usize> = (0..placed.len())
        .filter(|&i| !glyph_text(&placed[i].0).trim().is_empty())
        .collect();
    let gap = |placed: &[PlacedCharacter], k: usize| -> f64 {
        gap_on_line(&placed[solid[k]].0, &placed[solid[k + 1]].0, styles)
    };
    let mut k = 0;
    while k < solid.len() {
        let layout = placed[solid[k]].1.clone();
        let mut end = k;
        while end + 1 < solid.len() && placed[solid[end + 1]].1 == layout && gap(placed, end) < 1. {
            end += 1;
        }
        let run = k..=end;
        k = end + 1;
        if end + 1 - run.start() > LONGEST_RUN || lh::is_text_layout(layout.as_ref()) {
            continue;
        }
        let before = (*run.start() > 0).then(|| (*run.start() - 1, gap(placed, run.start() - 1)));
        let after = (end + 1 < solid.len()).then(|| (end + 1, gap(placed, end)));
        let text = |side: Option<(usize, f64)>, limit: f64| {
            side.filter(|(_, g)| *g < limit)
                .and_then(|(i, _)| placed[solid[i]].1.clone())
                .filter(|l| lh::is_text_layout(Some(l)))
        };
        let owner = match (text(before, 1.), text(after, 1.)) {
            (Some(a), Some(b)) if a == b => Some(a),
            _ => text(before, 0.12).or_else(|| text(after, 0.12)),
        };
        if let Some(owner) = owner {
            for i in run {
                placed[solid[i]].1 = Some(owner.clone());
            }
        }
    }
}

/// TeX fonts without accented letters print `é` as an accent and an `e`. Inside a word the two
/// become one letter, so the accent is neither taken for a formula nor lost in translation.
fn compose_accents(placed: &mut [PlacedCharacter], styles: &StylePool) {
    let letter = |c: &ParagraphFinderCharacter| {
        let text = glyph_text(c);
        let mut chars = text.chars();
        matches!((chars.next(), chars.next()), (Some(c), None) if c.is_alphabetic())
    };
    let joined = |a: &ParagraphFinderCharacter, b: &ParagraphFinderCharacter| {
        let (sa, sb) = (glyph_size(a, styles), glyph_size(b, styles));
        letter(a)
            && letter(b)
            && (sa - sb).abs() < 0.1 * sa
            && (a.bounding_box().y - b.bounding_box().y).abs() < 0.1 * sa
            && (b.bounding_box().x - a.bounding_box().x2).abs() < 0.12 * sa
    };
    for i in 0..placed.len().saturating_sub(1) {
        let Some(mark) = combining_accent(&glyph_text(&placed[i].0)) else {
            continue;
        };
        let (accent, base) = (&placed[i].0, &placed[i + 1].0);
        let (a, b) = (accent.bounding_box(), base.bounding_box());
        let middle = (a.x + a.x2) / 2.;
        let in_word = (i > 0 && joined(&placed[i - 1].0, base))
            || (i + 2 < placed.len() && joined(base, &placed[i + 2].0));
        if !letter(base) || !in_word || middle < b.x - 1. || middle > b.x2 + 1. {
            continue;
        }
        let composed = lh::normalize_unicode_nfkc(&format!("{}{mark}", glyph_text(base)));
        if composed.chars().count() != 1 {
            continue;
        }
        for (index, text) in [(i, String::new()), (i + 1, composed)] {
            let c = &placed[index].0;
            let ParagraphFinderCharacterPayload::SourceGlyph {
                cid,
                visual_bbox,
                scope,
                render_mode,
                visibility,
                ..
            } = c.payload().clone()
            else {
                continue;
            };
            placed[index].0 = ParagraphFinderCharacter::new(
                *c.style(),
                *c.bounding_box(),
                c.render_order().clone(),
                *c.advance(),
                *c.vertical(),
                *c.scale(),
                *c.is_debug_overlay(),
                *c.formula_layout_id(),
                ParagraphFinderCharacterPayload::SourceGlyph {
                    cid,
                    decode: UnicodeDecodeStatus::Decoded { text },
                    visual_bbox,
                    scope,
                    render_mode,
                    visibility,
                },
            );
        }
    }
}

fn split_at_line_returns(
    cs: Vec<ParagraphFinderCharacter>,
    styles: &StylePool,
) -> Vec<Vec<ParagraphFinderCharacter>> {
    let size = cs.iter().map(|c| glyph_size(c, styles)).fold(0., f64::max);
    let mut out: Vec<Vec<ParagraphFinderCharacter>> = Vec::new();
    let mut previous: Option<BoundingBox> = None;
    let mut left = f64::INFINITY;
    for c in cs {
        let b = *c.bounding_box();
        let blank = space(&glyph_text(&c));
        let returns = !blank
            && previous.is_some_and(|p| {
                starts_new_line(p.x, p.y, b.x, b.y, size) && b.y < p.y && b.x < left + 3. * size
            });
        if returns || out.is_empty() {
            out.push(Vec::new());
            left = f64::INFINITY;
        }
        if !blank {
            previous = Some(b);
            left = left.min(b.x);
        }
        out.last_mut().unwrap().push(c);
    }
    out
}

/// Moves program listings and algorithms out of the paragraphs, so that they stay as printed.
fn keep_code_as_printed(
    paras: &mut Vec<WorkingParagraph>,
    skipped: &mut Vec<ParagraphFinderCharacter>,
    page: &LayoutParserIrPage,
    fonts: &FontPool,
) {
    let mut monospace: HashSet<String> = HashSet::new();
    for &id in page
        .fonts()
        .iter()
        .chain(page.xobjects().iter().flat_map(|x| x.fonts()))
    {
        if let Some(font) = fonts.try_get(id)
            && (code_blocks::is_monospace_font(&font.name)
                || font.style_flags.monospace == Some(true))
        {
            monospace.insert(font.source_key.clone());
        }
    }
    let mut lines = Vec::new();
    for (paragraph, p) in paras.iter().enumerate() {
        for line in &p.lines {
            let mut text = String::new();
            let (mut glyphs, mut mono) = (0, 0);
            let mut right = f64::INFINITY;
            for c in line.characters() {
                let value = glyph_text(c);
                if value.trim().is_empty() {
                    continue;
                }
                let b = c.bounding_box();
                if b.x - right > 0.15 * (b.y2 - b.y) {
                    text.push(' ');
                }
                right = b.x2;
                text.push_str(&value);
                glyphs += 1;
                if page
                    .styles()
                    .get(*c.style())
                    .font_key
                    .as_ref()
                    .is_some_and(|key| monospace.contains(key))
                {
                    mono += 1;
                }
            }
            if glyphs > 0 {
                lines.push(CodeLine {
                    paragraph,
                    text,
                    bounding_box: *line.bounding_box(),
                    glyphs,
                    monospace: mono,
                });
            }
        }
    }
    let rules: Vec<BoundingBox> = page
        .curves()
        .iter()
        .map(|c| *c.bounding_box())
        .filter(|b| b.y2 - b.y < 2. && b.x2 - b.x > 100.)
        .collect();
    let code = code_blocks::find(paras.len(), &lines, &rules);
    if !code.contains(&true) {
        return;
    }
    let mut kept = Vec::with_capacity(paras.len());
    for (p, is_code) in std::mem::take(paras).into_iter().zip(code) {
        if is_code {
            log::debug!(target: LOG_TARGET, "Kept a code block as printed: {:?}", p.bounding_box);
            for line in p.lines {
                skipped.extend(line.characters().iter().cloned());
            }
            skipped.extend(p.direct_chars);
        } else {
            kept.push(p);
        }
    }
    *paras = kept;
}

/// Gives each item of a list its own paragraph.
fn split_list_items(
    paras: &mut Vec<WorkingParagraph>,
    ids: &mut dyn DebugIdSource,
) -> Result<(), StageError> {
    let mut out = Vec::with_capacity(paras.len());
    for mut p in std::mem::take(paras) {
        let lines: Vec<ListLine> = p
            .lines
            .iter()
            .map(|line| ListLine {
                text: text_chars(line.characters()),
                x: line.bounding_box().x,
                x2: line.bounding_box().x2,
            })
            .collect();
        let breaks = if p.raw_layout_label == "title" || p.vertical {
            Vec::new()
        } else {
            lists::breaks(&lines)
        };
        let mut items = Vec::new();
        for at in breaks.into_iter().rev() {
            let mut item = WorkingParagraph {
                debug_id: id(ids)?,
                lines: p.lines.split_off(at),
                direct_chars: Vec::new(),
                ..p.clone()
            };
            item.update(false)?;
            items.push(item);
        }
        if !items.is_empty() {
            p.update(false)?;
        }
        out.push(p);
        out.extend(items.into_iter().rev());
    }
    *paras = out;
    Ok(())
}

/// Moves the entries of the reference list, the names of the authors and their affiliations out
/// of the paragraphs, so that they stay as printed and are not sent to the translator.
fn keep_as_printed(pages: &mut [ParagraphFinderIrPage]) {
    let mut candidates = Vec::new();
    for (page, value) in pages.iter().enumerate() {
        for p in value.paragraphs() {
            let label = match p.origin() {
                ParagraphOrigin::DocumentText {
                    raw_layout_label, ..
                } => raw_layout_label.clone(),
                ParagraphOrigin::ContentFilterHint { .. } => String::new(),
            };
            let lines = p
                .content()
                .iter()
                .map(|ParagraphFinderParagraphContent::Line { value }| {
                    text_chars(value.characters())
                })
                .collect();
            let bounds = p
                .bounding_box()
                .map_or([0.; 4], |b| [b.x, b.y, b.x2, b.y2]);
            candidates.push(Candidate {
                page,
                label,
                lines,
                bounds,
            });
        }
    }
    let mut marks = references::find(&candidates)
        .into_iter()
        .zip(front_matter::find(&candidates))
        .map(|(entry, author)| entry || author);
    for page in pages {
        let mut kept = Vec::new();
        for p in std::mem::take(page.paragraphs_mut()) {
            if !marks.next().unwrap_or(false) {
                kept.push(p);
                continue;
            }
            for ParagraphFinderParagraphContent::Line { value } in p.content() {
                page.ungrouped_characters_mut().extend(
                    value
                        .characters()
                        .iter()
                        .filter(|c| {
                            matches!(
                                c.payload(),
                                ParagraphFinderCharacterPayload::SourceGlyph { .. }
                            )
                        })
                        .cloned(),
                );
            }
        }
        *page.paragraphs_mut() = kept;
    }
}

fn fix_overlap(
    paras: &mut [WorkingParagraph],
    page_number: babeldoc_ir::PageNumber,
) -> Result<(), StageError> {
    let n = paras.len();
    if n < 2 {
        return Ok(());
    }
    let limit = n * n;
    let mut iterations = 0;
    while iterations < limit {
        iterations += 1;
        let mut found = false;
        for i in 0..n {
            for j in i + 1..n {
                let (Some(aa), Some(bb)) = (paras[i].bounding_box, paras[j].bounding_box) else {
                    continue;
                };
                if paras[i].scope != paras[j].scope {
                    continue;
                }
                let (ax, ay, ax2, ay2) = (aa.x, aa.y, aa.x2, aa.y2);
                let (bx, by, bx2, by2) = (bb.x, bb.y, bb.x2, bb.y2);
                if ax >= bx2
                    || ax2 <= bx
                    || ay >= by2
                    || ay2 <= by
                    || (ay <= by && ay2 >= by2)
                    || (by <= ay && by2 >= ay2)
                {
                    continue;
                }
                let ys = ay.max(by);
                let ye = ay2.min(by2);
                if ye - ys <= 1e-6 || ax2.min(bx2) - ax.max(bx) <= 1e-6 {
                    continue;
                }
                found = true;
                let hi = if ay2 > by && ay < by {
                    j
                } else if ay2 < by2 {
                    j
                } else {
                    i
                };
                let lo = if hi == i { j } else { i };
                let mid = ys + (ye - ys) / 2.;
                let h_y = paras[hi].bounding_box.unwrap().y;
                let l_y2 = paras[lo].bounding_box.unwrap().y2;
                if mid > h_y && mid < l_y2 {
                    paras[hi].bounding_box.as_mut().unwrap().y = mid + 1.;
                    paras[lo].bounding_box.as_mut().unwrap().y2 = mid - 1.;
                } else {
                    let higher = paras[hi].debug_id.as_str();
                    let lower = paras[lo].debug_id.as_str();
                    let hb = paras[hi].bounding_box;
                    let lb = paras[lo].bounding_box;
                    warn!(
                        target: LOG_TARGET,
                        "Could not resolve overlap between paragraphs {higher} and {lower} using simple midpoint strategy. Midpoint: {mid}, Higher Box: {hb:?}, Lower Box: {lb:?}"
                    );
                }
            }
        }
        if !found {
            break;
        }
    }
    if iterations == limit {
        warn!(
            target: LOG_TARGET,
            "Maximum iterations ({iterations}) reached in fix_overlapping_paragraphs for page {}. Some overlaps might remain.",
            page_number.0
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use babeldoc_ir::{CharacterStyle, SourceRenderMode, SourceVisibilitySignals, StyleId};

    const DETECTED: u32 = 1;
    const SINGLE_LINE: u32 = 2;

    /// Letters 5 wide and 10 high; a `|` is a gap of 2, as wide as a narrow space.
    fn letters(text: &str, x: f64, y: f64, style: usize) -> Vec<ParagraphFinderCharacter> {
        let mut x = x;
        let mut out = Vec::new();
        for c in text.chars() {
            if c == '|' {
                x += 2.;
                continue;
            }
            let b = BoundingBox {
                x,
                y,
                x2: x + 5.,
                y2: y + 10.,
            };
            out.push(ParagraphFinderCharacter::new(
                StyleId(style),
                b,
                RenderOrder::Original { order: 0, sub: 0 },
                5.,
                false,
                None,
                false,
                None,
                ParagraphFinderCharacterPayload::SourceGlyph {
                    cid: 0,
                    decode: UnicodeDecodeStatus::Decoded { text: c.into() },
                    visual_bbox: b,
                    scope: RenderScope::PageMainStream,
                    render_mode: SourceRenderMode::Fill,
                    visibility: SourceVisibilitySignals {
                        ca_zero: false,
                        white_text: false,
                        clipped: false,
                        occluded_by_bg: false,
                    },
                },
            ));
            x += 5.;
        }
        out
    }

    fn styles() -> StylePool {
        StylePool::from_vec(
            ["Body", "Bold"]
                .map(|font| CharacterStyle {
                    graphic_state: GraphicStateId(0),
                    font_key: Some(font.into()),
                    font_size: Some(10.),
                })
                .to_vec(),
        )
    }

    fn line(text: &str, x: f64, y: f64, style: usize) -> ParagraphFinderLine {
        let cs = letters(text, x, y, style);
        let boxes = cs.iter().map(|c| *c.bounding_box()).collect::<Vec<_>>();
        ParagraphFinderLine::new(union_boxes(&boxes).unwrap(), cs)
    }

    /// The numbers of the layouts after the cut-off pieces have found their line.
    fn owners(pieces: &[(&str, f64, f64, u32)]) -> Vec<u32> {
        let mut placed = pieces
            .iter()
            .flat_map(|(text, x, y, id)| {
                let name = if *id == SINGLE_LINE {
                    "fallback_line"
                } else {
                    "plain text"
                };
                letters(text, *x, *y, 0)
                    .into_iter()
                    .map(|c| (c, Some(Layout::new(LayoutId(*id), name))))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        rejoin_cut_lines(&mut placed, &styles());
        let mut start = 0;
        pieces
            .iter()
            .map(|(text, ..)| {
                let owner = placed[start].1.as_ref().unwrap().id.0;
                start += text.chars().filter(|c| *c != '|').count();
                owner
            })
            .collect()
    }

    #[test]
    fn keeps_the_narrowest_space_of_a_line() {
        // Gaps of 2.0, 2.5 and 3: the first one used to get lost.
        let mut cs = letters("Li|et", 0., 0., 0);
        cs.extend(letters("al.", 24.5, 0., 0));
        cs.extend(letters("say", 42.5, 0., 0));
        let boxes = cs.iter().map(|c| *c.bounding_box()).collect::<Vec<_>>();
        let mut lines = [ParagraphFinderLine::new(union_boxes(&boxes).unwrap(), cs)];
        add_spaces_to_lines(&mut lines).unwrap();
        assert_eq!(text_chars(lines[0].characters()), "Li et al. say");
    }

    #[test]
    fn loose_lettering_is_no_space() {
        // 1.1 of 10 between the letters, 4 and 5 between the words
        let gaps = [(1.1, 10.), (1.1, 10.), (4., 10.), (1.1, 10.), (5., 10.)];
        assert_eq!(lh::narrowest_space(&gaps), 4.);
        assert_eq!(lh::narrowest_space(&[(0.5, 10.)]), 1.);
    }

    #[test]
    fn gives_cut_off_letters_back_to_their_line() {
        // "A Fou" + "ndation": in the middle of a word, with a space inside of the piece
        assert_eq!(
            owners(&[
                ("A|Fou", 0., 0., SINGLE_LINE),
                ("ndation", 22., 0., DETECTED)
            ]),
            [DETECTED, DETECTED]
        );
        // The end of a line, and a cut between two words
        assert_eq!(
            owners(&[("fixe", 0., 0., DETECTED), ("d", 20., 0., SINGLE_LINE)]),
            [DETECTED, DETECTED]
        );
        assert_eq!(
            owners(&[("Fig", 0., 0., SINGLE_LINE), ("shows", 17.5, 0., DETECTED)]),
            [DETECTED, DETECTED]
        );
    }

    #[test]
    fn leaves_other_lines_and_far_pieces_alone() {
        // A label one letter width away, and the line below
        assert_eq!(
            owners(&[("Top", 0., 0., SINGLE_LINE), ("text", 25., 0., DETECTED)]),
            [SINGLE_LINE, DETECTED]
        );
        assert_eq!(
            owners(&[("Top", 0., 20., SINGLE_LINE), ("text", 15., 0., DETECTED)]),
            [SINGLE_LINE, DETECTED]
        );
    }

    #[test]
    fn finds_a_heading_in_the_box_of_its_text() {
        let body = || line("MapBuf|jointly|maps", 0., 0., 0);
        assert!(is_heading_line(
            &[line("Prior|Tool", 0., 12., 1), body()],
            100.,
            &styles()
        ));
        // Runs to the edge, so the sentence goes on in the next line
        assert!(!is_heading_line(
            &[line("A|bold|start|of|a|line", 0., 12., 1), body()],
            100.,
            &styles()
        ));
        // The first line is no different from the text
        assert!(!is_heading_line(
            &[line("Short", 0., 12., 0), body()],
            100.,
            &styles()
        ));
    }
}
