//! E2E tests for `vertical-align` on table cells (top/middle/bottom/baseline).
//!
//! The same approach as `table_caption.rs`: catch regressions by going through the real
//! pipeline. The detailed coordinate checks run against the result of `layout_document` (before pagination).

use std::collections::HashMap;

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{
    build_box_tree, layout_document, paginate_document, LaidOutBox, LaidOutContent, PageSettings,
};
use sghtmltopdf::pdf::encode_pdf;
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

fn first_line_y(cell: &LaidOutBox) -> f32 {
    let LaidOutContent::Inline(lines) = &cell.content else {
        panic!("expected inline content");
    };
    lines[0].rect.y
}

#[test]
fn vertical_align_bottom_pushes_shorter_cell_content_down_end_to_end() {
    let html_src = r#"<table>
        <tr><td class="short">a</td><td class="tall">b</td></tr>
    </table>"#;
    let css = "body { margin: 0; } table { border-spacing: 0; } \
               td { vertical-align: bottom; padding: 0; } \
               .short { height: 10px; } \
               .tall { height: 80px; }";

    let (dom, laid) = layout(html_src, css);
    let mut tds = Vec::new();
    find_all_tags(&dom, dom.document(), "td", &mut tds);
    assert_eq!(tds.len(), 2);

    let short_cell = find_laid_out(&laid, tds[0]).expect("short cell not found");
    let tall_cell = find_laid_out(&laid, tds[1]).expect("tall cell not found");

    assert!(
        first_line_y(tall_cell).abs() < 0.5,
        "the tallest cell's own content should not shift"
    );
    // The 10px cell is as tall as its line, since a cell's `height` is a minimum.
    let LaidOutContent::Inline(lines) = &short_cell.content else {
        panic!("expected inline content");
    };
    let line_height = lines[0].rect.height;
    assert!(
        (first_line_y(short_cell) - (80.0 - line_height)).abs() < 0.5,
        "the shorter cell's line should end at the bottom of the row (80-{line_height}px)"
    );

    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet(css);
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let settings = PageSettings::default();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    let bytes = encode_pdf(&pages, &styles, &HashMap::new(), &fonts, &settings);
    assert!(bytes.starts_with(b"%PDF-"));
}

#[test]
fn vertical_align_baseline_aligns_mixed_font_sizes_end_to_end() {
    let html_src = r#"<table><tr><td class="small">Ay</td><td class="large">Ay</td></tr></table>"#;
    let css = "body { margin: 0; } td { vertical-align: baseline; } \
               .small { font-size: 12px; } .large { font-size: 36px; }";

    let (dom, laid) = layout(html_src, css);
    let mut tds = Vec::new();
    find_all_tags(&dom, dom.document(), "td", &mut tds);
    let small_cell = find_laid_out(&laid, tds[0]).expect("small cell not found");
    let large_cell = find_laid_out(&laid, tds[1]).expect("large cell not found");

    let fonts = test_fonts();
    let baseline_y = |cell: &LaidOutBox| {
        let LaidOutContent::Inline(lines) = &cell.content else {
            panic!("expected inline content");
        };
        let run = lines[0].runs.first().expect("cell should have text");
        let font = fonts.get(run.font_index).expect("font should be loaded");
        lines[0].rect.y + font.baseline_offset(run.font_size, lines[0].rect.height)
    };

    assert!(
        (baseline_y(small_cell) - baseline_y(large_cell)).abs() < 0.5,
        "baseline should be shared across cells with different font sizes"
    );
}

#[test]
fn cells_are_vertically_centred_by_default() {
    // The UA stylesheet's `tbody, tr { vertical-align: middle }` reaches the cells through
    // `td { vertical-align: inherit }`, as in the HTML spec and browsers.
    let html_src = r#"<table><tr><td>a</td><td>a<br>b<br>c</td></tr></table>"#;
    let css = "body { margin: 0; }";

    let (dom, laid) = layout(html_src, css);
    let mut tds = Vec::new();
    find_all_tags(&dom, dom.document(), "td", &mut tds);
    let short = find_laid_out(&laid, tds[0]).expect("short cell not found");
    let tall = find_laid_out(&laid, tds[1]).expect("tall cell not found");

    let LaidOutContent::Inline(tall_lines) = &tall.content else {
        panic!("expected inline content");
    };
    let LaidOutContent::Inline(short_lines) = &short.content else {
        panic!("expected inline content");
    };
    let short_mid = short_lines[0].rect.y + short_lines[0].rect.height / 2.0;
    let tall_mid = (tall_lines[0].rect.y
        + tall_lines.last().unwrap().rect.y
        + tall_lines.last().unwrap().rect.height)
        / 2.0;
    assert!(
        (short_mid - tall_mid).abs() < 0.5,
        "the one-line cell should sit in the middle of the row ({short_mid} vs {tall_mid})"
    );
}

#[test]
fn a_cells_vertical_align_does_not_make_its_text_line_taller() {
    // The text node directly in the cell clones the cell's `vertical-align`; it applies to the
    // cell, so the row is as tall as with `baseline`.
    let html_src = r#"<table><tr><td>a</td><td>b</td></tr></table>"#;
    let row_height = |align: &str| {
        let css = format!("body {{ margin: 0; }} td {{ vertical-align: {align}; }}");
        let (dom, laid) = layout(html_src, &css);
        let mut tds = Vec::new();
        find_all_tags(&dom, dom.document(), "td", &mut tds);
        find_laid_out(&laid, tds[0])
            .expect("cell not found")
            .layout
            .margin_box_height()
    };
    let baseline = row_height("baseline");
    for align in ["middle", "top", "bottom"] {
        assert!(
            (row_height(align) - baseline).abs() < 0.01,
            "{align}: {} vs baseline {baseline}",
            row_height(align)
        );
    }
}

#[test]
fn a_cells_generated_content_does_not_make_its_line_taller() {
    // The cell's own ::before/::after is drawn with the cell's computed style, whose
    // `vertical-align` applies to the cell, like the text directly in it.
    let html_src = r#"<table><tr><td></td><td>b</td></tr></table>"#;
    let row_height = |align: &str, pseudo: &str| {
        let css = format!(
            "body {{ margin: 0; }} td {{ vertical-align: {align}; }} \
             td:first-child::{pseudo} {{ content: \"x\"; }}"
        );
        let (dom, laid) = layout(html_src, &css);
        let mut tds = Vec::new();
        find_all_tags(&dom, dom.document(), "td", &mut tds);
        find_laid_out(&laid, tds[0])
            .expect("cell not found")
            .layout
            .margin_box_height()
    };
    for pseudo in ["before", "after"] {
        let baseline = row_height("baseline", pseudo);
        for align in ["middle", "top", "bottom"] {
            assert!(
                (row_height(align, pseudo) - baseline).abs() < 0.01,
                "::{pseudo} under {align}: {} vs baseline {baseline}",
                row_height(align, pseudo)
            );
        }
    }
}
