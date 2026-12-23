//! E2E tests for `height` on a table row (#235).
//!
//! CSS2.1 17.5.3: a row is as tall as the largest of its own `height` and what its cells need.
//! What the specification leaves open (percentages, rows without cells, which rows a `rowspan`
//! cell stretches) follows Chrome: the expected numbers were measured there on the same
//! markup, with 20px lines, `border-spacing: 2px` and no cell padding.

use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{
    build_box_tree, layout_document, paginate_document, LaidOutBox, LaidOutContent, PageSettings,
    PageSize,
};
use sghtmltopdf::sink::MemorySink;
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

#[allow(dead_code)]
mod common;

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");
const BASE_CSS: &str = "html, body { margin: 0; font-size: 14px; line-height: 20px } \
                        table { border-spacing: 2px } td, th { padding: 0 } p { margin: 0 }";

fn fonts() -> FontCollection {
    FontCollection::new(vec![Font::load(FONT_PATH).expect("test font")])
}

/// Every line of text with its top, in drawing order.
fn lines(b: &LaidOutBox, out: &mut Vec<(String, f32)>) {
    match &b.content {
        LaidOutContent::Inline(content) => {
            for line in content {
                let text: String = line.runs.iter().map(|r| r.text.as_str()).collect();
                if !text.trim().is_empty() {
                    out.push((text.trim().to_owned(), line.rect.y));
                }
            }
        }
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            children.iter().for_each(|c| lines(c, out));
        }
        LaidOutContent::Table(table) => {
            table.caption.iter().for_each(|c| lines(c, out));
            for cell in table.rows.iter().flat_map(|row| &row.cells) {
                lines(cell, out);
            }
        }
        _ => {}
    }
}

struct Table {
    /// The height of the table's content box.
    height: f32,
    /// The border-box top (from the top of the table) and height of every cell.
    cells: Vec<(f32, f32)>,
    lines: Vec<(String, f32)>,
}

impl Table {
    fn line_top(&self, text: &str) -> f32 {
        let found = self.lines.iter().find(|(t, _)| t == text);
        found.unwrap_or_else(|| panic!("no line {text:?}")).1
    }

    #[track_caller]
    fn assert_cells(&self, expected: &[(f32, f32)]) {
        let close = self.cells.len() == expected.len()
            && self
                .cells
                .iter()
                .zip(expected)
                .all(|(a, b)| (a.0 - b.0).abs() < 0.01 && (a.1 - b.1).abs() < 0.01);
        assert!(close, "cells are {:?}, expected {expected:?}", self.cells);
    }

    #[track_caller]
    fn assert_height(&self, expected: f32) {
        assert!(
            (self.height - expected).abs() < 0.01,
            "the table is {} high, expected {expected}",
            self.height
        );
    }
}

/// Lay `body` out unpaginated and return its first table.
fn table(body: &str, css: &str) -> Table {
    fn find(b: &LaidOutBox) -> Option<&LaidOutBox> {
        match &b.content {
            LaidOutContent::Table(_) => Some(b),
            LaidOutContent::Blocks(children) => children.iter().find_map(find),
            _ => None,
        }
    }
    let dom = html::parse(body.as_bytes());
    let author = parse_stylesheet(&format!("{BASE_CSS} {css}"));
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &author);
    let laid = layout_document(&build_box_tree(&dom, &styles), &styles, &fonts(), 400.0);
    let found = find(&laid).expect("a table");
    let LaidOutContent::Table(content) = &found.content else {
        unreachable!("find returns a table");
    };
    let top = found.layout.border_box().y;
    let cells = content
        .rows
        .iter()
        .flat_map(|row| &row.cells)
        .map(|cell| cell.layout.border_box())
        .map(|rect| (rect.y - top, rect.height))
        .collect();
    let mut found_lines = Vec::new();
    lines(found, &mut found_lines);
    Table {
        height: found.layout.content.height,
        cells,
        lines: found_lines,
    }
}

/// The lines on each 400x300 page without margins.
fn pages(body: &str, css: &str) -> Vec<Vec<(String, f32)>> {
    let dom = html::parse(body.as_bytes());
    let author = parse_stylesheet(&format!("{BASE_CSS} {css}"));
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &author);
    let mut settings = PageSettings::default();
    settings.size = PageSize {
        width: 400.0,
        height: 300.0,
    };
    settings.margin = Default::default();
    paginate_document(&dom, &styles, &fonts(), &settings)
        .iter()
        .map(|page| {
            let mut out = Vec::new();
            page.boxes.iter().for_each(|b| lines(b, &mut out));
            out
        })
        .collect()
}

fn texts(pages: &[Vec<(String, f32)>]) -> Vec<Vec<&str>> {
    pages
        .iter()
        .map(|page| page.iter().map(|(text, _)| text.as_str()).collect())
        .collect()
}

fn rows(range: std::ops::RangeInclusive<usize>) -> String {
    range
        .map(|i| format!("<tr><td>R{i}</td></tr>"))
        .collect::<String>()
}

// ===== The issue's reproduction =====

#[test]
fn css_height_on_the_rows_sets_the_distance_between_them() {
    // 50px plus the 2px `border-spacing`.
    let t = table(
        "<table><tr><td>a</td></tr><tr><td>b</td></tr></table>",
        "tr { height: 50px }",
    );
    assert!((t.line_top("b") - t.line_top("a") - 52.0).abs() < 0.01);
    t.assert_cells(&[(2.0, 50.0), (54.0, 50.0)]);
    t.assert_height(106.0);
}

#[test]
fn the_height_attribute_on_the_rows_does_the_same() {
    let t = table(
        r#"<table><tr height="50"><td>a</td></tr><tr height="50px"><td>b</td></tr></table>"#,
        "",
    );
    assert!((t.line_top("b") - t.line_top("a") - 52.0).abs() < 0.01);
    t.assert_cells(&[(2.0, 50.0), (54.0, 50.0)]);
}

// ===== The height is a minimum =====

#[test]
fn content_taller_than_the_height_makes_the_row_taller() {
    let t = table(
        "<table><tr><td>a<br>a<br>a<br>a</td></tr><tr><td>b</td></tr></table>",
        "tr { height: 50px }",
    );
    t.assert_cells(&[(2.0, 80.0), (84.0, 50.0)]);
}

#[test]
fn a_cell_taller_than_the_row_height_wins_and_a_shorter_one_does_not() {
    let t = table(
        r#"<table><tr><td style="height: 70px">a</td></tr><tr><td style="height: 30px">b</td></tr></table>"#,
        "tr { height: 50px }",
    );
    t.assert_cells(&[(2.0, 70.0), (74.0, 50.0)]);
}

#[test]
fn the_height_covers_the_padding_and_borders_of_the_cells() {
    for box_sizing in ["content-box", "border-box"] {
        let t = table(
            "<table><tr><td>a</td></tr></table>",
            &format!(
                "tr {{ height: 50px; box-sizing: {box_sizing} }} \
                 td {{ padding: 10px; border: 1px solid }}"
            ),
        );
        t.assert_cells(&[(2.0, 50.0)]);
    }
}

#[test]
fn every_cell_fills_the_height_and_vertical_align_uses_it() {
    let t = table(
        r#"<table><tr><td valign="top">t</td><td valign="middle">m</td><td valign="bottom">b</td></tr></table>"#,
        "tr { height: 50px }",
    );
    t.assert_cells(&[(2.0, 50.0), (2.0, 50.0), (2.0, 50.0)]);
    assert!((t.line_top("m") - t.line_top("t") - 15.0).abs() < 0.01);
    assert!((t.line_top("b") - t.line_top("t") - 30.0).abs() < 0.01);
}

#[test]
fn author_css_overrides_the_attribute() {
    let t = table(
        r#"<table><tr height="50"><td>a</td></tr></table>"#,
        "tr { height: auto }",
    );
    t.assert_cells(&[(2.0, 20.0)]);
}

#[test]
fn a_percentage_height_is_auto() {
    for row in [
        r#"<tr height="50%">"#,
        r#"<tr style="height: 50%">"#,
        r#"<tr style="height: calc(50px + 10%)">"#,
    ] {
        let t = table(&format!("<table>{row}<td>a</td></tr></table>"), "");
        t.assert_cells(&[(2.0, 20.0)]);
    }
}

#[test]
fn a_display_table_row_element_takes_its_height_too() {
    let t = table(
        r#"<div style="display: table; border-spacing: 2px"><div style="display: table-row; height: 50px"><div style="display: table-cell">a</div></div></div>"#,
        "",
    );
    t.assert_cells(&[(2.0, 50.0)]);
}

#[test]
fn the_height_applies_with_collapsed_borders() {
    let t = table(
        "<table><tr><td>a</td></tr><tr><td>b</td></tr></table>",
        "table { border-collapse: collapse } tr { height: 50px }",
    );
    t.assert_cells(&[(0.0, 50.0), (50.0, 50.0)]);
}

// ===== `rowspan` =====

#[test]
fn row_heights_count_towards_a_rowspan_cell() {
    let t = table(
        r#"<table><tr><td rowspan="2" style="height: 80px">s</td><td>a</td></tr><tr><td>b</td></tr></table>"#,
        "tr { height: 50px }",
    );
    t.assert_cells(&[(2.0, 102.0), (2.0, 50.0), (54.0, 50.0)]);
}

#[test]
fn a_tall_rowspan_cell_stretches_the_rows_without_a_height() {
    let t = table(
        r#"<table><tr height="50"><td rowspan="2" style="height: 200px">s</td><td>a</td></tr><tr><td>b</td></tr></table>"#,
        "",
    );
    t.assert_cells(&[(2.0, 200.0), (2.0, 50.0), (54.0, 148.0)]);
}

#[test]
fn a_tall_rowspan_cell_stretches_every_row_when_all_have_a_height() {
    let t = table(
        r#"<table><tr><td rowspan="2" style="height: 200px">s</td><td>a</td></tr><tr><td>b</td></tr></table>"#,
        "tr { height: 50px }",
    );
    t.assert_cells(&[(2.0, 200.0), (2.0, 99.0), (103.0, 99.0)]);
}

// ===== Rows without cells, used as spacers =====

#[test]
fn an_empty_row_takes_its_height() {
    let spacer = r#"<tr height="50"></tr>"#;
    let between = table(
        &format!("<table><tr><td>a</td></tr>{spacer}<tr><td>b</td></tr></table>"),
        "",
    );
    between.assert_cells(&[(2.0, 20.0), (76.0, 20.0)]);
    between.assert_height(98.0);

    let last = table(&format!("<table><tr><td>a</td></tr>{spacer}</table>"), "");
    last.assert_height(76.0);
}

#[test]
fn a_table_of_only_empty_rows_is_as_tall_as_they_are() {
    table(r#"<table><tr height="50"></tr></table>"#, "").assert_height(50.0);
    table(
        r#"<table><tr height="50"></tr><tr height="30"></tr></table>"#,
        "",
    )
    .assert_height(80.0);
    table("<table><tr></tr></table>", "").assert_height(0.0);
}

#[test]
fn a_bottom_caption_comes_below_the_empty_rows() {
    let html = |side: &str| {
        format!(
            r#"<table style="caption-side: {side}"><caption>c</caption><tr height="50"></tr></table>"#
        )
    };
    let top = table(&html("top"), "");
    let bottom = table(&html("bottom"), "");
    assert!((bottom.line_top("c") - top.line_top("c") - 50.0).abs() < 0.01);
    bottom.assert_height(70.0);
}

// ===== Pagination =====

#[test]
fn rows_with_a_height_break_across_pages() {
    // 102px a row on 300px pages: two rows reach 206px, a third would end at 308px.
    let got = pages(
        &format!("<table>{}</table><p>after</p>", rows(1..=5)),
        "tr { height: 100px }",
    );
    assert_eq!(
        texts(&got),
        [vec!["R1", "R2"], vec!["R3", "R4"], vec!["R5", "after"]]
    );
}

#[test]
fn an_empty_first_row_does_not_lose_a_table_that_spans_pages() {
    // 13 rows of 22px reach 288px of the 300px page. The 50px spacer (52px with its spacing)
    // takes the place of the last three.
    for (spacer, on_first_page) in [("<tr></tr>", 13), (r#"<tr height="50"></tr>"#, 11)] {
        let got = pages(
            &format!("<table>{spacer}{}</table><p>after</p>", rows(1..=20)),
            "",
        );
        let all: Vec<&str> = texts(&got).concat();
        let mut expected: Vec<String> = (1..=20).map(|i| format!("R{i}")).collect();
        expected.push("after".to_owned());
        assert_eq!(all, expected, "with {spacer}");
        assert_eq!(got.len(), 2, "with {spacer}");
        assert_eq!(got[0].len(), on_first_page, "with {spacer}");
    }
}

#[test]
fn text_after_an_empty_last_row_of_a_table_that_spans_pages_is_kept() {
    let last_two_tops = |spacer: &str| {
        let got = pages(
            &format!("<table>{}{spacer}</table><p>after</p>", rows(1..=20)),
            "table { border-spacing: 0 }",
        );
        assert_eq!(got.len(), 2);
        let last = got[1].clone();
        assert_eq!(last.last().unwrap().0, "after");
        (last[last.len() - 2].1, last[last.len() - 1].1)
    };
    // R20's 20px and the spacer, then the text.
    let (row, after) = last_two_tops(r#"<tr height="50"></tr>"#);
    assert!((after - row - 70.0).abs() < 0.01, "{row} {after}");
    let (row, after) = last_two_tops("<tr></tr>");
    assert!((after - row - 20.0).abs() < 0.01, "{row} {after}");
}

#[test]
fn an_empty_row_at_the_foot_of_a_page_makes_no_blank_page() {
    let got = pages(
        &format!(
            r#"<table>{}<tr height="1000"></tr><tr><td>R13</td></tr></table>"#,
            rows(1..=12)
        ),
        "",
    );
    assert_eq!(got.len(), 2);
    assert_eq!(texts(&got)[1], ["R13"]);
}

#[test]
fn an_empty_row_in_the_head_is_repeated_with_it() {
    let got = pages(
        &format!(
            r#"<table><thead><tr><th>H</th></tr><tr height="50"></tr></thead><tbody>{}</tbody></table>"#,
            rows(1..=20)
        ),
        "table { border-spacing: 0 }",
    );
    assert_eq!(got.len(), 2);
    for page in &got {
        assert_eq!(page[0].0, "H");
        // The head's 20px line and the 50px row.
        assert!((page[1].1 - page[0].1 - 70.0).abs() < 0.01, "{page:?}");
    }
}

#[test]
fn streaming_gives_rows_their_height_too() {
    let render = |mode: Mode| {
        let mut options = EngineOptions::default();
        options.mode = mode;
        options.fonts = vec![FontSpec {
            path: common::font("DejaVuSans.ttf"),
            index: 0,
        }];
        let mut engine = Engine::new(options, MemorySink::new());
        let html = format!(
            "<style>{BASE_CSS} tr {{ height: 400px }}</style><table>{}</table>",
            rows(1..=6)
        );
        engine.feed(html.as_bytes()).unwrap();
        common::Pdf::parse(&engine.finish().unwrap()).page_texts()
    };
    // Two 400px rows fit an A4 page (about 1123px less the margins), three do not.
    let expected = ["R1R2", "R3R4", "R5R6"];
    assert_eq!(render(Mode::Batch), expected);
    assert_eq!(render(Mode::Streaming), expected);
}
