//! The strut of a line (CSS2.1 10.8.1): a line that holds only an image or smaller text is as
//! tall as a line of the block's own text.

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{paginate_document, LaidOutBox, LaidOutContent, PageSettings};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

mod common;

const CSS: &str = "@page { size: 500px 500px; margin: 0 } body, pre, ul { margin: 0 } \
                   body, pre { font-size: 14px; line-height: 20px } \
                   table { border-spacing: 0 } td { padding: 0 } small { font-size: 10px; line-height: 12px }";

/// How far the 20px line of 14px text goes below its baseline.
const BELOW: f32 = 20.0 - ((20.0 - (0.928 + 0.236) * 14.0) / 2.0 + 0.928 * 14.0);

fn has_id(dom: &Dom, node: NodeId) -> bool {
    match &dom.node(node).data {
        NodeData::Element { attrs, .. } => attrs.iter().any(|attr| &*attr.name.local == "id"),
        _ => false,
    }
}

fn collect(dom: &Dom, b: &LaidOutBox, out: &mut Vec<f32>) {
    if b.node.is_some_and(|node| has_id(dom, node)) {
        out.push(b.layout.border_box().height);
    }
    match &b.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            children.iter().for_each(|b| collect(dom, b, out))
        }
        LaidOutContent::Table(table) => table
            .rows
            .iter()
            .flat_map(|row| &row.cells)
            .for_each(|cell| collect(dom, cell, out)),
        _ => {}
    }
}

/// The heights of the elements in `body` that have an `id`, in a document that starts with
/// `doctype`.
fn heights_with(doctype: &str, body: &str) -> Vec<f32> {
    let dom = html::parse(format!("{doctype}{body}").as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(CSS));
    let fonts = FontCollection::new(vec![Font::load(common::font("DejaVuSans.ttf")).unwrap()]);
    let pages = paginate_document(&dom, &styles, &fonts, &PageSettings::default());
    let mut out = Vec::new();
    for b in pages.iter().flat_map(|page| &page.boxes) {
        collect(&dom, b, &mut out);
    }
    out
}

#[track_caller]
fn assert_heights(body: &str, expected: &[f32]) {
    assert_close(&heights_with("<!DOCTYPE html>", body), expected);
}

#[track_caller]
fn assert_close(actual: &[f32], expected: &[f32]) {
    assert!(
        actual.len() == expected.len()
            && actual
                .iter()
                .zip(expected)
                .all(|(a, e)| (a - e).abs() < 0.1),
        "got {actual:?}, expected {expected:?}"
    );
}

#[test]
fn a_line_of_smaller_text_is_as_tall_as_a_line_of_the_block() {
    assert_heights("<div id=a><small>a</small></div>", &[20.0]);
    assert_heights("<div id=a><small>a</small> b</div>", &[20.0]);
    assert_heights("<ul><li id=a><small>a</small></ul>", &[20.0]);
    assert_heights(
        "<table><tr><td id=a><small>a</small></td></tr></table>",
        &[20.0],
    );
}

#[test]
fn every_line_has_a_strut() {
    assert_heights("<div id=a><small>a<br>b<br><br>c</small></div>", &[80.0]);
    assert_heights(
        "<div id=a style='width: 20px'><small>aaa bbb ccc</small></div>",
        &[60.0],
    );
    assert_heights("<pre id=a><small>a\n\nb</small></pre>", &[60.0]);
}

#[test]
fn an_image_keeps_the_space_below_the_baseline() {
    let image = |height: u32| format!("<div id=a><img width=10 height={height}></div>");
    assert_heights(&image(40), &[40.0 + BELOW]);
    assert_heights(&image(5), &[20.0]);
    // An empty inline-block is on the baseline too.
    assert_heights(
        "<div id=a><span style='display: inline-block; height: 40px'></span></div>",
        &[40.0 + BELOW],
    );
}

#[test]
fn an_image_off_the_baseline_leaves_no_space_below() {
    for align in ["top", "middle", "bottom"] {
        assert_heights(
            &format!("<div id=a><img width=10 height=40 style='vertical-align: {align}'></div>"),
            &[40.0],
        );
    }
    assert_heights(
        "<div id=a><img width=10 height=40 style='display: block'></div>",
        &[40.0],
    );
}

#[test]
fn the_strut_follows_the_block_around_the_line() {
    assert_heights(
        "<div id=a style='line-height: 0'><img width=10 height=40></div>\
         <div id=b style='font-size: 0'><small>a</small></div>",
        &[40.0, 20.0],
    );
    // An anonymous block, and an anonymous flex item, are in the block that holds them.
    assert_heights(
        "<div id=a><small>a</small><div>b</div><small>c</small></div>",
        &[60.0],
    );
    assert_heights("<small>a</small><div id=a>b</div>", &[20.0]);
}

#[test]
fn a_document_in_quirks_mode_has_no_strut() {
    let body = "<div id=a><small>a</small></div><div id=b><img width=10 height=40></div>\
                <div><div id=c><small>a</small><div>b</div></div></div>";
    let transitional = "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Transitional//EN' \
                        'http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd'>";
    let strict = "<!DOCTYPE html PUBLIC '-//W3C//DTD XHTML 1.0 Strict//EN' \
                  'http://www.w3.org/TR/xhtml1/DTD/xhtml1-strict.dtd'>";
    assert_close(&heights_with("", body), &[12.0, 40.0, 32.0]);
    assert_close(&heights_with(transitional, body), &[12.0, 40.0, 32.0]);
    assert_close(&heights_with(strict, body), &[20.0, 40.0 + BELOW, 40.0]);
}

#[test]
fn a_text_control_is_on_the_baseline_of_its_text() {
    // 1.6em, with 1px of padding and 1px of border above and below.
    let height = 1.6 * 14.0 + 4.0;
    for control in [
        "<input>",
        "<input value=a>",
        "<select><option>a</select>",
        "a <input>",
        "a <select><option>a</select>",
    ] {
        assert_heights(&format!("<div id=a>{control}</div>"), &[height]);
    }
    // A checkbox has no text, so its bottom edge is on the baseline.
    assert_heights("<div id=a><input type=checkbox></div>", &[20.0]);
}
