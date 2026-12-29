//! E2E tests for `float`/`clear`/`position:relative`.
//!
//! The same approach as `fragmentation.rs`: catch regressions by going through the real
//! pipeline (HTML parse, style cascade, pagination, PDF encode). The detailed coordinate
//! checks (text flow-around, placing several floats, crossing a page break) run against the
//! result of `layout_document` (before pagination), and `build_pdf` separately confirms that
//! the whole pipeline through to PDF encoding does not crash and produces valid output.

use std::collections::HashMap;

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{
    build_box_tree, layout_document, paginate_document, resolve_images, LaidOutBox, LaidOutContent,
    PageSettings,
};
use sghtmltopdf::pdf::{encode_pdf, ImageAssetCache};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn test_fonts() -> FontCollection {
    FontCollection::new(vec![
        Font::load(FONT_PATH).expect("should load bundled test font")
    ])
}

fn count_occurrences(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

fn page_count_in_pdf(bytes: &[u8]) -> usize {
    count_occurrences(bytes, b"/MediaBox")
}

/// Run the whole real pipeline (parse, cascade, pagination, PDF encode) from HTML plus CSS
/// (the same as `fragmentation.rs::build_pdf`).
fn build_pdf(html_src: &str, css: &str) -> (usize, Vec<u8>) {
    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet(css);
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let settings = PageSettings::default();

    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    let engine_page_count = pages.len();
    let bytes = encode_pdf(&pages, &styles, &HashMap::new(), &fonts, &settings);

    assert!(bytes.starts_with(b"%PDF-"));
    assert!(count_occurrences(&bytes, b"%%EOF") > 0);
    assert_eq!(
        page_count_in_pdf(&bytes),
        engine_page_count,
        "PDF page count should match the layout engine's own page count"
    );

    (engine_page_count, bytes)
}

fn find_tag(dom: &Dom, id: NodeId, tag: &str) -> Option<NodeId> {
    if let NodeData::Element { name, .. } = &dom.node(id).data {
        if &*name.local == tag {
            return Some(id);
        }
    }
    dom.children(id).find_map(|child| find_tag(dom, child, tag))
}

fn find_all_tags(dom: &Dom, id: NodeId, tag: &str, out: &mut Vec<NodeId>) {
    if let NodeData::Element { name, .. } = &dom.node(id).data {
        if &*name.local == tag {
            out.push(id);
        }
    }
    for child in dom.children(id) {
        find_all_tags(dom, child, tag, out);
    }
}

fn find_laid_out(b: &LaidOutBox, target: NodeId) -> Option<&LaidOutBox> {
    if b.node == Some(target) {
        return Some(b);
    }
    if let LaidOutContent::Blocks(children) = &b.content {
        for child in children {
            if let Some(found) = find_laid_out(child, target) {
                return Some(found);
            }
        }
    }
    None
}

fn box_contains_node(b: &LaidOutBox, target: NodeId) -> bool {
    if b.node == Some(target) {
        return true;
    }
    if let LaidOutContent::Blocks(children) = &b.content {
        return children
            .iter()
            .any(|child| box_contains_node(child, target));
    }
    false
}

/// The shared helper running as far as `layout_document` (before pagination).
fn layout(html_src: &str, css: &str) -> (Dom, LaidOutBox) {
    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet(css);
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let tree = build_box_tree(&dom, &styles);
    let laid = layout_document(
        &tree,
        &styles,
        &fonts,
        PageSettings::default().content_width(),
    );
    (dom, laid)
}

#[test]
fn left_float_with_text_wrap_narrows_the_first_line_and_renders_a_valid_pdf() {
    let html_src = r#"<div><div class="f"></div>
        <p class="text">hello world foo bar baz qux quux corge grault garply</p></div>"#;
    let css = "body { margin: 0; } \
               .f { float: left; width: 100px; height: 15px; } \
               .text { margin: 0; width: 300px; }";

    let (dom, laid) = layout(html_src, css);
    let p = find_tag(&dom, dom.document(), "p").expect("p not found");
    let p_box = find_laid_out(&laid, p).expect("p box not found");
    let LaidOutContent::Inline(lines) = &p_box.content else {
        panic!("expected inline content");
    };

    assert!(
        lines.len() >= 2,
        "narrowing the first line beside the float should force wrapping"
    );
    assert_eq!(
        lines[0].rect.x, 100.0,
        "first line should be pushed to the right of the 100px-wide float"
    );
    // A line past the float's height (15px, below the 19.2px line height) should return to
    // the original left edge (the p's content.x).
    let below_float_line = lines
        .iter()
        .find(|l| l.rect.y >= 15.0)
        .expect("expected at least one line below the float");
    assert_eq!(below_float_line.rect.x, p_box.layout.content.x);

    // The p's box itself (being block-level) does not flow around the float
    // (CSS2.1: a float affects only inline content).
    assert_eq!(p_box.layout.content.x, 0.0);

    let (page_count, _) = build_pdf(html_src, css);
    assert_eq!(page_count, 1);
}

#[test]
fn right_float_with_text_wrap_narrows_the_first_line() {
    // Put the float and the text on the same containing width (the parent div's width:300px).
    // Setting a width only on `.text` would place the float against the parent div's
    // content_width (the whole page width), putting it outside `.text`'s narrower width
    // (a right float's inner edge depends on the containing width where it is placed, so
    // unlike a left float's fixed 0 this asymmetry arises).
    let html_src = r#"<div class="outer"><div class="f"></div>
        <p class="text">hello world foo bar baz qux quux corge grault garply</p></div>"#;
    let css = "body { margin: 0; } \
               .outer { width: 300px; } \
               .f { float: right; width: 250px; height: 15px; } \
               .text { margin: 0; }";

    let (dom, laid) = layout(html_src, css);
    let p = find_tag(&dom, dom.document(), "p").expect("p not found");
    let p_box = find_laid_out(&laid, p).expect("p box not found");
    let LaidOutContent::Inline(lines) = &p_box.content else {
        panic!("expected inline content");
    };

    assert!(lines.len() >= 2);
    assert_eq!(lines[0].rect.x, 0.0, "first line starts at the left edge");
    assert!(
        lines[0].rect.width <= 50.0 + 0.01,
        "first line should be narrowed to fit beside the 250px right float \
         (containing width 300 - 250 = 50), got {}",
        lines[0].rect.width
    );
}

#[test]
fn two_left_floats_pack_side_by_side_and_text_flows_around_both() {
    let html_src = r#"<div><div class="a"></div><div class="b"></div>
        <p class="text">hello world foo bar baz qux quux</p></div>"#;
    let css = "body { margin: 0; } \
               .a { float: left; width: 100px; height: 30px; } \
               .b { float: left; width: 80px; height: 30px; } \
               .text { margin: 0; width: 300px; }";

    let (dom, laid) = layout(html_src, css);
    let p = find_tag(&dom, dom.document(), "p").expect("p not found");
    let p_box = find_laid_out(&laid, p).expect("p box not found");

    let a = find_tag(&dom, dom.document(), "div").expect("div not found");
    let mut divs = Vec::new();
    find_all_tags(&dom, dom.document(), "div", &mut divs);
    let a_box = find_laid_out(&laid, divs[1]).expect("a not found");
    let b_box = find_laid_out(&laid, divs[2]).expect("b not found");
    let _ = a;

    // The two left floats should sit side by side (a: 0-100, b: 100-180).
    assert_eq!(a_box.layout.content.x, 0.0);
    assert_eq!(b_box.layout.content.x, 100.0);

    let LaidOutContent::Inline(lines) = &p_box.content else {
        panic!("expected inline content");
    };
    assert_eq!(
        lines[0].rect.x, 180.0,
        "first line should start after both floats (0 + 100 + 80)"
    );
}

#[test]
fn clear_pushes_content_below_the_float_end_to_end() {
    let html_src = r#"<div><div class="f"></div><p class="c">after</p></div>"#;
    let css = "body { margin: 0; } \
               .f { float: left; width: 100px; height: 50px; } \
               .c { clear: left; height: 20px; margin: 0; }";

    let (dom, laid) = layout(html_src, css);
    let p = find_tag(&dom, dom.document(), "p").expect("p not found");
    let p_box = find_laid_out(&laid, p).expect("p box not found");

    assert_eq!(p_box.layout.content.y, 50.0);

    let (page_count, _) = build_pdf(html_src, css);
    assert_eq!(page_count, 1);
}

#[test]
fn float_taller_than_a_page_spans_multiple_pages_end_to_end() {
    let mut inner = String::new();
    for i in 0..20 {
        inner.push_str(&format!(r#"<p class="item">item {i}</p>"#));
    }
    let html_src = format!(r#"<div><div class="f">{inner}</div></div>"#);
    let css = "body { margin: 0; } \
               .f { float: left; width: 100px; } \
               .item { height: 100px; margin: 0; }";

    let (page_count, bytes) = build_pdf(&html_src, css);
    assert!(
        page_count > 1,
        "a float containing 20 items of 100px should overflow a single page \
         (a float is allowed to cross a page boundary)"
    );
    assert!(bytes.starts_with(b"%PDF-"));
}

#[test]
fn position_relative_offset_does_not_shift_subsequent_siblings_end_to_end() {
    let html_src =
        r#"<div><div class="a">a</div><div class="rel">b</div><div class="c">c</div></div>"#;
    let css = "body { margin: 0; } \
               .a { height: 10px; margin: 0; } \
               .rel { position: relative; top: 5px; left: 7px; height: 20px; margin: 0; } \
               .c { height: 10px; margin: 0; }";

    let (dom, laid) = layout(html_src, css);
    let mut divs = Vec::new();
    find_all_tags(&dom, dom.document(), "div", &mut divs);
    let rel_box = find_laid_out(&laid, divs[2]).expect("rel not found");
    let c_box = find_laid_out(&laid, divs[3]).expect("c not found");

    assert_eq!(rel_box.layout.content.x, 7.0);
    assert_eq!(rel_box.layout.content.y, 15.0);
    // c is placed against the rel element's ordinary (pre-offset) bottom edge (10+20=30).
    assert_eq!(c_box.layout.content.y, 30.0);

    let (page_count, bytes) = build_pdf(html_src, css);
    assert_eq!(page_count, 1);
    assert!(bytes.starts_with(b"%PDF-"));
}

#[test]
fn float_none_regression_keeps_ordinary_block_flow_unaffected() {
    let html_src = r#"<div><p class="a">A</p><p class="b">B</p></div>"#;
    let css = ".a, .b { height: 50px; margin: 0; }";

    let (dom, laid) = layout(html_src, css);
    let mut ps = Vec::new();
    find_all_tags(&dom, dom.document(), "p", &mut ps);
    let a = find_laid_out(&laid, ps[0]).expect("a not found");
    let b = find_laid_out(&laid, ps[1]).expect("b not found");

    assert!(!a.is_float);
    assert!(!b.is_float);
    assert_eq!(
        b.layout.content.y,
        a.layout.content.y + a.layout.content.height
    );

    let (page_count, _) = build_pdf(html_src, css);
    assert_eq!(page_count, 1);
}

#[test]
fn float_content_is_reachable_on_the_page_it_spans() {
    // Reachability after pagination (`box_contains_node`) rather than wrapping is checked the
    // same way as in `fragmentation.rs`.
    let html_src = r#"<div><div class="f"><p class="item">inside float</p></div></div>"#;
    let css = "body { margin: 0; } .f { float: left; width: 100px; height: 30px; }";

    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet(css);
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let settings = PageSettings::default();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);

    let item = find_tag(&dom, dom.document(), "p").expect("p not found");
    let found = pages
        .iter()
        .any(|page| page.boxes.iter().any(|b| box_contains_node(b, item)));
    assert!(found, "content inside a float should still be reachable");
}

#[test]
fn a_float_without_width_shrinks_to_its_content() {
    // A `width: auto` float shrinks to its content (the short text). It does not stretch to
    // the containing width.
    let (dom, laid) = layout(
        r#"<div class="f">hi</div><p>body text that wraps beside the float</p>"#,
        "body { margin: 0; } .f { float: left; }",
    );
    let mut floats = Vec::new();
    find_all_tags(&dom, dom.document(), "div", &mut floats);
    let float_box = find_laid_out(&laid, floats[0]).expect("float box");

    let content_width = PageSettings::default().content_width();
    assert!(
        float_box.layout.content.width < content_width * 0.5,
        "an auto-width float must shrink to its content, got {} of {}",
        float_box.layout.content.width,
        content_width
    );
    assert!(float_box.layout.content.width > 0.0);
}

#[test]
fn a_wider_content_float_is_wider_than_a_narrow_one() {
    let narrow = {
        let (dom, laid) = layout(
            r#"<div class="f">x</div>"#,
            "body { margin: 0; } .f { float: left; }",
        );
        let mut ds = Vec::new();
        find_all_tags(&dom, dom.document(), "div", &mut ds);
        find_laid_out(&laid, ds[0]).unwrap().layout.content.width
    };
    let wide = {
        let (dom, laid) = layout(
            r#"<div class="f">a much longer caption here</div>"#,
            "body { margin: 0; } .f { float: left; }",
        );
        let mut ds = Vec::new();
        find_all_tags(&dom, dom.document(), "div", &mut ds);
        find_laid_out(&laid, ds[0]).unwrap().layout.content.width
    };
    assert!(wide > narrow, "wide={wide} narrow={narrow}");
}

#[test]
fn an_auto_width_float_is_clamped_to_the_available_width() {
    // Content exceeding the available width is clamped (it does not overflow).
    let (dom, laid) = layout(
        r#"<div class="f">wordwordwordwordwordwordwordwordwordwordwordwordword</div>"#,
        "body { margin: 0; } .f { float: left; }",
    );
    let mut ds = Vec::new();
    find_all_tags(&dom, dom.document(), "div", &mut ds);
    let width = find_laid_out(&laid, ds[0]).unwrap().layout.content.width;
    assert!(width <= PageSettings::default().content_width() + 0.5);
}

/// The page each `<p>` label lands on, with how many times it was placed, for the issue #148
/// layout: a right float crossing a page boundary next to a normal-flow column.
fn label_pages_for_float_column(parent_css: &str) -> (usize, Vec<(String, Vec<usize>)>) {
    let html_src = "<header></header><div class=\"wrap\">\
        <aside><p>FLOAT_ONE</p><p>FLOAT_TWO</p><p>FLOAT_THREE</p><p>FLOAT_FOUR</p></aside>\
        <main><p>MAIN_ONE</p><p>MAIN_TWO</p><p>MAIN_THREE</p><p>MAIN_FOUR</p>\
        <p>MAIN_FIVE</p><p>MAIN_SIX</p></main>\
        </div><footer><p>AFTER_BOTH</p></footer>";
    let css = format!(
        "* {{ box-sizing: border-box; }} \
         body {{ margin: 0; font-size: 12px; line-height: 20px; }} \
         header {{ height: 480px; }} \
         aside {{ float: right; width: 100px; }} \
         main {{ width: 300px; margin-right: 100px; }} \
         p {{ height: 50px; margin: 0; }} \
         .wrap {{ {parent_css} }}"
    );
    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(&css));
    let fonts = test_fonts();
    let mut settings = PageSettings::default();
    settings.size.width = 400.0;
    settings.size.height = 600.0;
    settings.margin = Default::default();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);

    fn collect(b: &LaidOutBox, out: &mut Vec<String>) {
        match &b.content {
            LaidOutContent::Inline(lines) => {
                let text: String = lines
                    .iter()
                    .flat_map(|l| l.runs.iter())
                    .map(|r| r.text.as_str())
                    .collect();
                if !text.trim().is_empty() {
                    out.push(text.trim().to_string());
                }
            }
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                children.iter().for_each(|c| collect(c, out));
            }
            _ => {}
        }
    }
    let mut labels: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, page) in pages.iter().enumerate() {
        let mut texts = Vec::new();
        page.boxes.iter().for_each(|b| collect(b, &mut texts));
        for t in texts {
            match labels.iter_mut().find(|(l, _)| *l == t) {
                Some((_, ps)) => ps.push(i + 1),
                None => labels.push((t, vec![i + 1])),
            }
        }
    }
    (pages.len(), labels)
}

fn assert_float_column_paginates_in_parallel(parent_css: &str) {
    let (page_count, labels) = label_pages_for_float_column(parent_css);
    let expected = [
        ("FLOAT_ONE", 1),
        ("FLOAT_TWO", 1),
        ("FLOAT_THREE", 2),
        ("FLOAT_FOUR", 2),
        ("MAIN_ONE", 1),
        ("MAIN_TWO", 1),
        ("MAIN_THREE", 2),
        ("MAIN_FOUR", 2),
        ("MAIN_FIVE", 2),
        ("MAIN_SIX", 2),
        ("AFTER_BOTH", 2),
    ];
    for (label, page) in expected {
        let found = labels.iter().find(|(l, _)| l == label).map(|(_, p)| p);
        assert_eq!(
            found,
            Some(&vec![page]),
            "{label} should be placed once, on page {page} (all: {labels:?})"
        );
    }
    assert_eq!(page_count, 2, "labels: {labels:?}");
}

#[test]
fn a_float_crossing_a_page_does_not_push_the_following_flow_to_the_next_page() {
    assert_float_column_paginates_in_parallel("");
}

#[test]
fn a_float_crossing_a_page_inside_a_bordered_parent_keeps_the_flow_alongside() {
    assert_float_column_paginates_in_parallel("border: 1px solid black;");
}

/// Issue #159: a parent's background (or border) is painted under everything it holds, so on
/// each page its decoration fragment has to come before the float in the page's paint order.
/// A float that starts on page 1 and continues on page 2 is already on page 2 when the flow
/// reaches it; the parent's fragment there must still go below it, or an opaque background
/// hides the float's continuation.
fn assert_parent_decoration_paints_below_a_continuing_float(parent_css: &str) {
    let html_src = "<header></header><div class=\"wrap\">\
        <aside><p>FLOAT_ONE</p><p>FLOAT_TWO</p><p>FLOAT_THREE</p><p>FLOAT_FOUR</p></aside>\
        <main><p>MAIN_ONE</p><p>MAIN_TWO</p><p>MAIN_THREE</p><p>MAIN_FOUR</p>\
        <p>MAIN_FIVE</p><p>MAIN_SIX</p></main>\
        </div>";
    let css = format!(
        "* {{ box-sizing: border-box; }} \
         body {{ margin: 0; font-size: 12px; line-height: 20px; }} \
         header {{ height: 480px; }} \
         aside {{ float: right; width: 100px; }} \
         main {{ width: 300px; margin-right: 100px; }} \
         p {{ height: 50px; margin: 0; }} \
         .wrap {{ {parent_css} }}"
    );
    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(&css));
    let fonts = test_fonts();
    let mut settings = PageSettings::default();
    settings.size.width = 400.0;
    settings.size.height = 600.0;
    settings.margin = Default::default();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    assert_eq!(pages.len(), 2);

    let root = dom.document();
    let wrap = find_tag(&dom, root, "div").expect("the .wrap div");

    for (i, page) in pages.iter().enumerate() {
        let decorations: Vec<usize> = page
            .boxes
            .iter()
            .enumerate()
            .filter(|(_, b)| b.node == Some(wrap) && b.has_visible_decoration)
            .map(|(idx, _)| idx)
            .collect();
        let floats: Vec<usize> = page
            .boxes
            .iter()
            .enumerate()
            .filter(|(_, b)| box_text(b).contains("FLOAT_"))
            .map(|(idx, _)| idx)
            .collect();
        assert_eq!(
            decorations.len(),
            1,
            "page {} should hold one .wrap fragment",
            i + 1
        );
        assert!(!floats.is_empty(), "page {} should hold the float", i + 1);
        assert!(
            decorations[0] < floats[0],
            "page {}: the .wrap decoration (box {}) must paint before the float (first box {})",
            i + 1,
            decorations[0],
            floats[0]
        );
    }
}

#[test]
fn an_opaque_parent_background_stays_below_a_float_continuing_onto_the_next_page() {
    assert_parent_decoration_paints_below_a_continuing_float("background: white;");
}

#[test]
fn a_parent_border_stays_below_a_float_continuing_onto_the_next_page() {
    assert_parent_decoration_paints_below_a_continuing_float("border: 1px solid black;");
}

/// All the text a box holds, in order.
fn box_text(b: &LaidOutBox) -> String {
    match &b.content {
        LaidOutContent::Inline(lines) => lines
            .iter()
            .flat_map(|l| l.runs.iter())
            .map(|r| r.text.as_str())
            .collect(),
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            children.iter().map(box_text).collect()
        }
        _ => String::new(),
    }
}

/// Issue #159: an enclosing container's fragment on the page a float continues onto is sized
/// by the flow alone, not by the float. The inner `.wrap` is 170px tall and its float (six
/// 50px paragraphs) overflows it, so `section` (whose only child is `.wrap`) ends where
/// `.wrap` ends plus its own border, not at the bottom of the float.
#[test]
fn an_enclosing_fragment_is_not_stretched_to_a_float_continuing_inside_a_nested_parent() {
    let html_src = "<header></header><section><div class=\"wrap\">\
        <aside><p>F1</p><p>F2</p><p>F3</p><p>F4</p><p>F5</p><p>F6</p></aside>\
        <main><p>M1</p><p>M2</p><p>M3</p></main>\
        </div></section><footer><p>X</p></footer>";
    let css = "* { box-sizing: border-box; } \
         body { margin: 0; font-size: 12px; line-height: 20px; } \
         header { height: 480px; } \
         aside { float: right; width: 100px; } \
         main { width: 300px; margin-right: 100px; } \
         p { height: 50px; margin: 0; } \
         section { border: 2px solid red; } \
         .wrap { background: white; height: 170px; }";
    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let fonts = test_fonts();
    let mut settings = PageSettings::default();
    settings.size.width = 400.0;
    settings.size.height = 600.0;
    settings.margin = Default::default();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);

    let root = dom.document();
    let section = find_tag(&dom, root, "section").expect("the section");
    let wrap = find_tag(&dom, root, "div").expect("the .wrap div");
    let page = &pages[1];
    let fragment = |node: NodeId| {
        let mut found = page
            .boxes
            .iter()
            .filter(|b| b.node == Some(node) && b.has_visible_decoration);
        let first = found.next().expect("a fragment on page 2");
        assert!(found.next().is_none(), "only one fragment on page 2");
        first.layout.border_box()
    };
    let (section_box, wrap_box) = (fragment(section), fragment(wrap));
    let section_bottom = section_box.y + section_box.height;
    let wrap_bottom = wrap_box.y + wrap_box.height;
    assert!(
        (section_bottom - (wrap_bottom + 2.0)).abs() < 0.5,
        "the section should end at the .wrap fragment's bottom plus its 2px border \
         ({wrap_bottom} + 2), not at the float's bottom: {section_bottom}"
    );
}

/// A float right after a forced page break starts at the top of the new page, beside the flow
/// that wraps around it there. It used to keep the offset it had on the page before the break,
/// so it was painted 300px down, over the text below the space kept for it.
#[test]
fn a_float_after_a_forced_break_starts_at_the_top_of_the_next_page() {
    let html_src = "<header></header><aside>FLOAT</aside><main>MAIN</main>";
    let css = "body { margin: 0; font-size: 12px; line-height: 20px; } \
               header { height: 300px; break-after: page; } \
               aside { float: left; width: 100px; }";
    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let fonts = test_fonts();
    let mut settings = PageSettings::default();
    settings.size.width = 400.0;
    settings.size.height = 600.0;
    settings.margin = Default::default();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    assert_eq!(pages.len(), 2);

    let root = dom.document();
    let top_on_page_2 = |tag: &str| {
        let node = find_tag(&dom, root, tag).expect(tag);
        pages[1]
            .boxes
            .iter()
            .find_map(|b| find_laid_out(b, node))
            .unwrap_or_else(|| panic!("{tag} should be on page 2"))
            .layout
            .border_box()
            .y
    };
    assert_eq!(
        top_on_page_2("aside"),
        0.0,
        "the float should start at the top of page 2"
    );
    assert_eq!(
        top_on_page_2("main"),
        0.0,
        "the flow beside it should start there too"
    );
}

/// The border box `[x, y, width, height]` of the element with `id="box"` in `body`, which is
/// 260px wide.
fn border_box_beside_floats(body: &str) -> [f32; 4] {
    let css = "body { margin: 0; width: 260px } td { padding: 0 } \
               .left { float: left; width: 80px; height: 50px } \
               .right { float: right; width: 80px; height: 30px } \
               img { display: block; width: 60px; height: 30px } \
               .own { overflow: hidden; height: 30px }";
    let dom = html::parse(body.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let fonts = test_fonts();
    let mut tree = build_box_tree(&dom, &styles);
    // The image fails to load: its size is that of the style.
    let images = ImageAssetCache::new(std::path::PathBuf::from("."), false);
    resolve_images(&mut tree, &dom, &styles, &images);
    let laid = layout_document(&tree, &styles, &fonts, 800.0);
    let (target, _) = html::collect_anchor_targets(&dom)
        .into_iter()
        .find(|(_, id)| id == "box")
        .expect("an element with the id");
    let layout = find_laid_out(&laid, target).expect("its box").layout;
    let b = layout.border_box();
    [b.x, b.y, b.width, b.height]
}

const LEFT: &str = "<div class=left></div>";
const RIGHT: &str = "<div class=right></div>";

#[test]
fn an_image_a_table_and_a_box_with_its_own_formatting_context_go_beside_a_float() {
    let table = "<table id=box cellspacing=0 style='width: 60px'><tr><td height=30></table>";
    for (what, markup, width) in [
        ("img", "<img id=box>", 60.0),
        ("table", table, 60.0),
        ("overflow", "<div id=box class=own></div>", 180.0),
        (
            "flex",
            "<div id=box style='display: flex; height: 30px'></div>",
            180.0,
        ),
        (
            "grid",
            "<div id=box style='display: grid; height: 30px'></div>",
            180.0,
        ),
        ("nested", "<div><img id=box></div>", 60.0),
    ] {
        assert_eq!(
            border_box_beside_floats(&format!("{LEFT}{markup}")),
            [80.0, 0.0, width, 30.0],
            "{what}"
        );
    }
    // An ordinary block stays under the float: only its text goes beside it.
    assert_eq!(
        border_box_beside_floats(&format!("{LEFT}<div id=box style='height: 30px'></div>")),
        [0.0, 0.0, 260.0, 30.0]
    );
}

#[test]
fn a_box_with_no_room_beside_a_float_goes_below_it() {
    let own = |style: &str| format!("<div id=box class=own style='{style}'></div>");
    for (markup, expected) in [
        (
            format!("{LEFT}<img id=box style='width: 181px'>"),
            [0.0, 50.0, 181.0, 30.0],
        ),
        (
            format!("{LEFT}{}", own("width: 100%")),
            [0.0, 50.0, 260.0, 30.0],
        ),
        (
            format!("{LEFT}{}", own("min-width: 200px")),
            [0.0, 50.0, 260.0, 30.0],
        ),
        // There is room once the shorter float on the right ends.
        (
            format!("{LEFT}{RIGHT}<img id=box style='width: 130px'>"),
            [80.0, 30.0, 130.0, 30.0],
        ),
        // Wider than its containing block: below the last float, where it overflows.
        (
            format!("{LEFT}{RIGHT}<img id=box style='width: 300px'>"),
            [0.0, 50.0, 300.0, 30.0],
        ),
    ] {
        assert_eq!(border_box_beside_floats(&markup), expected, "{markup}");
    }
}

#[test]
fn the_margins_of_a_box_can_overlap_a_float_and_auto_margins_share_what_it_leaves() {
    for (style, x) in [
        ("margin-left: 20px", 80.0),
        ("margin-left: 90px", 90.0),
        ("margin-left: -10px", 80.0),
        ("margin: 0 auto", 140.0),
        ("margin-left: auto", 200.0),
    ] {
        assert_eq!(
            border_box_beside_floats(&format!("{LEFT}<img id=box style='{style}'>")),
            [x, 0.0, 60.0, 30.0],
            "{style}"
        );
    }
    // The width that the float and the margins leave.
    assert_eq!(
        border_box_beside_floats(&format!(
            "{LEFT}<div id=box class=own style='margin: 0 20px'></div>"
        )),
        [80.0, 0.0, 160.0, 30.0]
    );
}

#[test]
fn a_box_keeps_clear_of_the_floats_that_its_height_reaches() {
    // The second float has no room beside the first, so it is below it.
    let floats = format!("{LEFT}<div class=left style='width: 190px'></div>");
    assert_eq!(
        border_box_beside_floats(&format!("{floats}<img id=box>")),
        [80.0, 0.0, 60.0, 30.0]
    );
    assert_eq!(
        border_box_beside_floats(&format!("{floats}<img id=box style='height: 60px'>")),
        [190.0, 0.0, 60.0, 60.0]
    );
    assert_eq!(
        border_box_beside_floats(&format!(
            "{floats}<img id=box style='width: 100px; height: 60px'>"
        )),
        [0.0, 100.0, 100.0, 60.0]
    );
}

#[test]
fn an_absolute_box_is_placed_once_where_its_parent_is_tried_beside_more_floats() {
    let html = format!(
        "{LEFT}<div class=left style='width: 190px'></div>\
         <div style='overflow: hidden; position: relative; height: 60px'>\
         <b style='position: absolute; top: 0; left: 0'>once</b></div>"
    );
    let dom = html::parse(html.as_bytes());
    let css = "body { margin: 0; width: 260px } .left { float: left; width: 80px; height: 50px }";
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let pages = paginate_document(&dom, &styles, &test_fonts(), &PageSettings::default());
    let bold = find_tag(&dom, dom.document(), "b").unwrap();
    let placed: Vec<f32> = pages
        .iter()
        .flat_map(|page| &page.boxes)
        .filter_map(|b| find_laid_out(b, bold))
        .map(|b| b.layout.content.x)
        .collect();
    assert_eq!(placed, [190.0]);
}
