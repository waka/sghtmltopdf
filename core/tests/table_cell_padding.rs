//! E2E tests for the default padding of table cells (#183).
//!
//! HTML Standard, Rendering, 15.3.8 Tables: `td, th { padding: 1px; }`. Expected values below
//! come from that rule and from the issue's reproduction (Chrome: each row is 20px line +
//! 2px padding + 2px border = 24px high), not from what the engine produced.

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{
    build_box_tree, layout_document, LaidOutBox, LaidOutContent, LaidOutTable, PageSettings,
};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn test_fonts() -> FontCollection {
    FontCollection::new(vec![
        Font::load(FONT_PATH).expect("should load bundled test font")
    ])
}

fn laid_out(html_src: &str, css: &str) -> LaidOutBox {
    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet(css);
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let tree = build_box_tree(&dom, &styles);
    layout_document(
        &tree,
        &styles,
        &fonts,
        PageSettings::default().content_width(),
    )
}

/// Run `f` on the first table found in the laid-out tree.
fn with_first_table<R>(b: &LaidOutBox, f: &impl Fn(&LaidOutTable) -> R) -> Option<R> {
    match &b.content {
        LaidOutContent::Table(table) => Some(f(table)),
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            children.iter().find_map(|c| with_first_table(c, f))
        }
        LaidOutContent::Grid(grid) => grid
            .rows
            .iter()
            .flat_map(|row| &row.items)
            .find_map(|c| with_first_table(c, f)),
        _ => None,
    }
}

/// The issue's reproduction: no author padding, 20px lines, 1px borders, no spacing.
const ISSUE_CSS: &str = "body { margin: 0 } table { border-spacing: 0; width: 340px } \
                         td { border: 1px solid black; line-height: 20px }";

#[test]
fn a_td_has_one_pixel_of_padding_on_every_side_by_default() {
    let laid = laid_out(
        "<table><tr><td>Text next to the border</td></tr></table>",
        ISSUE_CSS,
    );
    let padding =
        with_first_table(&laid, &|t| t.rows[0].cells[0].layout.padding).expect("table not found");
    assert_eq!(
        (padding.top, padding.right, padding.bottom, padding.left),
        (1.0, 1.0, 1.0, 1.0)
    );
}

#[test]
fn a_th_has_one_pixel_of_padding_on_every_side_by_default() {
    let laid = laid_out("<table><tr><th>Header</th></tr></table>", ISSUE_CSS);
    let padding =
        with_first_table(&laid, &|t| t.rows[0].cells[0].layout.padding).expect("table not found");
    assert_eq!(
        (padding.top, padding.right, padding.bottom, padding.left),
        (1.0, 1.0, 1.0, 1.0)
    );
}

#[test]
fn rows_of_the_issue_reproduction_are_24px_high() {
    // 20px line + 2px padding + 2px border = 24px per row (Chrome's result in the issue).
    let laid = laid_out(
        "<table>
           <tr><td>Text next to the border</td><td>gypq</td><td>123.45</td></tr>
           <tr><td>Second row</td><td>jgpy</td><td>678.90</td></tr>
         </table>",
        ISSUE_CSS,
    );
    let heights = with_first_table(&laid, &|t| {
        t.rows
            .iter()
            .map(|r| r.cells[0].layout.border_box().height)
            .collect::<Vec<_>>()
    })
    .expect("table not found");
    assert_eq!(heights.len(), 2);
    for h in &heights {
        assert!((h - 24.0).abs() < 0.01, "got {heights:?}");
    }
}

#[test]
fn author_padding_overrides_the_default() {
    let laid = laid_out(
        "<table><tr><td>x</td></tr></table>",
        "td { padding: 0 } table { border-spacing: 0 }",
    );
    let padding =
        with_first_table(&laid, &|t| t.rows[0].cells[0].layout.padding).expect("table not found");
    assert_eq!(
        (padding.top, padding.right, padding.bottom, padding.left),
        (0.0, 0.0, 0.0, 0.0)
    );
}

#[test]
fn cellpadding_overrides_the_default() {
    let laid = laid_out(r#"<table cellpadding="6"><tr><td>x</td></tr></table>"#, "");
    let padding =
        with_first_table(&laid, &|t| t.rows[0].cells[0].layout.padding).expect("table not found");
    assert_eq!(
        (padding.top, padding.right, padding.bottom, padding.left),
        (6.0, 6.0, 6.0, 6.0)
    );
}
