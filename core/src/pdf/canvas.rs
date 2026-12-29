//! The background of the canvas: that of the root element, or of `<body>` where the root has
//! none, painted over the whole page area of every page (CSS 2.1 section 14.2).

use std::collections::HashMap;
use std::rc::Rc;

use crate::html::{Dom, NodeData, NodeId};
use crate::layout::{FragmentPosition, LaidOutBox, LaidOutContent, Page, PageSettings, Rect};
use crate::style::{ComputedStyle, Display, LengthPercentageOrAuto, RgbaColor};

use super::backgrounds::{render_background, render_canvas_image, BackgroundImagePaint};
use super::document::{resolve_length_percentage, RenderTarget};
use super::img::PreparedImage;

/// Make the background of `<body>` that of the root element, where the root has none of its
/// own. Returns the root element if the canvas then has a background to paint.
///
/// To be called before layout: a root with a background gets a box on each of its pages, and
/// [`CanvasBackground::take`] places the image from it.
pub(crate) fn propagate_body_background(
    dom: &Dom,
    styles: &mut HashMap<NodeId, Rc<ComputedStyle>>,
) -> Option<NodeId> {
    let root = child_element(dom, dom.document(), "html")?;
    if has_background(styles.get(&root)?) {
        return Some(root);
    }
    let body = child_element(dom, root, "body")?;
    let body_style = Rc::clone(styles.get(&body)?);
    if !has_background(&body_style) || body_style.display == Display::None {
        return None;
    }
    let root_style = Rc::make_mut(styles.get_mut(&root)?);
    root_style.background_color = body_style.background_color;
    root_style
        .background_image
        .clone_from(&body_style.background_image);
    root_style.background_position = body_style.background_position;
    root_style.background_size = body_style.background_size;
    root_style.background_repeat = body_style.background_repeat;
    root_style.background_attachment = body_style.background_attachment;
    clear_background(Rc::make_mut(styles.get_mut(&body)?));
    Some(root)
}

fn child_element(dom: &Dom, parent: NodeId, tag: &str) -> Option<NodeId> {
    dom.children(parent).find(|&node| {
        matches!(&dom.node(node).data, NodeData::Element { name, .. } if &*name.local == tag)
    })
}

fn has_background(style: &ComputedStyle) -> bool {
    style.background_color.alpha > 0.0 || style.background_image.is_some()
}

fn clear_background(style: &mut ComputedStyle) {
    style.background_color = RgbaColor::TRANSPARENT;
    style.background_image = None;
}

/// The box of the element `root` among `boxes`. On a page that is not split it is inside the
/// anonymous box of the document.
fn find_root_box(boxes: &[LaidOutBox], root: NodeId) -> Option<&LaidOutBox> {
    boxes.iter().find_map(|b| match &b.content {
        _ if b.node == Some(root) => Some(b),
        LaidOutContent::Blocks(children) if b.node.is_none() => find_root_box(children, root),
        _ => None,
    })
}

/// The background of the canvas of one document.
#[derive(Debug, Clone)]
pub(crate) struct CanvasBackground {
    root: NodeId,
    /// The style of the root element, with its background.
    style: Rc<ComputedStyle>,
    image: Option<Rc<PreparedImage>>,
}

impl CanvasBackground {
    /// Take the background of `root` out of `styles` and `background_images`, so that the box
    /// of the root element is drawn without it. To be called after layout.
    pub(crate) fn take(
        root: NodeId,
        styles: &mut HashMap<NodeId, Rc<ComputedStyle>>,
        background_images: &mut HashMap<NodeId, Rc<PreparedImage>>,
    ) -> Option<Self> {
        let style = styles.get_mut(&root)?;
        let canvas = Self {
            root,
            style: Rc::clone(style),
            image: background_images.remove(&root),
        };
        clear_background(Rc::make_mut(style));
        (!canvas.style.visibility.is_hidden() && canvas.style.display != Display::None)
            .then_some(canvas)
    }

    pub(super) fn image(&self) -> Option<&Rc<PreparedImage>> {
        self.image.as_ref()
    }

    /// Paint the page area of `page`: the colour first, then the image.
    pub(super) fn render(
        &self,
        content: &mut RenderTarget<'_>,
        page: &Page,
        settings: &PageSettings,
        image: Option<BackgroundImagePaint>,
        alpha_gs_names: &[String],
    ) {
        let page_area = Rect {
            x: 0.0,
            y: 0.0,
            width: settings.content_width(),
            height: settings.content_height(),
        };
        if self.style.background_color.alpha > 0.0 {
            render_background(
                content,
                page_area,
                self.style.background_color,
                settings,
                alpha_gs_names,
            );
        }
        if let Some(paint) = image {
            let root_box = self.root_box(page, page_area);
            render_canvas_image(content, root_box, page_area, &self.style, settings, &paint);
        }
    }

    /// The box of the root element on `page`, which the image is sized and positioned from.
    ///
    /// The margins of the root do not collapse with those of its children (CSS 2.1 section
    /// 8.3.1), so its box holds the margins of `<body>`. Layout moves them out into the margin
    /// of the root, and they are added back here.
    ///
    /// A page that only a float reaches has no box of the root. The image is then positioned
    /// from the top of the page area, with no height to be sized from.
    fn root_box(&self, page: &Page, page_area: Rect) -> Rect {
        let Some(root) = find_root_box(&page.boxes, self.root) else {
            return Rect {
                height: 0.0,
                ..page_area
            };
        };
        let own_margin = |margin| match margin {
            LengthPercentageOrAuto::LengthPercentage(lp) => {
                resolve_length_percentage(lp, page_area.width)
            }
            LengthPercentageOrAuto::Auto => 0.0,
        };
        let border_box = root.layout.border_box();
        let top = match root.layout.fragment {
            FragmentPosition::Whole | FragmentPosition::First => own_margin(self.style.margin_top),
            FragmentPosition::Middle | FragmentPosition::Last => border_box.y,
        };
        let below = root.layout.margin.bottom - own_margin(self.style.margin_bottom);
        Rect {
            y: top,
            height: border_box.y + border_box.height + below.max(0.0) - top,
            ..border_box
        }
    }
}
