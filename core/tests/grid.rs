//! E2E tests for CSS Grid (`display: grid`).
//!
//! The same approach as `flexbox.rs`: catch regressions by going through the real pipeline
//! (HTML parse, style cascade, layout, pagination, PDF encode).

use std::collections::HashMap;

use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{
    build_box_tree, layout_document, paginate_document, LaidOutBox, LaidOutContent, PageSettings,
    PageSize, Rect,
};
use sghtmltopdf::pdf::encode_pdf;
use sghtmltopdf::sink::MemorySink;
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn test_fonts() -> FontCollection {
    FontCollection::new(vec![
        Font::load(FONT_PATH).expect("should load bundled test font")
    ])
}

fn find_all_tags(dom: &Dom, id: NodeId, tag: &str, out: &mut Vec<NodeId>) {
    if let NodeData::Element { name, .. } = &dom.node(id).data {
        if &*name.local == tag {
            out.push(id);
        }
    }
    for child in dom.children(id) {
        find_all_tags(dom, child, tag, out);
    }
}

fn find_laid_out(b: &LaidOutBox, target: NodeId) -> Option<&LaidOutBox> {
    if b.node == Some(target) {
        return Some(b);
    }
    match &b.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            children.iter().find_map(|c| find_laid_out(c, target))
        }
        LaidOutContent::Grid(grid) => grid
            .rows
            .iter()
            .flat_map(|row| &row.items)
            .find_map(|item| find_laid_out(item, target)),
        _ => None,
    }
}

fn layout(html_src: &str, css: &str) -> (Dom, LaidOutBox) {
    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let fonts = test_fonts();
    let tree = build_box_tree(&dom, &styles);
    let laid = layout_document(
        &tree,
        &styles,
        &fonts,
        PageSettings::default().content_width(),
    );
    (dom, laid)
}

/// Return the content boxes of the grid items (the `<div>`s directly under `.g`) in document order.
fn item_boxes(html_src: &str, css: &str) -> Vec<Rect> {
    let (dom, laid) = layout(html_src, css);
    let mut divs = Vec::new();
    find_all_tags(&dom, dom.document(), "div", &mut divs);
    divs.iter()
        .skip(1) // the first is the grid container itself
        .filter_map(|d| find_laid_out(&laid, *d).map(|b| b.layout.content))
        .collect()
}

const THREE_ITEMS: &str =
    r#"<div class="g"><div class="a">a</div><div class="b">b</div><div class="c">c</div></div>"#;

// ===== Track definitions =====

#[test]
fn fixed_length_tracks_lay_items_side_by_side() {
    let boxes = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; grid-template-columns: 100px 200px 100px; }",
    );
    assert_eq!(boxes[0].x, 0.0);
    assert_eq!(boxes[0].width, 100.0);
    assert_eq!(boxes[1].x, 100.0);
    assert_eq!(boxes[1].width, 200.0);
    assert_eq!(boxes[2].x, 300.0);
    assert_eq!(boxes[2].width, 100.0);
}

#[test]
fn fr_units_share_the_free_space() {
    let boxes = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; width: 400px; \
         grid-template-columns: 1fr 2fr 1fr; }",
    );
    assert_eq!(boxes[0].width, 100.0);
    assert_eq!(boxes[1].width, 200.0);
    assert_eq!(boxes[2].width, 100.0);
}

#[test]
fn repeat_expands_to_the_given_count() {
    let boxes = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; width: 300px; \
         grid-template-columns: repeat(3, 1fr); }",
    );
    assert_eq!(
        boxes.iter().map(|b| b.width).collect::<Vec<_>>(),
        vec![100.0, 100.0, 100.0]
    );
}

#[test]
fn repeat_auto_fill_derives_the_column_count_from_the_container() {
    // 400px with "at least 150px" columns gives 2 columns (the third item wraps to the second row).
    let boxes = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; width: 400px; \
         grid-template-columns: repeat(auto-fill, minmax(150px, 1fr)); }",
    );
    assert_eq!(boxes[0].width, 200.0);
    assert_eq!(boxes[1].width, 200.0);
    assert_eq!(boxes[2].x, 0.0, "the third wraps to the next row");
    assert!(boxes[2].y > boxes[0].y);
}

#[test]
fn minmax_clamps_a_flexible_track() {
    let boxes = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; width: 400px; \
         grid-template-columns: minmax(250px, 1fr) 1fr; }",
    );
    assert!(
        boxes[0].width >= 250.0,
        "it must not go below minmax's lower bound: {}",
        boxes[0].width
    );
}

#[test]
fn gap_inserts_space_between_tracks() {
    let boxes = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; width: 400px; \
         grid-template-columns: 1fr 1fr; gap: 10px; }",
    );
    assert_eq!(boxes[0].width, 195.0);
    assert_eq!(boxes[1].x, 205.0);
    // The third is on the second row. row-gap applies too.
    assert!(boxes[2].y - boxes[0].y >= 10.0);
}

// ===== Placement =====

#[test]
fn grid_column_places_an_item_across_tracks() {
    let boxes = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; width: 300px; \
         grid-template-columns: repeat(3, 100px); } .a { grid-column: 1 / 3; }",
    );
    assert_eq!(boxes[0].width, 200.0, "lines 1 to 3 = two tracks");
    assert_eq!(boxes[1].x, 200.0);
}

#[test]
fn grid_column_span_syntax_is_supported() {
    let boxes = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; width: 300px; \
         grid-template-columns: repeat(3, 100px); } .a { grid-column: span 2; }",
    );
    assert_eq!(boxes[0].width, 200.0);
}

#[test]
fn grid_template_areas_place_items_by_name() {
    let boxes = item_boxes(
        THREE_ITEMS,
        r#"body { margin: 0; }
           .g { display: grid; width: 300px;
                grid-template-columns: 100px 200px;
                grid-template-areas: "a b" "c c"; }
           .a { grid-area: a; } .b { grid-area: b; } .c { grid-area: c; }"#,
    );
    assert_eq!(boxes[0].x, 0.0);
    assert_eq!(boxes[0].width, 100.0);
    assert_eq!(boxes[1].x, 100.0);
    assert_eq!(boxes[1].width, 200.0);
    // c is on the second row, spanning two columns.
    assert_eq!(boxes[2].x, 0.0);
    assert_eq!(boxes[2].width, 300.0);
    assert!(boxes[2].y > boxes[0].y);
}

#[test]
fn named_grid_lines_can_be_referenced() {
    let boxes = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; width: 300px; \
         grid-template-columns: [start] 100px [mid] 100px [end2] 100px; } \
         .a { grid-column-start: mid; }",
    );
    assert_eq!(boxes[0].x, 100.0, "it starts at the named line `mid`");
}

#[test]
fn grid_auto_flow_column_fills_columns_first() {
    let boxes = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; width: 300px; \
         grid-template-rows: 30px 30px; grid-auto-flow: column; }",
    );
    // Two stack vertically in the first column and the third goes to the top of the second.
    assert_eq!(boxes[0].x, boxes[1].x);
    assert!(boxes[1].y > boxes[0].y);
    assert!(boxes[2].x > boxes[0].x);
    assert_eq!(boxes[2].y, boxes[0].y);
}

#[test]
fn justify_items_aligns_items_in_the_inline_axis() {
    // With `justify-items: start` an item shrinks to its content width and sits at the track's left edge.
    let stretched = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; width: 300px; \
         grid-template-columns: 100px 100px 100px; }",
    );
    let started = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; width: 300px; \
         grid-template-columns: 100px 100px 100px; justify-items: start; }",
    );
    assert_eq!(stretched[0].width, 100.0, "the initial value is stretch");
    assert!(
        started[0].width < 100.0,
        "justify-items: start shrinks it to the content width: {}",
        started[0].width
    );
    assert_eq!(started[0].x, 0.0);
}

#[test]
fn justify_self_overrides_justify_items_for_one_item() {
    let boxes = item_boxes(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; width: 300px; \
         grid-template-columns: 100px 100px 100px; justify-items: start; } \
         .b { justify-self: stretch; }",
    );
    assert!(boxes[0].width < 100.0);
    assert_eq!(
        boxes[1].width, 100.0,
        "justify-self overrides it individually"
    );
}

// ===== Pagination =====

/// Collect the text from the laid-out tree.
fn collect_texts(b: &LaidOutBox, out: &mut Vec<String>) {
    match &b.content {
        LaidOutContent::Inline(lines) => {
            let text: String = lines
                .iter()
                .flat_map(|line| line.runs.iter())
                .map(|run| run.text.as_str())
                .collect();
            if !text.trim().is_empty() {
                out.push(text);
            }
        }
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            for child in children {
                collect_texts(child, out);
            }
        }
        LaidOutContent::Grid(grid) => {
            for item in grid.rows.iter().flat_map(|row| &row.items) {
                collect_texts(item, out);
            }
        }
        _ => {}
    }
}

fn paginate(html_src: &str, css: &str) -> Vec<Vec<String>> {
    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let fonts = test_fonts();
    let settings = PageSettings::default();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    pages
        .iter()
        .map(|page| {
            let mut texts = Vec::new();
            for b in &page.boxes {
                collect_texts(b, &mut texts);
            }
            texts
        })
        .collect()
}

#[test]
fn a_tall_grid_splits_across_pages_by_row() {
    let cells: String = (1..=40)
        .map(|i| format!("<div>r{i}c1</div><div>r{i}c2</div>"))
        .collect();
    let pages = paginate(
        &format!(r#"<div class="g">{cells}</div>"#),
        "body { margin: 0; } .g { display: grid; grid-template-columns: 1fr 1fr; } \
         .g > div { height: 40px; }",
    );

    assert!(
        pages.len() > 1,
        "a grid that does not fit one page is split"
    );
    let total: usize = pages.iter().map(|p| p.len()).sum();
    assert_eq!(total, 80, "not a single cell is lost in the split");
    // It is not cut mid-row (the first cell of every page is always in the first column).
    for page in &pages {
        if let Some(first) = page.first() {
            assert!(
                first.ends_with("c1"),
                "the top of a page should be the first column of a row: {first}"
            );
        }
    }
}

#[test]
fn a_grid_that_fits_stays_on_one_page() {
    let pages = paginate(
        THREE_ITEMS,
        "body { margin: 0; } .g { display: grid; grid-template-columns: 1fr 1fr 1fr; }",
    );
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].len(), 3);
}

// ===== E2E =====

#[test]
fn grid_renders_a_valid_pdf_end_to_end() {
    let html_src = r#"
        <div class="layout">
          <div class="header">header</div>
          <div class="side">side</div>
          <div class="main">main content</div>
          <div class="footer">footer</div>
        </div>"#;
    let css = r#"body { margin: 0; }
        .layout { display: grid; grid-template-columns: 120px 1fr; gap: 8px;
                  grid-template-areas: "header header" "side main" "footer footer"; }
        .header { grid-area: header; background-color: #cde; }
        .side { grid-area: side; background-color: #edc; }
        .main { grid-area: main; }
        .footer { grid-area: footer; background-color: #dec; }"#;

    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let fonts = test_fonts();
    let settings = PageSettings::default();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    let bytes = encode_pdf(&pages, &styles, &HashMap::new(), &fonts, &settings);

    assert!(bytes.starts_with(b"%PDF-"));
    assert!(bytes.windows(5).any(|w| w == b"%%EOF"));

    let mut texts = Vec::new();
    for page in &pages {
        for b in &page.boxes {
            collect_texts(b, &mut texts);
        }
    }
    assert!(texts.iter().any(|t| t.contains("header")));
    assert!(texts.iter().any(|t| t.contains("footer")));
}

// ===== Nested formatting contexts =====

/// A grid item establishes its own formatting context, so the margins of its first and last
/// children stay inside it (CSS2.1 section 8.3.1). The row is as tall as the child's margin
/// box, and the box after the grid starts below that rather than over the child.
#[test]
fn a_grid_item_keeps_its_childs_margins_inside() {
    let (dom, laid) = layout(
        r#"<div class="c"><div class="item"><h4>a</h4></div></div><p>after</p>"#,
        "body { margin: 0; } .c { display: grid; } \
         h4 { height: 20px; margin: 10px 0; } p { margin: 0; }",
    );
    let mut divs = Vec::new();
    find_all_tags(&dom, dom.document(), "div", &mut divs);
    let item = find_laid_out(&laid, divs[1]).unwrap();
    let mut h4s = Vec::new();
    find_all_tags(&dom, dom.document(), "h4", &mut h4s);
    let h4 = find_laid_out(&laid, h4s[0]).unwrap();
    let mut ps = Vec::new();
    find_all_tags(&dom, dom.document(), "p", &mut ps);
    let after = find_laid_out(&laid, ps[0]).unwrap();

    assert_eq!(item.layout.margin.top, 0.0);
    assert_eq!(item.layout.content.height, 40.0);
    assert_eq!(h4.layout.content.y, item.layout.content.y + 10.0);
    assert_eq!(after.layout.content.y, 40.0);
}

/// The inner grid container is block-level, so by default it fills the outer track's width.
/// Back when its natural width measured as 0, the track collapsed and the content overflowed
/// one word at a time.
#[test]
fn a_grid_inside_a_grid_item_fills_the_track() {
    let boxes = item_boxes(
        r#"<div class="g"><div class="item"><div class="k">key</div>
           <div class="v">a much longer description that needs room</div></div></div>"#,
        "body { margin: 0; } .g { display: grid; width: 400px; } \
         .item { display: grid; grid-template-columns: auto 1fr; gap: 10px; }",
    );

    let (item, key, value) = (boxes[0], boxes[1], boxes[2]);
    assert_eq!(item.width, 400.0, "the inner grid fills the track width");
    assert!(
        key.width > 0.0,
        "an auto column takes the content width: {key:?}"
    );
    assert!(
        (value.width - (400.0 - 10.0 - key.width)).abs() < 0.5,
        "the 1fr column takes the remaining width: key={key:?} value={value:?}"
    );
}

/// Where the tracks are decided from the content (an explicit `justify-content: flex-start`,
/// so the `auto` tracks do not grow), the inner grid's natural width becomes the column width
/// outright. This checks not just "it does not collapse" but that it really is measured.
#[test]
fn a_nested_grid_is_measured_by_its_own_columns() {
    let boxes = item_boxes(
        r#"<div class="g"><div class="item"><div class="k">key</div>
           <div class="v">value</div></div></div>"#,
        "body { margin: 0; } \
         .g { display: grid; grid-template-columns: auto; justify-content: flex-start; width: 400px; } \
         .item { display: grid; grid-template-columns: max-content max-content; gap: 10px; }",
    );

    let (item, key, value) = (boxes[0], boxes[1], boxes[2]);
    assert!(
        item.width > 0.0 && item.width < 400.0,
        "it should shrink to the content width: {item:?}"
    );
    assert!(
        (item.width - (key.width + 10.0 + value.width)).abs() < 0.5,
        "the inner two columns plus the gap make the outer column width: item={item:?} key={key:?} value={value:?}"
    );
}

/// With a table inside, the natural width comes from the sum of a row's cell widths too.
#[test]
fn a_table_inside_a_grid_item_is_measured_by_its_rows() {
    let (dom, laid) = layout(
        r#"<div class="g"><div class="item"><table><tr><td>alpha</td><td>beta</td></tr></table></div></div>"#,
        "body { margin: 0; } \
         .g { display: grid; grid-template-columns: auto; justify-content: flex-start; width: 400px; } \
         .item { }",
    );
    let mut divs = Vec::new();
    find_all_tags(&dom, dom.document(), "div", &mut divs);
    let item = find_laid_out(&laid, divs[1]).expect("item box");

    assert!(
        item.layout.content.width > 0.0 && item.layout.content.width < 400.0,
        "the column should be decided by the table's natural width: {:?}",
        item.layout.content
    );
}

/// With `justify-content`'s initial value `normal`, the `auto` tracks absorb the leftover width
/// and fill the container. Written explicitly as `flex-start` it keeps its content width and
/// sits to the left (how the slack is divided between tracks is left to taffy).
#[test]
fn auto_tracks_absorb_the_free_space_unless_justify_content_says_otherwise() {
    const HTML: &str = r#"<div class="g"><div class="a">key</div><div class="b">value</div></div>"#;
    let filled = item_boxes(
        HTML,
        "body { margin: 0; } .g { display: grid; grid-template-columns: auto auto; \
         gap: 10px; width: 400px; }",
    );
    let right_edge = filled[1].x + filled[1].width;
    assert!(
        (right_edge - 400.0).abs() < 0.5,
        "by default it fills the container: {filled:?}"
    );

    let packed = item_boxes(
        HTML,
        "body { margin: 0; } .g { display: grid; grid-template-columns: auto auto; \
         gap: 10px; width: 400px; justify-content: flex-start; }",
    );
    assert!(
        packed[1].x + packed[1].width < 200.0,
        "with flex-start it keeps the content width and sits to the left: {packed:?}"
    );
}

/// Every text line on the page as (text, in-page y, height), in document order.
fn text_lines_on_page(page: &sghtmltopdf::layout::Page) -> Vec<(String, f32, f32)> {
    fn walk(b: &LaidOutBox, out: &mut Vec<(String, f32, f32)>) {
        match &b.content {
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                for child in children {
                    walk(child, out);
                }
            }
            LaidOutContent::Grid(grid) => {
                for item in grid.rows.iter().flat_map(|row| &row.items) {
                    walk(item, out);
                }
            }
            LaidOutContent::Table(table) => {
                for cell in table.rows.iter().flat_map(|row| &row.cells) {
                    walk(cell, out);
                }
            }
            LaidOutContent::Inline(lines) => {
                for line in lines {
                    let text: String = line.runs.iter().map(|run| run.text.as_str()).collect();
                    if !text.trim().is_empty() {
                        out.push((text, line.rect.y, line.rect.height));
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for b in &page.boxes {
        walk(b, &mut out);
    }
    out
}

#[test]
fn grid_items_on_later_pages_are_placed_within_the_page() {
    // #18: in the row bands of the second and later pages, the band's own
    // coordinates were corrected to in-page ones but the items inside were
    // shifted the opposite way, landing far below the page, where nothing is
    // painted. The page count was right, but every page after the first was blank.
    let paragraphs: String = (0..150).map(|i| format!("<p>Line {i}</p>")).collect();
    let html = format!(r#"<div class="g">{paragraphs}</div>"#);
    let css = "* { margin: 0; padding: 0 } .g { display: grid; }";
    let dom = html::parse(html.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let fonts = test_fonts();
    let settings = PageSettings::default();
    let page_height = settings.content_height();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);

    assert!(pages.len() > 1, "150 paragraphs do not fit on one page");
    let mut seen = Vec::new();
    for (page_index, page) in pages.iter().enumerate() {
        let lines = text_lines_on_page(page);
        assert!(!lines.is_empty(), "page {page_index} must not be blank");
        for (text, y, height) in lines {
            assert!(
                y >= -0.01 && y + height <= page_height + 0.01,
                "{text:?} on page {page_index} is outside the page: y={y} height={height} page_height={page_height}"
            );
            seen.push(text);
        }
    }
    let expected: Vec<String> = (0..150).map(|i| format!("Line {i}")).collect();
    assert_eq!(
        seen, expected,
        "every paragraph appears exactly once, in order"
    );
}

#[test]
fn a_paginated_grid_under_collapsing_margins_stays_inside_its_pages() {
    // Only the row bands (`LaidOutGridRow`'s `top`/`bottom`) moved the opposite
    // way from their items in `shift_box_y_in_place`, so a grid inside a
    // structure where margin collapsing shifts the children ended up above the
    // top of the page (a negative y) from the second page on, losing the rows
    // there.
    let cells: String = (0..40).map(|i| format!("<div>g{i}</div>")).collect();
    let html =
        format!(r#"<div class="wrap"><div class="inner"><div class="g">{cells}</div></div></div>"#);
    let css = "* { margin: 0; padding: 0 } \
               .wrap { margin-top: 20px } \
               .inner { margin-top: 40px } \
               .g { display: grid; grid-template-columns: 1fr 1fr } \
               .g > div { height: 60px }";
    let dom = html::parse(html.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let settings = PageSettings::default();
    let page_height = settings.content_height();
    let pages = paginate_document(&dom, &styles, &test_fonts(), &settings);

    assert!(pages.len() > 1, "20 rows of 60px do not fit on one page");
    for (page_index, page) in pages.iter().enumerate() {
        let lines = text_lines_on_page(page);
        assert!(!lines.is_empty(), "page {page_index} is empty");
        for (text, y, height) in &lines {
            assert!(
                *y >= -0.01 && y + height <= page_height + 0.01,
                "{text:?} is outside page {page_index}: y={y} height={height}"
            );
        }
        let first_y = lines[0].1;
        let expected = if page_index == 0 { 40.0 } else { 0.0 };
        assert!(
            (first_y - expected).abs() < 0.01,
            "the first line of page {page_index} should be at y={expected} (the collapsed \
             top margin only counts on the first page): y={first_y}"
        );
    }
}

#[test]
fn a_grid_row_that_does_not_fit_the_rest_of_the_page_starts_on_the_next_page() {
    // Splitting a row band required the fragment to already hold a row, so the
    // first band of a grid was laid down where it was however little room was
    // left on the page, and was cut off by the page edge (blocks and flex
    // containers move on to the next page).
    let settings = PageSettings::default();
    let filler_height = settings.content_height() - 30.0;
    let html = r#"<div class="filler"></div><div class="g"><div>ga</div><div>gb</div><div>gc</div><div>gd</div></div>"#;
    let css = format!(
        "* {{ margin: 0; padding: 0 }} .filler {{ height: {filler_height}px }} \
         .g {{ display: grid; grid-template-columns: 1fr 1fr }} .g > div {{ height: 40px }}"
    );
    let dom = html::parse(html.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(&css));
    let page_height = settings.content_height();
    let pages = paginate_document(&dom, &styles, &test_fonts(), &settings);

    assert_eq!(pages.len(), 2, "the grid moves to the second page");
    assert!(
        text_lines_on_page(&pages[0]).is_empty(),
        "only 30px are left on the first page, too little for a 40px band: {:?}",
        text_lines_on_page(&pages[0])
    );
    let second = text_lines_on_page(&pages[1]);
    assert_eq!(
        second.len(),
        4,
        "two bands of four items land on the second page: {second:?}"
    );
    for (text, y, height) in &second {
        assert!(
            *y >= -0.01 && y + height <= page_height + 0.01,
            "{text:?} sticks out of the page: y={y} height={height}"
        );
    }
    assert!(
        (second[0].1 - 0.0).abs() < 0.01,
        "the second page starts at the top of the page: {:?}",
        second[0]
    );
}

/// `count` lines of text, `x1` onwards.
fn numbered_lines(count: usize) -> String {
    (1..=count).map(|i| format!("x{i}<br>")).collect()
}

/// The lines of text on each 400x300 page as (text, in-page y), checked to be inside the page.
fn small_page_lines(html: &str) -> Vec<Vec<(String, f32)>> {
    let css = "html, body { margin: 0; font-size: 14px; line-height: 20px } \
               table { border-spacing: 2px } td { padding: 0 } \
               .g { display: grid; grid-template-columns: 1fr 1fr }";
    let dom = html::parse(html.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let mut settings = PageSettings::default();
    settings.size = PageSize {
        width: 400.0,
        height: 300.0,
    };
    settings.margin = Default::default();
    let pages: Vec<_> = paginate_document(&dom, &styles, &test_fonts(), &settings)
        .iter()
        .map(text_lines_on_page)
        .collect();
    for (text, y, height) in pages.iter().flatten() {
        assert!(
            *y >= -0.01 && y + height <= 300.01,
            "{text:?} is outside its page: y={y}\n{html}"
        );
    }
    pages
        .into_iter()
        .map(|page| page.into_iter().map(|(text, y, _)| (text, y)).collect())
        .collect()
}

fn texts(page: &[(String, f32)]) -> Vec<String> {
    page.iter().map(|(text, _)| text.clone()).collect()
}

/// Lay `grid` out on 400x300 pages below a block `above`px tall, and check that it starts at
/// the top of the second page with its `count` lines, and that no line is outside its page.
/// Returns the text of the pages after that one.
fn assert_moves_to_the_second_page(above: u32, grid: &str, count: usize) -> Vec<Vec<String>> {
    let html = format!(r#"<div style="height: {above}px">above</div>{grid}"#);
    let pages = small_page_lines(&html);
    assert_eq!(pages[0].len(), 1, "only the block above: {pages:?}\n{html}");
    assert_eq!(pages[1].len(), count, "{pages:?}\n{html}");
    assert!(pages[1][0].1.abs() < 0.01, "{pages:?}\n{html}");
    pages[2..].iter().map(|page| texts(page)).collect()
}

#[test]
fn a_row_below_a_row_of_empty_items_moves_to_the_next_page() {
    // A band of height 0 took the items of the band below it as its own, which left no place
    // to break between the two.
    let tall = numbered_lines(13);
    let empty = "<div></div><div></div>";
    for (above, items, count) in [
        (200, format!("{empty}<div>{tall}</div>"), 13),
        (200, format!("{empty}{empty}<div>{tall}</div>"), 13),
        (290, format!("{empty}one line"), 1),
    ] {
        let grid = format!(r#"<div class="g">{items}</div>"#);
        let rest = assert_moves_to_the_second_page(above, &grid, count);
        assert!(rest.is_empty(), "{rest:?}");
    }
}

#[test]
fn rows_a_spanning_item_joins_move_to_the_next_page_together() {
    // The first of the two rows fits below the block, but both together do not.
    let tall = numbered_lines(14);
    let grid = format!(
        r#"<div class="g"><div style="grid-row: span 2">{tall}</div><div>r1</div><div>r2</div></div>"#
    );
    let rest = assert_moves_to_the_second_page(100, &grid, 16);
    assert!(rest.is_empty(), "{rest:?}");
}

#[test]
fn rows_an_item_spans_three_or_more_of_move_to_the_next_page_together() {
    // CSS Grid 1 section 12: a break between rows an item spans would fall inside that item,
    // which is not split there. The first two rows would fit below the block.
    let tall = numbered_lines(11);
    for (above, span, beside) in [(100, 3, 0), (150, 3, 0), (150, 3, 3), (200, 5, 5)] {
        let beside_items: String = (1..=beside).map(|i| format!("<div>r{i}</div>")).collect();
        let grid = format!(
            r#"<div class="g"><div style="grid-row: span {span}">{tall}</div>{beside_items}</div>"#
        );
        let rest = assert_moves_to_the_second_page(above, &grid, 11 + beside);
        assert!(rest.is_empty(), "{rest:?}");
    }
}

#[test]
fn the_page_still_breaks_before_and_after_the_rows_an_item_spans() {
    // One row above the three an item spans, and two below them.
    let row = |name: &str| format!(r#"<div style="grid-column: span 2">{name}</div>"#);
    let grid = |row_height: u32| {
        format!(
            r#"<div style="height: 100px">above</div><div class="g" style="grid-auto-rows: {row_height}px">{}<div style="grid-row: span 3">{}</div><div>r1</div><div>r2</div><div>r3</div>{}{}</div>"#,
            row("before"),
            numbered_lines(9),
            row("after 1"),
            row("after 2"),
        )
    };

    // The five rows from the spanned ones on are 300px together, a whole page.
    let pages = small_page_lines(&grid(60));
    assert_eq!(pages.len(), 2, "{pages:?}");
    assert_eq!(texts(&pages[0]), ["above", "before"]);
    assert_eq!(pages[1].len(), 9 + 3 + 2, "{pages:?}");
    for (name, y) in [("x1", 0.0), ("r3", 120.0), ("after 1", 180.0)] {
        let line = pages[1].iter().find(|(text, _)| text == name).unwrap();
        assert!((line.1 - y).abs() < 0.01, "{name}: {pages:?}");
    }

    // The page has room for the three spanned rows only.
    let pages = small_page_lines(&grid(80));
    assert_eq!(pages.len(), 3, "{pages:?}");
    assert_eq!(texts(&pages[0]), ["above", "before"]);
    assert_eq!(pages[1].len(), 9 + 3, "{pages:?}");
    assert_eq!(texts(&pages[2]), ["after 1", "after 2"]);
}

#[test]
fn rows_beside_an_item_spanning_more_than_a_page_are_not_lost() {
    // No page holds all the rows the sidebar spans, so keeping them together would only draw
    // the last ones below the foot of the page. That goes for 280px of rows below 30px of
    // padding too.
    for (count, padding) in [(20, 0), (40, 0), (7, 30)] {
        let rows: String = (1..=count)
            .map(|i| format!(r#"<div style="height: 40px">r{i}</div>"#))
            .collect();
        for above in [0, 100] {
            let html = format!(
                r#"<div style="height: {above}px">above</div><div class="g" style="padding-top: {padding}px"><div style="grid-row: 1 / span {count}">side</div>{rows}</div>"#
            );
            let seen: Vec<String> = small_page_lines(&html)
                .iter()
                .flat_map(|page| texts(page))
                .filter(|text| text.starts_with('r'))
                .collect();
            let expected: Vec<String> = (1..=count).map(|i| format!("r{i}")).collect();
            assert_eq!(seen, expected, "{html}");
        }
    }
}

#[test]
fn rows_of_no_height_an_item_spans_move_with_its_text() {
    // The gaps alone make room for the second item, so its six rows have no height. It starts
    // at 111 + 20 + 10 + 100 + 10 = 251px, and the 50px of its gaps go past the page foot.
    let html = r#"<div style="height: 111px">above</div><div class="g" style="grid-template-columns: 1fr; gap: 10px; padding: 10px; margin: 20px 0"><div style="grid-row: span 6">a1<br>a2<br>a3<br>a4<br>a5</div><div style="grid-row: span 6">b</div></div>after"#;
    let pages = small_page_lines(html);
    assert_eq!(pages.len(), 2, "{pages:?}");
    assert_eq!(texts(&pages[0]), ["above", "a1", "a2", "a3", "a4", "a5"]);
    assert_eq!(texts(&pages[1]), ["b", "after"]);
    assert!(pages[1][0].1.abs() < 0.01, "{pages:?}");
    // Below the 50px of gaps, the padding and the margin.
    assert!((pages[1][1].1 - 80.0).abs() < 0.01, "{pages:?}");
}

#[test]
fn a_heading_moves_with_the_rows_an_item_spans() {
    // The page may break neither after the heading nor between the rows below it.
    let html = format!(
        r#"<div style="height: 110px">above</div><div style="break-after: avoid">heading</div><div class="g"><div style="grid-row: span 3">{}</div></div>"#,
        numbered_lines(11)
    );
    let pages = small_page_lines(&html);
    assert_eq!(pages.len(), 2, "{pages:?}");
    assert_eq!(texts(&pages[0]), ["above"]);
    assert_eq!(pages[1].len(), 12, "{pages:?}");
}

#[test]
fn rows_an_item_spans_move_together_in_both_modes() {
    for mode in [Mode::Batch, Mode::Streaming] {
        let mut options = EngineOptions::default();
        options.mode = mode;
        options.fonts = vec![FontSpec {
            path: FONT_PATH.into(),
            index: 0,
        }];
        options.output.compress = false;
        let mut engine = Engine::new(options, MemorySink::new());
        let html = format!(
            r#"<style>@page {{ size: 400px 300px; margin: 0 }} body {{ margin: 0; font-size: 14px; line-height: 20px }}</style><body><div style="height: 100px">above</div><div style="display: grid"><div style="grid-row: span 3">{}</div></div></body>"#,
            numbered_lines(11)
        );
        engine.feed(html.as_bytes()).unwrap();
        let pdf = engine.finish().unwrap();
        // The lines of text drawn on each page.
        let lines: Vec<usize> = String::from_utf8_lossy(&pdf)
            .split("stream\n")
            .filter(|s| s.starts_with("0.75 0 0 0.75 0 0 cm"))
            .map(|s| s.matches("BT\n").count())
            .collect();
        assert_eq!(lines, [1, 11], "{mode:?}");
    }
}

#[test]
fn a_grid_in_a_table_row_taller_than_a_page_moves_to_the_next_page() {
    // The cell is paginated on its own, where the page looked empty above the grid.
    let tall = numbered_lines(15);
    let table = format!(
        r#"<table><tr><td><div class="g"><div style="grid-row: span 2">{tall}</div></div>after 1<br>after 2</td></tr></table>"#
    );
    let rest = assert_moves_to_the_second_page(290, &table, 15);
    assert_eq!(rest, [["after 1", "after 2"]]);
}
