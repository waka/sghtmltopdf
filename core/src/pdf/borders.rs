//! Drawing the borders and the CSS `outline` of a box. (The outline of the document, its
//! bookmarks, is in `outline`.)
//!
//! A border edge is drawn only where `border-style` is not `none` and the width is greater
//! than 0. `solid`/`double` fill each edge as a quadrilateral running from the outside of
//! the border box to the inside (a trapezium where the widths differ). Two adjacent edges
//! compute their vertices independently from the shared corners (outer and inner), so even
//! with differing widths and colours the corners mitre diagonally (as in a picture frame).
//! `dashed`/`dotted` express the dash pattern as a stroke, so they keep the traditional
//! approach of stroking the centre line of the width (no mitring).
//! Where no `border-radius` is set and all four edges share a width, style and colour, they
//! are stroked together as one rounded Bezier path; anything else (no rounding, or four
//! edges that differ) falls back to the per-edge drawing above.
//!
//! - Even where `border-radius` is set, if the four edges differ in width, style or colour
//!   the rounding is given up and it falls back to stroking four straight edges (complex
//!   per-corner blending is not supported)

use pdf_writer::types::LineCapStyle;

use crate::layout::{FragmentPosition, Layout, PageSettings};
use crate::style::{BorderStyle, ComputedStyle, RgbaColor};

use super::corner_radius::{rounded_rect_path, CornerRadiusPx, BEZIER_KAPPA};
use super::document::{to_pdf_y, RenderTarget};

/// Build the stroke path of a uniform rounded border whose centre line sits `inset` inside the
/// border box `(x0, y_top, x1, y_bottom)` (PDF space). A whole box gets a closed rounded
/// rectangle. A fragment of a box split by pagination (`box-decoration-break: slice`) has no
/// border at the break, so its path is left open there: the sides run all the way to the
/// fragment's edge, a `First` fragment draws only its top, a `Last` fragment only its bottom,
/// and a `Middle` fragment just the two sides. `radii` must already come from
/// [`effective_radii`], which leaves the corners at a break square.
pub(super) fn rounded_border_path(
    content: &mut RenderTarget<'_>,
    (x0, y_top, x1, y_bottom): (f32, f32, f32, f32),
    inset: f32,
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
    fragment: FragmentPosition,
) {
    let has_top = matches!(fragment, FragmentPosition::Whole | FragmentPosition::First);
    let has_bottom = matches!(fragment, FragmentPosition::Whole | FragmentPosition::Last);
    let left = x0 + inset;
    let right = x1 - inset;
    let top = if has_top { y_top - inset } else { y_top };
    let bottom = if has_bottom {
        y_bottom + inset
    } else {
        y_bottom
    };

    if has_top && has_bottom {
        rounded_rect_path(content, left, top, right, bottom, radii);
        return;
    }

    let max_rx = ((right - left) / 2.0).max(0.0);
    let max_ry = ((top - bottom) / 2.0).max(0.0);
    let clamp = |(rx, ry): CornerRadiusPx| (rx.clamp(0.0, max_rx), ry.clamp(0.0, max_ry));
    let (tl, tr, br, bl) = radii;

    if has_top {
        // Up the left side, across the top, and down the right side.
        let (rx_tl, ry_tl) = clamp(tl);
        let (rx_tr, ry_tr) = clamp(tr);
        content.move_to(left, bottom);
        content.line_to(left, top - ry_tl);
        if rx_tl > 0.0 || ry_tl > 0.0 {
            let kx = rx_tl * BEZIER_KAPPA;
            let ky = ry_tl * BEZIER_KAPPA;
            content.cubic_to(
                left,
                top - ry_tl + ky,
                left + rx_tl - kx,
                top,
                left + rx_tl,
                top,
            );
        }
        content.line_to(right - rx_tr, top);
        if rx_tr > 0.0 || ry_tr > 0.0 {
            let kx = rx_tr * BEZIER_KAPPA;
            let ky = ry_tr * BEZIER_KAPPA;
            content.cubic_to(
                right - rx_tr + kx,
                top,
                right,
                top - ry_tr + ky,
                right,
                top - ry_tr,
            );
        }
        content.line_to(right, bottom);
    } else if has_bottom {
        // Down the right side, across the bottom, and up the left side.
        let (rx_br, ry_br) = clamp(br);
        let (rx_bl, ry_bl) = clamp(bl);
        content.move_to(right, top);
        content.line_to(right, bottom + ry_br);
        if rx_br > 0.0 || ry_br > 0.0 {
            let kx = rx_br * BEZIER_KAPPA;
            let ky = ry_br * BEZIER_KAPPA;
            content.cubic_to(
                right,
                bottom + ry_br - ky,
                right - rx_br + kx,
                bottom,
                right - rx_br,
                bottom,
            );
        }
        content.line_to(left + rx_bl, bottom);
        if rx_bl > 0.0 || ry_bl > 0.0 {
            let kx = rx_bl * BEZIER_KAPPA;
            let ky = ry_bl * BEZIER_KAPPA;
            content.cubic_to(
                left + rx_bl - kx,
                bottom,
                left,
                bottom + ry_bl - ky,
                left,
                bottom + ry_bl,
            );
        }
        content.line_to(left, top);
    } else {
        content.move_to(left, bottom);
        content.line_to(left, top);
        content.move_to(right, top);
        content.line_to(right, bottom);
    }
}

/// Whether all four edges' `border-width`/`border-style`/`border-color` match.
pub(super) fn is_uniform_border(style: &ComputedStyle) -> bool {
    style.border_top_width == style.border_right_width
        && style.border_top_width == style.border_bottom_width
        && style.border_top_width == style.border_left_width
        && style.border_top_style == style.border_right_style
        && style.border_top_style == style.border_bottom_style
        && style.border_top_style == style.border_left_style
        && style.border_top_color == style.border_right_color
        && style.border_top_color == style.border_bottom_color
        && style.border_top_color == style.border_left_color
}

/// Draw the `outline`. Unlike `border` it has no effect on layout at all, so `layout` is only
/// read and never modified. The only difference from `render_border` is that it draws outside
/// the border box, at the outline-width thickness; everything else (how the four edges'
/// vertices are built, delegating to `render_border_side`) reuses exactly the same machinery.
/// `outline-offset` (the gap between the outline and the border box) is not supported and is always 0.
pub(super) fn render_outline(
    content: &mut RenderTarget<'_>,
    layout: &Layout,
    style: &ComputedStyle,
    settings: &PageSettings,
) {
    let t = style.outline_width.0;
    if t <= 0.0 || style.outline_style == BorderStyle::None {
        return;
    }
    let border_box = layout.border_box();
    let x0 = settings.margin.left + border_box.x;
    let x1 = x0 + border_box.width;
    let y_top = to_pdf_y(settings, border_box.y);
    let y_bottom = to_pdf_y(settings, border_box.y + border_box.height);

    // The outline's inner edge (the border box itself).
    let tl_inner = (x0, y_top);
    let tr_inner = (x1, y_top);
    let br_inner = (x1, y_bottom);
    let bl_inner = (x0, y_bottom);
    // The outline's outer edge (extending `t` beyond the border box).
    let tl_outer = (x0 - t, y_top + t);
    let tr_outer = (x1 + t, y_top + t);
    let br_outer = (x1 + t, y_bottom - t);
    let bl_outer = (x0 - t, y_bottom - t);

    render_border_side(
        content,
        BorderSideKind::Top,
        style.outline_style,
        style.outline_color,
        t,
        BorderSideCorners::new(tl_outer, tr_outer, tr_inner, tl_inner),
    );
    render_border_side(
        content,
        BorderSideKind::Right,
        style.outline_style,
        style.outline_color,
        t,
        BorderSideCorners::new(tr_outer, br_outer, br_inner, tr_inner),
    );
    render_border_side(
        content,
        BorderSideKind::Bottom,
        style.outline_style,
        style.outline_color,
        t,
        BorderSideCorners::new(br_outer, bl_outer, bl_inner, br_inner),
    );
    render_border_side(
        content,
        BorderSideKind::Left,
        style.outline_style,
        style.outline_color,
        t,
        BorderSideCorners::new(bl_outer, tl_outer, tl_inner, bl_inner),
    );
}

/// Draw the borders according to each of the four edges' `border-width`/`border-style`/`border-color`.
pub(super) fn render_border(
    content: &mut RenderTarget<'_>,
    layout: &Layout,
    style: &ComputedStyle,
    settings: &PageSettings,
) {
    let border_box = layout.border_box();
    let x0 = settings.margin.left + border_box.x;
    let x1 = x0 + border_box.width;
    let y_top = to_pdf_y(settings, border_box.y);
    let y_bottom = to_pdf_y(settings, border_box.y + border_box.height);
    let t = layout.border;

    let tl_outer = (x0, y_top);
    let tr_outer = (x1, y_top);
    let br_outer = (x1, y_bottom);
    let bl_outer = (x0, y_bottom);
    let tl_inner = (x0 + t.left, y_top - t.top);
    let tr_inner = (x1 - t.right, y_top - t.top);
    let br_inner = (x1 - t.right, y_bottom + t.bottom);
    let bl_inner = (x0 + t.left, y_bottom + t.bottom);

    render_border_side(
        content,
        BorderSideKind::Top,
        style.border_top_style,
        style.border_top_color,
        t.top,
        BorderSideCorners::new(tl_outer, tr_outer, tr_inner, tl_inner),
    );
    render_border_side(
        content,
        BorderSideKind::Right,
        style.border_right_style,
        style.border_right_color,
        t.right,
        BorderSideCorners::new(tr_outer, br_outer, br_inner, tr_inner),
    );
    render_border_side(
        content,
        BorderSideKind::Bottom,
        style.border_bottom_style,
        style.border_bottom_color,
        t.bottom,
        BorderSideCorners::new(br_outer, bl_outer, bl_inner, br_inner),
    );
    render_border_side(
        content,
        BorderSideKind::Left,
        style.border_left_style,
        style.border_left_color,
        t.left,
        BorderSideCorners::new(bl_outer, tl_outer, tl_inner, bl_inner),
    );
}

/// The identifier of an edge. Needed because the shading of `groove`/`ridge`/`inset`/`outset`
/// differs in colour between the top and left edges and the bottom and right ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BorderSideKind {
    Top,
    Right,
    Bottom,
    Left,
}

/// Lighten by blending each RGB component `amount` towards white (a simple implementation;
/// accurate colour reproduction is not the goal).
fn lighten(color: RgbaColor, amount: f32) -> RgbaColor {
    let mix = |c: u8| (c as f32 + (255.0 - c as f32) * amount).round() as u8;
    RgbaColor {
        red: mix(color.red),
        green: mix(color.green),
        blue: mix(color.blue),
        alpha: color.alpha,
    }
}

/// Darken by blending each RGB component `amount` towards black.
fn darken(color: RgbaColor, amount: f32) -> RgbaColor {
    let mix = |c: u8| (c as f32 * (1.0 - amount)).round() as u8;
    RgbaColor {
        red: mix(color.red),
        green: mix(color.green),
        blue: mix(color.blue),
        alpha: color.alpha,
    }
}

/// The light/dark blending ratio for `groove`/`ridge`/`inset`/`outset`.
const SHADE_AMOUNT: f32 = 0.35;

/// The effective drawing colours of one edge's outer and inner bands. `solid`/`dashed`/
/// `dotted` (and `double`, handled separately by the caller) use the same colour for both.
struct BorderSideColors {
    outer: RgbaColor,
    inner: RgbaColor,
}

/// Decide the effective drawing colours from `border_style` and `side`. The light source is
/// assumed to be at the top left (the usual convention in the CSS spec): `inset` makes the
/// top and left edges dark and the bottom and right ones light (a pressed-in hollow), and
/// `outset` the reverse (a raised bump). `groove`/`ridge` halve each edge's thickness and
/// assign different colours to the outer and inner bands, producing the groove or ridge effect.
fn border_side_colors(
    border_style: BorderStyle,
    side: BorderSideKind,
    color: RgbaColor,
) -> BorderSideColors {
    let light = lighten(color, SHADE_AMOUNT);
    let dark = darken(color, SHADE_AMOUNT);
    let is_top_or_left = matches!(side, BorderSideKind::Top | BorderSideKind::Left);

    match border_style {
        BorderStyle::Inset => {
            let c = if is_top_or_left { dark } else { light };
            BorderSideColors { outer: c, inner: c }
        }
        BorderStyle::Outset => {
            let c = if is_top_or_left { light } else { dark };
            BorderSideColors { outer: c, inner: c }
        }
        BorderStyle::Groove => {
            if is_top_or_left {
                BorderSideColors {
                    outer: dark,
                    inner: light,
                }
            } else {
                BorderSideColors {
                    outer: light,
                    inner: dark,
                }
            }
        }
        BorderStyle::Ridge => {
            if is_top_or_left {
                BorderSideColors {
                    outer: light,
                    inner: dark,
                }
            } else {
                BorderSideColors {
                    outer: dark,
                    inner: light,
                }
            }
        }
        _ => BorderSideColors {
            outer: color,
            inner: color,
        },
    }
}

/// The four vertices making up one edge's border. `outer_a` to `outer_b` is the outer edge
/// and `inner_b` to `inner_a` the inner one (`outer_b`/`inner_b` being the corner shared with the next edge).
pub(super) struct BorderSideCorners {
    outer_a: (f32, f32),
    outer_b: (f32, f32),
    inner_b: (f32, f32),
    inner_a: (f32, f32),
}

impl BorderSideCorners {
    pub(super) fn new(
        outer_a: (f32, f32),
        outer_b: (f32, f32),
        inner_b: (f32, f32),
        inner_a: (f32, f32),
    ) -> Self {
        Self {
            outer_a,
            outer_b,
            inner_b,
            inner_a,
        }
    }
}

/// Draw one edge's border.
pub(super) fn render_border_side(
    content: &mut RenderTarget<'_>,
    side: BorderSideKind,
    border_style: BorderStyle,
    color: RgbaColor,
    thickness: f32,
    corners: BorderSideCorners,
) {
    if thickness <= 0.0 || border_style == BorderStyle::None {
        return;
    }
    content.with_alpha(color.alpha, |content| {
        paint_border_side(content, side, border_style, color, thickness, corners);
    });
}

/// Paint one edge's border, once its alpha is set.
fn paint_border_side(
    content: &mut RenderTarget<'_>,
    side: BorderSideKind,
    border_style: BorderStyle,
    color: RgbaColor,
    thickness: f32,
    corners: BorderSideCorners,
) {
    let BorderSideCorners {
        outer_a,
        outer_b,
        inner_b,
        inner_a,
    } = corners;

    match border_style {
        BorderStyle::Solid => {
            content.set_fill_rgb(
                color.red as f32 / 255.0,
                color.green as f32 / 255.0,
                color.blue as f32 / 255.0,
            );
            fill_quad(content, outer_a, outer_b, inner_b, inner_a);
        }
        BorderStyle::Groove | BorderStyle::Ridge | BorderStyle::Inset | BorderStyle::Outset => {
            // Halve the thickness and paint the outer and inner bands in the colours
            // `border_side_colors` decided (`inset`/`outset` give the same colour for both,
            // which ends up looking like a single-colour `Solid`).
            let colors = border_side_colors(border_style, side, color);
            for (t0, t1, band_color) in [(0.0, 0.5, colors.outer), (0.5, 1.0, colors.inner)] {
                content.set_fill_rgb(
                    band_color.red as f32 / 255.0,
                    band_color.green as f32 / 255.0,
                    band_color.blue as f32 / 255.0,
                );
                fill_quad(
                    content,
                    lerp(outer_a, inner_a, t0),
                    lerp(outer_b, inner_b, t0),
                    lerp(outer_b, inner_b, t1),
                    lerp(outer_a, inner_a, t1),
                );
            }
        }
        BorderStyle::Double => {
            // Split the thickness into thirds and paint the outer and inner thirds as mitred
            // bands, leaving the middle third blank. Each band's boundary comes from linearly
            // interpolating between the outer and inner vertices (so even with edges of
            // differing thickness the boundary with a neighbour still meets cleanly, being computed from the shared corner).
            content.set_fill_rgb(
                color.red as f32 / 255.0,
                color.green as f32 / 255.0,
                color.blue as f32 / 255.0,
            );
            const BAND: f32 = 1.0 / 3.0;
            for (t0, t1) in [(0.0, BAND), (1.0 - BAND, 1.0)] {
                fill_quad(
                    content,
                    lerp(outer_a, inner_a, t0),
                    lerp(outer_b, inner_b, t0),
                    lerp(outer_b, inner_b, t1),
                    lerp(outer_a, inner_a, t1),
                );
            }
        }
        BorderStyle::Dashed | BorderStyle::Dotted => {
            // A dash pattern can only be expressed by a stroke, so the centre line of the
            // thickness is stroked as before (no mitring).
            content.set_stroke_rgb(
                color.red as f32 / 255.0,
                color.green as f32 / 255.0,
                color.blue as f32 / 255.0,
            );
            content.set_line_width(thickness);
            apply_border_style_dash(content, border_style, thickness);
            let from = lerp(outer_a, inner_a, 0.5);
            let to = lerp(outer_b, inner_b, 0.5);
            content.move_to(from.0, from.1);
            content.line_to(to.0, to.1);
            content.stroke();
        }
        BorderStyle::None => {}
    }
}

/// Stroke a plain solid line at a given thickness and colour (for text-decoration underlines
/// and strikethroughs).
pub(super) fn stroke_line(
    content: &mut RenderTarget<'_>,
    thickness: f32,
    color: RgbaColor,
    from: (f32, f32),
    to: (f32, f32),
) {
    if thickness <= 0.0 {
        return;
    }
    content.with_alpha(color.alpha, |content| {
        content.set_stroke_rgb(
            color.red as f32 / 255.0,
            color.green as f32 / 255.0,
            color.blue as f32 / 255.0,
        );
        content.set_line_width(thickness);
        content.set_line_cap(LineCapStyle::ButtCap);
        content.set_dash_pattern([], 0.0);
        content.move_to(from.0, from.1);
        content.line_to(to.0, to.1);
        content.stroke();
    });
}

fn lerp(a: (f32, f32), b: (f32, f32), t: f32) -> (f32, f32) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

/// Build and fill the quadrilateral path of four vertices (a to b to c to d, then closed).
fn fill_quad(
    content: &mut RenderTarget<'_>,
    a: (f32, f32),
    b: (f32, f32),
    c: (f32, f32),
    d: (f32, f32),
) {
    content.move_to(a.0, a.1);
    content.line_to(b.0, b.1);
    content.line_to(c.0, c.1);
    content.line_to(d.0, d.1);
    content.close_path();
    content.fill_nonzero();
}

/// Set the dash pattern and line cap for a `border-style`.
/// `Double` never reaches here, being handled by the caller's dedicated two-stroke path.
/// `Groove`/`Ridge`/`Inset`/`Outset` never reach here either, a stroke of a rounded path
/// being unable to express them and always falling back to four straight edges, but they are
/// treated like `Solid` so the `match` stays exhaustive.
pub(super) fn apply_border_style_dash(
    content: &mut RenderTarget<'_>,
    border_style: BorderStyle,
    thickness: f32,
) {
    match border_style {
        BorderStyle::Solid
        | BorderStyle::Double
        | BorderStyle::Groove
        | BorderStyle::Ridge
        | BorderStyle::Inset
        | BorderStyle::Outset => {
            content.set_line_cap(LineCapStyle::ButtCap);
            content.set_dash_pattern([], 0.0);
        }
        BorderStyle::Dashed => {
            content.set_line_cap(LineCapStyle::ButtCap);
            content.set_dash_pattern([thickness * 3.0], 0.0);
        }
        BorderStyle::Dotted => {
            // A dotted line is expressed as a zero-length dash with round caps (the standard PDF idiom).
            content.set_line_cap(LineCapStyle::RoundCap);
            content.set_dash_pattern([0.01, thickness * 2.0], 0.0);
        }
        BorderStyle::None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn border_side_colors_shade_inset_and_outset_by_top_left_vs_bottom_right() {
        let color = RgbaColor {
            red: 51,
            green: 102,
            blue: 204,
            alpha: 1.0,
        };
        let light = lighten(color, SHADE_AMOUNT);
        let dark = darken(color, SHADE_AMOUNT);
        assert_ne!(light, dark);

        for (side, expect_dark) in [
            (BorderSideKind::Top, true),
            (BorderSideKind::Left, true),
            (BorderSideKind::Right, false),
            (BorderSideKind::Bottom, false),
        ] {
            let colors = border_side_colors(BorderStyle::Inset, side, color);
            let expected = if expect_dark { dark } else { light };
            assert_eq!(colors.outer, expected, "inset outer for {side:?}");
            assert_eq!(colors.inner, expected, "inset inner for {side:?}");

            // outset is inset with the light and dark reversed (the opposite colour on the same edge).
            let outset_colors = border_side_colors(BorderStyle::Outset, side, color);
            let outset_expected = if expect_dark { light } else { dark };
            assert_eq!(
                outset_colors.outer, outset_expected,
                "outset outer for {side:?}"
            );
        }
    }

    #[test]
    fn border_side_colors_groove_and_ridge_split_outer_and_inner_bands() {
        let color = RgbaColor {
            red: 51,
            green: 102,
            blue: 204,
            alpha: 1.0,
        };
        let light = lighten(color, SHADE_AMOUNT);
        let dark = darken(color, SHADE_AMOUNT);

        // groove: top/left are dark outside and light inside (the depth of the groove); right/bottom are the reverse.
        let top_groove = border_side_colors(BorderStyle::Groove, BorderSideKind::Top, color);
        assert_eq!(top_groove.outer, dark);
        assert_eq!(top_groove.inner, light);
        let right_groove = border_side_colors(BorderStyle::Groove, BorderSideKind::Right, color);
        assert_eq!(right_groove.outer, light);
        assert_eq!(right_groove.inner, dark);

        // ridge is groove with the outside and inside swapped.
        let top_ridge = border_side_colors(BorderStyle::Ridge, BorderSideKind::Top, color);
        assert_eq!(top_ridge.outer, light);
        assert_eq!(top_ridge.inner, dark);
    }

    #[test]
    fn border_side_colors_solid_uses_the_same_color_for_both_bands() {
        let color = RgbaColor {
            red: 1,
            green: 2,
            blue: 3,
            alpha: 1.0,
        };
        let colors = border_side_colors(BorderStyle::Solid, BorderSideKind::Top, color);
        assert_eq!(colors.outer, color);
        assert_eq!(colors.inner, color);
    }
}
