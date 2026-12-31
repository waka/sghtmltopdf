//! The mark in a checked checkbox or radio button.

use crate::layout::{Layout, PageSettings};
use crate::style::{Appearance, CheckMark, ComputedStyle};

use super::corner_radius::rounded_rect_path;
use super::document::{apply_fill_alpha, quantize_alpha_step, to_pdf_y, RenderTarget};

/// The outline of the tick, as fractions of the square it is drawn in (`y` goes down).
const TICK: [(f32, f32); 6] = [
    (0.143, 0.557),
    (0.257, 0.443),
    (0.393, 0.580),
    (0.738, 0.150),
    (0.863, 0.250),
    (0.407, 0.820),
];

/// The distance of the dot from the edges of the square it is drawn in, as a fraction of it.
const DOT_INSET: f32 = 0.2;

/// Draw the mark of a checked checkbox (a tick) or radio button (a dot) over its background
/// and borders, in its `color`. The mark fills the largest square in the middle of the box.
/// `appearance: none` leaves it out, since the page then draws the control itself.
pub(super) fn render_check_mark(
    content: &mut RenderTarget<'_>,
    layout: &Layout,
    style: &ComputedStyle,
    settings: &PageSettings,
    alpha_gs_names: &[String],
) {
    let Some(mark) = style.check_mark else {
        return;
    };
    let border_box = layout.border_box();
    let size = border_box.width.min(border_box.height);
    if style.appearance == Appearance::None
        || size <= 0.0
        || quantize_alpha_step(style.color.alpha) == 0
    {
        return;
    }
    let left = settings.margin.left + border_box.x + (border_box.width - size) / 2.0;
    let top = to_pdf_y(settings, border_box.y + (border_box.height - size) / 2.0);

    content.save_state();
    apply_fill_alpha(content, style.color.alpha, alpha_gs_names);
    content.set_fill_rgb(
        style.color.red as f32 / 255.0,
        style.color.green as f32 / 255.0,
        style.color.blue as f32 / 255.0,
    );
    match mark {
        CheckMark::Tick => {
            for (i, (x, y)) in TICK.into_iter().enumerate() {
                let (x, y) = (left + x * size, top - y * size);
                if i == 0 {
                    content.move_to(x, y);
                } else {
                    content.line_to(x, y);
                }
            }
            content.close_path();
        }
        CheckMark::Dot => {
            let inset = DOT_INSET * size;
            let radius = size / 2.0 - inset;
            rounded_rect_path(
                content,
                left + inset,
                top - inset,
                left + size - inset,
                top - size + inset,
                [(radius, radius); 4].into(),
            );
        }
    }
    content.fill_nonzero();
    content.restore_state();
}
