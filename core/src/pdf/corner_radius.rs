//! The corners of a `border-radius`: the radii each box is drawn with, the rounded path, and
//! clipping to it.

use crate::layout::{EdgeSizes, FragmentPosition, Layout, PageSettings, Rect};
use crate::style::{ComputedStyle, CornerRadius};

use super::document::{to_pdf_y, RenderTarget};

/// The corner radii of a shadow shape grown by `spread` (CSS Backgrounds 3, 7.1.1). A
/// positive spread is added to each radius, except that a radius smaller than the spread
/// takes only `1 + (r - 1)^3` of it, `r` being the ratio of the radius to the spread, so a
/// square corner stays square. A negative spread shrinks the radii.
pub(super) fn spread_radii(
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
    spread: f32,
) -> (
    CornerRadiusPx,
    CornerRadiusPx,
    CornerRadiusPx,
    CornerRadiusPx,
) {
    let one = |r: f32| {
        if spread > 0.0 && r < spread {
            let ratio = r / spread;
            r + spread * (1.0 + (ratio - 1.0).powi(3))
        } else {
            (r + spread).max(0.0)
        }
    };
    let corner = |(rx, ry): CornerRadiusPx| (one(rx), one(ry));
    (
        corner(radii.0),
        corner(radii.1),
        corner(radii.2),
        corner(radii.3),
    )
}

/// The corner radii of an outline `grow` px outside a rounded shape (inside it when
/// negative). A rounded corner follows the outline; a square corner stays square.
pub(super) fn grow_radii(
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
    grow: f32,
) -> (
    CornerRadiusPx,
    CornerRadiusPx,
    CornerRadiusPx,
    CornerRadiusPx,
) {
    let one = |r: f32| if r > 0.0 { (r + grow).max(0.0) } else { 0.0 };
    let corner = |(rx, ry): CornerRadiusPx| (one(rx), one(ry));
    (
        corner(radii.0),
        corner(radii.1),
        corner(radii.2),
        corner(radii.3),
    )
}

/// The effective radii of one corner as px values (horizontal, vertical). A true circle has the two equal.
pub(super) type CornerRadiusPx = (f32, f32);

/// Round down the `border-radius` from the style according to where the box sits among the
/// fragments pagination produced ([`FragmentPosition`]). On a continuing fragment
/// (`Middle`, the top of a `Last`, the bottom of a `First`), the radius of any corner
/// touching that edge is set to 0, so an edge that has no border is not rounded.
///
/// A percentage radius resolves against the border box, and radii too large for it are
/// scaled down together ([`fit_radii`]), so `50%` draws a circle or ellipse and
/// `border-radius: 9999px` draws a pill on any box.
pub(super) fn effective_radii(
    layout: &Layout,
    style: &ComputedStyle,
) -> (
    CornerRadiusPx,
    CornerRadiusPx,
    CornerRadiusPx,
    CornerRadiusPx,
) {
    let apply_top = matches!(
        layout.fragment,
        FragmentPosition::Whole | FragmentPosition::First
    );
    let apply_bottom = matches!(
        layout.fragment,
        FragmentPosition::Whole | FragmentPosition::Last
    );
    let border_box = layout.border_box();
    let px = |r: CornerRadius| r.resolve_px(border_box.width, border_box.height);
    let radii = fit_radii(
        (
            px(style.border_top_left_radius),
            px(style.border_top_right_radius),
            px(style.border_bottom_right_radius),
            px(style.border_bottom_left_radius),
        ),
        border_box.width,
        border_box.height,
    );
    let keep = |keep: bool, radius: CornerRadiusPx| if keep { radius } else { (0.0, 0.0) };
    (
        keep(apply_top, radii.0),
        keep(apply_top, radii.1),
        keep(apply_bottom, radii.2),
        keep(apply_bottom, radii.3),
    )
}

/// Scale every radius by one factor so that no two adjacent corners overlap along a side
/// (CSS Backgrounds 3, 5.5): the factor is the smallest of side / sum of the two radii on
/// it, capped at 1. Negative radii count as 0. Clamping each radius to half its side on its
/// own would draw a pill (`9999px` on a wide, short box) as an ellipse.
fn fit_radii(
    (tl, tr, br, bl): (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
    width: f32,
    height: f32,
) -> (
    CornerRadiusPx,
    CornerRadiusPx,
    CornerRadiusPx,
    CornerRadiusPx,
) {
    let positive = |(rx, ry): CornerRadiusPx| (rx.max(0.0), ry.max(0.0));
    let (tl, tr, br, bl) = (positive(tl), positive(tr), positive(br), positive(bl));
    let factor = [
        (width, tl.0 + tr.0),
        (height, tr.1 + br.1),
        (width, bl.0 + br.0),
        (height, tl.1 + bl.1),
    ]
    .into_iter()
    .filter(|&(_, sum)| sum > 0.0)
    .map(|(side, sum)| side.max(0.0) / sum)
    .fold(1.0_f32, f32::min);
    let scale = |(rx, ry): CornerRadiusPx| (rx * factor, ry * factor);
    (scale(tl), scale(tr), scale(br), scale(bl))
}

/// The control point offset factor for approximating a quarter circle with a Bezier curve.
pub(super) const BEZIER_KAPPA: f32 = 0.552_284_8;

/// Build and close the path of a rounded rectangle in PDF space (Y-up, `y_top` > `y_bottom`)
/// (filling and stroking are the caller's job). The radii are in the order
/// `(top_left, top_right, bottom_right, bottom_left)` (the same order as CSS's
/// `border-radius`), each corner being a `(horizontal radius, vertical radius)` pair (elliptical corners are supported).
pub(super) fn rounded_rect_path(
    content: &mut RenderTarget<'_>,
    x0: f32,
    y_top: f32,
    x1: f32,
    y_bottom: f32,
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
) {
    let max_rx = ((x1 - x0) / 2.0).max(0.0);
    let max_ry = ((y_top - y_bottom) / 2.0).max(0.0);
    let clamp = |(rx, ry): CornerRadiusPx| (rx.clamp(0.0, max_rx), ry.clamp(0.0, max_ry));
    let (tl, tr, br, bl) = radii;
    let (rx_tl, ry_tl) = clamp(tl);
    let (rx_tr, ry_tr) = clamp(tr);
    let (rx_br, ry_br) = clamp(br);
    let (rx_bl, ry_bl) = clamp(bl);

    content.move_to(x0 + rx_tl, y_top);
    content.line_to(x1 - rx_tr, y_top);
    if rx_tr > 0.0 || ry_tr > 0.0 {
        let kx = rx_tr * BEZIER_KAPPA;
        let ky = ry_tr * BEZIER_KAPPA;
        content.cubic_to(
            x1 - rx_tr + kx,
            y_top,
            x1,
            y_top - ry_tr + ky,
            x1,
            y_top - ry_tr,
        );
    }
    content.line_to(x1, y_bottom + ry_br);
    if rx_br > 0.0 || ry_br > 0.0 {
        let kx = rx_br * BEZIER_KAPPA;
        let ky = ry_br * BEZIER_KAPPA;
        content.cubic_to(
            x1,
            y_bottom + ry_br - ky,
            x1 - rx_br + kx,
            y_bottom,
            x1 - rx_br,
            y_bottom,
        );
    }
    content.line_to(x0 + rx_bl, y_bottom);
    if rx_bl > 0.0 || ry_bl > 0.0 {
        let kx = rx_bl * BEZIER_KAPPA;
        let ky = ry_bl * BEZIER_KAPPA;
        content.cubic_to(
            x0 + rx_bl - kx,
            y_bottom,
            x0,
            y_bottom + ry_bl - ky,
            x0,
            y_bottom + ry_bl,
        );
    }
    content.line_to(x0, y_top - ry_tl);
    if rx_tl > 0.0 || ry_tl > 0.0 {
        let kx = rx_tl * BEZIER_KAPPA;
        let ky = ry_tl * BEZIER_KAPPA;
        content.cubic_to(
            x0,
            y_top - ry_tl + ky,
            x0 + rx_tl - kx,
            y_top,
            x0 + rx_tl,
            y_top,
        );
    }
    content.close_path();
}

pub(super) fn shrink_radii(
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
    inset: f32,
) -> (
    CornerRadiusPx,
    CornerRadiusPx,
    CornerRadiusPx,
    CornerRadiusPx,
) {
    let shrink = |(rx, ry): CornerRadiusPx| ((rx - inset).max(0.0), (ry - inset).max(0.0));
    (
        shrink(radii.0),
        shrink(radii.1),
        shrink(radii.2),
        shrink(radii.3),
    )
}

/// Whether any corner is rounded.
pub(super) fn has_radius(
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
) -> bool {
    [radii.0, radii.1, radii.2, radii.3]
        .into_iter()
        .any(|(rx, ry)| rx > 0.0 || ry > 0.0)
}

/// The corner radii of a curve `inset` inside the border edge (CSS Backgrounds 3, 5.2): the
/// padding edge (inset by the border widths) or the content edge (by border plus padding).
/// Each radius shrinks by the width on its own side, down to 0. The outer radii are first
/// clamped to the border box the way [`rounded_rect_path`] clamps them, so the inner curve
/// follows the outer one actually drawn.
pub(super) fn inner_radii(
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
    border_box: Rect,
    inset: EdgeSizes,
) -> (
    CornerRadiusPx,
    CornerRadiusPx,
    CornerRadiusPx,
    CornerRadiusPx,
) {
    let max_rx = (border_box.width / 2.0).max(0.0);
    let max_ry = (border_box.height / 2.0).max(0.0);
    let corner = |(rx, ry): CornerRadiusPx, dx: f32, dy: f32| {
        (
            (rx.clamp(0.0, max_rx) - dx).max(0.0),
            (ry.clamp(0.0, max_ry) - dy).max(0.0),
        )
    };
    (
        corner(radii.0, inset.left, inset.top),
        corner(radii.1, inset.right, inset.top),
        corner(radii.2, inset.right, inset.bottom),
        corner(radii.3, inset.left, inset.bottom),
    )
}

/// Narrow the clip to `rect` (layout space): a rounded rectangle when any corner has a
/// radius, a plain one otherwise. The caller encloses it in `save_state`/`restore_state`.
pub(super) fn clip_to_box(
    content: &mut RenderTarget<'_>,
    rect: Rect,
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
    settings: &PageSettings,
) {
    let x0 = settings.margin.left + rect.x;
    let y_bottom = to_pdf_y(settings, rect.y + rect.height);
    if has_radius(radii) {
        let y_top = to_pdf_y(settings, rect.y);
        rounded_rect_path(content, x0, y_top, x0 + rect.width, y_bottom, radii);
    } else {
        content.rect(x0, y_bottom, rect.width, rect.height);
    }
    content.clip_nonzero();
    content.end_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_radii_scale_all_corners_together_when_two_overlap() {
        // A pill: 9999px on an 80 x 24 box becomes 12px on every corner, not an ellipse.
        let huge = (9999.0, 9999.0);
        let (tl, tr, br, bl) = fit_radii((huge, huge, huge, huge), 80.0, 24.0);
        for corner in [tl, tr, br, bl] {
            assert!((corner.0 - 12.0).abs() < 0.01 && (corner.1 - 12.0).abs() < 0.01);
        }
        // Radii that already fit are left alone, even one longer than half its side.
        let radii = ((90.0, 10.0), (10.0, 10.0), (10.0, 10.0), (90.0, 10.0));
        assert_eq!(fit_radii(radii, 100.0, 100.0), radii);
        // Only the side that overflows sets the factor (0.5), and it applies to all corners.
        let (tl, tr, br, bl) = fit_radii(
            ((60.0, 8.0), (40.0, 8.0), (4.0, 4.0), (4.0, 4.0)),
            50.0,
            100.0,
        );
        assert_eq!(
            [tl, tr, br, bl],
            [(30.0, 4.0), (20.0, 4.0), (2.0, 2.0), (2.0, 2.0)]
        );
        // A negative radius counts as 0.
        assert_eq!(
            fit_radii(
                ((-5.0, -5.0), (0.0, 0.0), (0.0, 0.0), (0.0, 0.0)),
                10.0,
                10.0
            )
            .0,
            (0.0, 0.0)
        );
    }

    #[test]
    fn spread_radii_grow_a_box_shadow_shape_as_the_spec_describes() {
        let radii = ((0.0, 0.0), (10.0, 10.0), (2.0, 6.0), (8.0, 8.0));
        let (tl, tr, br, bl) = spread_radii(radii, 4.0);
        // A square corner stays square.
        assert_eq!(tl, (0.0, 0.0));
        // A radius at least the spread grows by the spread.
        assert_eq!(tr, (14.0, 14.0));
        assert_eq!(bl, (12.0, 12.0));
        // A smaller one by 1 + (r - 1)^3 of it: r = 0.5 gives 0.875.
        assert_eq!(br, (2.0 + 4.0 * 0.875, 10.0));
        // A negative spread shrinks them, down to square.
        let (tl, tr, br, bl) = spread_radii(radii, -4.0);
        assert_eq!(
            [tl, tr, br, bl],
            [(0.0, 0.0), (6.0, 6.0), (0.0, 2.0), (4.0, 4.0)]
        );
    }
}
