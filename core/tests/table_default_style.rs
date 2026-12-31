//! E2E tests for the default `border-spacing` of a `<table>`: 2px (HTML Standard, Rendering,
//! 15.3.8 Tables). The expected values are those of Chrome.

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{
    build_box_tree, layout_document, LaidOutBox, LaidOutContent, PageSettings,
};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

const CSS: &str = "body { margin: 0 } td div { width: 60px; height: 20px }";

/// Two rows of two cells. A cell is 62 x 22px with its default padding.
const ROWS: &str = "<tr><td><div></div></td><td><div></div></td></tr>\
                    <tr><td><div></div></td><td><div></div></td></tr>";

/// The left, top, width and height of a border box.
type Area = [f32; 4];

fn area(b: &LaidOutBox) -> Area {
    let r = b.layout.border_box();
    [r.x, r.y, r.width, r.height]
}

/// Add the areas of each table in `b` and of its cells, in document order.
fn collect(b: &LaidOutBox, tables: &mut Vec<(Area, Vec<Area>)>) {
    match &b.content {
        LaidOutContent::Table(table) => {
            let cells = || table.rows.iter().flat_map(|row| &row.cells);
            tables.push((area(b), cells().map(area).collect()));
            cells().for_each(|cell| collect(cell, tables));
        }
        LaidOutContent::Blocks(children) => children.iter().for_each(|c| collect(c, tables)),
        _ => {}
    }
}

fn tables(body: &str) -> Vec<(Area, Vec<Area>)> {
    let dom = html::parse(format!("<!doctype html><body>{body}</body>").as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(CSS));
    let fonts = FontCollection::new(vec![
        Font::load(FONT_PATH).expect("should load bundled test font")
    ]);
    let tree = build_box_tree(&dom, &styles);
    let width = PageSettings::default().content_width();
    let mut tables = Vec::new();
    collect(&layout_document(&tree, &styles, &fonts, width), &mut tables);
    tables
}

/// The area of the only table in `body`, and those of its cells.
fn table(attributes: &str) -> (Area, Vec<Area>) {
    let mut tables = tables(&format!("<table {attributes}>{ROWS}</table>"));
    assert_eq!(tables.len(), 1);
    tables.remove(0)
}

#[test]
fn there_are_2px_around_and_between_the_cells() {
    let (table, cells) = table("");
    assert_eq!(table, [0.0, 0.0, 130.0, 50.0]);
    assert_eq!(
        cells,
        [
            [2.0, 2.0, 62.0, 22.0],
            [66.0, 2.0, 62.0, 22.0],
            [2.0, 26.0, 62.0, 22.0],
            [66.0, 26.0, 62.0, 22.0],
        ]
    );
}

#[test]
fn the_page_can_set_another_gap() {
    for (attributes, gap) in [
        (r#"cellspacing="0""#, 0.0),
        (r#"cellspacing="5""#, 5.0),
        (r#"style="border-spacing: 0""#, 0.0),
        (r#"style="border-spacing: 5px""#, 5.0),
        (r#"cellspacing="5" style="border-spacing: 0""#, 0.0),
        (r#"style="border-collapse: collapse""#, 0.0),
    ] {
        let (table, cells) = table(attributes);
        let size = [124.0 + 3.0 * gap, 44.0 + 3.0 * gap];
        assert_eq!(table, [0.0, 0.0, size[0], size[1]], "{attributes}");
        let last = [62.0 + 2.0 * gap, 22.0 + 2.0 * gap, 62.0, 22.0];
        assert_eq!(cells[3], last, "{attributes}");
    }
}

#[test]
fn a_nested_table_has_its_own_gap() {
    // Both properties are inherited, but the default style sets them on each table.
    for (style, at) in [
        ("border-spacing: 9px", 10.0),
        ("border-collapse: collapse", 1.0),
    ] {
        let tables = tables(&format!(
            r#"<table style="{style}"><tr><td><table>{ROWS}</table></td></tr></table>"#
        ));
        let (table, cells) = &tables[1];
        assert_eq!(table, &[at, at, 130.0, 50.0], "{style}");
        assert_eq!(cells[3], [at + 66.0, at + 26.0, 62.0, 22.0], "{style}");
    }
}
