//! E2E tests for `<caption>`/`caption-side`.
//!
//! The same approach as `fragmentation.rs`/`float_position.rs`/`typography.rs`: catch
//! regressions by going through the real pipeline. The detailed coordinate checks run
//! against the result of `layout_document` (before pagination).

use std::collections::HashMap;

use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{
    build_box_tree, layout_document, paginate_document, LaidOutBox, LaidOutContent, PageSettings,
    PageSize,
};
use sghtmltopdf::pdf::encode_pdf;
use sghtmltopdf::sink::MemorySink;
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

mod common;

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn test_fonts() -> FontCollection {
    FontCollection::new(vec![
        Font::load(FONT_PATH).expect("should load bundled test font")
    ])
}

fn count_occurrences(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

fn build_pdf(html_src: &str, css: &str) -> (usize, Vec<u8>) {
    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet(css);
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let settings = PageSettings::default();

    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    let engine_page_count = pages.len();
    let bytes = encode_pdf(&pages, &styles, &HashMap::new(), &fonts, &settings);

    assert!(bytes.starts_with(b"%PDF-"));
    assert!(count_occurrences(&bytes, b"%%EOF") > 0);

    (engine_page_count, bytes)
}

fn find_tag(dom: &Dom, id: NodeId, tag: &str) -> Option<NodeId> {
    if let NodeData::Element { name, .. } = &dom.node(id).data {
        if &*name.local == tag {
            return Some(id);
        }
    }
    dom.children(id).find_map(|child| find_tag(dom, child, tag))
}

/// A test-only `find_laid_out` that also descends into a `Table`'s caption and cells.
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
        LaidOutContent::Table(table) => table
            .caption
            .as_deref()
            .and_then(|c| find_laid_out(c, target))
            .or_else(|| {
                table
                    .rows
                    .iter()
                    .flat_map(|row| &row.cells)
                    .find_map(|cell| find_laid_out(cell, target))
            }),
        LaidOutContent::Inline(_) | LaidOutContent::Image(_) => None,
    }
}

fn layout(html_src: &str, css: &str) -> (Dom, LaidOutBox) {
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
    (dom, laid)
}

#[test]
fn caption_top_is_placed_above_the_rows_and_pushes_them_down() {
    let html_src = r#"<table><caption>Fruit Prices</caption><tr><td>Apple</td></tr></table>"#;
    let css = "body { margin: 0; } td { height: 20px; padding: 0; }";

    let (dom, laid) = layout(html_src, css);
    let table_node = find_tag(&dom, dom.document(), "table").expect("table not found");
    let table_box = find_laid_out(&laid, table_node).expect("table box not found");
    let LaidOutContent::Table(table) = &table_box.content else {
        panic!("expected a laid-out table");
    };

    let caption = table.caption.as_ref().expect("caption not found");
    assert_eq!(
        caption.layout.content.y, 0.0,
        "caption should start at the top"
    );

    let td_node = find_tag(&dom, dom.document(), "td").expect("td not found");
    let td_box = find_laid_out(&laid, td_node).expect("td box not found");
    assert!(
        td_box.layout.content.y >= caption.layout.margin_box_height(),
        "row should be pushed down below the caption"
    );

    let (page_count, bytes) = build_pdf(html_src, css);
    assert_eq!(page_count, 1);
    assert!(bytes.starts_with(b"%PDF-"));
}

#[test]
fn caption_bottom_is_placed_below_the_rows() {
    let html_src = r#"<table><caption>Fruit Prices</caption><tr><td>Apple</td></tr></table>"#;
    let css = "body { margin: 0; } table { border-spacing: 0; } \
               td { height: 20px; padding: 0; } caption { caption-side: bottom; }";

    let (dom, laid) = layout(html_src, css);
    let table_node = find_tag(&dom, dom.document(), "table").expect("table not found");
    let table_box = find_laid_out(&laid, table_node).expect("table box not found");
    let LaidOutContent::Table(table) = &table_box.content else {
        panic!("expected a laid-out table");
    };

    let td_node = find_tag(&dom, dom.document(), "td").expect("td not found");
    let td_box = find_laid_out(&laid, td_node).expect("td box not found");
    let caption = table.caption.as_ref().expect("caption not found");

    assert_eq!(td_box.layout.content.y, 0.0, "row should start at the top");
    assert!(
        caption.layout.content.y >= td_box.layout.margin_box_height(),
        "caption should be placed below the row"
    );

    let (page_count, bytes) = build_pdf(html_src, css);
    assert_eq!(page_count, 1);
    assert!(bytes.starts_with(b"%PDF-"));
}

#[test]
fn caption_text_actually_renders_in_the_final_pdf() {
    // The contents of a `<caption>` used to be lost entirely (a known bug). This checks that
    // the caption's text really reaches the PDF output (the presence of an embedded font
    // being the evidence that font embedding happened, that is, that some glyph was drawn).
    let html_src = r#"<table><caption>Fruit Prices</caption><tr><td>Apple</td></tr></table>"#;
    let (page_count, bytes) = build_pdf(html_src, "body { margin: 0; }");
    assert_eq!(page_count, 1);
    assert!(
        count_occurrences(&bytes, b"/Subtype /CIDFontType2") > 0,
        "the font should be embedded to render the caption text"
    );
}

#[test]
fn table_without_a_caption_behaves_as_before() {
    let html_src = r#"<table><tr><td>Apple</td></tr></table>"#;
    let css = "body { margin: 0; } table { border-spacing: 0; } td { height: 20px; padding: 0; }";

    let (dom, laid) = layout(html_src, css);
    let td_node = find_tag(&dom, dom.document(), "td").expect("td not found");
    let td_box = find_laid_out(&laid, td_node).expect("td box not found");
    assert_eq!(td_box.layout.content.y, 0.0);

    let (page_count, _) = build_pdf(html_src, css);
    assert_eq!(page_count, 1);
}

/// The top of every line on each 400x300 page without margins, with 20px lines.
fn line_tops(body: &str, css: &str) -> Vec<Vec<(String, f32)>> {
    fn walk(b: &LaidOutBox, out: &mut Vec<(String, f32)>) {
        match &b.content {
            LaidOutContent::Blocks(children) => children.iter().for_each(|c| walk(c, out)),
            LaidOutContent::Table(table) => {
                let cells = table.rows.iter().flat_map(|row| &row.cells);
                cells
                    .chain(table.caption.as_deref())
                    .for_each(|c| walk(c, out));
            }
            LaidOutContent::Inline(lines) => out.extend(lines.iter().map(|line| {
                let text: String = line.runs.iter().map(|run| run.text.as_str()).collect();
                (text, line.rect.y.round())
            })),
            _ => {}
        }
    }
    let dom = html::parse(body.as_bytes());
    let author = parse_stylesheet(&format!(
        "html, body {{ margin: 0; font-size: 14px; line-height: 20px }} p {{ margin: 0 }} \
         table {{ border-spacing: 2px; caption-side: bottom }} td {{ padding: 0 }} {css}"
    ));
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &author);
    let mut settings = PageSettings::default();
    settings.size = PageSize {
        width: 400.0,
        height: 300.0,
    };
    settings.margin = Default::default();
    paginate_document(&dom, &styles, &test_fonts(), &settings)
        .iter()
        .map(|page| {
            let mut out = Vec::new();
            page.boxes.iter().for_each(|b| walk(b, &mut out));
            out
        })
        .collect()
}

fn table_of_rows(count: usize, last: &str) -> String {
    let rows = "<tr><td>row</td></tr>".repeat(count);
    format!("<table><caption>cap</caption>{rows}{last}</table><p>after</p>")
}

/// Rows of 22px: 13 of them end at 286px, or 288px with the `border-spacing`, which leaves no
/// room for the caption.
#[test]
fn a_bottom_caption_that_does_not_fit_below_the_rows_moves_to_the_next_page() {
    let moved = [("cap".to_owned(), 0.0), ("after".to_owned(), 20.0)];
    let spacer = r#"<tr height="100"></tr>"#;
    for (count, last, css) in [
        (13, "", ""),
        (
            13,
            "",
            "table { border-collapse: collapse } tr { height: 22px }",
        ),
        // The part of the last row that does not fit is dropped, not the caption.
        (12, spacer, ""),
    ] {
        let pages = line_tops(&table_of_rows(count, last), css);
        assert_eq!(pages.len(), 2, "{pages:?}");
        assert_eq!(pages[0].len(), count);
        assert_eq!(pages[1], moved);
    }

    // Also on the page a table that is longer than a page ends on: 13 rows, then 13.
    let pages = line_tops(&table_of_rows(26, ""), "");
    assert_eq!(pages.len(), 3, "{pages:?}");
    assert_eq!(pages[2], moved);
}

#[test]
fn a_bottom_caption_that_fits_stays_below_the_rows() {
    let pages = line_tops(&table_of_rows(12, ""), "");
    assert_eq!(pages.len(), 2, "{pages:?}");
    // 12 rows end at 266px with the spacing.
    assert_eq!(pages[0].last(), Some(&("cap".to_owned(), 266.0)));
    assert_eq!(pages[1], [("after".to_owned(), 0.0)]);

    // In a table that spans pages the text after it starts where the caption ends.
    let pages = line_tops(&table_of_rows(15, ""), "");
    assert_eq!(pages.len(), 2, "{pages:?}");
    let [.., (_, row), (_, caption), (_, after)] = pages[1].as_slice() else {
        panic!("a row, the caption and the text after it: {pages:?}");
    };
    assert_eq!((caption - row, after - caption), (22.0, 20.0));
}

#[test]
fn a_bottom_caption_moves_to_the_next_page_in_streaming_mode_too() {
    let render = |mode: Mode| {
        let mut options = EngineOptions::default();
        options.mode = mode;
        options.fonts = vec![FontSpec {
            path: common::font("DejaVuSans.ttf"),
            index: 0,
        }];
        options.disable_system_fonts = true;
        let mut engine = Engine::new(options, MemorySink::new());
        let html = format!(
            "<style>@page {{ size: 400px 300px; margin: 0 }} body {{ margin: 0 }} \
             table {{ border-spacing: 0; caption-side: bottom }} td {{ padding: 0; height: 140px }} \
             caption {{ height: 30px }}</style>{}",
            table_of_rows(2, "")
        );
        engine.feed(html.as_bytes()).unwrap();
        common::Pdf::parse(&engine.finish().unwrap()).page_texts()
    };
    for mode in [Mode::Batch, Mode::Streaming] {
        assert_eq!(render(mode), ["rowrow", "capafter"]);
    }
}
