//! A bottom margin that would overflow the page does not stop a box that otherwise fits.

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{paginate_document, LaidOutBox, LaidOutContent, PageSettings};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn find_node(dom: &Dom, id: NodeId, class: &str) -> Option<NodeId> {
    if let NodeData::Element { attrs, .. } = &dom.node(id).data {
        if attrs
            .iter()
            .any(|a| &*a.name.local == "class" && &*a.value == class)
        {
            return Some(id);
        }
    }
    dom.children(id)
        .find_map(|child| find_node(dom, child, class))
}

fn find_box(b: &LaidOutBox, node: NodeId) -> Option<&LaidOutBox> {
    if b.node == Some(node) {
        return Some(b);
    }
    match &b.content {
        LaidOutContent::Blocks(children) => children.iter().find_map(|c| find_box(c, node)),
        _ => None,
    }
}

fn zero_margin_settings() -> PageSettings {
    let mut settings = PageSettings::default();
    settings.margin = Default::default();
    settings
}

/// The page an element landed on and the in-page Y of its border box.
fn border_top_of(class: &str, html_src: &str, css: &str) -> (usize, f32) {
    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let styles = compute_styles(&dom, &ua, &parse_stylesheet(css));
    let fonts = FontCollection::new(vec![Font::load(FONT_PATH).expect("test font")]);
    let settings = zero_margin_settings();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    let node = find_node(&dom, dom.document(), class).expect("element");
    pages
        .iter()
        .enumerate()
        .find_map(|(i, page)| {
            page.boxes.iter().find_map(|b| find_box(b, node)).map(|b| {
                (
                    i,
                    b.layout.content.y - b.layout.padding.top - b.layout.border.top,
                )
            })
        })
        .expect("a page holds .b")
}

fn page_height() -> f32 {
    let settings = zero_margin_settings();
    settings.content_height()
}

/// `.a` leaves `.b` exactly its border box (`b_height`) of room, and `.b` has a 20px bottom margin.
fn css(b_height: f32) -> String {
    let filler = page_height() - 130.0;
    format!(
        "body {{ margin: 0; }} .a {{ height: {filler}px; }} \
         .b {{ height: {b_height}px; margin-bottom: 20px; break-inside: avoid; }} \
         .c {{ height: 50px; }}"
    )
}

const HTML: &str = r#"<div class="a"></div><div class="b"></div><div class="c"></div>"#;

#[test]
fn a_box_whose_bottom_margin_alone_overflows_the_page_stays_on_it() {
    let (page, top) = border_top_of("b", HTML, &css(130.0));
    assert_eq!(page, 0);
    assert!((top - (page_height() - 130.0)).abs() < 0.01, "got {top}");
}

#[test]
fn the_next_block_then_starts_at_the_top_of_the_next_page() {
    let (page, top) = border_top_of("c", HTML, &css(130.0));
    assert_eq!(page, 1);
    assert!(top.abs() < 0.01, "got {top}");
}

#[test]
fn a_box_whose_border_box_overflows_still_moves_to_the_next_page() {
    let (page, top) = border_top_of("b", HTML, &css(131.0));
    assert_eq!(page, 1);
    assert!(top.abs() < 0.01, "got {top}");
}

/// `.h` keeps with `.b`; `.a` leaves `.h` (30px) and a 130px `.b` exactly the room left.
fn keep_with_next_css(b_height: f32) -> String {
    let filler = page_height() - 160.0;
    format!(
        "body {{ margin: 0; }} .a {{ height: {filler}px; }} \
         .h {{ height: 30px; break-after: avoid; }} \
         .b {{ height: {b_height}px; margin-bottom: 20px; break-inside: avoid; }} \
         .c {{ height: 50px; }}"
    )
}

const KEEP_HTML: &str =
    r#"<div class="a"></div><div class="h"></div><div class="b"></div><div class="c"></div>"#;

#[test]
fn a_keep_with_next_pair_whose_last_bottom_margin_overflows_stays_on_the_page() {
    let (h_page, h_top) = border_top_of("h", KEEP_HTML, &keep_with_next_css(130.0));
    let (b_page, b_top) = border_top_of("b", KEEP_HTML, &keep_with_next_css(130.0));
    assert_eq!(h_page, 0);
    assert_eq!(b_page, 0);
    assert!(
        (h_top - (page_height() - 160.0)).abs() < 0.01,
        "got {h_top}"
    );
    assert!(
        (b_top - (page_height() - 130.0)).abs() < 0.01,
        "got {b_top}"
    );
}

#[test]
fn a_keep_with_next_pair_whose_border_boxes_overflow_still_moves_together() {
    let (h_page, h_top) = border_top_of("h", KEEP_HTML, &keep_with_next_css(131.0));
    let (b_page, b_top) = border_top_of("b", KEEP_HTML, &keep_with_next_css(131.0));
    assert_eq!(h_page, 1);
    assert_eq!(b_page, 1);
    assert!(h_top.abs() < 0.01, "got {h_top}");
    assert!((b_top - 30.0).abs() < 0.01, "got {b_top}");
}
