//! What is drawn in the margins of a page: the `@page` margin boxes, the header and footer HTML
//! ([`PageOverlay`]) and the header and footer lines.

use std::collections::HashMap;
use std::rc::Rc;

use pdf_writer::Ref;

use crate::fonts::FontCollection;
use crate::html::NodeId;
use crate::layout::{shape_standalone_line, LaidOutBox, LineBox, PageSettings, Rect};
use crate::style::{
    resolve_margin_box_content, resolve_page_rules, Color, ComputedStyle, DocumentPage, FontWeight,
    MarginBoxArea, PageRule, PropertyDeclaration, RgbaColor,
};

use super::document::{
    allocate_opacity_forms, collect_line_usage, render_box, to_pdf_y, RefAllocator, RenderTarget,
};
use super::font::FontUsage;
use super::img::{ImageIds, PreparedImage};
use super::text::{render_line, TextFonts};

/// The horizontal and vertical placement of the content in an `@page` margin box (`@top-left` and the other 15).
#[derive(Debug, Clone, Copy, PartialEq)]
enum HAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum VAlign {
    Top,
    Middle,
    Bottom,
}

/// Return the rectangle of one margin box plus the placement rules for its content.
///
/// The coordinate system is the same as `render_line`/`render_image`: relative to the
/// content area (not the inside of the padding/border, but the inside of the page's margins,
/// that is inside `settings.margin`). It has to match the assumption that `render_line`
/// converts to PDF coordinates as `settings.margin.left + line.rect.x` and `to_pdf_y` as
/// `settings.size.height - settings.margin.top - y`. A margin box lies outside that content
/// area, so it is correct for its x/y to go negative or exceed content_width/content_height.
///
/// The four corner boxes are a fixed size; the other twelve share an edge's margin width in thirds
fn margin_box_area_rect(area: MarginBoxArea, settings: &PageSettings) -> (Rect, HAlign, VAlign) {
    let m = settings.margin;
    let content_width = settings.content_width();
    let content_height = settings.content_height();
    let strip_w = content_width / 3.0;
    let strip_h = content_height / 3.0;

    use MarginBoxArea::*;
    match area {
        TopLeftCorner => (
            rect(-m.left, -m.top, m.left, m.top),
            HAlign::Left,
            VAlign::Middle,
        ),
        TopLeft => (
            rect(0.0, -m.top, strip_w, m.top),
            HAlign::Left,
            VAlign::Middle,
        ),
        TopCenter => (
            rect(strip_w, -m.top, strip_w, m.top),
            HAlign::Center,
            VAlign::Middle,
        ),
        TopRight => (
            rect(strip_w * 2.0, -m.top, strip_w, m.top),
            HAlign::Right,
            VAlign::Middle,
        ),
        TopRightCorner => (
            rect(content_width, -m.top, m.right, m.top),
            HAlign::Right,
            VAlign::Middle,
        ),

        BottomLeftCorner => (
            rect(-m.left, content_height, m.left, m.bottom),
            HAlign::Left,
            VAlign::Middle,
        ),
        BottomLeft => (
            rect(0.0, content_height, strip_w, m.bottom),
            HAlign::Left,
            VAlign::Middle,
        ),
        BottomCenter => (
            rect(strip_w, content_height, strip_w, m.bottom),
            HAlign::Center,
            VAlign::Middle,
        ),
        BottomRight => (
            rect(strip_w * 2.0, content_height, strip_w, m.bottom),
            HAlign::Right,
            VAlign::Middle,
        ),
        BottomRightCorner => (
            rect(content_width, content_height, m.right, m.bottom),
            HAlign::Right,
            VAlign::Middle,
        ),

        LeftTop => (
            rect(-m.left, 0.0, m.left, strip_h),
            HAlign::Center,
            VAlign::Top,
        ),
        LeftMiddle => (
            rect(-m.left, strip_h, m.left, strip_h),
            HAlign::Center,
            VAlign::Middle,
        ),
        LeftBottom => (
            rect(-m.left, strip_h * 2.0, m.left, strip_h),
            HAlign::Center,
            VAlign::Bottom,
        ),

        RightTop => (
            rect(content_width, 0.0, m.right, strip_h),
            HAlign::Center,
            VAlign::Top,
        ),
        RightMiddle => (
            rect(content_width, strip_h, m.right, strip_h),
            HAlign::Center,
            VAlign::Middle,
        ),
        RightBottom => (
            rect(content_width, strip_h * 2.0, m.right, strip_h),
            HAlign::Center,
            VAlign::Bottom,
        ),
    }
}

pub(super) fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

/// Build, from a margin box's declaration list, the minimum style shaping needs (`font-*`
/// and `color` only, overriding onto `ComputedStyle::default`). A margin box has no DOM
/// element, so there is no cascade or inheritance.
fn margin_box_style(decls: &[PropertyDeclaration]) -> ComputedStyle {
    let mut style = ComputedStyle::default();
    for decl in decls {
        match decl {
            PropertyDeclaration::FontSize(v) => {
                style.font_size = v.resolve(style.font_size.0, style.font_size.0)
            }
            PropertyDeclaration::FontFamily(v) => style.font_family = v.clone(),
            PropertyDeclaration::FontWeight(v) => style.font_weight = v.resolve(FontWeight::NORMAL),
            PropertyDeclaration::FontStyle(v) => style.font_style = *v,
            PropertyDeclaration::Color(Color::Rgba {
                red,
                green,
                blue,
                alpha,
            }) => {
                style.color = RgbaColor {
                    red: *red,
                    green: *green,
                    blue: *blue,
                    alpha: *alpha,
                }
            }
            _ => {}
        }
    }
    style
}

struct ShapedMarginBox {
    rect: Rect,
    h_align: HAlign,
    v_align: VAlign,
    line: LineBox,
}

/// A subdocument drawn over the page's margin area
/// (`--header-html`/`--footer-html`).
///
/// It holds a laid-out list of boxes plus the `PageSettings` its drawing is relative to.
/// Making that a dedicated `PageSettings` aligned to the margin area lets the existing
/// `render_box` (which derives y coordinates from `settings`) be reused unchanged.
#[derive(Clone)]
pub struct PageOverlay {
    pub boxes: Vec<LaidOutBox>,
    pub background_images: HashMap<NodeId, Rc<PreparedImage>>,
    pub styles: HashMap<NodeId, Rc<ComputedStyle>>,
    /// The drawing settings relative to the margin area.
    pub settings: PageSettings,
    /// The clip rectangle trimming any overflow (CSS px of `settings`, origin at the page's top
    /// left): the top margin for a header, everything below the top margin for a footer.
    pub clip: Rect,
}

/// Scale what is laid out on the page `settings` to the page `page_settings` it is drawn on: the
/// same paper, whose CSS px have another size when smart shrinking has made one of them larger.
fn scale_to_page(
    content: &mut RenderTarget<'_>,
    settings: &PageSettings,
    page_settings: &PageSettings,
) {
    if settings.size.width != page_settings.size.width {
        let scale = page_settings.size.width / settings.size.width;
        content.transform([scale, 0.0, 0.0, scale, 0.0, 0.0]);
    }
}

/// Draw a [`PageOverlay`] into the content stream of the page `page_settings`.
///
/// Returns the Form XObjects of its opacity groups, for the caller to write out. Their Refs are
/// allocated here, for this overlay alone: the header and the footer are documents of their
/// own, so the same `NodeId` can be an element of each.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_page_overlay(
    content: &mut RenderTarget<'_>,
    overlay: &PageOverlay,
    page_settings: &PageSettings,
    fonts: &FontCollection,
    text_fonts: &TextFonts<'_>,
    alpha_gs_names: &[String],
    image_ids: &HashMap<usize, ImageIds>,
    alloc: &mut RefAllocator,
) -> Vec<(Ref, Vec<u8>)> {
    if overlay.boxes.is_empty() {
        return Vec::new();
    }
    let opacity_form_ids = allocate_opacity_forms(&overlay.boxes, &overlay.styles, alloc);
    let mut pending_forms: Vec<(Ref, Vec<u8>)> = Vec::new();

    content.save_state();
    scale_to_page(content, &overlay.settings, page_settings);
    // Clip to `overlay.clip` (the margin is never grown automatically): a header to the top
    // margin, a footer to everything below the top margin, so what a footer pulls up above
    // the bottom margin draws over the content area (see `overlay_area` in `engine/overlays.rs`).
    let y = overlay.settings.size.height - overlay.clip.y - overlay.clip.height;
    content.rect(overlay.clip.x, y, overlay.clip.width, overlay.clip.height);
    content.clip_nonzero();
    content.end_path();

    for b in &overlay.boxes {
        render_box(
            content,
            b,
            &overlay.styles,
            fonts,
            &overlay.settings,
            text_fonts,
            image_ids,
            &overlay.background_images,
            alpha_gs_names,
            &opacity_form_ids,
            &mut pending_forms,
        );
    }
    content.restore_state();
    pending_forms
}

/// Draw the rule for `--header-line`/`--footer-line` into the content stream of the page
/// `page_settings`.
///
/// A margin box supports no decoration (no borders), so it is drawn directly as a horizontal
/// line when the page is drawn. The positions are the top (header) and bottom (footer) of the content area.
pub(super) fn render_header_footer_rules(
    content: &mut RenderTarget<'_>,
    settings: &PageSettings,
    page_settings: &PageSettings,
    header_line: bool,
    footer_line: bool,
) {
    if !header_line && !footer_line {
        return;
    }
    let x0 = settings.margin.left;
    let x1 = settings.size.width - settings.margin.right;

    content.save_state();
    scale_to_page(content, settings, page_settings);
    content.set_stroke_rgb(0.0, 0.0, 0.0);
    content.set_line_width(1.0);
    if header_line {
        let y = to_pdf_y(settings, 0.0);
        content.move_to(x0, y);
        content.line_to(x1, y);
        content.stroke();
    }
    if footer_line {
        let y = to_pdf_y(settings, settings.content_height());
        content.move_to(x0, y);
        content.line_to(x1, y);
        content.stroke();
    }
    content.restore_state();
}

/// Return the margin boxes that should really be drawn on this page - only those whose
/// `content` is non-empty - already shaped. Shared by both drawing (`render_margin_boxes`)
/// and glyph usage collection (`collect_margin_box_usage`).
fn shape_margin_boxes_for_page(
    settings: &PageSettings,
    fonts: &FontCollection,
    page_rules: &[PageRule],
    page_number: usize,
    at: DocumentPage,
    total_pages: Option<usize>,
) -> Vec<ShapedMarginBox> {
    if page_rules.is_empty() {
        return Vec::new();
    }
    // `:first` is page number 1, and the first page of each document after the first (#173).
    let is_first = page_number == 1 || at.starts;
    let is_left = page_number.is_multiple_of(2);
    let resolved = resolve_page_rules(page_rules, is_first, is_left);

    resolved
        .margin_boxes
        .iter()
        .filter_map(|(area, decls)| {
            let content_decl = decls.iter().rev().find_map(|d| match d {
                PropertyDeclaration::Content(parts) => Some(parts.clone()),
                _ => None,
            })?;
            let parts = content_decl?;
            let text = resolve_margin_box_content(&parts, page_number, total_pages, at);
            if text.is_empty() {
                return None;
            }
            let style = margin_box_style(decls);
            let (rect, h_align, v_align) = margin_box_area_rect(*area, settings);
            let line = shape_standalone_line(&text, &style, fonts, 0.0, 0.0);
            Some(ShapedMarginBox {
                rect,
                h_align,
                v_align,
                line,
            })
        })
        .collect()
}

/// Draw the settled result of `shape_margin_boxes_for_page` into the content stream of the page
/// `page_settings` for real (placing the origin according to the alignment and then reusing
/// `render_line`).
#[allow(clippy::too_many_arguments)]
pub(super) fn render_margin_boxes(
    content: &mut RenderTarget<'_>,
    settings: &PageSettings,
    page_settings: &PageSettings,
    fonts: &FontCollection,
    page_rules: &[PageRule],
    page_number: usize,
    at: DocumentPage,
    total_pages: Option<usize>,
    text_fonts: &TextFonts<'_>,
) {
    for shaped in
        shape_margin_boxes_for_page(settings, fonts, page_rules, page_number, at, total_pages)
    {
        let mut line = shaped.line;
        line.rect.x = match shaped.h_align {
            HAlign::Left => shaped.rect.x,
            HAlign::Center => shaped.rect.x + (shaped.rect.width - line.rect.width) / 2.0,
            HAlign::Right => shaped.rect.x + shaped.rect.width - line.rect.width,
        };
        line.rect.y = match shaped.v_align {
            VAlign::Top => shaped.rect.y,
            VAlign::Middle => shaped.rect.y + (shaped.rect.height - line.rect.height) / 2.0,
            VAlign::Bottom => shaped.rect.y + shaped.rect.height - line.rect.height,
        };
        let scaled = settings.size.width != page_settings.size.width;
        if scaled {
            content.save_state();
            scale_to_page(content, settings, page_settings);
        }
        render_line(content, &line, fonts, settings, text_fonts, &[]);
        if scaled {
            content.restore_state();
        }
    }
}

/// Collect the glyphs the margin boxes use, for font subsetting
/// (reusing the same `shape_margin_boxes_for_page` as `render_margin_boxes`).
pub(super) fn collect_margin_box_usage(
    settings: &PageSettings,
    fonts: &FontCollection,
    page_rules: &[PageRule],
    page_number: usize,
    at: DocumentPage,
    total_pages: Option<usize>,
    usages: &mut [FontUsage],
) {
    for shaped in
        shape_margin_boxes_for_page(settings, fonts, page_rules, page_number, at, total_pages)
    {
        collect_line_usage(&shaped.line, fonts, usages);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{EdgeSizes, PageSize};

    #[test]
    fn margin_box_area_rect_places_corners_and_strips_relative_to_the_content_area() {
        // Assumes an A4 equivalent with margins of 80 (top/bottom) and 60 (left/right). The
        // coordinate system is relative to the content area, as in `render_line` (a margin box
        // lies outside it, so negative values and values past content are correct).
        let settings = PageSettings {
            size: PageSize {
                width: 800.0,
                height: 1100.0,
            },
            margin: EdgeSizes {
                top: 80.0,
                right: 60.0,
                bottom: 80.0,
                left: 60.0,
            },
        };
        let content_width = settings.content_width();
        let content_height = settings.content_height();

        let (top_left_corner, h, v) = margin_box_area_rect(MarginBoxArea::TopLeftCorner, &settings);
        assert_eq!(
            top_left_corner,
            Rect {
                x: -60.0,
                y: -80.0,
                width: 60.0,
                height: 80.0
            }
        );
        assert_eq!((h, v), (HAlign::Left, VAlign::Middle));

        let (top_center, h, v) = margin_box_area_rect(MarginBoxArea::TopCenter, &settings);
        assert_eq!(top_center.y, -80.0);
        assert_eq!(top_center.height, 80.0);
        assert_eq!(top_center.x, content_width / 3.0);
        assert_eq!((h, v), (HAlign::Center, VAlign::Middle));

        let (bottom_center, h, v) = margin_box_area_rect(MarginBoxArea::BottomCenter, &settings);
        assert_eq!(bottom_center.y, content_height);
        assert_eq!(bottom_center.height, 80.0);
        assert_eq!((h, v), (HAlign::Center, VAlign::Middle));

        let (bottom_right_corner, ..) =
            margin_box_area_rect(MarginBoxArea::BottomRightCorner, &settings);
        assert_eq!(
            bottom_right_corner,
            Rect {
                x: content_width,
                y: content_height,
                width: 60.0,
                height: 80.0
            }
        );

        let (right_middle, h, v) = margin_box_area_rect(MarginBoxArea::RightMiddle, &settings);
        assert_eq!(right_middle.x, content_width);
        assert_eq!(right_middle.width, 60.0);
        assert_eq!(right_middle.y, content_height / 3.0);
        assert_eq!((h, v), (HAlign::Center, VAlign::Middle));
    }
}
