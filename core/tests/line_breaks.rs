//! Lines that hold only a `<br>` or preserved whitespace, and the height of what follows them.

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{paginate_document, LaidOutBox, LaidOutContent, PageSettings};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

mod common;

const CSS: &str = "@page { size: 500px 500px; margin: 0 } body, pre { margin: 0 } \
                   body { font-size: 14px; line-height: 20px }";

fn has_id(dom: &Dom, node: NodeId) -> bool {
    match &dom.node(node).data {
        NodeData::Element { attrs, .. } => attrs.iter().any(|attr| &*attr.name.local == "id"),
        _ => false,
    }
}

fn collect(dom: &Dom, b: &LaidOutBox, out: &mut Vec<f32>) {
    if b.node.is_some_and(|node| has_id(dom, node)) {
        out.push(b.layout.border_box().y);
    }
    match &b.content {
        LaidOutContent::Blocks(children) => children.iter().for_each(|b| collect(dom, b, out)),
        LaidOutContent::Table(table) => table
            .rows
            .iter()
            .flat_map(|row| &row.cells)
            .for_each(|cell| collect(dom, cell, out)),
        _ => {}
    }
}

/// The tops of the elements in `body` that have an `id`.
fn tops(css: &str, body: &str) -> Vec<f32> {
    let dom = html::parse(body.as_bytes());
    let author = parse_stylesheet(&format!("{CSS} {css}"));
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &author);
    let fonts = FontCollection::new(vec![Font::load(common::font("DejaVuSans.ttf")).unwrap()]);
    let pages = paginate_document(&dom, &styles, &fonts, &PageSettings::default());
    let mut out = Vec::new();
    for b in pages.iter().flat_map(|page| &page.boxes) {
        collect(&dom, b, &mut out);
    }
    out
}

#[test]
fn a_br_between_two_blocks_leaves_an_empty_line() {
    let out = tops(
        "",
        "<div id=a>a</div><br><div id=b>b</div><br><br><div id=c>c</div>",
    );
    assert_eq!(out, [0.0, 40.0, 100.0]);

    // Whitespace around the <br> changes nothing.
    let out = tops("", "<div id=a>a</div>\n<br>\n<div id=b>b</div>\n");
    assert_eq!(out, [0.0, 40.0]);
}

#[test]
fn a_br_before_or_after_the_blocks_of_a_box_adds_to_its_height() {
    let out = tops(
        "",
        "<section><br><div id=a>a</div><br></section><div id=b>b</div>",
    );
    assert_eq!(out, [20.0, 60.0]);
}

#[test]
fn a_br_inside_an_inline_element_has_the_line_height_of_that_element() {
    let out = tops(
        "b { font-size: 28px; line-height: 40px }",
        "<div>a</div><b><br></b><div id=b>b</div>",
    );
    assert_eq!(out, [60.0]);
}

#[test]
fn a_br_between_tables_and_in_a_cell_leaves_an_empty_line() {
    let out = tops(
        "table { border-spacing: 0 } td { padding: 0 }",
        "<table><tr><td><div>a</div><br><div id=a>a</div></td></tr></table>\
         <br><table id=b><tr><td>b</td></tr></table>",
    );
    assert_eq!(out, [40.0, 80.0]);
}

#[test]
fn the_margins_around_a_br_do_not_collapse_through_it() {
    let out = tops(
        "p { margin: 14px 0 }",
        "<p id=a>a</p><br><p id=b>b</p><p id=c>c</p>",
    );
    assert_eq!(out[1] - out[0], 20.0 + 14.0 + 20.0 + 14.0);
    assert_eq!(out[2] - out[1], 20.0 + 14.0);
}

#[test]
fn a_br_that_is_not_displayed_leaves_no_line() {
    let out = tops("br { display: none }", "<div>a</div><br><div id=b>b</div>");
    assert_eq!(out, [20.0]);
}

#[test]
fn preserved_newlines_between_blocks_leave_empty_lines() {
    let body = "<div>a</div>\n<div id=b>b</div>\n\n<div id=c>c</div>";
    let out = tops("", &format!("<pre>{body}</pre>"));
    assert_eq!(out, [40.0, 100.0]);
    // They collapse away without `white-space: pre`.
    assert_eq!(tops("", body), [20.0, 40.0]);
}

#[test]
fn preserved_whitespace_makes_no_flex_item() {
    let out = tops(
        "section { display: flex; flex-direction: column; white-space: pre }",
        "<section>\n<div>a</div>\n<div>b</div>\n</section><div id=c>c</div>",
    );
    assert_eq!(out, [40.0]);
}

#[test]
fn what_follows_a_br_clear_starts_below_the_float() {
    let float = "<div style='float: left; width: 50px; height: 50px'></div>";
    for (body, expected) in [
        ("<p>a</p><br clear=all><div id=b>b</div>", 50.0),
        ("a<br clear=all><div id=b>b</div>", 50.0),
        ("<p>a<br clear=all></p><div id=b>b</div>", 50.0),
        ("<p>a<br clear=all>a</p><div id=b>b</div>", 70.0),
    ] {
        let out = tops("p { margin: 0 }", &format!("{float}{body}"));
        assert_eq!(out, [expected], "{body}");
    }
}
