//! Drawing the decoration of a box: its shadows, background and borders in order, straight or
//! with a `border-radius`. The parts are in `backgrounds`, `borders` and `corner_radius`.
//!
//! A box fragmented by pagination (see [`crate::layout::FragmentPosition`]) does not apply
//! `border-radius` to a continuing edge (one touching a break), and a rounded border is left
//! open there (the information layout passed as `Layout::fragment`).

use pdf_writer::types::LineCapStyle;

use crate::layout::{Layout, PageSettings, Rect};
use crate::style::{BorderStyle, ComputedBoxShadow, ComputedStyle};

use super::backgrounds::{render_background, render_background_image, BackgroundImagePaint};
use super::borders::{
    apply_border_style_dash, is_uniform_border, render_border, rounded_border_path,
};
use super::corner_radius::{
    effective_radii, grow_radii, has_radius, rounded_rect_path, shrink_radii, spread_radii,
    CornerRadiusPx,
};
use super::document::{apply_fill_alpha, quantize_alpha_step, to_pdf_y, RenderTarget};

/// Draw the background and borders. With no `border-radius` set, it draws straight
/// rectangles and four independently stroked edges as before; with one set, it delegates to
/// [`render_rounded_decoration`]. `background_image_paint` is the background image, tiled
/// over the border box and clipped to it (to its curve with a `border-radius`).
/// The order is background colour, then background image, then borders.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_box_decoration(
    content: &mut RenderTarget<'_>,
    layout: &Layout,
    style: &ComputedStyle,
    settings: &PageSettings,
    background_image_paint: Option<BackgroundImagePaint>,
    alpha_gs_names: &[String],
) {
    let radii = effective_radii(layout, style);

    render_box_shadows(content, layout, style, settings, radii, alpha_gs_names);

    if has_radius(radii) {
        render_rounded_decoration(
            content,
            layout,
            style,
            settings,
            radii,
            background_image_paint,
            alpha_gs_names,
        );
        return;
    }

    if style.background_color.alpha > 0.0 {
        render_background(
            content,
            layout.border_box(),
            style.background_color,
            settings,
            alpha_gs_names,
        );
    }
    if let Some(paint) = background_image_paint {
        render_background_image(content, layout.border_box(), radii, style, settings, &paint);
    }
    render_border(content, layout, style, settings);
}

/// The number of bands in the blur approximation.
const BOX_SHADOW_BLUR_STEPS: u32 = 8;

/// Draw the `box-shadow`s (call before the element's own background and borders). They are
/// painted back to front so the first in the list ends up frontmost. An outer shadow is drawn
/// outside the border edge only: it is clipped inside the border box, rounded by its
/// `border-radius` (CSS Backgrounds 3, 7.1), so a box without a background shows what is
/// behind it rather than the shadow. `inset` is not supported.
fn render_box_shadows(
    content: &mut RenderTarget<'_>,
    layout: &Layout,
    style: &ComputedStyle,
    settings: &PageSettings,
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
    alpha_gs_names: &[String],
) {
    // A shadow whose alpha rounds to 0 draws nothing, such as Tailwind's `0 0 #0000` layers.
    let shadows: Vec<&ComputedBoxShadow> = style
        .box_shadow
        .iter()
        .filter(|shadow| !shadow.inset && quantize_alpha_step(shadow.color.alpha) > 0)
        .collect();
    if shadows.is_empty() {
        return;
    }
    let border_box = layout.border_box();
    let x0 = settings.margin.left + border_box.x;
    let x1 = x0 + border_box.width;
    let y_top = to_pdf_y(settings, border_box.y);
    let y_bottom = to_pdf_y(settings, border_box.y + border_box.height);
    // The clip is a rectangle reaching past every shadow with the border box cut out of it
    // (even-odd).
    let reach = shadows
        .iter()
        .map(|shadow| {
            shadow.offset_x.abs().max(shadow.offset_y.abs())
                + shadow.spread_radius.max(0.0)
                + shadow.blur_radius
        })
        .fold(0.0, f32::max)
        + 1.0;
    content.save_state();
    content.rect(
        x0 - reach,
        y_bottom - reach,
        x1 - x0 + 2.0 * reach,
        y_top - y_bottom + 2.0 * reach,
    );
    rounded_rect_path(content, x0, y_top, x1, y_bottom, radii);
    content.clip_even_odd();
    content.end_path();
    for shadow in shadows.into_iter().rev() {
        render_single_box_shadow(content, border_box, shadow, settings, radii, alpha_gs_names);
    }
    content.restore_state();
}

/// Draw one outer shadow. The shadow shape is the border box moved by the offset and grown by
/// `spread-radius`, with its corner radii grown as the spec describes ([`spread_radii`]).
/// The blur is not a true Gaussian: the edge is approximated by a linear ramp from the full
/// colour at `blur-radius` inside the shape's edge to nothing at `blur-radius` outside it,
/// about where the spec's Gaussian (standard deviation half the blur radius) fades out. The
/// ramp is drawn as `BOX_SHADOW_BLUR_STEPS` bands of even width around a core. Each band is
/// filled even-odd between its two outlines, so no point is painted twice and the shadow is
/// never darker than its colour.
fn render_single_box_shadow(
    content: &mut RenderTarget<'_>,
    border_box: Rect,
    shadow: &ComputedBoxShadow,
    settings: &PageSettings,
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
    alpha_gs_names: &[String],
) {
    let shape_radii = spread_radii(radii, shadow.spread_radius);
    // The outline `grow` px outside the shadow shape's edge (inside it when negative), or
    // `None` when a negative `spread-radius` or the blur's inner half leaves nothing of it.
    let outline = |grow: f32| {
        let expand = shadow.spread_radius + grow;
        let x0 = settings.margin.left + border_box.x + shadow.offset_x - expand;
        let x1 = settings.margin.left + border_box.x + border_box.width + shadow.offset_x + expand;
        let y_top = to_pdf_y(settings, border_box.y + shadow.offset_y - expand);
        let y_bottom = to_pdf_y(
            settings,
            border_box.y + border_box.height + shadow.offset_y + expand,
        );
        (x1 > x0 && y_top > y_bottom)
            .then(|| (x0, y_top, x1, y_bottom, grow_radii(shape_radii, grow)))
    };
    // Fill between the outlines at `outer` and `inner`, or all of `outer` with no `inner`.
    let fill = |content: &mut RenderTarget<'_>, outer: f32, inner: Option<f32>, alpha: f32| {
        if quantize_alpha_step(alpha) == 0 {
            return;
        }
        let Some((x0, y_top, x1, y_bottom, outer_radii)) = outline(outer) else {
            return;
        };
        let use_alpha = alpha < 1.0;
        if use_alpha {
            content.save_state();
            apply_fill_alpha(content, alpha, alpha_gs_names);
        }
        content.set_fill_rgb(
            shadow.color.red as f32 / 255.0,
            shadow.color.green as f32 / 255.0,
            shadow.color.blue as f32 / 255.0,
        );
        rounded_rect_path(content, x0, y_top, x1, y_bottom, outer_radii);
        if let Some((x0, y_top, x1, y_bottom, inner_radii)) = inner.and_then(outline) {
            rounded_rect_path(content, x0, y_top, x1, y_bottom, inner_radii);
            content.fill_even_odd();
        } else {
            content.fill_nonzero();
        }
        if use_alpha {
            content.restore_state();
        }
    };

    if shadow.blur_radius <= 0.0 {
        fill(content, 0.0, None, shadow.color.alpha);
        return;
    }

    let blur = shadow.blur_radius;
    let band = 2.0 * blur / BOX_SHADOW_BLUR_STEPS as f32;
    fill(content, -blur, None, shadow.color.alpha);
    for step in 0..BOX_SHADOW_BLUR_STEPS {
        let inner = -blur + band * step as f32;
        // The ramp's value at the middle of the band.
        let alpha = shadow.color.alpha * (1.0 - (step as f32 + 0.5) / BOX_SHADOW_BLUR_STEPS as f32);
        fill(content, inner + band, Some(inner), alpha);
    }
}

/// Background and border drawing when a `border-radius` is set.
///
/// The background colour is filled as a rounded rectangle following each corner's radius,
/// and the background image is clipped to the same shape. The
/// borders are stroked as a rounded path only when all four edges share a width, style and
/// colour (combining rounding with per-edge widths, colours and styles would need complex
/// blending at the corners and is not supported; in that case the rounding is given up and
/// it falls back to the straight four-edge [`render_border`]).
#[allow(clippy::too_many_arguments)]
fn render_rounded_decoration(
    content: &mut RenderTarget<'_>,
    layout: &Layout,
    style: &ComputedStyle,
    settings: &PageSettings,
    radii: (
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
        CornerRadiusPx,
    ),
    background_image_paint: Option<BackgroundImagePaint>,
    alpha_gs_names: &[String],
) {
    let border_box = layout.border_box();
    let x0 = settings.margin.left + border_box.x;
    let x1 = x0 + border_box.width;
    let y_top = to_pdf_y(settings, border_box.y);
    let y_bottom = to_pdf_y(settings, border_box.y + border_box.height);

    if style.background_color.alpha > 0.0 {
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
        rounded_rect_path(content, x0, y_top, x1, y_bottom, radii);
        content.fill_nonzero();
        if use_alpha {
            content.restore_state();
        }
    }
    if let Some(paint) = background_image_paint {
        render_background_image(content, border_box, radii, style, settings, &paint);
    }

    // groove/ridge/inset/outset need per-edge shading, which a plain stroke of a rounded path
    // cannot express, so they always fall back to four straight edges
    // (the same pattern as the existing "four uneven edges plus rounding" fallback).
    let is_shaded_style = matches!(
        style.border_top_style,
        BorderStyle::Groove | BorderStyle::Ridge | BorderStyle::Inset | BorderStyle::Outset
    );
    if !is_uniform_border(style) || is_shaded_style {
        render_border(content, layout, style, settings);
        return;
    }

    // A continuing fragment has its top or bottom width zeroed by pagination, but the side
    // widths always survive, so they give the thickness.
    let thickness = layout.border.left;
    if thickness <= 0.0 || style.border_top_style == BorderStyle::None {
        return;
    }

    content.with_alpha(style.border_top_color.alpha, |content| {
        content.set_stroke_rgb(
            style.border_top_color.red as f32 / 255.0,
            style.border_top_color.green as f32 / 255.0,
            style.border_top_color.blue as f32 / 255.0,
        );

        if style.border_top_style == BorderStyle::Double {
            // The thickness is split into thirds and two rounded paths of one third the width are
            // stroked at 1/6 and 5/6 from the outside (each band's centre line), leaving the middle third blank.
            let band = thickness / 3.0;
            content.set_line_cap(LineCapStyle::ButtCap);
            content.set_dash_pattern([], 0.0);
            content.set_line_width(band);
            for offset in [band / 2.0, thickness - band / 2.0] {
                rounded_border_path(
                    content,
                    (x0, y_top, x1, y_bottom),
                    offset,
                    shrink_radii(radii, offset),
                    layout.fragment,
                );
                content.stroke();
            }
            return;
        }

        // A stroke runs along the centre line of the width, so the outer path is pulled inwards
        // by half (a simple approximation shrinking the radii by the same amount).
        let inset = thickness / 2.0;
        content.set_line_width(thickness);
        apply_border_style_dash(content, style.border_top_style, thickness);
        rounded_border_path(
            content,
            (x0, y_top, x1, y_bottom),
            inset,
            shrink_radii(radii, inset),
            layout.fragment,
        );
        content.stroke();
    });
}
