//! Floats and the text and blocks around them, as in browsers (CSS2.1 sections 9.5, 10.6.3 and
//! 10.6.7).

use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec};
use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{paginate_document, LaidOutBox, LaidOutContent, PageSettings};
use sghtmltopdf::sink::MemorySink;
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

mod common;

/// Pages with a content area of 300px by 200px, lines of 20px, and floats of 60px by 50px.
const CSS: &str = "@page { size: 300px 200px; margin: 0 } body, p { margin: 0 } \
                   body { font-size: 14px; line-height: 20px } \
                   table { border-spacing: 0 } td { padding: 0 } \
                   .f { float: left; width: 60px; height: 50px; background: #c00 } .r { float: right } \
                   .s { height: 10px } .wide { width: 250px } .bg { background: #0c0 } \
                   .after::after { content: 'after'; float: right; width: 50px }";

/// Where the elements with an `id` and the lines of text are on the first page.
#[derive(Default)]
struct Layout {
    /// The `id`, top and height of the border box.
    boxes: Vec<(String, f32, f32)>,
    /// The text, left edge and top.
    lines: Vec<(String, f32, f32)>,
}

fn id(dom: &Dom, node: NodeId) -> Option<String> {
    if node.pseudo_element_of().is_some() {
        return None;
    }
    match &dom.node(node).data {
        NodeData::Element { attrs, .. } => attrs
            .iter()
            .find(|attr| &*attr.name.local == "id")
            .map(|attr| attr.value.to_string()),
        _ => None,
    }
}

fn collect(dom: &Dom, b: &LaidOutBox, out: &mut Layout) {
    if let Some(id) = b.node.and_then(|node| id(dom, node)) {
        let rect = b.layout.border_box();
        out.boxes.push((id, rect.y, rect.height));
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
        LaidOutContent::Inline(lines) => {
            for line in lines {
                let mut text = String::new();
                let mut end = 0.0;
                for run in &line.runs {
                    // The space between two words is a gap between their runs.
                    if run.x_offset > end + 1.0 {
                        text.push(' ');
                    }
                    text.push_str(&run.text);
                    end = run.x_offset + run.width;
                }
                if !text.is_empty() {
                    out.lines.push((text, line.rect.x, line.rect.y));
                }
                for atomic in &line.atomics {
                    collect(dom, &atomic.content, out);
                }
            }
        }
        _ => {}
    }
}

fn layout(body: &str) -> Layout {
    let dom = html::parse(format!("<!doctype html><body>{body}").as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(CSS));
    let fonts = FontCollection::new(vec![Font::load(common::font("DejaVuSans.ttf")).unwrap()]);
    let mut settings = PageSettings::default();
    (settings.size.width, settings.size.height) = (300.0, 200.0);
    settings.margin = Default::default();
    let mut out = Layout::default();
    for b in &paginate_document(&dom, &styles, &fonts, &settings)[0].boxes {
        collect(&dom, b, &mut out);
    }
    out
}

/// Assert the top and the height of each element in `body` that has an `id`.
#[track_caller]
fn assert_boxes(body: &str, expected: &[(&str, f32, f32)]) {
    let actual = layout(body).boxes;
    let actual: Vec<_> = actual
        .iter()
        .map(|(id, y, h)| (id.as_str(), *y, *h))
        .collect();
    assert_close(body, &actual, expected);
}

/// Assert the text, the left edge and the top of each line in `body`.
#[track_caller]
fn assert_lines(body: &str, expected: &[(&str, f32, f32)]) {
    let actual = layout(body).lines;
    let actual: Vec<_> = actual
        .iter()
        .map(|(text, x, y)| (text.trim(), *x, *y))
        .collect();
    assert_close(body, &actual, expected);
}

#[track_caller]
fn assert_close(body: &str, actual: &[(&str, f32, f32)], expected: &[(&str, f32, f32)]) {
    assert!(
        actual.len() == expected.len()
            && actual
                .iter()
                .zip(expected)
                .all(|(a, e)| { a.0 == e.0 && (a.1 - e.1).abs() < 0.1 && (a.2 - e.2).abs() < 0.1 }),
        "{body}: got {actual:?}, expected {expected:?}"
    );
}

/// The fill colours of each page in the order they are drawn: `F` for a float, `B` for the
/// background of a block.
fn painted(body: &str) -> Vec<String> {
    let mut options = EngineOptions::default();
    options.fonts = vec![FontSpec {
        path: common::font("DejaVuSans.ttf"),
        index: 0,
    }];
    options.output.compress = false;
    let mut engine = Engine::new(options, MemorySink::new());
    engine
        .feed(format!("<!doctype html><style>{CSS}</style><body>{body}").as_bytes())
        .unwrap();
    let pdf = engine.finish().unwrap();
    String::from_utf8_lossy(&pdf)
        .split("stream\n")
        .filter(|stream| stream.starts_with("0.75 0 0 0.75 0 0 cm"))
        .map(|stream| {
            stream
                .lines()
                .filter_map(|line| match line {
                    "0.8 0 0 rg" => Some('F'),
                    "0 0.8 0 rg" => Some('B'),
                    _ => None,
                })
                .collect()
        })
        .collect()
}

// ---- Floats in a line of text (section 9.5.1) ----

/// The text before the float and after it stays on one line, and a left float moves the line.
#[test]
fn a_float_in_a_line_of_text_is_level_with_that_line() {
    assert_boxes(
        "<p>one <span id=a class='f r'></span></p>",
        &[("a", 0.0, 50.0)],
    );
    assert_lines(
        "<p>one <span class='f r'></span>two</p>",
        &[("one two", 0.0, 0.0)],
    );
    assert_boxes(
        "<p>one<br>two <span id=a class=f></span></p>",
        &[("a", 20.0, 50.0)],
    );
    assert_lines(
        "<p>one <span class='f s'></span>two<br>three</p>",
        &[("one two", 60.0, 0.0), ("three", 0.0, 20.0)],
    );
}

/// The text goes on around the float, and only as far as there is room on its line.
#[test]
fn a_float_takes_its_room_from_the_rest_of_the_line() {
    let word = "<span style='display: inline-block; width: 100px; height: 20px' id=";
    assert_boxes(
        &format!("<p>{word}a></span>{word}b></span><span class='f r'></span>{word}c></span></p>"),
        &[("a", 0.0, 20.0), ("b", 0.0, 20.0), ("c", 20.0, 20.0)],
    );
}

/// A float with no room left on the line goes below it, and so do the floats after that one.
#[test]
fn a_float_with_no_room_on_the_line_goes_below_it() {
    assert_boxes(
        "<p>some text <span id=a class='f s wide'></span><span id=b class='f s r'></span>on</p>",
        &[("a", 20.0, 10.0), ("b", 20.0, 10.0)],
    );
    assert_lines(
        "<p>some text <span class='f s wide'></span>on</p>",
        &[("some text on", 0.0, 0.0)],
    );
    assert_boxes(
        "<p>a <span id=a class='f r'></span><span id=b class='f r' style='clear: right'></span>b</p>",
        &[("a", 0.0, 50.0), ("b", 50.0, 50.0)],
    );
}

#[test]
fn a_float_inside_an_inline_element_is_level_with_the_line() {
    assert_lines(
        "<p>one <b>two <i class='f r'></i>three</b> four</p>",
        &[("one two three four", 0.0, 0.0)],
    );
    assert_boxes(
        "<p>one <b>two <i id=a class='f r'></i></b></p>",
        &[("a", 0.0, 50.0)],
    );
    // One that starts the text, and one the stylesheet generates.
    assert_lines(
        "<p><b><i class='f s'></i>one</b></p><p>two <b class=after>three</b></p>",
        &[
            ("one", 60.0, 0.0),
            ("two three", 0.0, 20.0),
            ("after", 250.0, 20.0),
        ],
    );
}

/// Shrink-to-fit makes room for the float beside the text.
#[test]
fn a_box_as_wide_as_its_content_is_wide_enough_for_the_text_and_the_float() {
    for wrapper in ["<div style='float: left'>", "<table><td>"] {
        assert_boxes(
            &format!("{wrapper}one two <span id=a class='f r'></span></table></div>"),
            &[("a", 0.0, 50.0)],
        );
    }
}

/// `white-space: pre` text cannot hold boxes: the float starts below the text before it.
#[test]
fn a_float_after_preformatted_text_is_kept() {
    assert_boxes(
        "<pre style='margin: 0'>one<span id=a class='f r'></span></pre>",
        &[("a", 20.0, 50.0)],
    );
}

// ---- Lines with no room beside a float ----

#[test]
fn a_line_with_no_room_beside_a_float_moves_below_it() {
    let float = "<div class='f wide'></div>";
    assert_lines(
        &format!("{float}<div id=a>unbreakable word</div>"),
        &[("unbreakable word", 0.0, 50.0)],
    );
    assert_lines(
        &format!("{float}a bb unbreakable"),
        &[("a bb", 250.0, 0.0), ("unbreakable", 0.0, 50.0)],
    );
    let inline_block =
        "<span id=a style='display: inline-block; width: 80px; height: 20px'></span>";
    assert_boxes(&format!("{float}{inline_block}"), &[("a", 50.0, 20.0)]);
    assert_boxes(&format!("{float}a {inline_block}"), &[("a", 50.0, 20.0)]);
}

/// The block holds the space the line left, like the line itself.
#[test]
fn a_line_below_a_float_adds_to_the_height_of_its_block() {
    assert_boxes(
        "<div class='f wide'></div><div id=a>unbreakable</div><div id=b>b</div>",
        &[("a", 0.0, 70.0), ("b", 70.0, 20.0)],
    );
}

#[test]
fn a_line_moves_only_as_far_as_the_first_float_that_leaves_room() {
    assert_lines(
        "<div class='f wide' style='height: 30px; width: 200px'></div>\
         <div class=f style='float: right; height: 70px'></div>unbreakable",
        &[("unbreakable", 0.0, 30.0)],
    );
}

/// A column next to another one has its whole width, though its left edge can round to a hair
/// before the right edge of that one.
#[test]
fn a_line_too_wide_for_its_column_stays_beside_the_column_before() {
    for width in (300..350).map(|tenths| tenths as f32 / 10.0) {
        let column = format!("float: left; width: {width}%");
        let body = format!(
            "<div style='padding: 0 2px'><div style='{column}; height: 50px'></div>\
             <div style='{column}'><div style='float: left; width: 40%'>unbreakable</div></div></div>"
        );
        assert_lines(&body, &[("unbreakable", 2.0 + 2.96 * width, 0.0)]);
    }
}

/// `white-space: nowrap` overflows the band where it is, and `overflow-wrap: break-word` breaks
/// the word to fit it.
#[test]
fn a_line_that_need_not_move_stays_beside_the_float() {
    let float = "<div class='f wide'></div>";
    assert_lines(
        &format!("{float}<div style='white-space: nowrap'>unbreakable word</div>"),
        &[("unbreakable word", 250.0, 0.0)],
    );
    let broken = layout(&format!(
        "{float}<div style='overflow-wrap: break-word'>unbreakable</div>"
    ));
    assert_eq!((broken.lines[0].1, broken.lines[0].2), (250.0, 0.0));
    assert!(broken.lines.len() > 1, "{:?}", broken.lines);
}

/// The floats beside it leave the containing block as wide as it is.
#[test]
fn the_width_of_an_inline_block_is_relative_to_the_block_and_not_to_the_space_beside_a_float() {
    assert_boxes(
        "<div class=f style='width: 150px'></div>\
         <span id=a style='display: inline-block; width: 60%; height: 20px'></span>",
        &[("a", 50.0, 20.0)],
    );
}

// ---- Floats are drawn above the backgrounds of the blocks beside them (Appendix E) ----

#[test]
fn a_float_is_drawn_above_the_blocks_after_it() {
    let after = "<div class=bg>a</div><div><div class=bg>b</div></div>";
    let float = "<div class=f></div>";
    // On one page, and in a parent split across two.
    assert_eq!(painted(&format!("{float}{after}")), ["BBF"]);
    let tall = "<div style='height: 180px'></div>";
    assert_eq!(painted(&format!("{float}{after}{tall}")), ["BBF", ""]);
    assert_eq!(
        painted(&format!(
            "<div class=bg style='position: relative'>{float}{after}{tall}</div>"
        )),
        ["BBBF", "B"]
    );
}

/// The content of a float split across pages goes with it.
#[test]
fn a_float_split_across_pages_is_drawn_above_the_blocks_beside_it() {
    let side = "<div style='height: 90px; background: #c00'></div>".repeat(3);
    let rows = "<div class=bg>a</div>".repeat(12);
    assert_eq!(
        painted(&format!(
            "<div class=f style='height: auto'>{side}</div>{rows}"
        )),
        ["BBBBBBBBBBFFF", "BBFF"]
    );
}

/// What is drawn as a whole, or clips its content, orders its own content.
#[test]
fn a_float_is_drawn_above_the_blocks_after_it_in_every_formatting_context() {
    let content = "<div class=f></div><div class=bg>a</div>";
    for wrapper in [
        "overflow: hidden",
        "position: relative",
        "transform: translate(1px)",
        "float: right",
        "display: inline-block",
        "display: table-cell",
        "visibility: visible",
    ] {
        assert_eq!(
            painted(&format!(
                "<div><div class=bg style='{wrapper}'>{content}</div></div>"
            )),
            ["BBF"],
            "{wrapper}"
        );
    }
}

// ---- The height of a block with floats ----

/// A block ends where its in-flow content does, and what follows it flows around the float.
#[test]
fn a_float_overflows_its_block() {
    let float = "<div class=f></div>";
    assert_boxes(
        &format!("<div id=a>{float}text</div><div id=b>next</div>"),
        &[("a", 0.0, 20.0), ("b", 20.0, 20.0)],
    );
    assert_lines(
        &format!("<div>{float}one</div><p>two</p><p>three</p><p>four</p>"),
        &[
            ("one", 60.0, 0.0),
            ("two", 60.0, 20.0),
            ("three", 60.0, 40.0),
            ("four", 0.0, 60.0),
        ],
    );
    assert_boxes(
        &format!("<div id=a style='padding-bottom: 5px'>{float}</div><div id=b>next</div>"),
        &[("a", 0.0, 5.0), ("b", 5.0, 20.0)],
    );
}

#[test]
fn a_block_that_establishes_a_formatting_context_contains_its_floats() {
    for style in [
        "overflow: hidden",
        "display: flow-root",
        "display: inline-block",
        "display: table-cell",
        "float: left",
    ] {
        for content in [
            "<div class=f></div>",
            "<div><p><div class=f></div></p></div>",
        ] {
            assert_boxes(
                &format!("<div id=a style='{style}; vertical-align: top'>{content}</div>"),
                &[("a", 0.0, 50.0)],
            );
        }
    }
    assert_boxes(
        "<div style='display: flex'><div id=a><div><div class=f></div></div></div></div>",
        &[("a", 0.0, 50.0)],
    );
}

#[test]
fn a_clearfix_contains_the_floats_before_it() {
    for clear in [
        "<div style='clear: both'></div>",
        "<br style='clear: both'>",
        "<p>text</p><br style='clear: both'>",
    ] {
        assert_boxes(
            &format!("<div id=a><div><div class=f></div></div>{clear}</div><div id=b>b</div>"),
            &[("a", 0.0, 50.0), ("b", 50.0, 20.0)],
        );
    }
}

/// A block with only floats is empty, so its margins collapse into one.
#[test]
fn the_margins_of_a_block_with_only_a_float_collapse() {
    assert_boxes(
        "<div id=a>a</div><div style='margin: 10px 0 15px'><div class=f></div></div><div id=b>b</div>",
        &[("a", 0.0, 20.0), ("b", 35.0, 20.0)],
    );
}
