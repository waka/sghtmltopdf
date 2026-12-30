//! The room the borders of a table take. The expected values are what Chrome prints.

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{
    paginate_document, LaidOutBox, LaidOutContent, LaidOutTable, Page, PageSettings,
};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

/// Every cell is 60px by 20px inside its borders.
const CSS: &str = "body, p { margin: 0 } table { border-collapse: collapse } \
                   td, th { width: 60px; height: 20px; padding: 0 } ";

/// The pages of `html_src` styled with [`CSS`] and `css`.
fn render(html_src: &str, css: &str) -> Vec<Page> {
    let dom = html::parse(html_src.as_bytes());
    let css = format!("{CSS}{css}");
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(&css));
    let font = Font::load(FONT_PATH).expect("should load bundled test font");
    let fonts = FontCollection::new(vec![font]);
    paginate_document(&dom, &styles, &fonts, &PageSettings::default())
}

/// The first table on `page`.
fn table(page: &Page) -> (&LaidOutBox, &LaidOutTable) {
    fn find(boxes: &[LaidOutBox]) -> Option<(&LaidOutBox, &LaidOutTable)> {
        boxes.iter().find_map(|b| match &b.content {
            LaidOutContent::Table(table) => Some((b, table)),
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => find(children),
            _ => None,
        })
    }
    find(&page.boxes).expect("a table on the page")
}

/// The left, top, width and height of the border box of `b`.
fn border_box(b: &LaidOutBox) -> [f32; 4] {
    let r = b.layout.border_box();
    [r.x, r.y, r.width, r.height]
}

#[track_caller]
fn assert_close<const N: usize>(actual: &[[f32; N]], expected: &[[f32; N]]) {
    let close = actual.len() == expected.len()
        && actual
            .iter()
            .flatten()
            .zip(expected.iter().flatten())
            .all(|(a, e)| (a - e).abs() < 0.02);
    assert!(close, "{actual:?}\nrather than\n{expected:?}");
}

const TWO_BY_TWO: &str =
    "<table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>";

#[test]
fn the_width_of_a_table_includes_its_borders() {
    for collapse in ["separate", "collapse"] {
        for (width, expected) in [("300px", 300.0), ("50%", 250.0)] {
            let pages = render(
                &format!("<main>{TWO_BY_TWO}</main>"),
                &format!(
                    "main {{ width: 500px }} table {{ border-collapse: {collapse}; \
                     width: {width}; border: 10px solid; padding: 0 }} td {{ width: auto }}"
                ),
            );
            let (b, _) = table(&pages[0]);
            assert_close(&[[border_box(b)[2]]], &[[expected]]);
        }
    }
    // That is only so for `<table>`: any other element keeps `box-sizing: content-box`.
    let pages = render(
        "<div class=t><div class=c>a</div></div>",
        ".t { display: table; width: 300px; border: 10px solid } .c { display: table-cell }",
    );
    assert_close(&[[border_box(table(&pages[0]).0)[2]]], &[[320.0]]);
}
