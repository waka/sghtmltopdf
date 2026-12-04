//! `margin-break`: the margin that adjoins an unforced break is truncated by default
//! (CSS Fragmentation, "Adjoining Margins at Breaks") and kept with `margin-break: keep`.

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

/// The in-page Y of the border box of `.b` and the page it landed on.
fn zero_margin_settings() -> PageSettings {
    let mut settings = PageSettings::default();
    settings.margin = Default::default();
    settings
}

fn border_top_of_b(html_src: &str, css: &str) -> (usize, f32) {
    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let styles = compute_styles(&dom, &ua, &parse_stylesheet(css));
    let fonts = FontCollection::new(vec![Font::load(FONT_PATH).expect("test font")]);
    let settings = zero_margin_settings();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    let node = find_node(&dom, dom.document(), "b").expect("element .b");
    pages
        .iter()
        .enumerate()
        .find_map(|(i, page)| {
            page.boxes
                .iter()
                .find_map(|b| find_box(b, node))
                .map(|b| (i, b.layout.content.y))
        })
        .expect("a page holds .b")
}

fn page_height() -> f32 {
    let settings = zero_margin_settings();
    settings.content_height()
}

fn css(b_extra: &str) -> String {
    let filler = page_height() - 100.0;
    format!(
        "body {{ margin: 0; }} .a {{ height: {filler}px; }} \
         .b {{ margin-top: 60px; height: 200px; break-inside: avoid; {b_extra} }}"
    )
}

const HTML: &str = r#"<div class="a"></div><div class="b"></div>"#;

#[test]
fn margin_at_the_top_of_a_page_after_an_unforced_break_is_truncated_by_default() {
    let (page, top) = border_top_of_b(HTML, &css(""));
    assert_eq!(page, 1);
    assert!(
        top.abs() < 0.01,
        "border box should start at the page top, got {top}"
    );
}

#[test]
fn margin_break_auto_truncates_like_the_initial_value() {
    let (_, top) = border_top_of_b(HTML, &css("margin-break: auto;"));
    assert!(top.abs() < 0.01, "got {top}");
}

#[test]
fn margin_break_keep_preserves_the_margin() {
    let (page, top) = border_top_of_b(HTML, &css("margin-break: keep;"));
    assert_eq!(page, 1);
    assert!(
        (top - 60.0).abs() < 0.01,
        "margin should be kept, got {top}"
    );
}

#[test]
fn a_margin_that_does_not_adjoin_a_break_is_untouched() {
    let (page, top) = border_top_of_b(
        HTML,
        "body { margin: 0; } .a { height: 100px; } \
         .b { margin-top: 60px; height: 200px; break-inside: avoid; }",
    );
    assert_eq!(page, 0);
    assert!((top - 160.0).abs() < 0.01, "got {top}");
}
