//! E2E tests for a cell's `width` under `table-layout: auto` (CSS Tables 3 section 3.9.3).
//!
//! The expected widths are what Chrome gives the same markup with the same font.

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{
    build_box_tree, layout_document, LaidOutBox, LaidOutContent, PageSettings,
};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn test_fonts() -> FontCollection {
    FontCollection::new(vec![
        Font::load(FONT_PATH).expect("should load bundled test font")
    ])
}

/// Return the cell widths (border box) of the first table's first row.
fn first_row_cell_widths(html_src: &str, css: &str) -> Vec<f32> {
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

    fn find_table(b: &LaidOutBox) -> Option<Vec<f32>> {
        match &b.content {
            LaidOutContent::Table(table) => Some(
                table.rows[0]
                    .cells
                    .iter()
                    .map(|c| c.layout.border_box().width)
                    .collect(),
            ),
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                children.iter().find_map(find_table)
            }
            LaidOutContent::Grid(grid) => grid
                .rows
                .iter()
                .flat_map(|row| &row.items)
                .find_map(find_table),
            _ => None,
        }
    }
    find_table(&laid).expect("table not found")
}

const CSS: &str = "body { margin: 0; font-size: 14px; } .w { width: 400px; } \
    table { width: 100%; border-collapse: separate; border-spacing: 0; } td { padding: 0; }";

/// The first-row cell widths of a one-row table, 400px wide, with one cell per entry of
/// `cells` (`(style, text)`).
fn widths(table_style: &str, cells: &[(&str, &str)]) -> Vec<f32> {
    let row: String = cells
        .iter()
        .map(|(style, text)| format!(r#"<td style="{style}">{text}</td>"#))
        .collect();
    first_row_cell_widths(
        &format!(r#"<div class="w"><table style="{table_style}"><tr>{row}</tr></table></div>"#),
        CSS,
    )
}

/// The first-row cell widths of a table, 400px wide, with one row per entry of `rows` and
/// one cell per `(style, text)`.
fn rows_widths(table_style: &str, rows: &[&[(&str, &str)]]) -> Vec<f32> {
    let rows: String = rows
        .iter()
        .map(|cells| {
            let row: String = cells
                .iter()
                .map(|(style, text)| format!(r#"<td style="{style}">{text}</td>"#))
                .collect();
            format!("<tr>{row}</tr>")
        })
        .collect();
    first_row_cell_widths(
        &format!(r#"<div class="w"><table style="{table_style}">{rows}</table></div>"#),
        CSS,
    )
}

fn assert_widths(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!((a - e).abs() < 0.5, "expected {expected:?}, got {actual:?}");
    }
}

#[test]
fn a_length_width_is_the_columns_width_and_the_rest_goes_to_the_other_columns() {
    assert_widths(
        &widths("", &[("width: 100px", "a"), ("", "b")]),
        &[100.0, 300.0],
    );
    // A longer text wraps inside the 100px instead of widening the column.
    assert_widths(
        &widths(
            "",
            &[
                ("width: 100px", "lorem ipsum dolor sit amet consectetur"),
                ("", "b"),
            ],
        ),
        &[100.0, 300.0],
    );
}

#[test]
fn a_percentage_width_takes_that_share_of_the_table() {
    assert_widths(
        &widths("", &[("width: 30%", "a"), ("", "b")]),
        &[120.0, 280.0],
    );
    assert_widths(
        &widths("", &[("width: 30%", "a"), ("width: 100px", "b"), ("", "c")]),
        &[120.0, 100.0, 180.0],
    );
}

#[test]
fn percentages_past_the_whole_table_are_cut_back() {
    assert_widths(
        &widths("", &[("width: 50%", "a"), ("width: 70%", "b")]),
        &[200.0, 200.0],
    );
}

#[test]
fn extra_width_goes_to_columns_with_a_width_when_none_is_auto() {
    assert_widths(
        &widths("", &[("width: 100px", "a"), ("width: 100px", "b")]),
        &[200.0, 200.0],
    );
    assert_widths(
        &widths("", &[("width: 30%", "a"), ("width: 30%", "b")]),
        &[200.0, 200.0],
    );
}

#[test]
fn a_length_column_gives_way_to_min_content_in_a_narrow_table() {
    // 300px cannot hold the 250px column and the other column's longest word, so the
    // 250px column shrinks, by the share it has between its min-content and its width.
    let w = widths(
        "width: 300px",
        &[
            ("width: 250px", "a"),
            ("", "lorem ipsum dolor sit amet consectetur adipiscing elit"),
        ],
    );
    assert_widths(&w, &[217.04, 82.96]);
}

#[test]
fn a_length_below_min_content_does_not_squeeze_the_text() {
    let w = widths("", &[("width: 10px", "unbreakablewordhere"), ("", "b")]);
    assert_widths(&w, &[153.06, 246.94]);
}

#[test]
fn padding_and_border_box_count_as_for_any_box() {
    assert_widths(
        &widths(
            "",
            &[
                (
                    "width: 100px; padding: 0 10px; border-left: 4px solid #000",
                    "a",
                ),
                ("", "b"),
            ],
        ),
        &[124.0, 276.0],
    );
    assert_widths(
        &widths(
            "",
            &[
                ("width: 100px; padding: 0 10px; box-sizing: border-box", "a"),
                ("", "b"),
            ],
        ),
        &[100.0, 300.0],
    );
}

#[test]
fn cells_without_a_width_do_not_widen_a_length_column() {
    assert_widths(
        &rows_widths(
            "",
            &[
                &[("width: 100px", "A1"), ("", "B1")],
                &[("", "lorem ipsum dolor sit"), ("", "x")],
            ],
        ),
        &[100.0, 300.0],
    );
    assert_widths(
        &rows_widths(
            "",
            &[
                &[("width: 100px", "A1"), ("", "B1"), ("", "C1")],
                &[
                    ("", "lorem ipsum dolor sit amet"),
                    ("", "x"),
                    ("", "lorem ipsum"),
                ],
            ],
        ),
        &[100.0, 52.55, 247.45],
    );
    // Below the column's min-content width, the longest word sets the width.
    assert_widths(
        &rows_widths(
            "",
            &[
                &[("width: 50px", "A1"), ("", "B1")],
                &[
                    ("", "lorem ipsum dolor sit amet consectetur adipiscing"),
                    ("", "x"),
                ],
            ],
        ),
        &[82.95, 317.05],
    );
    assert_widths(
        &rows_widths(
            "",
            &[
                &[("width: 50px", "A1"), ("", "B1")],
                &[("", "Supercalifragilistic"), ("", "x")],
            ],
        ),
        &[128.95, 271.05],
    );
}

#[test]
fn the_largest_length_in_a_column_wins() {
    assert_widths(
        &rows_widths(
            "",
            &[
                &[("width: 80px", "A1"), ("", "B1")],
                &[("width: 120px", "A2"), ("", "lorem ipsum dolor sit amet")],
            ],
        ),
        &[120.0, 280.0],
    );
}

#[test]
fn a_shrink_to_fit_table_sizes_a_length_column_by_its_width() {
    assert_widths(
        &rows_widths(
            "width: auto",
            &[
                &[("width: 100px", "A1"), ("", "B1")],
                &[("", "lorem ipsum dolor sit amet"), ("", "x")],
            ],
        ),
        &[100.0, 18.52],
    );
}
