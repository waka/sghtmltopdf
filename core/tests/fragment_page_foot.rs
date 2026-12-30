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

/// The rectangles the background of a box with `count` paragraphs is painted in, page by page:
/// x, y from the bottom of the paper, width and height. The paper is 700px high, with page
/// margins of 50px above and below the content.
fn painted_backgrounds(mode: Mode, count: usize) -> Vec<Vec<[f32; 4]>> {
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
        paragraphs(count),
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
        assert_eq!(painted_backgrounds(mode, 9), expected, "{mode:?}");
        // The fifth paragraph fits the page, but not with its margin and the border below.
        assert_eq!(
            painted_backgrounds(mode, 5)[..2],
            [
                vec![[0.0, 50.0, 400.0, 600.0]],
                vec![[0.0, 524.0, 400.0, 126.0]]
            ],
            "{mode:?}"
        );
    }
}

/// For the tests of the bottom edge of a box. `.fill` puts the box where all of its content fits
/// the page, but not the 24px or so of padding and border below that.
const EDGE_CSS: &str = ".box { border: 4px solid; padding-bottom: 20px } .plain p { margin: 0; \
                        height: 100px } table { border-spacing: 0 } td { padding: 0; height: 100px }";

fn fill(height: u32) -> String {
    format!(r#"<div style="height: {height}px"></div>"#)
}

/// `fragments` with [`EDGE_CSS`].
fn edge_fragments(class: &str, body: &str) -> Vec<(usize, f32, f32)> {
    fragments(
        class,
        &format!(r#"<div class="plain">{body}</div>"#),
        EDGE_CSS,
    )
}

// The page cannot break between the last thing in a box and the bottom padding and border below
// it (CSS Fragmentation 3 section 4.1), so when those do not fit, the break comes before that
// last thing. The positions in these tests are also Chrome's.

#[test]
fn the_last_child_moves_on_when_its_margin_and_the_border_below_do_not_fit() {
    let html = format!(
        r#"<div class="b">{}</div><p class="next"></p>"#,
        paragraphs(5)
    );
    let css = ".b { border: 4px solid }";
    assert_eq!(
        fragments("b", &html, css),
        [(0, 0.0, 600.0), (1, 0.0, 129.0)]
    );
    assert_eq!(fragments("next", &html, css), [(1, 129.0, 209.0)]);

    // An item of a column flex container as well.
    let css = ".b { border: 4px solid; display: flex; flex-direction: column }";
    assert_eq!(
        fragments("b", &html, css),
        [(0, 0.0, 600.0), (1, 0.0, 129.0)]
    );
}

#[test]
fn the_last_child_moves_on_when_the_padding_below_does_not_fit() {
    let html = format!(r#"{}<div class="box">{}</div>"#, fill(80), paragraphs(5));
    assert_eq!(
        edge_fragments("box", &html),
        [(0, 80.0, 600.0), (1, 0.0, 124.0)]
    );
    // With 24px less above it, everything fits exactly.
    let html = format!(r#"{}<div class="box">{}</div>"#, fill(72), paragraphs(5));
    assert_eq!(edge_fragments("box", &html), [(0, 72.0, 600.0)]);
}

#[test]
fn the_edges_of_nested_boxes_add_up() {
    let html = format!(
        r#"{}<div class="box outer"><div class="box inner">{}</div></div>"#,
        fill(75),
        paragraphs(5)
    );
    assert_eq!(
        edge_fragments("outer", &html),
        [(0, 75.0, 600.0), (1, 0.0, 148.0)]
    );
    assert_eq!(
        edge_fragments("inner", &html),
        [(0, 79.0, 600.0), (1, 0.0, 124.0)]
    );
}

#[test]
fn the_last_lines_move_on_with_the_edge_of_their_box() {
    // `widows` takes two of the 25 lines of 20px.
    let lines = vec!["x"; 25].join("<br>");
    for content in [lines.clone(), format!("<article>{lines}</article>")] {
        let html = format!(r#"{}<div class="box">{content}</div>"#, fill(80));
        assert_eq!(
            edge_fragments("box", &html),
            [(0, 80.0, 600.0), (1, 0.0, 64.0)]
        );
    }
}

#[test]
fn a_box_that_cannot_break_inside_moves_on_whole() {
    let html = format!(r#"{}<div class="box">{}</div>"#, fill(480), paragraphs(1));
    assert_eq!(edge_fragments("box", &html), [(1, 0.0, 128.0)]);

    // Nor can it break inside a single row.
    for row in [
        "<table><thead><tr><td></td></tr></thead></table>",
        "<table><tr><td></td></tr></table>",
        r#"<div style="display: grid"><p></p></div>"#,
        r#"<div style="display: flex"><p></p></div>"#,
    ] {
        let html = format!(r#"{}<div class="box">{row}</div>"#, fill(480));
        assert_eq!(edge_fragments("box", &html), [(1, 0.0, 128.0)], "{row}");
    }

    // A heading kept with the box goes with it.
    let html = format!(
        r#"{}<div class="head" style="height: 20px; break-after: avoid"></div><div class="box">{}</div>"#,
        fill(460),
        paragraphs(1)
    );
    assert_eq!(edge_fragments("head", &html), [(1, 0.0, 20.0)]);
    assert_eq!(edge_fragments("box", &html), [(1, 20.0, 148.0)]);
}

#[test]
fn children_kept_together_move_on_together() {
    let html = format!(
        r#"{}<div class="box">{}<p style="break-before: avoid"></p></div>"#,
        fill(80),
        paragraphs(4)
    );
    assert_eq!(
        edge_fragments("box", &html),
        [(0, 80.0, 600.0), (1, 0.0, 224.0)]
    );
}

#[test]
fn the_last_row_moves_on_with_the_edge_below_it() {
    let rows = "<tr><td></td></tr>".repeat(5);
    let html = format!(
        r#"{}<div class="box"><table>{rows}</table></div>"#,
        fill(80)
    );
    assert_eq!(
        edge_fragments("box", &html),
        [(0, 80.0, 600.0), (1, 0.0, 124.0)]
    );

    // The edge of the table or grid itself.
    let table = format!(r#"<table class="box">{rows}</table>"#);
    let grid = format!(
        r#"<div class="box" style="display: grid">{}</div>"#,
        paragraphs(5)
    );
    for container in [table, grid] {
        let boxes = edge_fragments("box", &format!("{}{container}", fill(80)));
        assert_eq!(boxes.len(), 2, "{boxes:?}");
        assert!(boxes[0].2 <= 600.0, "{boxes:?}");
        assert_eq!(boxes[1], (1, 0.0, 124.0));
    }
}

/// Moving the last child gains nothing when it does not fit a page with the edge either.
#[test]
fn a_child_that_fits_no_page_with_the_edge_below_it_stays() {
    let html = r#"<div class="box"><p class="p" style="height: 590px"></p></div>"#;
    assert_eq!(edge_fragments("p", html), [(0, 4.0, 594.0)]);
}

/// The padding of a box that paints nothing shows nowhere, so it may cross the page foot.
#[test]
fn the_padding_of_an_undecorated_box_moves_nothing() {
    let html = format!(
        r#"{}<div style="padding-bottom: 20px"><p class="p"></p></div>"#,
        fill(490)
    );
    assert_eq!(edge_fragments("p", &html), [(0, 490.0, 590.0)]);
}

// When the first thing in a box does not fit below what precedes the box, the whole box starts on
// the next page: the page cannot break between the top border and padding and that first thing
// (CSS Fragmentation 3 section 4.1). The positions are also Chrome's, except where noted.

/// The fragments of `class` in `body` below a block of `height`.
fn fragments_below(height: u32, class: &str, body: &str, css: &str) -> Vec<(usize, f32, f32)> {
    let css = format!(
        ".plain p {{ margin: 0; height: 100px }} .top {{ border: 4px solid }} \
         table {{ border-spacing: 0 }} td {{ padding: 0; height: 100px }} {css}"
    );
    let html = format!(r#"<div class="plain">{}{body}</div>"#, fill(height));
    fragments(class, &html, &css)
}

#[test]
fn a_box_whose_first_child_does_not_fit_starts_on_the_next_page() {
    let html = format!(r#"<div class="top">{}</div>"#, paragraphs(3));
    assert_eq!(fragments_below(520, "top", &html, ""), [(1, 0.0, 308.0)]);
    // The first child just fits.
    assert_eq!(
        fragments_below(496, "top", &html, ""),
        [(0, 496.0, 600.0), (1, 0.0, 204.0)]
    );
    // The margin of the box meets the break, and its padding does not.
    assert_eq!(
        fragments_below(
            500,
            "top",
            &html,
            ".top { margin-top: 10px; padding-top: 20px }"
        ),
        [(1, 0.0, 328.0)]
    );
    // Nor does the margin of the child.
    let html = format!(
        r#"<div class="top"><div style="margin-top: 15px"><p></p></div>{}</div>"#,
        paragraphs(2)
    );
    assert_eq!(fragments_below(520, "top", &html, ""), [(1, 0.0, 323.0)]);
}

#[test]
fn nested_boxes_start_on_the_next_page_together() {
    let html = format!(
        r#"<div class="top outer"><div class="top inner">{}</div></div>"#,
        paragraphs(3)
    );
    assert_eq!(fragments_below(520, "outer", &html, ""), [(1, 0.0, 316.0)]);
    assert_eq!(fragments_below(520, "inner", &html, ""), [(1, 4.0, 312.0)]);
}

#[test]
fn a_box_whose_first_lines_do_not_fit_starts_on_the_next_page() {
    // One line would fit, but `orphans` asks for two.
    let html = format!(r#"<div class="top">{}</div>"#, ["x"; 6].join("<br>"));
    assert_eq!(fragments_below(570, "top", &html, ""), [(1, 0.0, 128.0)]);
}

#[test]
fn a_box_around_a_table_or_flex_items_that_do_not_fit_starts_on_the_next_page() {
    let rows = "<tr><td></td></tr>".repeat(3);
    let html = format!(r#"<div class="top"><table>{rows}</table></div>"#);
    // Chrome splits the empty cells of this table.
    assert_eq!(fragments_below(520, "top", &html, ""), [(1, 0.0, 308.0)]);

    // Chrome leaves the top border alone at the foot of the page here.
    let column = "display: flex; flex-direction: column";
    let html = format!(
        r#"<div class="top" style="{column}">{}</div>"#,
        paragraphs(7)
    );
    let expected = [(1, 0.0, 600.0), (2, 0.0, 204.0)];
    assert_eq!(fragments_below(520, "top", &html, ""), expected);
    let html = format!(
        r#"<div class="top"><div style="{column}">{}</div></div>"#,
        paragraphs(7)
    );
    assert_eq!(fragments_below(520, "top", &html, ""), expected);
}

#[test]
fn the_top_padding_of_an_undecorated_box_goes_with_its_first_child() {
    let html = r#"<div style="padding-top: 12px"><p class="p"></p><p></p><p></p></div>"#;
    assert_eq!(fragments_below(520, "p", html, ""), [(1, 12.0, 112.0)]);
}

/// A forced break before the first child is one before the box (CSS Fragmentation 3 section 3.1),
/// which keeps its margin after it (section 5.2).
#[test]
fn a_forced_break_before_the_first_child_moves_the_whole_box() {
    let html = format!(
        r#"<div class="top outer"><div class="top inner"><div style="break-before: page"><p></p></div></div>{}</div>"#,
        paragraphs(2)
    );
    assert_eq!(fragments_below(100, "outer", &html, ""), [(1, 0.0, 316.0)]);
    assert_eq!(fragments_below(100, "inner", &html, ""), [(1, 4.0, 112.0)]);
    assert_eq!(
        fragments_below(100, "outer", &html, ".outer { margin-top: 10px }"),
        [(1, 10.0, 326.0)]
    );
}

/// A float that fits stays with the top of its box.
#[test]
fn a_box_that_starts_with_a_float_stays_with_it() {
    let html = format!(
        r#"<div class="top"><div class="float" style="float: left; height: 30px; width: 20px"></div>{}</div>"#,
        paragraphs(3)
    );
    assert_eq!(
        fragments_below(520, "float", &html, ""),
        [(0, 524.0, 554.0)]
    );
    assert_eq!(
        fragments_below(520, "top", &html, ""),
        [(0, 520.0, 600.0), (1, 0.0, 304.0)]
    );
}
