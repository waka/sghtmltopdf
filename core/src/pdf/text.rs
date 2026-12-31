//! Drawing lines of text: the glyphs, faux bold and italic, text decorations, emphasis marks and
//! text shadows.
//!
//! - Bold and italic do not require a separate font file with those glyph shapes: the
//!   regular shapes are filled and outlined (faux bold) or the text matrix is sheared (faux
//!   italic) instead
//! - Where several fonts and font sizes are mixed on one line, the line's baseline is
//!   aligned against the metrics of the first run's font and size

use std::collections::HashMap;
use std::rc::Rc;

use pdf_writer::types::{LineCapStyle, TextRenderingMode};
use pdf_writer::{Finish, Name, TextStr};

use crate::fonts::{Font, FontCollection};
use crate::layout::{EmphasisMark, LineBox, PageSettings, TextRun};
use crate::style::{EmphasisPosition, EmphasisShape, EmphasisStyle};

use super::borders::stroke_line;
use super::color_font::FontPlan;
use super::corner_radius::BEZIER_KAPPA;
use super::document::{apply_fill_alpha, quantize_alpha_step, to_pdf_y, RenderTarget, ALPHA_STEPS};
use super::font::FontUsage;
use super::tagging::Bounds;

/// Everything the text writer needs to know about fonts.
///
/// Carried from `render_box` down to `render_line`. It holds both the one
/// difference between batch and streaming output (whether CIDs are renumbered
/// to subset glyph IDs) and the routing of each glyph to either the ordinary
/// Type0 font or a Type 3 colour font.
pub(super) struct TextFonts<'a> {
    /// Whether any glyph in the document is drawn in colour at all.
    pub any_color: bool,
    /// Maps original glyph IDs to subset glyph IDs (CIDs). `Some` only in
    /// batch mode (`encode_pdf`); streaming passes `None` and always uses the
    /// original glyph ID as the CID.
    pub remaps: Option<&'a [HashMap<u16, u16>]>,
    /// The font resources that were allocated (Type0 and Type 3).
    pub plan: &'a FontPlan,
    /// The glyph routing table. Read back exactly as `FontUsage::record` left
    /// it: if collection and drawing disagreed, glyphs would come out wrong.
    pub usages: &'a [FontUsage],
}

impl TextFonts<'_> {
    /// Which PDF font and which code to draw `glyph_id` of font `font_index`
    /// with.
    fn target(&self, font_index: usize, glyph_id: u16) -> GlyphTarget<'_> {
        if let Some((ordinal, code)) = self
            .usages
            .get(font_index)
            .and_then(|usage| usage.color_code(glyph_id))
        {
            if let Some(color) = self.plan.color(font_index, ordinal) {
                return GlyphTarget::Color {
                    name: &color.name,
                    code,
                };
            }
        }
        let Some(simple) = self.plan.simple(font_index) else {
            return GlyphTarget::Dropped;
        };
        // With `remaps` (batch) translate to the subset glyph ID; without it
        // (streaming) keep the original glyph ID.
        let cid = match self.remaps {
            Some(remaps) => match remaps.get(font_index).and_then(|m| m.get(&glyph_id)) {
                Some(&cid) => cid,
                // Not in the subset, i.e. judged undrawable.
                None => return GlyphTarget::Dropped,
            },
            None => glyph_id,
        };
        GlyphTarget::Simple {
            name: &simple.name,
            cid,
        }
    }
}

/// How a single glyph is to be drawn.
#[derive(PartialEq)]
enum GlyphTarget<'a> {
    /// The ordinary Type0 font, with two-byte CIDs.
    Simple { name: &'a str, cid: u16 },
    /// A Type 3 colour font, with one-byte codes.
    Color { name: &'a str, code: u8 },
    /// A glyph with neither an outline nor a colour representation. Nothing
    /// is emitted for it.
    Dropped,
}

impl GlyphTarget<'_> {
    /// The resource name, which is what decides whether two glyphs can share
    /// one `Tf`/`Tm`.
    fn resource_name(&self) -> Option<&str> {
        match self {
            GlyphTarget::Simple { name, .. } | GlyphTarget::Color { name, .. } => Some(name),
            GlyphTarget::Dropped => None,
        }
    }

    /// The bytes to hand to a text-showing operator: two for Type0, one for
    /// Type 3.
    fn code_bytes(&self) -> Vec<u8> {
        match self {
            GlyphTarget::Simple { cid, .. } => cid.to_be_bytes().to_vec(),
            GlyphTarget::Color { code, .. } => vec![*code],
            GlyphTarget::Dropped => Vec::new(),
        }
    }
}

/// Cut from `text` the original text (the cluster) that `glyphs[index]` represents.
///
/// `ShapedGlyph::cluster` is a byte offset into the original text, and shaping can leave one
/// glyph corresponding to several characters (a ligature such as `fl`). Everything up to the
/// next glyph whose offset advances is treated as the string that glyph represents.
/// Truncating that to one character would leave `/ToUnicode` incomplete and lose characters
/// when a PDF is searched or copied.
///
/// Conversely, where several glyphs correspond to one cluster (combining characters and the
/// like), or the cluster moves backwards (RTL), only the first character is assigned, as
/// before. In the first case assigning the whole cluster to every glyph would duplicate
/// characters on extraction, and in the second the cluster's extent cannot be decided from the front alone.
pub(super) fn cluster_text<'a>(
    text: &'a str,
    glyphs: &[crate::fonts::ShapedGlyph],
    index: usize,
) -> &'a str {
    let start = (glyphs[index].cluster as usize).min(text.len());
    let single_char = || {
        let len = text[start..].chars().next().map_or(0, char::len_utf8);
        &text[start..start + len]
    };

    // The whole cluster is assigned only when this glyph alone is responsible for it.
    if index > 0 && glyphs[index - 1].cluster as usize == start {
        return single_char();
    }
    let end = match glyphs.get(index + 1) {
        Some(next) if (next.cluster as usize) > start => (next.cluster as usize).min(text.len()),
        Some(_) => return single_char(),
        None => text.len(),
    };

    // Where a cluster boundary disagrees with a character boundary (an unexpected shaping
    // result), `get` is used so slicing the substring cannot panic.
    text.get(start..end).unwrap_or_else(single_char)
}

/// The slant angle for faux italic (a shear transform), 12 degrees. Assuming the embedded
/// font has no real italic glyph shapes, the text matrix is sheared instead.
const ITALIC_SHEAR: f32 = 0.2126; // tan(12°)

/// The stroke width for faux bold (fill plus outline), as a ratio of the font size.
const BOLD_STROKE_RATIO: f32 = 0.03;

/// A stretch of a run that can be drawn with one PDF font.
///
/// Even within a single run the destination can change from glyph to glyph: a
/// colour emoji goes to a Type 3 font and everything else to the ordinary
/// Type0 font, and the two differ in both resource name and code width, so
/// each switch needs a fresh `Tf` and `Tm`.
///
/// `x` is relative to the run's origin, in px. `letter-spacing` is added
/// separately through `Tc`, but it still has to be counted into the pen
/// advance to find where a segment starts.
struct RunSegment<'a> {
    x: f32,
    /// Where the segment's first glyph goes; its resource name stands for the
    /// whole segment.
    first: GlyphTarget<'a>,
    /// The glyphs in this segment, as indices into `run.glyphs`.
    range: std::ops::Range<usize>,
}

/// Cut `run` into [`RunSegment`]s. An undrawable glyph
/// ([`GlyphTarget::Dropped`]) joins no segment; only the pen advances past it.
///
/// With `include_color` false, colour glyphs are dropped too. That is for
/// `text-shadow`, where redrawing the full-colour artwork at an offset would
/// not be a shadow.
///
/// `codes` is filled with one entry per glyph in the run: the CID for a glyph
/// bound for a Type0 font, the one-byte code for one bound for a Type 3 font,
/// and a placeholder for a dropped glyph (which no segment covers, so it is
/// never read). Resolving a glyph is a hash lookup, so the writer reads the
/// answer back from here rather than asking a second time.
fn run_segments<'a>(
    run: &TextRun,
    text_fonts: &'a TextFonts<'a>,
    include_color: bool,
    codes: &mut Vec<u16>,
) -> Vec<RunSegment<'a>> {
    let mut segments: Vec<RunSegment<'a>> = Vec::new();
    codes.clear();
    codes.resize(run.glyphs.len(), 0);
    // Nothing in this document is drawn in colour, so every glyph in the run
    // goes to the same Type0 font. Resolving that font is then a per-run
    // decision rather than a per-glyph one, and the loop below is left with
    // just the subset lookup. Without this, routing every glyph through
    // `target` costs about 40% of the encoding phase on a text-heavy
    // document.
    if !text_fonts.any_color {
        let Some(simple) = text_fonts.plan.simple(run.font_index) else {
            // No Type0 font for this face, so nothing in the run is drawable.
            return segments;
        };
        let Some(remaps) = text_fonts.remaps else {
            // Streaming keeps the original glyph IDs as CIDs, so no glyph can
            // fall outside a subset and the run is one segment.
            let Some(first) = run.glyphs.first() else {
                return segments;
            };
            for (code, glyph) in codes.iter_mut().zip(&run.glyphs) {
                *code = glyph.glyph_id;
            }
            segments.push(RunSegment {
                x: 0.0,
                first: GlyphTarget::Simple {
                    name: &simple.name,
                    cid: first.glyph_id,
                },
                range: 0..run.glyphs.len(),
            });
            return segments;
        };
        let remap = remaps.get(run.font_index);
        let mut x = 0.0;
        for (index, glyph) in run.glyphs.iter().enumerate() {
            // A glyph missing from the subset was judged undrawable; it joins
            // no segment and only the pen advances past it.
            if let Some(&cid) = remap.and_then(|m| m.get(&glyph.glyph_id)) {
                codes[index] = cid;
                match segments.last_mut() {
                    Some(last) if last.range.end == index => last.range.end = index + 1,
                    _ => segments.push(RunSegment {
                        x,
                        first: GlyphTarget::Simple {
                            name: &simple.name,
                            cid,
                        },
                        range: index..index + 1,
                    }),
                }
            }
            x += glyph.x_advance + run.letter_spacing;
        }
        return segments;
    }
    let mut x = 0.0;
    for (index, glyph) in run.glyphs.iter().enumerate() {
        let target = match text_fonts.target(run.font_index, glyph.glyph_id) {
            GlyphTarget::Color { .. } if !include_color => GlyphTarget::Dropped,
            target => target,
        };
        if target != GlyphTarget::Dropped {
            codes[index] = match target {
                GlyphTarget::Simple { cid, .. } => cid,
                GlyphTarget::Color { code, .. } => code as u16,
                GlyphTarget::Dropped => 0,
            };
            match segments.last_mut() {
                Some(last)
                    if last.range.end == index
                        && last.first.resource_name() == target.resource_name() =>
                {
                    last.range.end = index + 1;
                }
                _ => segments.push(RunSegment {
                    x,
                    first: target,
                    range: index..index + 1,
                }),
            }
        }
        x += glyph.x_advance + run.letter_spacing;
    }
    segments
}

/// The smallest advance-width discrepancy worth correcting, in px. Below this
/// a correction only inflates the TJ array without being visible.
const ADVANCE_EPSILON: f32 = 0.01;

/// Write out one segment's glyphs, inserting a TJ correction after any glyph
/// whose advance disagrees with the font's own width.
///
/// The width by which a PDF advances past a glyph comes from the font's width
/// information (a CIDFont's `/W`, a Type 3 font's `/Widths`), which can hold
/// only one value per glyph ID. Layout, meanwhile, uses the `x_advance` the
/// shaper returned, and the two need not agree.
///
/// * `merge_adjacent_runs` restores a word space as "a space glyph carrying
///   the gap's advance". A gap widened by `text-align: justify` is not the
///   space's own width, so without a correction a justified line falls short
///   of the right margin by however much it was stretched.
/// * For a fixed-width space the font lacks (`&thinsp;` and friends) the
///   shaper substitutes the space glyph but overrides the advance to the
///   prescribed value (em/5 and so on). A plain space uses the same glyph, so
///   the width information can only express one of the two.
///
/// The difference is made up with TJ array corrections. TJ numbers are in
/// thousandths of a text space unit and are subtracted from the advance
/// (positive tightens), so widening takes a negative value. `letter-spacing`
/// is added separately through `Tc` and so is left out of this difference.
fn show_segment_glyphs(
    content: &mut RenderTarget<'_>,
    run: &TextRun,
    font: &Font,
    codes: &[u16],
    segment: &RunSegment<'_>,
) {
    let glyphs = &run.glyphs[segment.range.clone()];
    let codes = &codes[segment.range.clone()];
    // Every glyph in a segment goes to the same font, and code width follows
    // from that: two bytes for a Type0 CID, one for a Type 3 character code.
    let color_segment = matches!(segment.first, GlyphTarget::Color { .. });
    let push_code = |out: &mut Vec<u8>, code: u16| {
        if color_segment {
            out.push(code as u8);
        } else {
            out.extend_from_slice(&code.to_be_bytes());
        }
    };

    let units_per_em = font.units_per_em() as f32;
    // A run with a font size of 0 cannot be corrected (there is no conversion to 1/1000ths).
    if run.font_size <= 0.0 || units_per_em <= 0.0 {
        let mut glyph_bytes = Vec::with_capacity(glyphs.len() * 2);
        for &code in codes {
            push_code(&mut glyph_bytes, code);
        }
        content.show(pdf_writer::Str(&glyph_bytes));
        return;
    }

    let mut positioned = content.show_positioned();
    let mut items = positioned.items();
    // Glyphs needing no correction are emitted together as one string (with no corrections at
    // all it becomes a one-element TJ array, no bigger than a `Tj`).
    let mut pending = Vec::with_capacity(glyphs.len() * 2);
    for (glyph, &code) in glyphs.iter().zip(codes) {
        push_code(&mut pending, code);
        let pdf_advance = font.glyph_hor_advance(glyph.glyph_id).unwrap_or(0) as f32
            * run.font_size
            / units_per_em;
        let delta = glyph.x_advance - pdf_advance;
        if delta.abs() < ADVANCE_EPSILON {
            continue;
        }
        items.show(pdf_writer::Str(&pending));
        pending.clear();
        // Rounded to two decimal places. In a justified document every inter-word gap carries
        // a correction, so writing the `f32` verbatim inflates the content stream by around a
        // tenth. 0.01 of a 1/1000th is 0.00012px at 12pt, which is invisible.
        let adjustment = (-delta * 1000.0 / run.font_size * 100.0).round() / 100.0;
        items.adjust(adjustment);
    }
    if !pending.is_empty() {
        items.show(pdf_writer::Str(&pending));
    }
}

pub(super) fn render_line(
    content: &mut RenderTarget<'_>,
    line: &LineBox,
    fonts: &FontCollection,
    settings: &PageSettings,
    text_fonts: &TextFonts<'_>,
    alpha_gs_names: &[String],
) {
    if line.runs.is_empty() {
        return;
    }

    // The line's baseline position is settled at layout time. Each run is offset from it only
    // by the `baseline_shift` from `vertical-align` (positive being up).
    let baseline_y = to_pdf_y(settings, line.rect.y + line.baseline);

    // An inline element's background (`<mark>` and so on) is painted before the text, as the
    // rectangle from the run's ascent to its descent. Unlike a block's background
    // ([`render_decoration`]) it has no border box, so the font metrics stand in.
    let backdrop = content.mark_artifact_begin();
    for run in &line.runs {
        if run.background_color.alpha <= 0.0 || run.width <= 0.0 {
            continue;
        }
        let run_baseline_y = baseline_y + run.baseline_shift;
        let use_alpha = run.background_color.alpha < 1.0;
        if use_alpha {
            content.save_state();
            apply_fill_alpha(content, run.background_color.alpha, alpha_gs_names);
        }
        content.set_fill_rgb(
            run.background_color.red as f32 / 255.0,
            run.background_color.green as f32 / 255.0,
            run.background_color.blue as f32 / 255.0,
        );
        content.rect(
            settings.margin.left + line.rect.x + run.x_offset,
            run_baseline_y - run.descent,
            run.width,
            run.ascent + run.descent,
        );
        content.fill_nonzero();
        if use_alpha {
            content.restore_state();
        }
    }

    // `text-shadow` is drawn before the text itself.
    render_text_shadows(
        content,
        line,
        fonts,
        settings,
        text_fonts,
        alpha_gs_names,
        baseline_y,
    );
    content.mark_end(backdrop);

    content.begin_text();
    // The alpha of the run being written, as a step of `quantize_alpha_step`. Text with an
    // alpha of 0 is written too, so that it can be selected and searched.
    let mut alpha_step = ALPHA_STEPS;
    // The marked-content sequence of the run group being written: consecutive runs of the same
    // link (or of none) share one, and each link is a `Link` element of its own.
    let mut group: Option<Option<&Rc<str>>> = None;
    let mut group_mark = false;
    let mut group_link = false;

    // Resolved glyph codes for the run being written. Held across runs so the
    // whole line reuses one buffer.
    let mut glyph_codes: Vec<u16> = Vec::new();

    // Where the gap between two runs exceeds the sum of the actual glyph widths, it counts as
    // a word boundary (that is, one space). A run boundary from a style or font change within
    // a word continues with a gap of 0, so it is not mistaken for whitespace here.
    const WORD_GAP_EPSILON: f32 = 0.01;
    let mut previous_run_end: Option<f32> = None;

    for (run_index, run) in line.runs.iter().enumerate() {
        if run.glyphs.is_empty() {
            continue;
        }

        // Inter-word whitespace is expressed in layout only as a gap (an addition to
        // x_offset), and no `TextRun.text` contains an actual whitespace character (to keep
        // glyph width measurement simple with mixed fonts). Left at that, extracting text from
        // the PDF can lose the space, especially at a run boundary where the font (resource
        // name) changes, so a marked-content section with an `ActualText` (which has no visual
        // effect) is inserted to state the space explicitly for extraction.
        if let Some(prev_end) = previous_run_end {
            if run.x_offset > prev_end + WORD_GAP_EPSILON {
                let mut marked = content.begin_marked_content_with_properties(Name(b"Span"));
                marked.properties().actual_text(TextStr(" "));
                marked.finish();
                content.end_marked_content();
            }
        }
        previous_run_end = Some(run.x_offset + run.width);

        let Some(font) = fonts.get(run.font_index) else {
            continue;
        };

        if group != Some(run.link.as_ref()) {
            content.mark_end(group_mark);
            content.tag_end(group_link);
            group = Some(run.link.as_ref());
            group_link = match &run.link {
                Some(href) => {
                    // Where the consecutive runs of this link are, to find its annotation.
                    let mut bounds = Bounds {
                        x0: f32::MAX,
                        y0: f32::MAX,
                        x1: f32::MIN,
                        y1: f32::MIN,
                    };
                    for linked in line.runs[run_index..]
                        .iter()
                        .take_while(|r| r.link.as_ref() == Some(href))
                    {
                        let x0 = settings.margin.left + line.rect.x + linked.x_offset;
                        let base = baseline_y + linked.baseline_shift;
                        bounds.x0 = bounds.x0.min(x0);
                        bounds.x1 = bounds.x1.max(x0 + linked.width);
                        bounds.y0 = bounds.y0.min(base - linked.descent);
                        bounds.y1 = bounds.y1.max(base + linked.ascent);
                    }
                    content.tag_begin_link(href, bounds)
                }
                None => false,
            };
            group_mark = content.mark_content_begin();
        }

        let run_alpha_step = quantize_alpha_step(run.color.alpha);
        if run_alpha_step != alpha_step {
            content.set_alpha_step(run_alpha_step);
            alpha_step = run_alpha_step;
        }
        content.set_fill_rgb(
            run.color.red as f32 / 255.0,
            run.color.green as f32 / 255.0,
            run.color.blue as f32 / 255.0,
        );
        if run.bold {
            content.set_stroke_rgb(
                run.color.red as f32 / 255.0,
                run.color.green as f32 / 255.0,
                run.color.blue as f32 / 255.0,
            );
            content.set_line_width(run.font_size * BOLD_STROKE_RATIO);
            // Border drawing may have left a dash pattern or round caps set, so solid lines
            // and butt caps are restored explicitly so the text outline is unaffected.
            content.set_line_cap(LineCapStyle::ButtCap);
            content.set_dash_pattern([], 0.0);
            content.set_text_rendering_mode(TextRenderingMode::FillStroke);
        } else {
            content.set_text_rendering_mode(TextRenderingMode::Fill);
        }

        let x = settings.margin.left + line.rect.x + run.x_offset;
        let shear = if run.italic { ITALIC_SHEAR } else { 0.0 };
        // `letter-spacing` cannot be reflected in the glyph widths themselves (the font's
        // `/Widths`), so PDF's `Tc` (character spacing) is used. Unlike `Tw` (word spacing) it
        // applies to composite fonts (two-byte CIDs) too. It is set explicitly even at 0, so
        // the previous run's value cannot linger in the graphics state.
        content.set_char_spacing(run.letter_spacing);
        // Colour glyphs and the rest use different PDF fonts even inside one
        // run, so emit a fresh `Tf` and `Tm` per segment. The `Tm` is written
        // absolute, as the run origin plus the segment's offset within it.
        for segment in run_segments(run, text_fonts, true, &mut glyph_codes) {
            let Some(resource_name) = segment.first.resource_name() else {
                continue;
            };
            content.set_font(Name(resource_name.as_bytes()), run.font_size);
            content.set_text_matrix([
                1.0,
                0.0,
                shear,
                1.0,
                x + segment.x,
                baseline_y + run.baseline_shift,
            ]);
            show_segment_glyphs(content, run, font, &glyph_codes, &segment);
        }
    }

    content.mark_end(group_mark);
    content.tag_end(group_link);
    if alpha_step != ALPHA_STEPS {
        content.set_alpha_step(ALPHA_STEPS);
    }
    content.end_text();

    let decorations = content.mark_artifact_begin();
    for run in &line.runs {
        if !run.underline && !run.line_through {
            continue;
        }
        let Some(font) = fonts.get(run.font_index) else {
            continue;
        };
        let x = settings.margin.left + line.rect.x + run.x_offset;
        // A decoration line is also drawn against that run's baseline (the line's baseline
        // plus the `vertical-align` shift).
        let run_baseline_y = baseline_y + run.baseline_shift;
        if run.underline {
            let (y, thickness) =
                decoration_metrics(font, run.font_size, font.underline_metrics(), -0.1);
            stroke_line(
                content,
                thickness,
                run.color,
                (x, run_baseline_y + y),
                (x + run.width, run_baseline_y + y),
            );
        }
        if run.line_through {
            let (y, thickness) =
                decoration_metrics(font, run.font_size, font.strikeout_metrics(), 0.3);
            stroke_line(
                content,
                thickness,
                run.color,
                (x, run_baseline_y + y),
                (x + run.width, run_baseline_y + y),
            );
        }
    }

    // Like the decoration lines, `text-emphasis` marks are drawn after the text itself.
    render_emphasis_marks(content, line, fonts, settings, text_fonts, baseline_y);
    content.mark_end(decorations);
}

/// Draw the `text-emphasis` marks.
/// `dot`/`circle`/`double-circle`/`triangle`/`sesame` are drawn as paths so they do not
/// depend on the font's glyph shapes; only a `<string>` value is drawn as a glyph. One mark
/// is placed per non-whitespace character (`text-emphasis-skip` is not supported).
#[allow(clippy::too_many_arguments)]
fn render_emphasis_marks(
    content: &mut RenderTarget<'_>,
    line: &LineBox,
    fonts: &FontCollection,
    settings: &PageSettings,
    text_fonts: &TextFonts<'_>,
    baseline_y: f32,
) {
    for run in &line.runs {
        let Some(mark) = &run.emphasis else {
            continue;
        };
        let run_baseline_y = baseline_y + run.baseline_shift;
        // The marks' height is already added to `ascent`/`descent`. The mark goes in the
        // centre of that band.
        let center_y = match mark.position {
            EmphasisPosition::Over => run_baseline_y + run.ascent - mark.size / 2.0,
            EmphasisPosition::Under => run_baseline_y - run.descent + mark.size / 2.0,
        };

        let mut x = settings.margin.left + line.rect.x + run.x_offset;
        for glyph in &run.glyphs {
            let advance = glyph.x_advance + run.letter_spacing;
            // No mark is placed on a whitespace character (the equivalent of the spec's
            // "skip: spaces"). `cluster` is a byte offset within the run's text, but it is
            // looked up with `get` so an out-of-range value cannot panic.
            let ch = run
                .text
                .get(glyph.cluster as usize..)
                .and_then(|rest| rest.chars().next());
            if !ch.is_some_and(|ch| ch.is_whitespace()) {
                content.with_alpha(mark.color.alpha, |content| {
                    render_emphasis_mark(
                        content,
                        mark,
                        x + advance / 2.0,
                        center_y,
                        run,
                        fonts,
                        text_fonts,
                    );
                });
            }
            x += advance;
        }
    }
}

/// Draw one mark centred on `(center_x, center_y)`.
#[allow(clippy::too_many_arguments)]
fn render_emphasis_mark(
    content: &mut RenderTarget<'_>,
    mark: &EmphasisMark,
    center_x: f32,
    center_y: f32,
    run: &TextRun,
    fonts: &FontCollection,
    text_fonts: &TextFonts<'_>,
) {
    let (r, g, b) = (
        mark.color.red as f32 / 255.0,
        mark.color.green as f32 / 255.0,
        mark.color.blue as f32 / 255.0,
    );

    let (shape, filled) = match &mark.style {
        EmphasisStyle::None => return,
        EmphasisStyle::Shape { shape, filled } => (*shape, *filled),
        EmphasisStyle::String(ch) => {
            render_emphasis_glyph(
                content, *ch, center_x, center_y, mark, run, fonts, text_fonts,
            );
            return;
        }
    };

    content.set_fill_rgb(r, g, b);
    content.set_stroke_rgb(r, g, b);
    // The stroke width of an outline-only (`open`) mark is proportional to the mark size.
    let stroke_width = (mark.size * 0.08).max(0.3);
    content.set_line_width(stroke_width);
    content.set_line_cap(LineCapStyle::ButtCap);
    content.set_dash_pattern([], 0.0);

    match shape {
        // `dot` is on the small side and `circle` on the large side (the spec prescribes no
        // exact dimensions, so ratios close to what browsers commonly show are used).
        EmphasisShape::Dot => {
            circle_path(content, center_x, center_y, mark.size * 0.16);
            finish_mark_path(content, filled);
        }
        EmphasisShape::Circle => {
            circle_path(content, center_x, center_y, mark.size * 0.3);
            finish_mark_path(content, filled);
        }
        EmphasisShape::DoubleCircle => {
            // A double circle always draws its outer ring as an outline. Filling the outer
            // ring would crush the inner one and it would look like a plain circle.
            circle_path(content, center_x, center_y, mark.size * 0.34);
            finish_mark_path(content, false);
            circle_path(content, center_x, center_y, mark.size * 0.15);
            finish_mark_path(content, filled);
        }
        EmphasisShape::Triangle => {
            let s = mark.size * 0.34;
            content.move_to(center_x, center_y + s);
            content.line_to(center_x + s, center_y - s);
            content.line_to(center_x - s, center_y - s);
            content.close_path();
            finish_mark_path(content, filled);
        }
        // `sesame` (a sesame dot) is approximated with a vertically elongated ellipse.
        EmphasisShape::Sesame => {
            ellipse_path(
                content,
                center_x,
                center_y,
                mark.size * 0.12,
                mark.size * 0.3,
            );
            finish_mark_path(content, filled);
        }
    }
}

/// Draw a `text-emphasis-style: <string>` mark as a glyph of that run's font.
/// Nothing is drawn in a font lacking that glyph shape.
#[allow(clippy::too_many_arguments)]
fn render_emphasis_glyph(
    content: &mut RenderTarget<'_>,
    ch: char,
    center_x: f32,
    center_y: f32,
    mark: &EmphasisMark,
    run: &TextRun,
    fonts: &FontCollection,
    text_fonts: &TextFonts<'_>,
) {
    let Some(glyph_id) = fonts.get(run.font_index).and_then(|font| font.glyph_id(ch)) else {
        return;
    };
    // A mark is a single glyph, so there is nothing to segment. A colour
    // glyph works here through the same mechanism.
    let target = text_fonts.target(run.font_index, glyph_id);
    let Some(resource_name) = target.resource_name() else {
        return;
    };
    let code = target.code_bytes();
    if code.iter().all(|&b| b == 0) {
        return;
    }

    content.begin_text();
    content.set_fill_rgb(
        mark.color.red as f32 / 255.0,
        mark.color.green as f32 / 255.0,
        mark.color.blue as f32 / 255.0,
    );
    content.set_text_rendering_mode(TextRenderingMode::Fill);
    content.set_font(Name(resource_name.as_bytes()), mark.size);
    content.set_char_spacing(0.0);
    // Treating the mark size as 1em, shift it down and left so it ends up centred.
    content.set_text_matrix([
        1.0,
        0.0,
        0.0,
        1.0,
        center_x - mark.size / 2.0,
        center_y - mark.size / 2.0,
    ]);
    content.show(pdf_writer::Str(&code));
    content.end_text();
}

/// Fill the mark's path (`filled`) or stroke its outline (`open`).
fn finish_mark_path(content: &mut RenderTarget<'_>, filled: bool) {
    if filled {
        content.fill_nonzero();
    } else {
        content.stroke();
    }
}

/// Build the path of a true circle from a centre and a radius (approximated with four Bezier curves).
fn circle_path(content: &mut RenderTarget<'_>, cx: f32, cy: f32, r: f32) {
    ellipse_path(content, cx, cy, r, r);
}

/// Build the path of an ellipse from a centre and horizontal/vertical radii.
fn ellipse_path(content: &mut RenderTarget<'_>, cx: f32, cy: f32, rx: f32, ry: f32) {
    let (kx, ky) = (rx * BEZIER_KAPPA, ry * BEZIER_KAPPA);
    content.move_to(cx + rx, cy);
    content.cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry);
    content.cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy);
    content.cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry);
    content.cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy);
    content.close_path();
}

/// The number of steps in the `text-shadow` blur approximation. The centre plus this many steps in each of four directions are overpainted.
const TEXT_SHADOW_BLUR_STEPS: usize = 2;

/// Draw the `text-shadow`s (call before the text itself). PDF has no blur filter, so it is
/// approximated by overpainting the same glyph run at reduced alpha with tiny offsets.
/// With comma-separated multiples, the later one is drawn further back.
#[allow(clippy::too_many_arguments)]
fn render_text_shadows(
    content: &mut RenderTarget<'_>,
    line: &LineBox,
    fonts: &FontCollection,
    settings: &PageSettings,
    text_fonts: &TextFonts<'_>,
    alpha_gs_names: &[String],
    baseline_y: f32,
) {
    // Reused across runs, like in `render_line`.
    let mut glyph_codes: Vec<u16> = Vec::new();
    for run in &line.runs {
        let Some(shadows) = run.text_shadow.as_deref() else {
            continue;
        };
        if shadows.is_empty() || run.glyphs.is_empty() {
            continue;
        }
        // A shadow is the same glyph run as the text itself, so its advance corrections have to match or it will shift.
        let Some(font) = fonts.get(run.font_index) else {
            continue;
        };
        // Colour glyphs cast no shadow: all that would happen is the artwork
        // itself being redrawn at the shadow's offset.
        let segments = run_segments(run, text_fonts, false, &mut glyph_codes);
        if segments.is_empty() {
            continue;
        }

        let x = settings.margin.left + line.rect.x + run.x_offset;
        let run_baseline_y = baseline_y + run.baseline_shift;
        let shear = if run.italic { ITALIC_SHEAR } else { 0.0 };

        // The first is frontmost, so the later one is further back. They are drawn back to front.
        for shadow in shadows.iter().rev() {
            for (dx, dy, alpha_scale) in shadow_blur_offsets(shadow.blur_radius) {
                let alpha = shadow.color.alpha * alpha_scale;
                if quantize_alpha_step_is_transparent(alpha) {
                    continue;
                }
                content.save_state();
                apply_fill_alpha(content, alpha, alpha_gs_names);
                content.begin_text();
                content.set_fill_rgb(
                    shadow.color.red as f32 / 255.0,
                    shadow.color.green as f32 / 255.0,
                    shadow.color.blue as f32 / 255.0,
                );
                content.set_text_rendering_mode(TextRenderingMode::Fill);
                content.set_char_spacing(run.letter_spacing);
                for segment in &segments {
                    let Some(resource_name) = segment.first.resource_name() else {
                        continue;
                    };
                    content.set_font(Name(resource_name.as_bytes()), run.font_size);
                    // CSS's offset-y is positive downwards; PDF's Y is positive upwards.
                    content.set_text_matrix([
                        1.0,
                        0.0,
                        shear,
                        1.0,
                        x + segment.x + shadow.offset_x + dx,
                        run_baseline_y - shadow.offset_y - dy,
                    ]);
                    show_segment_glyphs(content, run, font, &glyph_codes, segment);
                }
                content.end_text();
                content.restore_state();
            }
        }
    }
}

/// The offsets used to approximate the blur (`(dx, dy, alpha multiplier)`). With a
/// `blur_radius` of 0 it is just the centre, once. Otherwise the centre plus four directions
/// per step, distributed so the alphas add up to roughly 1.
fn shadow_blur_offsets(blur_radius: f32) -> Vec<(f32, f32, f32)> {
    if blur_radius <= 0.0 {
        return vec![(0.0, 0.0, 1.0)];
    }
    let mut offsets = Vec::with_capacity(1 + TEXT_SHADOW_BLUR_STEPS * 4);
    let count = 1 + TEXT_SHADOW_BLUR_STEPS * 4;
    let alpha_scale = 1.0 / count as f32;
    offsets.push((0.0, 0.0, alpha_scale));
    for step in 1..=TEXT_SHADOW_BLUR_STEPS {
        // Spread evenly from the inside of the blur radius to the outside.
        let r = blur_radius * step as f32 / TEXT_SHADOW_BLUR_STEPS as f32;
        offsets.push((r, 0.0, alpha_scale));
        offsets.push((-r, 0.0, alpha_scale));
        offsets.push((0.0, r, alpha_scale));
        offsets.push((0.0, -r, alpha_scale));
    }
    offsets
}

/// Whether an alpha becomes fully transparent after quantisation (that is, drawing it would be invisible).
fn quantize_alpha_step_is_transparent(alpha: f32) -> bool {
    quantize_alpha_step(alpha) == 0
}

/// From the font's `post` (underline) and `OS2` (strikethrough) tables, find the signed
/// offset from the baseline and the line thickness in px. In a font without those tables,
/// `fallback_ratio` (a ratio of the font size) is used as a position relative to the ascent.
fn decoration_metrics(
    font: &crate::fonts::Font,
    font_size: f32,
    metrics: Option<(i16, i16)>,
    fallback_ratio: f32,
) -> (f32, f32) {
    let units_per_em = font.units_per_em() as f32;
    match metrics {
        Some((position, thickness)) if thickness > 0 => (
            position as f32 / units_per_em * font_size,
            thickness as f32 / units_per_em * font_size,
        ),
        _ => (font_size * fallback_ratio, font_size * 0.05),
    }
}
