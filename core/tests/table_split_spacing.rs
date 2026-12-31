//! E2E tests for the `border-spacing` of a table that is split across pages. The expected
//! values are those of Chrome.
//!
//! The page area is 160px high. The table has 20px high rows and a `border-spacing` of 10px,
//! so its rows are 30px apart. All positions are in CSS px from the top of the page area.

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{
    paginate_document, EdgeSizes, LaidOutBox, LaidOutContent, PageSettings, PageSize,
};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

const CSS: &str = "
    body { margin: 0; font-size: 10px; line-height: 20px } p { margin: 0 }
    table { border-spacing: 10px } td, th, caption { padding: 0 }";

/// The tops of the lines of text on each page, in document order.
fn line_tops(body: &str) -> Vec<Vec<f32>> {
    let dom = html::parse(format!("<!doctype html><body>{body}</body>").as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(CSS));
    let fonts = FontCollection::new(vec![
        Font::load(FONT_PATH).expect("should load bundled test font")
    ]);
    let mut settings = PageSettings::default();
    settings.size = PageSize {
        width: 300.0,
        height: 200.0,
    };
    settings.margin = EdgeSizes {
        top: 20.0,
        right: 20.0,
        bottom: 20.0,
        left: 20.0,
    };

    fn walk(b: &LaidOutBox, tops: &mut Vec<f32>) {
        match &b.content {
            LaidOutContent::Table(table) => {
                table.caption.iter().for_each(|caption| walk(caption, tops));
                let cells = table.rows.iter().flat_map(|row| &row.cells);
                cells.for_each(|cell| walk(cell, tops));
            }
            LaidOutContent::Blocks(children) => children.iter().for_each(|c| walk(c, tops)),
            LaidOutContent::Inline(lines) => tops.extend(lines.iter().map(|line| line.rect.y)),
            _ => {}
        }
    }
    paginate_document(&dom, &styles, &fonts, &settings)
        .iter()
        .map(|page| {
            let mut tops = Vec::new();
            page.boxes.iter().for_each(|b| walk(b, &mut tops));
            tops
        })
        .collect()
}

/// A block of the given height with nothing in it.
fn space(height: u32) -> String {
    format!(r#"<div style="height: {height}px"></div>"#)
}

fn rows(count: usize) -> String {
    "<tr><td>row</td></tr>".repeat(count)
}

#[test]
fn a_split_table_keeps_the_space_above_its_first_row_and_below_its_last_one() {
    let table = format!("<table>{}</table><p>after</p>", rows(7));
    assert_eq!(
        line_tops(&table),
        [
            vec![10.0, 40.0, 70.0, 100.0, 130.0],
            // The page break takes the place of the space between the rows.
            vec![0.0, 30.0, 60.0],
        ]
    );
    assert_eq!(
        line_tops(&(space(70) + &table)),
        [vec![80.0, 110.0, 140.0], vec![0.0, 30.0, 60.0, 90.0, 120.0]]
    );
}

#[test]
fn a_table_whose_first_row_does_not_fit_below_its_space_starts_on_the_next_page() {
    assert_eq!(
        line_tops(&format!("{}<table>{}</table>", space(135), rows(2))),
        [vec![], vec![10.0, 40.0]]
    );
}

#[test]
fn a_repeated_head_has_the_space_below_it() {
    let table = format!(
        "<table><thead><tr><th>head</th></tr></thead><tbody>{}</tbody></table>",
        rows(9)
    );
    assert_eq!(
        line_tops(&table),
        [
            vec![10.0, 40.0, 70.0, 100.0, 130.0],
            vec![0.0, 30.0, 60.0, 90.0, 120.0],
            vec![0.0, 30.0],
        ]
    );
}

#[test]
fn the_space_is_between_the_caption_and_the_first_row() {
    let table = format!("<table><caption>caption</caption>{}</table>", rows(3));
    assert_eq!(
        line_tops(&(space(80) + &table)),
        [vec![80.0, 110.0, 140.0], vec![0.0]]
    );
}

#[test]
fn the_space_below_the_last_row_ends_at_the_page() {
    // The last row ends at 155px, and the page at 160px.
    let table = format!("<table>{}</table><p>after</p>", rows(5));
    assert_eq!(
        line_tops(&(space(5) + &table)),
        [vec![15.0, 45.0, 75.0, 105.0, 135.0], vec![0.0]]
    );
}

#[test]
fn collapsed_borders_have_no_space() {
    let table = format!(
        r#"<table style="border-collapse: collapse">{}</table><p>after</p>"#,
        rows(9)
    );
    assert_eq!(
        line_tops(&table),
        [
            (0..8).map(|i| i as f32 * 20.0).collect::<Vec<_>>(),
            vec![0.0, 20.0]
        ]
    );
}
