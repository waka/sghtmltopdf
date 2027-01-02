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
    /// The height of every row, those without cells included.
    rows: Vec<f32>,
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
        rows: content.rows.iter().map(|r| r.bottom - r.top).collect(),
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

/// Where the line `x` starts below the top of a table holding one row, with no spacing.
fn x_offset(row: &str) -> f32 {
    table(
        &format!("<table><tr>{row}</tr></table>"),
        "table { border-spacing: 0 }",
    )
    .line_top("x")
        - table(
            "<table><tr><td>x</td></tr></table>",
            "table { border-spacing: 0 }",
        )
        .line_top("x")
}

#[test]
fn vertical_align_uses_the_height_of_the_cell_itself() {
    // CSS2.1 17.5.3 aligns the content in the cell box, however that got its height. The offsets
    // of the 20px line are Chrome's.
    for (cell, chrome) in [
        (r#"<td style="height:60px">x</td>"#, 20.0),
        (r#"<td height="60">x</td>"#, 20.0),
        (r#"<th style="height:60px">x</th>"#, 20.0),
        (r#"<td style="height:60px;vertical-align:top">x</td>"#, 0.0),
        (
            r#"<td style="height:60px;vertical-align:bottom">x</td>"#,
            40.0,
        ),
        (
            r#"<td style="height:60px;vertical-align:baseline">x</td>"#,
            0.0,
        ),
        // Within the padding and borders, whichever box the height is that of.
        (
            r#"<td style="height:60px;padding:5px 0;border:2px solid">x</td>"#,
            27.0,
        ),
        (
            r#"<td style="box-sizing:border-box;height:60px;padding:5px 0;border:2px solid">x</td>"#,
            20.0,
        ),
        // Whatever the cell holds.
        (r#"<td style="height:60px"><p>x</p><p>z</p></td>"#, 10.0),
        (
            r#"<td style="height:80px"><p style="margin:10px 0 0">x</p></td>"#,
            35.0,
        ),
        (
            r#"<td style="height:60px"><div style="float:left">x</div></td>"#,
            20.0,
        ),
        (
            r#"<td style="height:60px"><div style="display:flex"><div>x</div></div></td>"#,
            20.0,
        ),
        (
            r#"<td style="height:60px"><table><tr><td>x</td></tr></table></td>"#,
            20.0,
        ),
        (
            r#"<td style="height:60px;vertical-align:baseline"><table><tr><td>x</td></tr></table></td>"#,
            0.0,
        ),
        // Half of the cell's height, centred in it.
        (
            r#"<td style="height:60px"><div style="height:50%">x</div></td>"#,
            15.0,
        ),
        // Content that fills or overflows the height has no room to move in.
        (
            r#"<td style="height:60px"><div style="height:100%">x</div></td>"#,
            0.0,
        ),
        (r#"<td style="height:10px">x<br>y</td>"#, 0.0),
    ] {
        let offset = x_offset(cell);
        assert!(
            (offset - chrome).abs() < 0.01,
            "{cell}: {offset}, {chrome} in Chrome"
        );
    }
}

#[test]
fn vertical_align_uses_the_height_of_the_cell_and_what_the_row_adds_to_it() {
    // A row taller than the 60px cell centres the line in all of the row: 100px in each case.
    for row in [
        r#"<td style="height:60px">x</td><td style="height:100px"></td>"#,
        r#"<td style="height:60px">x</td><td>1<br>2<br>3<br>4<br>5</td>"#,
        r#"<td rowspan="2" style="height:60px">x</td><td style="height:50px"></td></tr>
           <tr><td style="height:50px"></td>"#,
        r#"<td rowspan="2" style="height:100px">x</td><td>a</td></tr><tr><td>b</td>"#,
    ] {
        let offset = x_offset(row);
        assert!((offset - 40.0).abs() < 0.01, "{row}: {offset}");
    }
}

#[test]
fn baselines_line_up_in_a_cell_with_a_height() {
    // The first line of the other cell is 30px down, and so is this one in Chrome, although its
    // cell is the taller one.
    let offset = x_offset(
        r#"<td style="height:60px;vertical-align:baseline">x</td>
           <td style="vertical-align:baseline"><div style="height:30px"></div>y</td>"#,
    );
    assert!((offset - 30.0).abs() < 0.01, "{offset}");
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

/// Rows of the given `height` and number of 20px lines (none: a row without a cell) under a
/// `rowspan` cell `span` high, with the height each row should get.
#[track_caller]
fn assert_rows_under_a_rowspan_cell(span: u32, rows: &[(u32, usize, f32)]) {
    let mut html = String::from("<table>");
    let mut expected = vec![(2.0, span as f32)];
    let mut top = 2.0;
    for (i, &(height, lines, used)) in rows.iter().enumerate() {
        html += &format!(r#"<tr height="{height}">"#);
        if i == 0 {
            html += &format!(
                r#"<td rowspan="{}" style="height: {span}px">s</td>"#,
                rows.len()
            );
        }
        if lines > 0 {
            html += &format!("<td>{}</td>", vec!["x"; lines].join("<br>"));
            expected.push((top, used));
        }
        html += "</tr>";
        top += used + 2.0;
    }
    table(&(html + "</table>"), "").assert_cells(&expected);
}

#[test]
fn a_tall_rowspan_cell_stretches_rows_with_a_height_in_proportion_to_it() {
    // 200px less the 2px spacing, shared 50:20. Chrome gives 141.42px and 56.58px.
    assert_rows_under_a_rowspan_cell(
        200,
        &[(50, 1, 198.0 * 50.0 / 70.0), (20, 1, 198.0 * 20.0 / 70.0)],
    );
    // 300px less two spacings, shared 50:20:30. Chrome: 148px, 59.19px and 88.81px.
    assert_rows_under_a_rowspan_cell(300, &[(50, 1, 148.0), (20, 1, 59.2), (30, 1, 88.8)]);
}

#[test]
fn a_row_its_content_makes_taller_grows_in_proportion_to_the_content() {
    // The 50px row is 80px with its four lines: 298px shared 80:20. Chrome: 238.39px, 59.61px.
    assert_rows_under_a_rowspan_cell(300, &[(50, 4, 238.4), (20, 1, 59.6)]);
    // A height of 0 with a 20px line: 198px shared 20:50. Chrome: 56.56px, 141.44px.
    assert_rows_under_a_rowspan_cell(
        200,
        &[(0, 1, 198.0 * 20.0 / 70.0), (50, 1, 198.0 * 50.0 / 70.0)],
    );
}

#[test]
fn an_empty_row_with_a_height_grows_in_proportion_too() {
    assert_rows_under_a_rowspan_cell(
        200,
        &[(50, 0, 198.0 * 50.0 / 70.0), (20, 1, 198.0 * 20.0 / 70.0)],
    );
}

#[test]
fn rows_with_nothing_to_go_by_still_make_room_for_a_rowspan_cell() {
    // Both rows are 0px high before the `rowspan` cell, so there is no proportion to keep.
    let t = table(
        r#"<table><tr height="0"><td rowspan="2" style="height: 200px">s</td></tr><tr height="0"></tr></table>"#,
        "",
    );
    t.assert_cells(&[(2.0, 200.0)]);
    t.assert_height(204.0);
}

/// The heights of rows under `rowspan` cells, against what Chrome gives them (which it rounds
/// down to 1/64px).
#[track_caller]
fn assert_rows_as_in_chrome(rows: &str, chrome: &[f32]) {
    let got = table(&format!("<table>{rows}</table>"), "").rows;
    let close =
        got.len() == chrome.len() && got.iter().zip(chrome).all(|(a, b)| (a - b).abs() < 0.05);
    assert!(close, "rows are {got:?}, Chrome {chrome:?}: {rows}");
}

#[test]
fn rows_without_a_height_grow_in_proportion_to_their_content() {
    // 298px shared 20:60.
    assert_rows_as_in_chrome(
        r#"<tr><td rowspan="2" style="height: 300px">s</td><td>x</td></tr>
           <tr><td>x<br>x<br>x</td></tr>"#,
        &[74.5, 223.5],
    );
    // The row with a height keeps it: 346px shared 20:60.
    assert_rows_as_in_chrome(
        r#"<tr height="50"><td rowspan="3" style="height: 400px">s</td><td>x</td></tr>
           <tr><td>x</td></tr>
           <tr><td>x<br>x<br>x</td></tr>"#,
        &[50.0, 86.5, 259.5],
    );
}

#[test]
fn a_row_with_only_the_rowspan_cell_leaves_the_room_to_the_rows_with_content() {
    assert_rows_as_in_chrome(
        r#"<tr><td rowspan="2" style="height: 200px">s</td></tr><tr><td>x</td></tr>"#,
        &[0.0, 198.0],
    );
    assert_rows_as_in_chrome(
        r#"<tr><td rowspan="2" style="height: 200px">s</td><td>x</td></tr><tr></tr>"#,
        &[198.0, 0.0],
    );
    // Also when the row with content has a height.
    assert_rows_as_in_chrome(
        r#"<tr><td rowspan="2" style="height: 200px">s</td></tr><tr height="50"><td>x</td></tr>"#,
        &[0.0, 198.0],
    );
}

#[test]
fn the_last_row_takes_the_room_when_no_row_has_any_height() {
    assert_rows_as_in_chrome(
        r#"<tr><td rowspan="3" style="height: 200px">s</td></tr><tr></tr><tr></tr>"#,
        &[0.0, 0.0, 196.0],
    );
}

#[test]
fn a_height_on_a_cell_counts_as_the_height_of_its_row() {
    assert_rows_as_in_chrome(
        r#"<tr><td rowspan="2" style="height: 200px">s</td><td style="height: 50px">x</td></tr>
           <tr><td>x</td></tr>"#,
        &[50.0, 148.0],
    );
    assert_rows_as_in_chrome(
        r#"<tr><td rowspan="2" style="height: 200px">s</td><td style="height: 50px">x</td></tr>
           <tr height="20"><td>x</td></tr>"#,
        &[141.42, 56.58],
    );
}

#[test]
fn a_rowspan_cell_within_another_makes_its_rows_grow_first() {
    // 100px over the first two rows (20px and 40px), then 300px over all three, whichever
    // cell comes first in the row.
    let short = r#"<td rowspan="2" style="height: 100px">s</td>"#;
    let long = r#"<td rowspan="3" style="height: 300px">t</td>"#;
    for (a, b) in [(short, long), (long, short)] {
        assert_rows_as_in_chrome(
            &format!("<tr>{a}{b}<td>x</td></tr><tr><td>x<br>x</td></tr><tr><td>x</td></tr>"),
            &[81.91, 163.91, 50.19],
        );
    }
}

#[test]
fn a_row_where_another_rowspan_cell_starts_takes_the_room_of_overlapping_ones() {
    assert_rows_as_in_chrome(
        r#"<tr><td rowspan="2" style="height: 150px">s</td><td>x</td></tr>
           <tr><td rowspan="2" style="height: 200px">t</td></tr>
           <tr><td>x</td></tr>"#,
        &[20.0, 171.23, 26.77],
    );
    assert_rows_as_in_chrome(
        r#"<tr><td rowspan="3" style="height: 300px">t</td><td>x</td></tr>
           <tr><td rowspan="2" style="height: 150px">u</td><td>x</td></tr>
           <tr><td>x</td></tr>"#,
        &[20.0, 202.0, 74.0],
    );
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
