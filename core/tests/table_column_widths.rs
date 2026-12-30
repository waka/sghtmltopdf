//! The column widths of tables whose columns or cells have a `width` (CSS2.1 17.5.2). The
//! expected values are what Chrome gives.

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{build_box_tree, layout_document, LaidOutBox, LaidOutContent};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

/// `<b>` is a 20px wide box, so the widths do not depend on a font. A line can break between
/// two of them.
const CSS: &str = "body { margin: 0; width: 500px } table { border-spacing: 0 } td { padding: 0 } \
                   b, i { display: inline-block; width: 20px; height: 10px } i { width: 10px }";

/// The widths of the cells in the last row of the innermost table in `body`.
fn column_widths(body: &str) -> Vec<f32> {
    let dom = html::parse(format!("<!DOCTYPE html><body>{body}</body>").as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(CSS));
    let font = Font::load(FONT_PATH).expect("should load bundled test font");
    let fonts = FontCollection::new(vec![font]);
    let laid = layout_document(&build_box_tree(&dom, &styles), &styles, &fonts, 500.0);

    fn find(b: &LaidOutBox) -> Option<Vec<f32>> {
        match &b.content {
            LaidOutContent::Table(table) => {
                let cells = &table.rows.last()?.cells;
                let nested = cells.iter().find_map(find);
                nested.or_else(|| {
                    let widths = cells.iter().map(|cell| cell.layout.border_box().width);
                    Some(widths.collect())
                })
            }
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                children.iter().find_map(find)
            }
            _ => None,
        }
    }
    find(&laid).expect("a table")
}

/// Assert the widths of the columns of a table with the style `css`, the `<col>` widths `cols`
/// (`""` for a `<col>` without one) and the cells `first_row`. The second row has a narrow cell
/// in every column.
#[track_caller]
fn assert_columns(css: &str, cols: &[&str], first_row: &str, expected: &[f32]) {
    let cols: String = cols
        .iter()
        .map(|width| format!("<col style='width: {width}'>"))
        .collect();
    let narrow = "<td><i></i></td>".repeat(expected.len());
    let table = format!("<table style='{css}'>{cols}<tr>{first_row}</tr><tr>{narrow}</tr></table>");
    assert_close(&column_widths(&table), expected, &table);
}

#[track_caller]
fn assert_close(actual: &[f32], expected: &[f32], html: &str) {
    let close = actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(a, e)| (a - e).abs() < 0.1);
    assert!(close, "{actual:?} rather than {expected:?} for {html}");
}

const TWO: &str = "<td><b></b></td><td><b></b></td>";
const THREE: &str = "<td><b></b></td><td><b></b></td><td><b></b></td>";

#[test]
fn columns_with_a_width_fill_the_table() {
    let css = "width: 200px";
    assert_columns(css, &["40px", "60px"], TWO, &[80.0, 120.0]);
    assert_columns(css, &["20%", "30%"], TWO, &[80.0, 120.0]);
    // A column without a `width` gets the rest, or else those with a length.
    assert_columns(css, &["40px", ""], TWO, &[40.0, 160.0]);
    assert_columns(css, &["20%", "30px"], TWO, &[40.0, 160.0]);
    assert_columns(css, &["calc(20px + 10%)", "60px"], TWO, &[140.0, 60.0]);
    // The percentages stop at 100%, and no column gets narrower than its content.
    assert_columns(css, &["80%", "60%", ""], THREE, &[142.5, 37.5, 20.0]);
}

#[test]
fn a_col_and_the_cells_of_its_column_both_count() {
    let css = "width: 200px";
    let cell = |width: &str| format!("<td style='width: {width}'><b></b></td><td><b></b></td>");
    assert_columns(css, &["40px", "60px"], &cell("80px"), &[114.3, 85.7]);
    assert_columns(css, &["40px", ""], &cell("50%"), &[100.0, 100.0]);
    assert_columns(css, &["20%", ""], &cell("100px"), &[40.0, 160.0]);
    // The content is never wider than its column, but it may wrap.
    let wide = "<td><b style='width: 60px'></b></td><td><b></b></td>";
    assert_columns(css, &["5px", ""], wide, &[60.0, 140.0]);
    let wraps = "<td><b></b><b></b><b></b></td><td><b></b></td>";
    assert_columns(css, &["30px", ""], wraps, &[30.0, 170.0]);
    assert_columns(css, &["250px", ""], TWO, &[180.0, 20.0]);
}

#[test]
fn fixed_layout_columns_fill_the_table() {
    let css = "width: 200px; table-layout: fixed";
    assert_columns(css, &["40px", "60px"], TWO, &[80.0, 120.0]);
    assert_columns(css, &["20%", "30px"], TWO, &[40.0, 160.0]);
    assert_columns(css, &["20px", "10%", "50px"], THREE, &[51.4, 20.0, 128.6]);
    assert_columns(css, &["0", "0"], TWO, &[100.0, 100.0]);
    let cells = "<td style='width: 40px'></td><td style='width: 60px'></td>";
    assert_columns(css, &[], cells, &[80.0, 120.0]);
    // The percentages share what the lengths leave.
    assert_columns(css, &["80%", "60%"], TWO, &[114.3, 85.7]);
    assert_columns(css, &["80%", "60%", "50px"], THREE, &[85.7, 64.3, 50.0]);
    assert_columns(css, &["150px", "30%", ""], THREE, &[150.0, 50.0, 0.0]);
    assert_columns(css, &["250px", "50%"], TWO, &[250.0, 0.0]);
}

#[test]
fn percentages_widen_a_table_without_a_width() {
    assert_columns("", &["20%", ""], TWO, &[20.0, 80.0]);
    let cell = "<td style='width: 20%'><b></b></td><td><b></b></td>";
    assert_columns("", &[], cell, &[20.0, 80.0]);
    assert_columns("", &["50%", "60px"], TWO, &[60.0, 60.0]);
    assert_columns("", &["60%", "40%"], TWO, &[30.0, 20.0]);
    assert_columns("min-width: 150px", &["20%", ""], TWO, &[30.0, 120.0]);
    // No width is enough here, so the table fills its container.
    assert_columns("", &["100%", ""], TWO, &[480.0, 20.0]);
}

#[test]
fn percentages_do_not_widen_what_holds_the_table() {
    let table = format!("<table><col style='width: 20%'><col><tr>{TWO}</tr></table>");
    for (container, expected) in [
        ("<table><tr><td>{}</td></tr></table>", [20.0, 20.0]),
        (
            "<table width=300><tr><td>{}</td></tr></table>",
            [20.0, 80.0],
        ),
        ("<div style='display: flex'>{}</div>", [20.0, 20.0]),
        ("<div style='float: left'>{}</div>", [20.0, 80.0]),
    ] {
        let body = container.replace("{}", &table);
        assert_close(&column_widths(&body), &expected, &body);
    }
}

#[test]
fn fixed_layout_needs_a_width() {
    let css = "table-layout: fixed";
    let cells = "<td><b></b></td><td><b></b><b></b></td>";
    assert_columns(css, &[], cells, &[20.0, 40.0]);
    assert_columns(css, &["40px", ""], TWO, &[40.0, 20.0]);
}

#[test]
fn a_spanning_cell_widens_its_columns() {
    let row = |cell: &str| format!("<td colspan=2 {cell}</td><td><b></b></td>");
    let length = |width: &str| row(&format!("style='width: {width}'><b></b>"));
    let wide = "width: 300px";
    assert_columns("", &[], &length("200px"), &[100.0, 100.0, 20.0]);
    assert_columns(wide, &[], &length("200px"), &[136.4, 136.4, 27.3]);
    assert_columns(wide, &[], &length("50%"), &[75.0, 75.0, 150.0]);
    assert_columns("", &["30px"], &length("100px"), &[30.0, 70.0, 20.0]);
    assert_columns("", &["20px", "30px"], &length("100px"), &[40.0, 60.0, 20.0]);
    // Its text widens a column that has a length only as far as the text cannot wrap.
    let text = row(&format!(">{}", "<b></b>".repeat(6)));
    assert_columns("", &["20px", "30px"], &text, &[20.0, 30.0, 20.0]);
    assert_columns("", &["", "30px"], &text, &[90.0, 30.0, 20.0]);
    let word = row("><b style='width: 120px'></b>");
    assert_columns("", &["20px", "30px"], &word, &[48.0, 72.0, 20.0]);
    // The space between the columns is part of the cell.
    let spacing = "border-spacing: 10px";
    assert_columns(spacing, &[], &length("200px"), &[95.0, 95.0, 20.0]);
    let fixed = format!("{wide}; {spacing}; table-layout: fixed");
    assert_columns(&fixed, &[], &length("100px"), &[45.0, 45.0, 170.0]);
}
