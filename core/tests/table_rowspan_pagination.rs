//! E2E tests for `rowspan` cells that cross a page break (#234).
//!
//! What such a cell holds has to be seen, whatever its `vertical-align`: a short label within
//! the part of the cell on its first page, longer content going on from page to page. The cell's
//! background and borders are drawn on every page its rows reach, sliced at the breaks (CSS
//! Fragmentation 3, 5.4, `box-decoration-break: slice`), and the rows below stay below it.

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{
    paginate_document, EdgeSizes, LaidOutBox, LaidOutContent, Page, PageSettings, PageSize,
    TableSection,
};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");
const PAGE_HEIGHT: f32 = 300.0;
/// 20px lines, and cells as tall as what they hold.
const CSS: &str = "html, body { margin: 0; font-size: 12px; line-height: 20px } \
                   table { border-spacing: 0 } td, th { padding: 0 } p { margin: 0 }";

fn paginate_with(html_src: &str, css: &str, settings: &PageSettings) -> Vec<Page> {
    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let fonts = FontCollection::new(vec![Font::load(FONT_PATH).expect("test font")]);
    paginate_document(&dom, &styles, &fonts, settings)
}

/// Paginate on 400x300 pages without margins.
fn paginate(html_src: &str) -> Vec<Page> {
    let mut settings = PageSettings::default();
    settings.size = PageSize {
        width: 400.0,
        height: PAGE_HEIGHT,
    };
    settings.margin = EdgeSizes::default();
    paginate_with(html_src, CSS, &settings)
}

/// A line of text on a page, with the top and bottom of the outermost body cell it is in.
#[derive(Debug, Clone)]
struct Line {
    page: usize,
    text: String,
    top: f32,
    bottom: f32,
    cell: Option<(f32, f32)>,
}

fn lines(pages: &[Page]) -> Vec<Line> {
    fn walk(page: usize, b: &LaidOutBox, cell: Option<(f32, f32)>, out: &mut Vec<Line>) {
        match &b.content {
            LaidOutContent::Inline(lines) => {
                for line in lines {
                    let text: String = line.runs.iter().map(|r| r.text.as_str()).collect();
                    if !text.trim().is_empty() {
                        out.push(Line {
                            page,
                            text: text.trim().to_owned(),
                            top: line.rect.y,
                            bottom: line.rect.y + line.rect.height,
                            cell,
                        });
                    }
                }
            }
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                children.iter().for_each(|c| walk(page, c, cell, out));
            }
            LaidOutContent::Table(table) => {
                for row in &table.rows {
                    for c in &row.cells {
                        let rect = c.layout.border_box();
                        let own = (row.section != TableSection::Head)
                            .then_some((rect.y, rect.y + rect.height));
                        walk(page, c, cell.or(own), out);
                    }
                }
            }
            LaidOutContent::Grid(_) | LaidOutContent::Image(_) => {}
        }
    }
    let mut out = Vec::new();
    for (i, page) in pages.iter().enumerate() {
        page.boxes.iter().for_each(|b| walk(i, b, None, &mut out));
    }
    out
}

/// The only line with this text.
#[track_caller]
fn line(pages: &[Page], text: &str) -> Line {
    let found: Vec<Line> = lines(pages)
        .into_iter()
        .filter(|l| l.text == text)
        .collect();
    assert_eq!(found.len(), 1, "{text:?} is drawn once: {found:?}");
    found[0].clone()
}

/// The lines `T1`..`Tcount`, asserting each is drawn once, in order, within its page and within
/// its cell there.
#[track_caller]
fn assert_text_intact(pages: &[Page], count: usize) -> Vec<Line> {
    let found: Vec<Line> = lines(pages)
        .into_iter()
        .filter(|l| l.text.starts_with('T'))
        .collect();
    let texts: Vec<&str> = found.iter().map(|l| l.text.as_str()).collect();
    let expected: Vec<String> = (1..=count).map(|i| format!("T{i}")).collect();
    assert_eq!(texts, expected, "every line is drawn once, in order");
    for l in &found {
        let (top, bottom) = l.cell.expect("the line is in a cell");
        let (top, bottom) = (top.max(0.0), bottom.min(PAGE_HEIGHT));
        assert!(
            l.top >= top - 0.01 && l.bottom <= bottom + 0.01,
            "{l:?} is outside its cell or page"
        );
    }
    for pair in found.windows(2) {
        assert!(
            pair[0].page < pair[1].page || pair[0].bottom <= pair[1].top + 0.01,
            "{pair:?} overlap or are out of order"
        );
    }
    found
}

/// `T1<br>T2<br>..`, `count` lines of 20px.
fn text(count: usize) -> String {
    (1..=count)
        .map(|i| format!("T{i}"))
        .collect::<Vec<_>>()
        .join("<br>")
}

/// A table of `rows` rows of `height`px, whose first cell (`attrs`, `content`) spans them all.
fn group(attrs: &str, content: &str, rows: usize, height: u32) -> String {
    let others: String = (2..=rows)
        .map(|i| format!(r#"<tr><td style="height:{height}px">r{i}</td></tr>"#))
        .collect();
    format!(
        r#"<table><tr><td rowspan="{rows}" {attrs}>{content}</td>
           <td style="height:{height}px">r1</td></tr>{others}</table>"#
    )
}

/// The border box (top, bottom) and the top and bottom border widths of the spanning cell on
/// each page: the cell at the left edge of the page.
fn spanning_cell_parts(pages: &[Page]) -> Vec<Vec<(f32, f32, f32, f32)>> {
    fn walk(b: &LaidOutBox, out: &mut Vec<(f32, f32, f32, f32)>) {
        match &b.content {
            LaidOutContent::Blocks(children) => children.iter().for_each(|c| walk(c, out)),
            LaidOutContent::Table(table) => {
                for c in table.rows.iter().flat_map(|row| &row.cells) {
                    let rect = c.layout.border_box();
                    if rect.x < 0.5 {
                        let border = c.layout.border;
                        out.push((rect.y, rect.y + rect.height, border.top, border.bottom));
                    }
                }
            }
            _ => {}
        }
    }
    pages
        .iter()
        .map(|page| {
            let mut out = Vec::new();
            page.boxes.iter().for_each(|b| walk(b, &mut out));
            out
        })
        .collect()
}

// ===== A short label =====

#[test]
fn a_label_is_seen_on_the_first_page_whatever_its_vertical_align() {
    // The issue's own document: 60 rows of 40px on A4 with 20mm margins, three pages.
    let others: String = (2..=60)
        .map(|i| format!("<tr><td>r{i}</td></tr>"))
        .collect();
    let html = format!(r#"<table><tr><td rowspan="60">GROUP</td><td>r1</td></tr>{others}</table>"#);
    let settings = PageSettings::default();
    for align in ["", "top", "middle", "bottom", "baseline"] {
        let css = match align {
            "" => "td { height: 40px }".to_owned(),
            _ => format!("td {{ height: 40px; vertical-align: {align} }}"),
        };
        let pages = paginate_with(&html, &css, &settings);
        assert_eq!(pages.len(), 3, "{align:?}");
        let label = line(&pages, "GROUP");
        assert_eq!(label.page, 0, "{align:?}: {label:?}");
        assert!(
            label.top >= 0.0 && label.bottom <= settings.content_height(),
            "{align:?}: {label:?}"
        );
    }
}

#[test]
fn a_label_is_aligned_within_the_part_of_the_cell_on_its_first_page() {
    // Seven of the 40px rows fit on a page, so that part is 280px high and the label 20px.
    for (align, top) in [("top", 0.0), ("middle", 130.0), ("bottom", 260.0)] {
        let pages = paginate(&group(
            &format!(r#"style="vertical-align:{align}""#),
            "GROUP",
            20,
            40,
        ));
        let label = line(&pages, "GROUP");
        assert_eq!(label.page, 0, "{align}");
        assert!((label.top - top).abs() < 0.01, "{align}: {label:?}");
    }
}

#[test]
fn a_group_that_fits_a_page_keeps_its_label_centred_in_all_of_it() {
    // Six rows of 40px below 100px do not fit on the first page, but do on the second.
    let pages = paginate(&format!(
        r#"<div style="height:100px"></div>{}"#,
        group("", "GROUP", 6, 40)
    ));
    let label = line(&pages, "GROUP");
    assert_eq!((label.page, label.top), (1, 110.0));
    assert_eq!(line(&pages, "r6").page, 1);
}

// ===== Content longer than the first part =====

#[test]
fn long_content_goes_on_from_page_to_page() {
    for align in ["top", "middle", "bottom"] {
        let pages = paginate(&group(
            &format!(r#"style="vertical-align:{align}""#),
            &text(30),
            20,
            40,
        ));
        assert_eq!(pages.len(), 3);
        let found = assert_text_intact(&pages, 30);
        // It starts at the top, and the 280px part on the first page holds 14 lines.
        assert_eq!((found[0].page, found[0].top), (0, 0.0), "{align}");
        assert_eq!((found[13].page, found[14].page), (0, 1), "{align}");
        assert_eq!(found[14].top, 0.0, "{align}");
    }
}

#[test]
fn long_content_goes_on_below_the_repeated_head() {
    let rows: String = (2..=20)
        .map(|i| format!(r#"<tr><td style="height:40px">r{i}</td></tr>"#))
        .collect();
    let pages = paginate(&format!(
        r#"<table><thead><tr><th>H1</th><th>H2</th></tr></thead><tbody>
           <tr><td rowspan="20">{}</td><td style="height:40px">r1</td></tr>{rows}</tbody></table>"#,
        text(20)
    ));
    // Seven rows of 40px fit below the 20px head: 14 lines.
    let found = assert_text_intact(&pages, 20);
    assert_eq!((found[0].page, found[0].top), (0, 20.0));
    assert_eq!((found[14].page, found[14].top), (1, 20.0));
}

#[test]
fn blocks_nested_tables_and_unbreakable_blocks_in_the_cell_go_on_too() {
    let paragraphs: String = (1..=30).map(|i| format!("<p>T{i}</p>")).collect();
    let rows: String = (1..=30)
        .map(|i| format!("<tr><td>T{i}</td></tr>"))
        .collect();
    let blocks: String = (0..10)
        .map(|b| {
            let lines: String = (1..=3).map(|i| format!("<p>T{}</p>", b * 3 + i)).collect();
            format!(r#"<div style="break-inside:avoid">{lines}</div>"#)
        })
        .collect();
    for content in [
        paragraphs.clone(),
        format!(r#"<div style="border:1px solid;padding:3px">{paragraphs}</div>"#),
        format!("<table>{rows}</table>"),
        blocks,
    ] {
        assert_text_intact(&paginate(&group("", &content, 20, 40)), 30);
    }
}

#[test]
fn a_cell_that_spans_only_rows_without_cells_is_split_too() {
    // 800px of text over three rows with nothing else in them.
    let pages = paginate(&format!(
        r#"<table><tr><td rowspan="3">{}</td></tr><tr></tr><tr></tr></table><p>after</p>"#,
        text(40)
    ));
    let last = assert_text_intact(&pages, 40).pop().unwrap();
    let after = line(&pages, "after");
    assert!(
        (after.page, after.top) >= (last.page, last.bottom - 0.01),
        "{after:?} is below {last:?}"
    );
}

#[test]
fn a_line_is_not_put_in_a_part_too_short_for_it() {
    // The two rows share 610px, so the first one ends 5px down the second page, and the second
    // one, which fits on a page, starts on the third.
    let pages = paginate(&format!(
        r#"<table><tr><td rowspan="2" style="height:610px">{}</td><td>a</td></tr>
           <tr><td>b</td></tr></table>"#,
        text(25)
    ));
    let found = assert_text_intact(&pages, 25);
    assert_eq!((found[14].page, found[15].page), (0, 2));
}

// ===== The rows =====

#[test]
fn the_last_row_grows_to_hold_what_the_breaks_moved_down() {
    // 320px of text over eleven rows, which makes them a little over 29px high each.
    let rows: String = (2..=11)
        .map(|i| format!(r#"<tr><td style="height:29px">r{i}</td></tr>"#))
        .collect();
    let pages = paginate(&format!(
        r#"<table><tr><td rowspan="11">{}</td><td style="height:29px">r1</td></tr>{rows}
           <tr><td>x</td><td>next</td></tr></table><p>after</p>"#,
        text(16)
    ));
    // Ten rows fit on the first page: 291px, or 14 lines. That leaves two lines, 40px, for the
    // last row.
    let found = assert_text_intact(&pages, 16);
    assert_eq!((found[13].page, found[14].page), (0, 1));
    assert_eq!((found[15].top, found[15].bottom), (20.0, 40.0));
    assert_eq!(line(&pages, "next").top, 40.0);
    assert_eq!(line(&pages, "after").top, 60.0);
}

#[test]
fn rows_taller_than_a_page_split_beside_and_below_a_spanning_cell() {
    // The text is in the cell beside the spanning one...
    let pages = paginate(&format!(
        r#"<table><tr><td rowspan="2">GROUP</td><td>{}</td></tr><tr><td>b</td></tr></table>"#,
        text(25)
    ));
    assert_text_intact(&pages, 25);
    assert_eq!(line(&pages, "GROUP").page, 0);
    // The 500px row ends 200px down the second page, and the row below it follows.
    assert_eq!((line(&pages, "b").page, line(&pages, "b").top), (1, 200.0));

    // ...or in the spanning cell, which makes both of its rows taller than a page.
    let pages = paginate(&format!(
        r#"<table><tr><td rowspan="2">{}</td><td>a</td></tr><tr><td>b</td></tr></table>"#,
        text(70)
    ));
    assert_text_intact(&pages, 70);
    line(&pages, "a");
    line(&pages, "b");
}

#[test]
fn a_nested_table_moved_down_in_a_row_taller_than_a_page_is_not_lost() {
    // `vertical-align` puts the nested table below the first page.
    for align in ["middle", "bottom"] {
        let pages = paginate(&format!(
            r#"<table><tr><td>{}</td><td style="vertical-align:{align}">
               <table><tr><td>nested</td></tr></table></td></tr></table>"#,
            text(40)
        ));
        assert_text_intact(&pages, 40);
        let nested = line(&pages, "nested");
        assert!(
            nested.top >= 0.0 && nested.bottom <= PAGE_HEIGHT,
            "{align}: {nested:?}"
        );
    }
}

// ===== The box of the cell =====

#[test]
fn the_cell_is_drawn_on_every_page_its_rows_reach_and_ends_with_them() {
    let pages = paginate(&group(
        r#"style="background:#fc0;border:3px solid red""#,
        "GROUP",
        20,
        40,
    ));
    // Seven rows of 40px per page, then six. The border is open at the page breaks.
    assert_eq!(
        spanning_cell_parts(&pages),
        [
            vec![(0.0, 280.0, 3.0, 0.0)],
            vec![(0.0, 280.0, 0.0, 0.0)],
            vec![(0.0, 240.0, 0.0, 3.0)],
        ]
    );
}

/// Rows of 40px in two columns, whose first column holds cells of `spans` rows, the first cell
/// with a 3px border.
fn groups(spans: &[usize], head: &str) -> String {
    let mut rows = String::new();
    for (group, &span) in spans.iter().enumerate() {
        let border = if group == 0 { "border:3px solid" } else { "" };
        for i in 0..span {
            let cell = match i {
                0 => format!(r#"<td rowspan="{span}" style="padding:0;{border}">G{group}</td>"#),
                _ => String::new(),
            };
            rows += &format!(r#"<tr>{cell}<td style="height:40px">r</td></tr>"#);
        }
    }
    format!("<table>{head}<tbody>{rows}</tbody></table>")
}

#[test]
fn the_cell_ends_with_its_own_last_row_when_rows_follow_it_on_the_page() {
    // Seven rows of 40px fit on a page, so three rows of the first cell are on the second one,
    // with two rows below them.
    assert_eq!(
        spanning_cell_parts(&paginate(&groups(&[10, 1, 1], ""))),
        [
            vec![(0.0, 280.0, 3.0, 0.0)],
            vec![
                (0.0, 120.0, 0.0, 3.0),
                (120.0, 160.0, 0.0, 0.0),
                (160.0, 200.0, 0.0, 0.0)
            ],
        ]
    );
    // The same where the cell ends with the first row of the page, and a cell that spans rows
    // itself follows it.
    assert_eq!(
        spanning_cell_parts(&paginate(&groups(&[8, 3], ""))),
        [
            vec![(0.0, 280.0, 3.0, 0.0)],
            vec![(0.0, 40.0, 0.0, 3.0), (40.0, 160.0, 0.0, 0.0)],
        ]
    );
    // And below a repeated head, 20px high: again seven rows on a page.
    let head = "<thead><tr><th>H1</th><th>H2</th></tr></thead>";
    let parts = spanning_cell_parts(&paginate(&groups(&[9, 1], head)));
    assert_eq!(
        parts[1],
        [
            (0.0, 20.0, 0.0, 0.0),
            (20.0, 100.0, 0.0, 3.0),
            (100.0, 140.0, 0.0, 0.0)
        ]
    );
}

#[test]
fn cells_side_by_side_that_end_with_different_rows_each_end_with_their_own() {
    // Seven rows of 40px fit on a page. The first cell ends with the first row of the second
    // page, the other one with the third row there, and two rows follow.
    let rows: String = (2..=12)
        .map(|i| {
            let cells = match i {
                9 | 10 => "<td>x</td>",
                11 | 12 => "<td>x</td><td>y</td>",
                _ => "",
            };
            format!(r#"<tr>{cells}<td style="height:40px">r{i}</td></tr>"#)
        })
        .collect();
    let pages = paginate(&format!(
        r#"<table><tr><td rowspan="8" id="a">A</td><td rowspan="10" id="b">B</td>
           <td style="height:40px">r1</td></tr>{rows}</table>"#
    ));
    let LaidOutContent::Table(table) = &pages[1].boxes[0].content else {
        panic!("the table goes on on the second page");
    };
    // The parts of the two cells stand in the first row, after its own cell.
    let bottoms: Vec<f32> = table.rows[0]
        .cells
        .iter()
        .map(|c| c.layout.border_box())
        .map(|rect| rect.y + rect.height)
        .collect();
    assert_eq!(bottoms, [40.0, 40.0, 120.0]);
}

#[test]
fn a_cell_with_opacity_keeps_its_content_on_every_page() {
    let pages = paginate(&group(r#"style="opacity:0.5""#, &text(30), 20, 40));
    // Within the cell's own fragment, which is what the opacity applies to.
    assert_text_intact(&pages, 30);
}
