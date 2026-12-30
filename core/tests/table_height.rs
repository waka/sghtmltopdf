//! The `height` of a table and of its cells (CSS2.1 17.5.3). The expected values are what
//! Chrome gives.

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData};
use sghtmltopdf::layout::{build_box_tree, layout_document, LaidOutBox, LaidOutContent};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

/// `<p>` is a 20px high block, so the heights do not depend on a font.
const CSS: &str = "body { margin: 0 } table { border-spacing: 0 } td, th, caption { padding: 0 } \
                   p { margin: 0; width: 20px; height: 20px }";

const ROW: &str = "<tr><td><p></p></td></tr>";
const EMPTY_ROW: &str = "<tr><td></td></tr>";

/// A row for each height, with a `<p>` in its only cell.
fn rows(heights: &[&str]) -> String {
    let row = |height: &&str| format!("<tr><td style='height: {height}'><p></p></td></tr>");
    heights.iter().map(row).collect()
}

/// Assert the height of the first table in `body` and the tops of the `<p>`s in it.
#[track_caller]
fn assert_layout(body: &str, height: f32, tops: &[f32]) {
    let dom = html::parse(format!("<!DOCTYPE html><body>{body}</body>").as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(CSS));
    let font = Font::load(FONT_PATH).expect("should load bundled test font");
    let fonts = FontCollection::new(vec![font]);
    let laid = layout_document(&build_box_tree(&dom, &styles), &styles, &fonts, 500.0);

    fn find_table(b: &LaidOutBox) -> Option<&LaidOutBox> {
        match &b.content {
            LaidOutContent::Table(_) => Some(b),
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                children.iter().find_map(find_table)
            }
            _ => None,
        }
    }
    fn find_tops(b: &LaidOutBox, dom: &Dom, tops: &mut Vec<f32>) {
        let data = b.node.map(|node| &dom.node(node).data);
        if matches!(data, Some(NodeData::Element { name, .. }) if &*name.local == "p") {
            tops.push(b.layout.content.y);
        }
        match &b.content {
            LaidOutContent::Table(table) => {
                let cells = table.rows.iter().flat_map(|row| &row.cells);
                let caption = table.caption.as_deref().into_iter();
                caption.chain(cells).for_each(|b| find_tops(b, dom, tops));
            }
            LaidOutContent::Blocks(children) => {
                children.iter().for_each(|b| find_tops(b, dom, tops));
            }
            _ => {}
        }
    }
    let table = find_table(&laid).expect("a table");
    let mut actual = Vec::new();
    find_tops(table, &dom, &mut actual);
    let close = |a: f32, b: f32| (a - b).abs() < 0.1;
    let same = close(table.layout.border_box().height, height)
        && actual.len() == tops.len()
        && actual.iter().zip(tops).all(|(a, b)| close(*a, *b));
    assert!(
        same,
        "{} {actual:?} rather than {height} {tops:?} for {body}",
        table.layout.border_box().height
    );
}

#[track_caller]
fn assert_table(css: &str, rows: &str, height: f32, tops: &[f32]) {
    assert_layout(
        &format!("<table style='{css}'>{rows}</table>"),
        height,
        tops,
    );
}

#[test]
fn the_rows_fill_the_height_of_the_table() {
    let css = "height: 200px";
    let two = &ROW.repeat(2);
    assert_table(css, two, 200.0, &[40.0, 140.0]);
    // Each row grows in proportion to its height.
    let tall = &format!("{ROW}<tr><td><p></p><p></p><p></p></td></tr>");
    assert_table(css, tall, 200.0, &[15.0, 95.0, 115.0, 135.0]);
    // The rows without a `height` go first.
    let row_height = &format!("<tr style='height: 50px'><td><p></p></td></tr>{ROW}");
    assert_table(css, row_height, 200.0, &[15.0, 115.0]);
    let one = &format!("{}{two}", rows(&["30px"]));
    assert_table(css, one, 200.0, &[5.0, 62.5, 147.5]);
    assert_table(css, &rows(&["20px", "60px"]), 200.0, &[15.0, 115.0]);
    // An empty row grows only when the others have a `height`.
    let empty = &format!("{ROW}{EMPTY_ROW}{ROW}");
    assert_table(css, empty, 200.0, &[40.0, 140.0]);
    let empty = &format!("{}{EMPTY_ROW}{EMPTY_ROW}", rows(&["40px"]));
    assert_table(css, empty, 200.0, &[10.0]);

    let spacing = "height: 200px; border-spacing: 10px";
    assert_table(spacing, two, 200.0, &[42.5, 137.5]);
    let rowspan = &format!(
        "<tr><td rowspan=2><p></p></td><td><p></p></td></tr>{ROW}\
         <tr><td><p></p></td><td><p></p></td></tr>"
    );
    let tops = [56.7, 23.3, 90.0, 156.7, 156.7];
    assert_table(css, rowspan, 200.0, &tops);
}

#[test]
fn the_height_of_a_table_is_a_minimum() {
    let two = &ROW.repeat(2);
    assert_table("height: 10px", two, 40.0, &[0.0, 20.0]);
    assert_table("max-height: 10px", two, 40.0, &[0.0, 20.0]);
    assert_table("min-height: 200px", two, 200.0, &[40.0, 140.0]);
    let max = "height: 200px; max-height: 100px";
    assert_table(max, two, 100.0, &[15.0, 65.0]);
}

#[test]
fn a_percentage_height_is_a_share_of_the_table() {
    let css = "height: 200px";
    assert_table(css, &rows(&["25%", "auto"]), 200.0, &[15.0, 115.0]);
    assert_table(css, &rows(&["25%", "25%"]), 200.0, &[40.0, 140.0]);
    assert_table(css, &rows(&["5%", "auto"]), 200.0, &[0.0, 100.0]);
    let mixed = &rows(&["25%", "40px", "auto"]);
    assert_table(css, mixed, 200.0, &[15.0, 60.0, 135.0]);
    let too_much = &rows(&["80%", "70%", "auto"]);
    assert_table(css, too_much, 200.0, &[61.3, 151.3, 180.0]);
    let calc = &rows(&["calc(10% + 50px)", "auto"]);
    assert_table(css, calc, 200.0, &[40.0, 140.0]);
    let row = "<tr style='height: 50%'><td style='height: 30px'><p></p></td></tr>";
    assert_table(css, &format!("{row}{ROW}"), 200.0, &[40.0, 140.0]);
    let no_cells = &format!("<tr style='height: 50%'></tr>{ROW}{ROW}");
    assert_table(css, no_cells, 200.0, &[115.0, 165.0]);
    // It counts for nothing in a table without a height.
    assert_table("", &rows(&["25%", "auto"]), 40.0, &[0.0, 20.0]);
}

#[test]
fn the_body_of_a_table_takes_the_extra_height() {
    let css = "height: 200px";
    let two = ROW.repeat(2);
    let sections = &format!("<thead>{ROW}</thead><tbody>{two}</tbody><tfoot>{ROW}</tfoot>");
    assert_table(css, sections, 200.0, &[0.0, 50.0, 130.0, 180.0]);
    let bodies = &format!("<tbody>{two}</tbody><tbody>{ROW}</tbody>");
    assert_table(css, bodies, 200.0, &[23.3, 90.0, 156.7]);
    let no_body = &format!("<thead>{ROW}</thead><tfoot>{ROW}</tfoot>");
    assert_table(css, no_body, 200.0, &[40.0, 140.0]);
    let empty_body = &format!("<thead>{ROW}</thead><tbody>{EMPTY_ROW}</tbody>");
    assert_table(css, empty_body, 200.0, &[0.0]);

    let css = "height: 240px";
    let percentage = rows(&["50%", "auto"]);
    let bodies = &format!("<tbody>{percentage}</tbody><tbody>{ROW}</tbody>");
    assert_table(css, bodies, 240.0, &[30.0, 110.0, 190.0]);
    let (first, second) = (rows(&["50px"]), rows(&["30px"]));
    let bodies = &format!("<tbody>{first}</tbody><tbody>{second}</tbody>");
    assert_table(css, bodies, 240.0, &[65.0, 185.0]);
}

#[test]
fn the_caption_is_not_part_of_the_height() {
    let rows = &format!("<caption><p></p></caption>{ROW}{ROW}");
    assert_table("height: 200px", rows, 220.0, &[0.0, 60.0, 160.0]);
    let bottom = "height: 200px; caption-side: bottom";
    assert_table(bottom, rows, 220.0, &[200.0, 40.0, 140.0]);
}

#[test]
fn a_cell_aligns_its_content_in_its_own_height() {
    let cell = |css: &str| format!("<tr><td style='height: 100px; {css}'><p></p></td></tr>");
    assert_table("", &cell("vertical-align: top"), 100.0, &[0.0]);
    assert_table("", &cell(""), 100.0, &[40.0]);
    assert_table("", &cell("vertical-align: bottom"), 100.0, &[80.0]);
    let padding = "padding: 10px 0 30px; border: 5px solid";
    assert_table("", &cell(padding), 150.0, &[55.0]);
    let border_box = "box-sizing: border-box; padding: 10px 0 30px";
    assert_table("", &cell(border_box), 100.0, &[30.0]);
    let attribute = "<tr><td height=100><p></p></td></tr>";
    assert_table("", attribute, 100.0, &[40.0]);

    let shorter = "<tr><td style='height: 50px'><p></p></td><td height=100><p></p></td></tr>";
    assert_table("", shorter, 100.0, &[40.0, 40.0]);
    let rowspan = &format!("<tr><td rowspan=2 height=200><p></p></td><td><p></p></td></tr>{ROW}");
    assert_table("", rowspan, 200.0, &[90.0, 40.0, 140.0]);
    let child = "<tr><td height=100><p style='height: 50%'></p><p></p></td></tr>";
    assert_table("", child, 100.0, &[15.0, 65.0]);
}

#[test]
fn the_height_of_a_table_can_come_from_its_container() {
    let table = |css: &str| format!("<table style='{css}'>{ROW}{ROW}</table>");
    let stretched = format!(
        "<div style='display: flex; height: 200px'>{}</div>",
        table("")
    );
    assert_layout(&stretched, 200.0, &[40.0, 140.0]);
    let percentage = format!("<div style='height: 300px'>{}</div>", table("height: 50%"));
    assert_layout(&percentage, 150.0, &[27.5, 102.5]);
    let nested = format!("<tr><td height=100>{}</td></tr>", table("height: 100%"));
    assert_table("", &nested, 100.0, &[15.0, 65.0]);
    let divs = "<div style='display: table; height: 100px'>\
                <div style='display: table-cell; vertical-align: middle'><p></p></div></div>";
    assert_layout(divs, 100.0, &[40.0]);
}
