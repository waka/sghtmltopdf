//! `margin-left` and `margin-right` on inline elements (CSS2.1 8.3).

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{paginate_document, LaidOutBox, LaidOutContent, LineBox, PageSettings};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

mod common;

const CSS: &str = "@page { size: 500px 500px; margin: 0 } body, p { margin: 0 } \
                   p { font-size: 20px; width: 400px }";

/// A line's text runs and inline boxes from left to right: the text (`[]` for a box), the left
/// edge and the right edge (of the margin box, for a box).
type Line = Vec<(String, f32, f32)>;

fn read_line(line: &LineBox) -> Line {
    let runs = line.runs.iter().map(|run| {
        let x = line.rect.x + run.x_offset;
        (run.text.clone(), x, x + run.width)
    });
    let boxes = line.atomics.iter().map(|atomic| {
        let x = line.rect.x + atomic.x_offset;
        ("[]".to_string(), x, x + atomic.margin_box_width)
    });
    let mut items: Line = runs.chain(boxes).collect();
    items.sort_by(|a, b| a.1.total_cmp(&b.1));
    items
}

fn collect(b: &LaidOutBox, out: &mut Vec<Line>) {
    match &b.content {
        LaidOutContent::Inline(lines) => out.extend(lines.iter().map(read_line)),
        LaidOutContent::Blocks(children) => children.iter().for_each(|child| collect(child, out)),
        _ => {}
    }
}

/// Every line of `body` laid out with `css`.
fn lines(css: &str, body: &str) -> Vec<Line> {
    let dom = html::parse(body.as_bytes());
    let author = parse_stylesheet(&format!("{CSS} {css}"));
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &author);
    let fonts = FontCollection::new(vec![Font::load(common::font("DejaVuSans.ttf")).unwrap()]);
    let pages = paginate_document(&dom, &styles, &fonts, &PageSettings::default());
    let mut out = Vec::new();
    for b in pages.iter().flat_map(|page| &page.boxes) {
        collect(b, &mut out);
    }
    out
}

/// The free space before each item of `line` (before the first, from the left edge of the page).
fn gaps(line: &Line) -> Vec<f32> {
    let mut end = 0.0;
    line.iter()
        .map(|(_, x, right)| (x - std::mem::replace(&mut end, *right)).round())
        .collect()
}

fn texts(line: &Line) -> Vec<&str> {
    line.iter().map(|(text, ..)| text.as_str()).collect()
}

#[test]
fn side_margins_separate_an_inline_element_from_its_neighbours() {
    let out = lines(
        "span { margin: 0 30px 0 20px }",
        "<p>a<span>b</span>c</p><p><span>b</span>c</p>",
    );
    assert_eq!(gaps(&out[0]), [0.0, 20.0, 30.0]);
    assert_eq!(gaps(&out[1]), [20.0, 30.0]);
}

#[test]
fn a_margin_adds_to_the_space_between_words() {
    let plain = lines("", "<p>a <span>b</span> c</p>");
    let out = lines(
        "span { margin: 0 30px 0 20px }",
        "<p>a <span>b</span> c</p><p>a<span> b </span>c</p>",
    );
    let space = plain[0][1].1 - plain[0][0].2;
    let expected = [0.0, (space + 20.0).round(), (space + 30.0).round()];
    assert_eq!(gaps(&out[0]), expected);
    assert_eq!(gaps(&out[1]), expected);
}

#[test]
fn the_margins_of_nested_and_empty_elements_add_up() {
    let out = lines(
        "b, i { margin-left: 20px } i { font-weight: normal } u { margin: 0 15px }",
        "<p>a<b><i>b</i></b>c</p><p>a<u></u>c</p>",
    );
    assert_eq!(gaps(&out[0]), [0.0, 40.0, 0.0]);
    assert_eq!(gaps(&out[1]), [0.0, 30.0]);
}

#[test]
fn a_margin_applies_around_an_inline_block() {
    let out = lines(
        "span { margin: 0 30px 0 20px } b { display: inline-block; width: 10px; height: 10px }",
        "<p>a<span><b></b></span>c</p>",
    );
    assert_eq!(texts(&out[0]), ["a", "[]", "c"]);
    assert_eq!(gaps(&out[0]), [0.0, 20.0, 30.0]);
}

#[test]
fn a_wrapped_element_has_its_margins_on_its_first_and_last_line() {
    let out = lines(
        "p { width: 100px } span { margin: 0 20px }",
        "<p><span>wwww wwww ww</span>c</p>",
    );
    assert_eq!(out.len(), 3);
    assert_eq!(gaps(&out[0]), [20.0]);
    assert_eq!(gaps(&out[1]), [0.0]);
    assert_eq!(gaps(&out[2]), [0.0, 20.0]);
}

#[test]
fn a_margin_counts_when_a_line_is_broken() {
    let body = "<p>wwww <span>w</span> w</p>";
    let css = "p { width: 130px }";
    assert_eq!(lines(css, body).len(), 1);
    for margin in ["margin-left: 60px", "margin-right: 60px"] {
        let out = lines(&format!("{css} span {{ {margin} }}"), body);
        assert_eq!(texts(&out[0]), ["wwww"], "{margin}");
        assert_eq!(texts(&out[1])[0], "w", "{margin}");
    }
}

#[test]
fn a_long_word_is_cut_where_its_margin_leaves_room() {
    let css = "p { width: 100px; overflow-wrap: break-word } span { margin: 0 40px }";
    let out = lines(css, "<p><span>wwwwwwww</span>c</p>");
    assert_eq!(gaps(&out[0]), [40.0]);
    for line in &out {
        assert!(line.last().unwrap().2 <= 100.0, "{line:?}");
    }
}

#[test]
fn a_hyphen_goes_before_the_right_margin() {
    let out = lines(
        "p { width: 80px } span { margin-right: 30px }",
        "<p>ww<span>w&shy;</span>wwww</p>",
    );
    assert_eq!(texts(&out[0]), ["ww", "w-"]);
    assert_eq!(gaps(&out[0]), [0.0, 0.0]);
}

#[test]
fn text_align_leaves_room_for_the_margins() {
    let out = lines(
        "p { text-align: right } span { margin-right: 50px }",
        "<p>a<span>b</span></p>",
    );
    assert_eq!(out[0].last().unwrap().2.round(), 350.0);
}

#[test]
fn a_margin_stays_on_its_side_of_a_forced_break() {
    let css = "span { margin: 0 30px 0 20px }";
    let out = lines(css, "<p><span>a<br>b</span>c</p>");
    assert_eq!(gaps(&out[0]), [20.0]);
    assert_eq!(gaps(&out[1]), [0.0, 30.0]);

    // The element ends on the line of its break, so the next line starts at the edge.
    let out = lines(css, "<p><span>a<br></span>b</p>");
    assert_eq!(gaps(&out[1]), [0.0]);
    // An element that starts after the break has both margins there.
    let out = lines(css, "<p>a<br><span></span>b</p>");
    assert_eq!(gaps(&out[1]), [50.0]);
}

#[test]
fn a_margin_applies_in_preformatted_text() {
    let out = lines(
        "p { white-space: pre } span { margin: 0 30px 0 20px }",
        "<p>a<span>b\nb</span>c</p>",
    );
    assert_eq!(gaps(&out[0]), [0.0, 20.0]);
    assert_eq!(gaps(&out[1]), [0.0, 30.0]);
}

#[test]
fn a_margin_applies_to_generated_content() {
    let out = lines("p::before { content: '>'; margin: 0 20px }", "<p>a</p>");
    assert_eq!(gaps(&out[0]), [20.0, 20.0]);
}

#[test]
fn percentages_negative_values_and_auto() {
    let gap = |margin: &str| {
        let out = lines(
            &format!("span {{ margin-left: {margin} }}"),
            "<p>a<span>b</span></p>",
        );
        gaps(&out[0])[1]
    };
    assert_eq!(gap("10%"), 40.0);
    assert_eq!(gap("calc(10% + 5px)"), 45.0);
    assert_eq!(gap("-5px"), -5.0);
    assert_eq!(gap("auto"), 0.0);
}

#[test]
fn a_shrink_to_fit_box_is_wide_enough_for_a_margin() {
    let width = |margin: &str| {
        let css = format!("div {{ float: left }} span {{ margin-left: {margin} }}");
        // The text after the float starts at its right edge.
        let out = lines(&css, "<div>a<span>b</span></div>c");
        out.iter().find(|line| texts(line) == ["c"]).unwrap()[0].1
    };
    let plain = width("0");
    assert_eq!((width("30px") - plain).round(), 30.0);
    // A percentage of the width being looked for counts as 0, as in browsers.
    assert_eq!(width("30%"), plain);
}
