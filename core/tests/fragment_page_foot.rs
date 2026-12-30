//! The part of a split box that goes on to the next page ends at the foot of its page: the
//! bottom margin of the last thing in it meets the break there and is truncated (CSS
//! Fragmentation 3 section 5.2), so it does not carry the background and the side borders into
//! the page margin.

use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{
    paginate_document, LaidOutBox, LaidOutContent, Page, PageSettings, PageSize,
};
use sghtmltopdf::sink::MemorySink;
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

/// The paragraphs start 125px apart. Below a 1px border the fifth one takes 501..581 of a 600px
/// page, so it stays there, and its margin would end at 626.
const CSS: &str = "body { margin: 0; font-size: 12px; line-height: 20px } \
                   p { height: 80px; margin: 0 0 45px } .box { border: 1px solid }";

fn paragraphs(count: usize) -> String {
    "<p>text</p>".repeat(count)
}

fn find_class(dom: &Dom, id: NodeId, class: &str) -> Option<NodeId> {
    if let NodeData::Element { attrs, .. } = &dom.node(id).data {
        if attrs
            .iter()
            .any(|a| &*a.name.local == "class" && a.value.split(' ').any(|c| c == class))
        {
            return Some(id);
        }
    }
    dom.children(id)
        .find_map(|child| find_class(dom, child, class))
}

/// The page, top and bottom of the border box of every fragment of `target`.
fn fragments_of(pages: &[Page], target: NodeId) -> Vec<(usize, f32, f32)> {
    fn walk(b: &LaidOutBox, target: NodeId, page: usize, out: &mut Vec<(usize, f32, f32)>) {
        if b.node == Some(target) {
            let rect = b.layout.border_box();
            let round = |y: f32| (y * 100.0).round() / 100.0;
            out.push((page, round(rect.y), round(rect.y + rect.height)));
        }
        match &b.content {
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                children.iter().for_each(|c| walk(c, target, page, out));
            }
            LaidOutContent::Grid(grid) => grid
                .rows
                .iter()
                .flat_map(|row| &row.items)
                .for_each(|item| walk(item, target, page, out)),
            LaidOutContent::Table(table) => table
                .rows
                .iter()
                .flat_map(|row| &row.cells)
                .for_each(|cell| walk(cell, target, page, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for (i, page) in pages.iter().enumerate() {
        page.boxes.iter().for_each(|b| walk(b, target, i, &mut out));
    }
    out
}

/// Lay `body` out on 400x600 pages with no margin, and return the fragments of the element of
/// class `class`.
fn fragments(class: &str, body: &str, css: &str) -> Vec<(usize, f32, f32)> {
    let dom = html::parse(body.as_bytes());
    let author = parse_stylesheet(&format!("{CSS} {css}"));
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &author);
    let fonts = FontCollection::new(vec![Font::load(FONT_PATH).expect("test font")]);
    let mut settings = PageSettings::default();
    settings.size = PageSize {
        width: 400.0,
        height: 600.0,
    };
    settings.margin = Default::default();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    let node = find_class(&dom, dom.document(), class).expect("the element");
    fragments_of(&pages, node)
}

#[test]
fn a_block_ends_at_the_page_foot() {
    let html = format!(r#"<div class="box">{}</div>"#, paragraphs(9));
    // The last margin meets no break, so it stays above the bottom border: 4 * 125 + 1.
    assert_eq!(
        fragments("box", &html, ""),
        [(0, 0.0, 600.0), (1, 0.0, 501.0)]
    );
}

#[test]
fn a_block_that_goes_on_after_a_forced_break_ends_at_the_page_foot() {
    // The margin before a forced break is truncated as well.
    let html = format!(
        r#"<div class="box">{}<p style="break-before: page">text</p></div>"#,
        paragraphs(5)
    );
    assert_eq!(
        fragments("box", &html, ""),
        [(0, 0.0, 600.0), (1, 0.0, 126.0)]
    );
}

#[test]
fn nested_blocks_end_at_the_page_foot() {
    let html = format!(
        r#"<div class="box outer"><div><div class="box inner">{}</div></div></div>"#,
        paragraphs(9)
    );
    assert_eq!(
        fragments("outer", &html, ""),
        [(0, 0.0, 600.0), (1, 0.0, 502.0)]
    );
    assert_eq!(
        fragments("inner", &html, ""),
        [(0, 1.0, 600.0), (1, 0.0, 501.0)]
    );
}

#[test]
fn a_column_flex_container_ends_at_the_page_foot() {
    let html = format!(r#"<div class="box">{}</div>"#, paragraphs(9));
    assert_eq!(
        fragments(
            "box",
            &html,
            ".box { display: flex; flex-direction: column }"
        ),
        [(0, 0.0, 600.0), (1, 0.0, 501.0)]
    );
}

/// The margin of a grid item is part of its row, which moves to the next page whole.
#[test]
fn a_grid_stays_above_the_page_foot() {
    let html = format!(
        r#"<div class="box outer"><div class="box grid">{}</div></div>"#,
        paragraphs(9)
    );
    let css = ".grid { display: grid }";
    let grid = fragments("grid", &html, css);
    assert_eq!(grid.len(), 3, "{grid:?}");
    assert!(
        grid.iter().all(|&(_, _, bottom)| bottom <= 600.0),
        "{grid:?}"
    );

    let outer = fragments("outer", &html, css);
    assert_eq!(outer[..2], [(0, 0.0, 600.0), (1, 0.0, 600.0)]);
    assert!(outer[2].2 <= 600.0, "{outer:?}");
}

#[test]
fn a_block_split_in_a_table_cell_or_a_grid_item_ends_at_the_page_foot() {
    let block = format!(r#"<div class="box">{}</div>"#, paragraphs(9));
    let css = "table { border-spacing: 0 } td { padding: 0 } .cell { background: #eee }";

    let table = format!(r#"<table><tr><td class="cell">{block}</td></tr></table>"#);
    assert_eq!(fragments("cell", &table, css)[0], (0, 0.0, 600.0));
    assert_eq!(
        fragments("box", &table, css),
        [(0, 0.0, 600.0), (1, 0.0, 501.0)]
    );

    // An item whose content overflows it is split in the same way.
    let grid = format!(
        r#"<div style="display: grid; grid-template-rows: 50px"><div style="height: 50px">{block}</div></div>"#
    );
    assert_eq!(
        fragments("box", &grid, css),
        [(0, 0.0, 600.0), (1, 0.0, 501.0)]
    );
}

/// Content inside a fragment that carries an `opacity` counts without its margins too, on the
/// pages the faded box reaches and on those only its overflow does.
#[test]
fn a_block_around_a_faded_box_ends_at_the_page_foot() {
    for height in ["auto", "50px"] {
        let html = format!(
            r#"<div class="box outer"><div style="opacity: 0.5; height: {height}">{}</div>{}</div>"#,
            paragraphs(10),
            paragraphs(1)
        );
        assert_eq!(
            fragments("outer", &html, ""),
            [(0, 0.0, 600.0), (1, 0.0, 600.0), (2, 0.0, 126.0)],
            "height: {height}"
        );
    }
}

/// With no bottom border or padding, the margin of the last child collapses through the bottom of
/// the box (CSS 2.1 section 8.3.1) and is no part of it, on the last page either.
#[test]
fn a_margin_that_collapses_through_the_box_is_not_part_of_its_last_fragment() {
    let html = format!(r#"<div class="plain">{}</div>"#, paragraphs(10));
    assert_eq!(
        fragments("plain", &html, ".plain { background: #eee }"),
        [(0, 0.0, 600.0), (1, 0.0, 580.0)]
    );
}

/// Only the margin is left out: a box still goes around a child taller than the page, as in
/// Chrome.
#[test]
fn a_child_taller_than_the_page_is_still_enclosed() {
    let html = format!(
        r#"<div class="tall"><div style="height: 700px; margin-bottom: 45px"></div>{}</div>"#,
        paragraphs(1)
    );
    assert_eq!(
        fragments("tall", &html, ".tall { background: #eee }"),
        [(0, 0.0, 700.0), (1, 0.0, 80.0)]
    );
}

/// The rectangles the background of a box split over two pages is painted in, page by page:
/// x, y from the bottom of the paper, width and height. The paper is 700px high, with page
/// margins of 50px above and below the content.
fn painted_backgrounds(mode: Mode) -> Vec<Vec<[f32; 4]>> {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.fonts = vec![FontSpec {
        path: FONT_PATH.into(),
        index: 0,
    }];
    options.output.compress = false;
    let mut engine = Engine::new(options, MemorySink::new());
    let html = format!(
        "<style>@page {{ size: 400px 700px; margin: 50px 0 }} {CSS} \
         .box {{ background: #cc0000 }}</style><body><div class=\"box\">{}</div>{}</body>",
        paragraphs(9),
        paragraphs(9)
    );
    engine.feed(html.as_bytes()).unwrap();
    let pdf = engine.finish().unwrap();
    String::from_utf8_lossy(&pdf)
        .split("stream\n")
        .filter(|s| s.starts_with("0.75 0 0 0.75 "))
        .map(|page| {
            page.split("0.8 0 0 rg\n")
                .skip(1)
                .map(|fill| {
                    let rect = fill.lines().next().unwrap();
                    let numbers: Vec<f32> = rect
                        .split(' ')
                        .take(4)
                        .map(|n| n.parse().expect("a rectangle"))
                        .collect();
                    numbers.try_into().unwrap()
                })
                .collect()
        })
        .collect()
}

#[test]
fn the_background_stops_at_the_page_foot_in_batch_and_streaming() {
    let expected = [
        vec![[0.0, 50.0, 400.0, 600.0]],
        vec![[0.0, 149.0, 400.0, 501.0]],
        vec![],
        vec![],
    ];
    for mode in [Mode::Batch, Mode::Streaming] {
        assert_eq!(painted_backgrounds(mode), expected, "{mode:?}");
    }
}
