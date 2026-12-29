//! Drawing backgrounds: the colour, the tiles of a `background-image`, and the backgrounds of
//! table rows and row groups.

use std::collections::HashMap;
use std::rc::Rc;

use pdf_writer::Ref;

use crate::html::NodeId;
use crate::layout::{LaidOutTableRow, PageSettings, Rect};
use crate::style::{
    BackgroundRepeat, BackgroundSize, ComputedStyle, LengthPercentage, LengthPercentageOrAuto,
    RgbaColor,
};

use super::corner_radius::{clip_to_box, has_radius, CornerRadiusPx};
use super::document::{apply_fill_alpha, resolve_length_percentage, to_pdf_y, RenderTarget};
use super::img::{ImageIds, PreparedImage};
use super::replaced::render_image;

pub(super) fn render_background(
    content: &mut RenderTarget<'_>,
    border_box: Rect,
    color: RgbaColor,
    settings: &PageSettings,
    alpha_gs_names: &[String],
) {
    let x = settings.margin.left + border_box.x;
    let y = to_pdf_y(settings, border_box.y + border_box.height);
    let use_alpha = color.alpha < 1.0;
    if use_alpha {
        content.save_state();
        apply_fill_alpha(content, color.alpha, alpha_gs_names);
    }
    content.set_fill_rgb(
        color.red as f32 / 255.0,
        color.green as f32 / 255.0,
        color.blue as f32 / 255.0,
    );
    content.rect(x, y, border_box.width, border_box.height);
    content.fill_nonzero();
    if use_alpha {
        content.restore_state();
    }
}

/// The information needed to draw a `background-image`. `render_box` resolves it from
/// `b.node` through the side map (`background_images`).
#[derive(Debug, Clone, Copy)]
pub(super) struct BackgroundImagePaint {
    pub(super) resource: Ref,
    /// The intrinsic size (px). It can be fractional for an SVG (see [`PreparedImage`]).
    pub(super) intrinsic_width: f32,
    pub(super) intrinsic_height: f32,
}

impl BackgroundImagePaint {
    /// `None` when the image has no `Ref`, as it cannot be drawn.
    pub(super) fn new(
        image: &Rc<PreparedImage>,
        image_ids: &HashMap<usize, ImageIds>,
    ) -> Option<Self> {
        let ids = image_ids.get(&(Rc::as_ptr(image) as usize))?;
        Some(Self {
            resource: ids.root,
            intrinsic_width: image.width,
            intrinsic_height: image.height,
        })
    }
}

/// Compute, from `background-size`/`-position`/`-repeat`, the rectangles of the image tiles
/// that should really be drawn (in border-box-relative coordinates, in layout space). The
/// tiles are sized and positioned from `border_box`, and repeat to cover `painting_area`: the
/// same box, but for the canvas. Where the intrinsic size is degenerate (contains a 0) it falls
/// back to drawing one image plainly over the whole border box (a division-by-zero guard).
fn background_tile_rects(
    border_box: Rect,
    painting_area: Rect,
    style: &ComputedStyle,
    intrinsic: (f32, f32),
) -> Vec<Rect> {
    let (iw, ih) = intrinsic;
    if iw <= 0.0 || ih <= 0.0 {
        return vec![border_box];
    }

    let (draw_w, draw_h) = match style.background_size {
        BackgroundSize::Cover => {
            let scale = (border_box.width / iw).max(border_box.height / ih);
            (iw * scale, ih * scale)
        }
        BackgroundSize::Contain => {
            let scale = (border_box.width / iw).min(border_box.height / ih);
            (iw * scale, ih * scale)
        }
        BackgroundSize::WidthHeight(w, h) => {
            let resolved_w = resolve_background_size_component(w, border_box.width);
            let resolved_h = resolve_background_size_component(h, border_box.height);
            match (resolved_w, resolved_h) {
                (Some(w), Some(h)) => (w, h),
                (Some(w), None) => (w, w * ih / iw),
                (None, Some(h)) => (h * iw / ih, h),
                (None, None) => (iw, ih),
            }
        }
    };
    if draw_w <= 0.0 || draw_h <= 0.0 {
        return Vec::new();
    }

    let origin_x = border_box.x
        + resolve_background_position_offset(
            style.background_position.horizontal,
            border_box.width,
            draw_w,
        );
    let origin_y = border_box.y
        + resolve_background_position_offset(
            style.background_position.vertical,
            border_box.height,
            draw_h,
        );

    let (repeat_x, repeat_y) = match style.background_repeat {
        BackgroundRepeat::Repeat => (true, true),
        BackgroundRepeat::RepeatX => (true, false),
        BackgroundRepeat::RepeatY => (false, true),
        BackgroundRepeat::NoRepeat => (false, false),
    };

    let xs = tile_starts(
        origin_x,
        draw_w,
        painting_area.x,
        painting_area.x + painting_area.width,
        repeat_x,
    );
    let ys = tile_starts(
        origin_y,
        draw_h,
        painting_area.y,
        painting_area.y + painting_area.height,
        repeat_y,
    );

    xs.into_iter()
        .flat_map(|x| {
            ys.iter().map(move |&y| Rect {
                x,
                y,
                width: draw_w,
                height: draw_h,
            })
        })
        .collect()
}

/// Resolve one axis of the `background-size` setting: `None` for `auto` (leaving it to be
/// derived from the aspect ratio), and otherwise a px value relative to `basis` (the corresponding side of the border box).
fn resolve_background_size_component(value: LengthPercentageOrAuto, basis: f32) -> Option<f32> {
    match value {
        LengthPercentageOrAuto::Auto => None,
        LengthPercentageOrAuto::LengthPercentage(lp) => Some(resolve_length_percentage(lp, basis)),
    }
}

/// From the computed value of one axis of `background-position`, find the offset (px) from
/// the border box's origin. A percentage is a proportion of `(container - tile)` (the
/// formula the CSS spec gives); a length is used directly as the offset from the origin.
pub(super) fn resolve_background_position_offset(
    value: LengthPercentage,
    container: f32,
    tile: f32,
) -> f32 {
    match value {
        LengthPercentage::Length(l) => l,
        LengthPercentage::Percentage(p) => (container - tile) * p,
        LengthPercentage::Calc { px, percent } => px + (container - tile) * percent,
    }
}

/// Enumerate the tile start coordinates along one axis. With `repeat` false, or a tile width
/// of 0 or less, only the one at `origin`. Otherwise they run from `origin` at intervals of
/// `tile`, as many as are needed to cover `[min, max)` (the painting area's extent).
/// Defensively it stops past 200 tiles per axis (a failsafe against a pathologically small `background-size`).
fn tile_starts(origin: f32, tile: f32, min: f32, max: f32, repeat: bool) -> Vec<f32> {
    if !repeat || tile <= 0.0 {
        return vec![origin];
    }
    const MAX_TILES_PER_AXIS: usize = 200;
    let steps_back = ((origin - min) / tile).ceil().max(0.0);
    let first = origin - steps_back * tile;

    let mut starts = Vec::new();
    let mut x = first;
    while x < max && starts.len() < MAX_TILES_PER_AXIS {
        starts.push(x);
        x += tile;
    }
    starts
}

/// Draw the rectangles computed by [`background_tile_rects`]. Unless there is exactly one
/// tile and it fits inside a border box without rounded corners (as with
/// `background-repeat: no-repeat` plus no `background-size`), a clip to the border box is
/// interposed (the same pattern as the `overflow` clip) so the tiles cannot spill out of the
/// box. With a `border-radius`, the clip follows the border edge curve (CSS Backgrounds 3, 5.3).
pub(super) fn render_background_image(
    content: &mut RenderTarget<'_>,
    border_box: Rect,
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
    style: &ComputedStyle,
    settings: &PageSettings,
    paint: &BackgroundImagePaint,
) {
    render_tiles(
        content, border_box, border_box, radii, style, settings, paint,
    );
}

/// Draw the background image of the canvas: sized and positioned from the box of the root
/// element, `root_box`, and painted over `page_area` (CSS 2.1 section 14.2).
pub(super) fn render_canvas_image(
    content: &mut RenderTarget<'_>,
    root_box: Rect,
    page_area: Rect,
    style: &ComputedStyle,
    settings: &PageSettings,
    paint: &BackgroundImagePaint,
) {
    let square = Default::default();
    render_tiles(content, root_box, page_area, square, style, settings, paint);
}

fn render_tiles(
    content: &mut RenderTarget<'_>,
    border_box: Rect,
    painting_area: Rect,
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
    style: &ComputedStyle,
    settings: &PageSettings,
    paint: &BackgroundImagePaint,
) {
    let rects = background_tile_rects(
        border_box,
        painting_area,
        style,
        (paint.intrinsic_width, paint.intrinsic_height),
    );
    if rects.is_empty() {
        return;
    }

    let fits_without_clip = rects.len() == 1
        && !has_radius(radii)
        && rects[0].x >= painting_area.x
        && rects[0].y >= painting_area.y
        && rects[0].x + rects[0].width <= painting_area.x + painting_area.width
        && rects[0].y + rects[0].height <= painting_area.y + painting_area.height;

    if !fits_without_clip {
        content.save_state();
        clip_to_box(content, painting_area, radii, settings);
    }

    for rect in rects {
        render_image(content, rect, settings, paint.resource);
    }

    if !fits_without_clip {
        content.restore_state();
    }
}

/// Paint a `<tr>`'s (`display: table-row`'s) `background-color` as a rectangle covering that
/// row's cells.
///
/// The union of the border boxes of the cells belonging to the row is taken as the row's
/// rectangle (with `border-spacing`, the gaps between cells are painted with the row
/// background too, which looks the same as CSS2.1 17.5.1's drawing order, where the row
/// background sits beneath the cell backgrounds). A row with no cells draws nothing.
/// Both the CSS `tr { background-color: ... }` and the legacy presentational attribute
/// `<tr bgcolor>` are drawn through this path.
pub(super) fn render_row_background(
    content: &mut RenderTarget<'_>,
    row: &LaidOutTableRow,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    settings: &PageSettings,
    alpha_gs_names: &[String],
) {
    // An anonymous row (`node: None`) cannot have a background set, so nothing is drawn.
    let Some(style) = row.node.and_then(|node| styles.get(&node)) else {
        return;
    };
    if style.background_color.alpha <= 0.0 || row.cells.is_empty() {
        return;
    }

    let mut left = f32::MAX;
    let mut right = f32::MIN;
    let mut top = f32::MAX;
    let mut bottom = f32::MIN;
    for cell in &row.cells {
        let b = cell.layout.border_box();
        left = left.min(b.x);
        right = right.max(b.x + b.width);
        top = top.min(b.y);
        bottom = bottom.max(b.y + b.height);
    }
    if right <= left || bottom <= top {
        return;
    }

    let use_alpha = style.background_color.alpha < 1.0;
    if use_alpha {
        content.save_state();
        apply_fill_alpha(content, style.background_color.alpha, alpha_gs_names);
    }
    content.set_fill_rgb(
        style.background_color.red as f32 / 255.0,
        style.background_color.green as f32 / 255.0,
        style.background_color.blue as f32 / 255.0,
    );
    let x = settings.margin.left + left;
    let y_bottom = to_pdf_y(settings, bottom);
    content.rect(x, y_bottom, right - left, bottom - top);
    content.fill_nonzero();
    if use_alpha {
        content.restore_state();
    }
}

/// Paint the `background-color` of each `<thead>`/`<tbody>`/`<tfoot>` behind the cells of its
/// rows (CSS2.1 17.5.1, layer 3 of 6).
///
/// Each cell's border box is filled rather than the union of the rows: with
/// `border-collapse: separate`, the `border-spacing` gaps always show the table's background.
/// On a page fragment `rows` holds only the rows placed on that page (plus the repeated
/// `<thead>` rows), so the fill covers only those.
pub(super) fn render_row_group_backgrounds(
    content: &mut RenderTarget<'_>,
    rows: &[LaidOutTableRow],
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    settings: &PageSettings,
    alpha_gs_names: &[String],
) {
    // The rows of a group are consecutive, so each run sharing a `group` is one fill.
    for run in rows.chunk_by(|a, b| a.group == b.group) {
        let Some(style) = run[0].group.and_then(|node| styles.get(&node)) else {
            continue;
        };
        let color = style.background_color;
        let cells: Vec<Rect> = run
            .iter()
            .flat_map(|row| &row.cells)
            .map(|cell| cell.layout.border_box())
            .filter(|b| b.width > 0.0 && b.height > 0.0)
            .collect();
        if color.alpha <= 0.0 || cells.is_empty() {
            continue;
        }
        let use_alpha = color.alpha < 1.0;
        if use_alpha {
            content.save_state();
            apply_fill_alpha(content, color.alpha, alpha_gs_names);
        }
        content.set_fill_rgb(
            color.red as f32 / 255.0,
            color.green as f32 / 255.0,
            color.blue as f32 / 255.0,
        );
        // All the cells go into one path and one fill, so a translucent colour is not doubled
        // where collapsed borders make neighbouring cells overlap.
        for b in cells {
            let y_bottom = to_pdf_y(settings, b.y + b.height);
            content.rect(settings.margin.left + b.x, y_bottom, b.width, b.height);
        }
        content.fill_nonzero();
        if use_alpha {
            content.restore_state();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_tile_rects_defaults_to_intrinsic_size_tiled_from_the_top_left() {
        let border_box = Rect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 60.0,
        };
        let style = ComputedStyle::default();
        let rects = background_tile_rects(border_box, border_box, &style, (40.0, 30.0));
        // With the defaults (position: 0% 0%, size: auto auto, repeat: repeat), tiles of the
        // intrinsic size (40x30) are laid from the top left.
        assert!(rects.iter().all(|r| r.width == 40.0 && r.height == 30.0));
        assert!(rects.contains(&Rect {
            x: 0.0,
            y: 0.0,
            width: 40.0,
            height: 30.0
        }));
        // Covering a width of 100 in steps of 40 needs 3 columns (0,40,80); a height of 60 in steps of 30 needs 2 rows (0,30).
        assert_eq!(rects.len(), 3 * 2);
    }

    #[test]
    fn background_tile_rects_cover_scales_up_to_fill_the_box_uniformly() {
        let border_box = Rect {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 100.0,
        };
        let style = ComputedStyle {
            background_size: BackgroundSize::Cover,
            background_repeat: BackgroundRepeat::NoRepeat,
            ..ComputedStyle::default()
        };
        let rects = background_tile_rects(border_box, border_box, &style, (100.0, 50.0));
        assert_eq!(
            rects,
            vec![Rect {
                x: 0.0,
                y: 0.0,
                width: 200.0,
                height: 100.0
            }]
        );
    }

    #[test]
    fn background_tile_rects_contain_scales_down_and_centers_by_default_position() {
        let border_box = Rect {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 100.0,
        };
        // `background-position: center`.
        let style = ComputedStyle {
            background_size: BackgroundSize::Contain,
            background_repeat: BackgroundRepeat::NoRepeat,
            background_position: crate::style::BackgroundPosition {
                horizontal: LengthPercentage::Percentage(0.5),
                vertical: LengthPercentage::Percentage(0.5),
            },
            ..ComputedStyle::default()
        };
        let rects = background_tile_rects(border_box, border_box, &style, (100.0, 100.0));
        // scale = min(200/100, 100/100) = 1, so it stays 100x100 and is centred.
        assert_eq!(
            rects,
            vec![Rect {
                x: 50.0,
                y: 0.0,
                width: 100.0,
                height: 100.0
            }]
        );
    }

    #[test]
    fn background_tile_rects_caps_tile_count_per_axis_for_pathological_sizes() {
        let border_box = Rect {
            x: 0.0,
            y: 0.0,
            width: 100_000.0,
            height: 10.0,
        };
        let style = ComputedStyle {
            background_size: BackgroundSize::WidthHeight(
                LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Length(1.0)),
                LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Length(10.0)),
            ),
            ..ComputedStyle::default()
        };
        let rects = background_tile_rects(border_box, border_box, &style, (1.0, 10.0));
        // Covering 100,000px with a 1px-wide tile would really need 100,000 of them, but it
        // stops at 200 per axis.
        assert_eq!(rects.len(), 200);
    }
}
