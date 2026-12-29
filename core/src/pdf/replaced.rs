//! Drawing the image of a replaced element, fitted into its content box (`object-fit`). Decoding
//! and embedding the image is in `img`.

use pdf_writer::{Name, Ref};

use crate::layout::{EdgeSizes, Layout, PageSettings, Rect};
use crate::style::{ComputedStyle, ObjectFit};

use super::backgrounds::resolve_background_position_offset;
use super::corner_radius::{clip_to_box, effective_radii, inner_radii};
use super::document::{to_pdf_y, RenderTarget};
use super::img::{image_resource_name, PreparedImage};

/// Draw an image XObject filling `rect`. A shared helper used both by `<img>` (its content
/// box) and by `background-image` (the rectangle of one tile; see [`background_tile_rects`]).
/// The XObject `resource_ref` points at must already be registered in the page's
/// `/Resources/XObject` dictionary by the caller (the resource name is derived by the same
/// naming rule as [`image_resource_name`]).
pub(super) fn render_image(
    content: &mut RenderTarget<'_>,
    rect: Rect,
    settings: &PageSettings,
    resource_ref: Ref,
) {
    let x = settings.margin.left + rect.x;
    let y = to_pdf_y(settings, rect.y + rect.height);
    let name = image_resource_name(resource_ref);
    content.save_state();
    content.transform([rect.width, 0.0, 0.0, rect.height, x, y]);
    content.x_object(Name(name.as_bytes()));
    content.restore_state();
}

/// Draw an `<img>` (a replaced element) according to `object-fit`/`object-position`.
/// It always clips to the content box, whatever the `object-fit` value. With a
/// `border-radius`, the image is trimmed to the content edge curve (CSS Backgrounds 3, 5.3):
/// the radii less the border and padding on each side.
pub(super) fn render_replaced_image(
    content: &mut RenderTarget<'_>,
    layout: &Layout,
    style: &ComputedStyle,
    settings: &PageSettings,
    image: &PreparedImage,
    resource_ref: Ref,
) {
    let content_box = layout.content;
    let rect = object_fit_rect(content_box, style, (image.width, image.height));
    let inset = EdgeSizes {
        top: layout.border.top + layout.padding.top,
        right: layout.border.right + layout.padding.right,
        bottom: layout.border.bottom + layout.padding.bottom,
        left: layout.border.left + layout.padding.left,
    };
    let radii = inner_radii(effective_radii(layout, style), layout.border_box(), inset);

    content.save_state();
    clip_to_box(content, content_box, radii, settings);
    render_image(content, rect, settings, resource_ref);
    content.restore_state();
}

/// Compute, from `object-fit`/`object-position`, the rectangle the image should really be
/// drawn in (in content-box-relative coordinates, in layout space). Where the intrinsic size
/// is degenerate it falls back to drawing plainly over the whole content box
/// (the same division-by-zero guard as `background_tile_rects`).
fn object_fit_rect(content_box: Rect, style: &ComputedStyle, intrinsic: (f32, f32)) -> Rect {
    let (iw, ih) = intrinsic;
    if iw <= 0.0 || ih <= 0.0 {
        return content_box;
    }

    let (draw_w, draw_h) = match style.object_fit {
        ObjectFit::Fill => (content_box.width, content_box.height),
        ObjectFit::Cover => {
            let scale = (content_box.width / iw).max(content_box.height / ih);
            (iw * scale, ih * scale)
        }
        ObjectFit::Contain => {
            let scale = (content_box.width / iw).min(content_box.height / ih);
            (iw * scale, ih * scale)
        }
        ObjectFit::None => (iw, ih),
        // As the spec says, the smaller of `none` and `contain`.
        ObjectFit::ScaleDown => {
            if iw <= content_box.width && ih <= content_box.height {
                (iw, ih)
            } else {
                let scale = (content_box.width / iw).min(content_box.height / ih);
                (iw * scale, ih * scale)
            }
        }
    };

    let x = content_box.x
        + resolve_background_position_offset(
            style.object_position.horizontal,
            content_box.width,
            draw_w,
        );
    let y = content_box.y
        + resolve_background_position_offset(
            style.object_position.vertical,
            content_box.height,
            draw_h,
        );

    Rect {
        x,
        y,
        width: draw_w,
        height: draw_h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{BackgroundPosition, LengthPercentage};

    fn content_box_150x80() -> Rect {
        Rect {
            x: 10.0,
            y: 20.0,
            width: 150.0,
            height: 80.0,
        }
    }

    #[test]
    fn object_fit_rect_fill_stretches_to_the_content_box_non_uniformly() {
        let content_box = content_box_150x80();
        let style = ComputedStyle::default(); // the initial object-fit is Fill
        let rect = object_fit_rect(content_box, &style, (32.0, 24.0));
        assert_eq!(rect, content_box);
    }

    #[test]
    fn object_fit_rect_cover_scales_up_to_fill_and_overflows_the_shorter_axis() {
        let content_box = content_box_150x80();
        let style = ComputedStyle {
            object_fit: ObjectFit::Cover,
            ..Default::default()
        };
        // Covering an intrinsic 32x24 (a 4:3 ratio) into 150x80 (a 15:8 ratio).
        // scale = max(150/32, 80/24) = max(4.6875, 3.333..) = 4.6875.
        let rect = object_fit_rect(content_box, &style, (32.0, 24.0));
        assert!((rect.width - 150.0).abs() < 0.01);
        assert!((rect.height - 112.5).abs() < 0.01);
        // The initial object-position (50% 50%) centres it, so drawing starts half the
        // overflow above the content box's origin.
        assert!((rect.y - (content_box.y - (112.5 - 80.0) / 2.0)).abs() < 0.01);
    }

    #[test]
    fn object_fit_rect_contain_scales_down_and_letterboxes() {
        let content_box = content_box_150x80();
        let style = ComputedStyle {
            object_fit: ObjectFit::Contain,
            ..Default::default()
        };
        // scale = min(150/32, 80/24) = min(4.6875, 3.333..) = 3.333..
        let rect = object_fit_rect(content_box, &style, (32.0, 24.0));
        assert!((rect.width - 320.0 / 3.0).abs() < 0.01);
        assert!((rect.height - 80.0).abs() < 0.01);
    }

    #[test]
    fn object_fit_rect_none_uses_intrinsic_size_regardless_of_content_box() {
        let content_box = content_box_150x80();
        let style = ComputedStyle {
            object_fit: ObjectFit::None,
            ..Default::default()
        };
        let rect = object_fit_rect(content_box, &style, (32.0, 24.0));
        assert_eq!(rect.width, 32.0);
        assert_eq!(rect.height, 24.0);
    }

    #[test]
    fn object_fit_rect_scale_down_behaves_like_none_when_intrinsic_already_fits() {
        let content_box = content_box_150x80();
        let style = ComputedStyle {
            object_fit: ObjectFit::ScaleDown,
            ..Default::default()
        };
        // The intrinsic 32x24 is already smaller than the content box (150x80), so it is the same as none.
        let rect = object_fit_rect(content_box, &style, (32.0, 24.0));
        assert_eq!(rect.width, 32.0);
        assert_eq!(rect.height, 24.0);
    }

    #[test]
    fn object_fit_rect_scale_down_behaves_like_contain_when_intrinsic_overflows() {
        let content_box = content_box_150x80();
        let style = ComputedStyle {
            object_fit: ObjectFit::ScaleDown,
            ..Default::default()
        };
        // The intrinsic 320x240 is far larger than the content box (150x80), so it is the same as contain.
        let rect = object_fit_rect(content_box, &style, (320.0, 240.0));
        assert!((rect.height - 80.0).abs() < 0.01);
        assert!(rect.width < content_box.width);
    }

    #[test]
    fn object_fit_rect_object_position_moves_the_image_within_the_content_box() {
        let content_box = content_box_150x80();
        let style = ComputedStyle {
            object_fit: ObjectFit::Contain,
            object_position: BackgroundPosition {
                horizontal: LengthPercentage::Percentage(1.0),
                vertical: LengthPercentage::Percentage(1.0),
            },
            ..Default::default()
        };
        let rect = object_fit_rect(content_box, &style, (32.0, 24.0));
        // The height already matches the content box exactly, so only the horizontal (right) alignment is observable.
        assert!((rect.x - (content_box.x + content_box.width - rect.width)).abs() < 0.01);
    }
}
