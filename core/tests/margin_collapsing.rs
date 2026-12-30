//! Vertical margins that meet collapse into one, as in browsers (CSS2.1 section 8.3.1).

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{paginate_document, LaidOutBox, LaidOutContent, PageSettings};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

mod common;

/// Lines of 20px, and floats of 60px by 50px.
const CSS: &str = "body, p { margin: 0 } \
                   body { font-size: 14px; line-height: 20px } \
                   .f { float: left; width: 60px; height: 50px } \
                   .b { margin-bottom: 20px } .t { margin-top: 12px }";

/// The text, left edge and top of the lines in `b`.
fn collect(b: &LaidOutBox, out: &mut Vec<(String, f32, f32)>) {
    match &b.content {
        LaidOutContent::Blocks(children) => children.iter().for_each(|b| collect(b, out)),
        LaidOutContent::Inline(lines) => out.extend(lines.iter().map(|line| {
            let text = line.runs.iter().map(|run| run.text.as_str()).collect();
            (text, line.rect.x, line.rect.y)
        })),
        _ => {}
    }
}

/// Assert the text, left edge and top of each line in `body` on each page, which has a content
/// area of 300px by 200px.
#[track_caller]
fn assert_lines(body: &str, expected: &[&[(&str, f32, f32)]]) {
    let dom = html::parse(format!("<!doctype html><body>{body}").as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(CSS));
    let fonts = FontCollection::new(vec![Font::load(common::font("DejaVuSans.ttf")).unwrap()]);
    let mut settings = PageSettings::default();
    (settings.size.width, settings.size.height) = (300.0, 200.0);
    settings.margin = Default::default();
    let pages: Vec<Vec<_>> = paginate_document(&dom, &styles, &fonts, &settings)
        .iter()
        .map(|page| {
            let mut lines = Vec::new();
            page.boxes.iter().for_each(|b| collect(b, &mut lines));
            lines.sort_by(|a, b| a.2.total_cmp(&b.2).then(a.1.total_cmp(&b.1)));
            lines
        })
        .collect();
    let is_close = |actual: &[(String, f32, f32)], expected: &[(&str, f32, f32)]| {
        actual.len() == expected.len()
            && actual
                .iter()
                .zip(expected)
                .all(|(a, e)| a.0 == e.0 && (a.1 - e.1).abs() < 0.01 && (a.2 - e.2).abs() < 0.01)
    };
    assert!(
        pages.len() == expected.len() && pages.iter().zip(expected).all(|(a, e)| is_close(a, e)),
        "{body}\n got {pages:?}\nwant {expected:?}"
    );
}

#[test]
fn the_margins_of_children_of_two_blocks_collapse() {
    for (first, second) in [
        ("<div><p class=b>1</p></div>", "<div><p class=t>2</p></div>"),
        (
            "<div><div><p class=b>1</p></div></div>",
            "<div class=t><div><p style='margin-top: 5px'>2</p></div></div>",
        ),
        // A percentage is of the width of the parent, here 150px.
        (
            "<div><p class=t style='margin-top: 0'>1</p></div>",
            "<div style='width: 50%'><p style='margin: 13.3333% 0 0'>2</p></div>",
        ),
    ] {
        assert_lines(
            &format!("{first}{second}"),
            &[&[("1", 0.0, 0.0), ("2", 0.0, 40.0)]],
        );
    }
}

/// The largest positive margin and the most negative one count, whatever the nesting.
#[test]
fn positive_and_negative_margins_of_nested_blocks_collapse_together() {
    assert_lines(
        "<div style='margin-bottom: 15px'><p style='margin-bottom: -10px'>1</p></div>\
         <div><p style='margin-top: 20px'>2</p></div>",
        &[&[("1", 0.0, 0.0), ("2", 0.0, 30.0)]],
    );
}

#[test]
fn margins_collapse_through_an_empty_block() {
    for (empty, top) in [
        ("<div></div>", 40.0),
        ("<div style='height: 0'> <span></span> </div>", 40.0),
        ("<div><div style='margin: 30px 0 5px'></div></div>", 50.0),
        // These are not empty, or keep their margins to themselves.
        ("<div style='height: 1px'></div>", 53.0),
        ("<div style='padding-top: 1px'></div>", 53.0),
        ("<div style='overflow: hidden; margin: 4px 0'></div>", 52.0),
    ] {
        assert_lines(
            &format!("<p class=b>1</p>{empty}<p class=t>2</p>"),
            &[&[("1", 0.0, 0.0), ("2", 0.0, top)]],
        );
    }
}

/// The margin moves the parent, and with it everything placed from the parent's top edge.
#[test]
fn a_float_before_the_first_block_moves_down_with_its_margin() {
    let float = "<div class=f>f</div>";
    let lines: &[(&str, f32, f32)] = &[("0", 0.0, 0.0), ("f", 0.0, 32.0), ("1", 60.0, 32.0)];
    assert_lines(
        &format!("<p>0</p><div>{float}<p class=t>1</p></div>"),
        &[lines],
    );
    // The first block of the document moves `<body>`.
    assert_lines(
        &format!("{float}<p class=t>1</p>"),
        &[&[("f", 0.0, 12.0), ("1", 60.0, 12.0)]],
    );
    // The margin stays between a border and the block.
    assert_lines(
        &format!("<div style='padding-top: 1px'>{float}<p class=t>1</p></div>"),
        &[&[("f", 0.0, 1.0), ("1", 60.0, 13.0)]],
    );
}

/// `clear` puts the border edge at the bottom of the float (CSS2.1 section 9.5.2).
#[test]
fn a_margin_does_not_add_to_the_space_clear_makes() {
    let clear = |margin: &str| format!("<p style='clear: both; margin: {margin}'>1</p>");
    for (body, top) in [
        (clear("12px 0 0"), 50.0),
        (format!("<div>{}</div>", clear("12px 0 0")), 50.0),
        (clear("-10px 0 0"), 50.0),
        // This margin is past the float on its own.
        (clear("70px 0 0"), 70.0),
        (format!("<div>{}</div>", clear("70px 0 0")), 70.0),
        // The margin of an empty box stays in the flow.
        (
            "<div style='clear: both; margin-bottom: 30px'></div><p class=t>1</p>".to_string(),
            80.0,
        ),
    ] {
        assert_lines(
            &format!("<div class=f>f</div>{body}"),
            &[&[("f", 0.0, 0.0), ("1", 0.0, top)]],
        );
    }
}

/// A child's top margin collapses with that of a parent of any height, but its bottom margin
/// only where the parent ends with the child.
#[test]
fn a_height_keeps_only_the_bottom_margin_of_the_last_child_apart() {
    for (height, top) in [
        ("height: 50px", 82.0),
        ("min-height: 50px", 82.0),
        ("min-height: 10px", 60.0),
        ("max-height: 10px", 42.0),
    ] {
        assert_lines(
            &format!(
                "<p class=b>0</p><div style='{height}'><p style='margin: 12px 0 20px'>1</p></div>\
                 <p class=t>2</p>"
            ),
            &[&[("0", 0.0, 0.0), ("1", 0.0, 40.0), ("2", 0.0, top + 20.0)]],
        );
    }
}

/// The part of the block on the next page ends with the same margin as an unsplit one.
#[test]
fn a_negative_margin_still_counts_after_a_page_break() {
    assert_lines(
        "<div style='height: 170px'></div>\
         <div style='margin-bottom: -10px'><p>1</p><p class=b>2</p></div><p>3</p>",
        &[&[("1", 0.0, 170.0)], &[("2", 0.0, 0.0), ("3", 0.0, 30.0)]],
    );
}
