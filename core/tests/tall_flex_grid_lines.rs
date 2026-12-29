//! E2E tests for a flex line with several items, or a grid row, that is taller than a page.
//!
//! The expected values come from the specs, not from the output:
//! - The contents of each flex item of a flex row, and of each grid item of a grid row, are
//!   parallel fragmentation flows: each goes on from page to page by itself (CSS Fragmentation 3
//!   section 2.1, CSS Flexbox 1 section 10, CSS Grid 1 section 12).
//! - `box-decoration-break: slice`, the initial value: a split box is painted as if it were
//!   whole and then cut at the breaks, so its background and side borders run to the foot of
//!   the page and go on at the top of the next one, with no top or bottom border at the break
//!   (CSS Fragmentation 3 section 5.4).
//! - A margin that meets an unforced break is truncated (CSS Fragmentation 3 section 5.2).
//!
//! The page is 400x300 without margins and a line of text is 20px tall, so that a page holds 15
//! lines and the positions can be worked out by hand.

use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{
    paginate_document, EdgeSizes, LaidOutBox, LaidOutContent, Page, PageSettings, PageSize,
};
use sghtmltopdf::sink::MemorySink;
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");
const PAGE_HEIGHT: f32 = 300.0;
const CSS: &str = "html, body { margin: 0; font-size: 12px; line-height: 20px }
     p, h2 { margin: 0; font-size: 12px } p { orphans: 1; widows: 1 }
     .flex { display: flex } .grid { display: grid }
     .grid.two { grid-template-columns: 200px 200px }
     .flex > .side { width: 100px } .flex > .main { width: 200px }";

fn paginate(html_src: &str) -> Vec<Page> {
    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(CSS));
    let fonts = FontCollection::new(vec![
        Font::load(FONT_PATH).expect("should load bundled test font")
    ]);
    let mut settings = PageSettings::default();
    settings.size = PageSize {
        width: 400.0,
        height: PAGE_HEIGHT,
    };
    settings.margin = EdgeSizes::default();
    paginate_document(&dom, &styles, &fonts, &settings)
}

fn walk<'a>(b: &'a LaidOutBox, visit: &mut impl FnMut(&'a LaidOutBox)) {
    visit(b);
    match &b.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            children.iter().for_each(|c| walk(c, visit));
        }
        LaidOutContent::Table(table) => {
            for cell in table.rows.iter().flat_map(|row| &row.cells) {
                walk(cell, visit);
            }
        }
        LaidOutContent::Grid(grid) => {
            for item in grid.rows.iter().flat_map(|row| &row.items) {
                walk(item, visit);
            }
        }
        LaidOutContent::Inline(_) | LaidOutContent::Image(_) => {}
    }
}

/// Every line of text of each page, with its top. Asserts that each is whole inside its page:
/// outside it, a line is written to the PDF but never seen.
fn lines_per_page(pages: &[Page]) -> Vec<Vec<(String, f32)>> {
    pages
        .iter()
        .enumerate()
        .map(|(i, page)| {
            let mut out = Vec::new();
            for b in &page.boxes {
                walk(b, &mut |b| {
                    if let LaidOutContent::Inline(lines) = &b.content {
                        for line in lines {
                            let text: String = line.runs.iter().map(|r| r.text.as_str()).collect();
                            let text = text.trim().to_string();
                            if text.is_empty() {
                                continue;
                            }
                            let (top, bottom) = (line.rect.y, line.rect.y + line.rect.height);
                            assert!(
                                top >= -0.1 && bottom <= PAGE_HEIGHT + 0.1,
                                "page {i}: {text:?} at {top}..{bottom} is outside the page"
                            );
                            out.push((text, line.rect.y));
                        }
                    }
                });
            }
            out
        })
        .collect()
}

/// The page and top of the only line that reads `text`.
fn position_of(pages: &[Page], text: &str) -> (usize, f32) {
    let lines = lines_per_page(pages);
    let found: Vec<(usize, f32)> = lines
        .iter()
        .enumerate()
        .flat_map(|(i, page)| {
            page.iter()
                .filter(|(t, _)| t == text)
                .map(move |(_, y)| (i, *y))
        })
        .collect();
    assert_eq!(found.len(), 1, "{text:?} is drawn once, got {found:?}");
    found[0]
}

fn assert_at(pages: &[Page], text: &str, page: usize, top: f32) {
    let (found_page, found_top) = position_of(pages, text);
    assert!(
        found_page == page && (found_top - top).abs() < 0.1,
        "{text:?} should be at {top} on page {page}, is at {found_top} on page {found_page}"
    );
}

/// `count` paragraphs of one 20px line: `{prefix}1`, `{prefix}2`...
fn paragraphs(prefix: &str, count: usize) -> String {
    (1..=count).map(|i| format!("<p>{prefix}{i}</p>")).collect()
}

/// Asserts that `{prefix}1`..`{prefix}{count}` go on from page to page without a gap, the first
/// one `start` below the top of the first page.
fn assert_flows_from(pages: &[Page], prefix: &str, count: usize, start: f32) {
    for i in 1..=count {
        let flow_top = start + (i - 1) as f32 * 20.0;
        let page = (flow_top / PAGE_HEIGHT) as usize;
        assert_at(
            pages,
            &format!("{prefix}{i}"),
            page,
            flow_top - page as f32 * PAGE_HEIGHT,
        );
    }
}

/// The top, bottom, top border and bottom border of a fragment of a box.
type Fragment = (f32, f32, f32, f32);

/// The fragments, page by page, of the boxes that are painted and have a border box starting at
/// `x`. What runs past the foot of the page is cut there, as it is when painted.
fn painted_at(pages: &[Page], x: f32) -> Vec<Vec<Fragment>> {
    pages
        .iter()
        .map(|page| {
            let mut out = Vec::new();
            for b in &page.boxes {
                walk(b, &mut |b| {
                    let rect = b.layout.border_box();
                    if b.has_visible_decoration && (rect.x - x).abs() < 0.1 {
                        out.push((
                            rect.y,
                            (rect.y + rect.height).min(PAGE_HEIGHT),
                            b.layout.border.top,
                            b.layout.border.bottom,
                        ));
                    }
                });
            }
            out
        })
        .collect()
}

fn assert_fragments(pages: &[Page], x: f32, expected: &[Fragment]) {
    let found = painted_at(pages, x);
    let close = |a: &Fragment, b: &Fragment| {
        (a.0 - b.0).abs() < 0.1
            && (a.1 - b.1).abs() < 0.1
            && (a.2 - b.2).abs() < 0.1
            && (a.3 - b.3).abs() < 0.1
    };
    assert!(
        found.len() == expected.len()
            && found
                .iter()
                .zip(expected)
                .all(|(page, e)| page.len() == 1 && close(&page[0], e)),
        "the box at x={x} should have the fragments {expected:?}, has {found:?}"
    );
}

/// `count` words, `w1` onwards.
fn words(count: usize) -> String {
    (1..=count).map(|i| format!("w{i} ")).collect()
}

/// The words `w1`.. of the document, page by page.
fn words_seen(pages: &[Page]) -> Vec<String> {
    lines_per_page(pages)
        .into_iter()
        .flatten()
        .flat_map(|(text, _)| {
            text.split_whitespace()
                .filter(|w| w.starts_with('w'))
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect()
}

// ===== Nothing is lost =====

#[test]
fn every_word_of_a_tall_line_is_seen_once_and_in_order() {
    let text = words(1500);
    let expected: Vec<String> = (1..=1500).map(|i| format!("w{i}")).collect();
    for html in [
        format!(r#"<div class="flex"><div>{text}</div><div>x</div></div>"#),
        format!(r#"<div class="flex">{text}<div>x</div></div>"#),
        format!(r#"<div class="grid"><div>{text}</div></div>"#),
        format!(r#"<div class="grid">{text}</div>"#),
        format!(r#"<div class="grid two"><div>{text}</div><div>x</div></div>"#),
        format!(r#"<div class="grid two">{text}<div>x</div></div>"#),
    ] {
        let pages = paginate(&html);
        assert_eq!(words_seen(&pages), expected, "{}", &html[..60]);
    }
}

#[test]
fn a_tall_grid_item_takes_as_many_pages_as_the_same_text_in_a_block() {
    let text = words(1500);
    let block = paginate(&format!("<div>{text}</div>"));
    let grid = paginate(&format!(r#"<div class="grid"><div>{text}</div></div>"#));
    assert!(block.len() > 2);
    assert_eq!(lines_per_page(&grid), lines_per_page(&block));
}

// ===== Items side by side are parallel flows =====

#[test]
fn the_items_of_a_tall_line_go_on_side_by_side() {
    let items = format!(
        r#"<div class="main">{}</div><div class="side">{}</div>"#,
        paragraphs("a", 40),
        paragraphs("b", 20)
    );
    for class in ["flex", "grid two"] {
        // 40 lines are 800px: three pages, from the top of each.
        let pages = paginate(&format!(r#"<div class="{class}">{items}</div>"#));
        assert_eq!(pages.len(), 3, "{class}");
        assert_flows_from(&pages, "a", 40, 0.0);
        assert_flows_from(&pages, "b", 20, 0.0);
    }
}

#[test]
fn a_tall_line_starts_where_it_is_and_what_follows_comes_right_after_it() {
    // 100px above, then 39 lines: 880px, 20px above the foot of the third page, which leaves
    // room for one line.
    let items = format!(
        r#"<div class="main">{}</div><div class="side">short</div>"#,
        paragraphs("a", 39)
    );
    for class in ["flex", "grid two"] {
        let pages = paginate(&format!(
            r#"<div style="height: 100px">above</div><div class="{class}">{items}</div><p>after</p><p>next</p>"#
        ));
        assert_flows_from(&pages, "a", 39, 100.0);
        assert_at(&pages, "short", 0, 100.0);
        assert_at(&pages, "after", 2, 280.0);
        assert_at(&pages, "next", 3, 0.0);
    }
}

#[test]
fn a_tall_line_whose_first_line_does_not_fit_starts_on_the_next_page() {
    // 10px are left on the first page, less than a line of text.
    let items = format!(
        r#"<div class="main">{}</div><div class="side">short</div>"#,
        paragraphs("a", 40)
    );
    for class in ["flex", "grid two"] {
        let pages = paginate(&format!(
            r#"<div style="height: 290px">above</div><div class="{class}">{items}</div>"#
        ));
        assert_eq!(pages.len(), 4, "{class}");
        assert_flows_from(&pages, "a", 40, 300.0);
        assert_at(&pages, "short", 1, 0.0);
    }
}

#[test]
fn a_tall_line_starts_where_it_is_whatever_its_items_hold() {
    // A flex container that is split by itself, inside the item.
    let text = paragraphs("a", 40);
    let inner = format!(r#"<div class="flex"><div>{text}</div></div>"#);
    for item in [
        format!(r#"<div class="main"><div>{inner}</div></div>"#),
        format!(r#"<div class="main">{inner}</div>"#),
        format!(r#"<div class="main flex"><div>{text}</div></div>"#),
        format!(r#"<div class="main grid"><div>{text}</div></div>"#),
    ] {
        for class in ["flex", "grid two"] {
            let pages = paginate(&format!(
                r#"<div style="height: 100px">above</div><div class="{class}">{item}<div class="side">short</div></div>"#
            ));
            assert_flows_from(&pages, "a", 40, 100.0);
            assert_at(&pages, "short", 0, 100.0);
        }
    }
}

#[test]
fn a_heading_stays_with_the_start_of_the_tall_line_below_it() {
    // `break-after: avoid` on the heading. The first line fits below it, so nothing moves.
    let items = format!(
        r#"<div class="main">{}</div><div class="side">short</div>"#,
        paragraphs("a", 40)
    );
    for class in ["flex", "grid two"] {
        for (above, page, top) in [(200, 0, 200.0), (270, 1, 0.0)] {
            let pages = paginate(&format!(
                r#"<div style="height: {above}px">above</div><h2 style="break-after: avoid">head</h2><div class="{class}">{items}</div>"#
            ));
            assert_at(&pages, "head", page, top);
            assert_at(&pages, "a1", page, top + 20.0);
        }
    }
}

#[test]
fn a_forced_break_in_an_item_does_not_break_the_item_beside_it() {
    // CSS Flexbox 1 section 10 and CSS Grid 1 section 12: a forced break inside an item makes
    // its contents longer, and is not a break in its siblings.
    let main = paragraphs("a", 20);
    let side = r#"<p>b1</p><p style="break-before: always">b2</p>"#;
    for class in ["flex", "grid two"] {
        let pages = paginate(&format!(
            r#"<div class="{class}"><div class="main">{main}</div><div class="side">{side}</div></div>"#
        ));
        assert_flows_from(&pages, "a", 20, 0.0);
        assert_at(&pages, "b1", 0, 0.0);
        assert_at(&pages, "b2", 1, 0.0);
    }
}

// ===== Backgrounds and borders =====

#[test]
fn a_stretched_item_is_painted_on_every_page_of_its_line() {
    // The usual sidebar: a background as tall as the text beside it (`align-items: stretch`,
    // the initial value). The line is 800px tall and ends 200px down the third page.
    for class in ["flex", "grid two"] {
        for side in [
            "short",
            "<p>short</p>",
            "",
            "<div class=flex><p>short</p></div>",
        ] {
            let pages = paginate(&format!(
                r#"<div class="{class}"><div class="main" style="width: 200px">{}</div><div class="side" style="background: #eee">{side}</div></div>"#,
                paragraphs("a", 40)
            ));
            assert_flows_from(&pages, "a", 40, 0.0);
            if !side.is_empty() {
                assert_at(&pages, "short", 0, 0.0);
            }
            assert_fragments(
                &pages,
                200.0,
                &[
                    (0.0, 300.0, 0.0, 0.0),
                    (0.0, 300.0, 0.0, 0.0),
                    (0.0, 200.0, 0.0, 0.0),
                ],
            );
        }
    }
}

#[test]
fn the_borders_of_split_items_are_sliced() {
    // A 5px border and 10px padding: 15 + 800 + 15 = 830px, 230px down the third page.
    // The text starts 15px down, and as the 15th line does not fit in what is left
    // of the first page (295..315), it moves to the next one, and the flex line or grid row
    // grows by the 5px left blank there: the box ends at 235px.
    let main = paragraphs("a", 40);
    for class in ["flex", "grid two"] {
        let pages = paginate(&format!(
            r#"<div class="{class}"><div style="box-sizing: border-box; width: 200px; border: 5px solid; padding: 10px">{main}</div><div style="box-sizing: border-box; width: 150px; border: 3px solid">short</div></div>"#
        ));
        assert_at(&pages, "a1", 0, 15.0);
        assert_at(&pages, "a14", 0, 275.0);
        assert_at(&pages, "a15", 1, 0.0);
        assert_at(&pages, "a30", 2, 0.0);
        assert_at(&pages, "a40", 2, 200.0);
        assert_at(&pages, "short", 0, 3.0);
        assert_fragments(
            &pages,
            0.0,
            &[
                (0.0, 300.0, 5.0, 0.0),
                (0.0, 300.0, 0.0, 0.0),
                (0.0, 235.0, 0.0, 5.0),
            ],
        );
        assert_fragments(
            &pages,
            200.0,
            &[
                (0.0, 300.0, 3.0, 0.0),
                (0.0, 300.0, 0.0, 0.0),
                (0.0, 235.0, 0.0, 3.0),
            ],
        );
    }
}

#[test]
fn an_item_that_is_not_stretched_ends_with_its_content() {
    // `align-self: flex-start`: 20 lines are 400px, so the box ends 100px down the second page.
    for class in ["flex", "grid two"] {
        let pages = paginate(&format!(
            r#"<div class="{class}"><div class="main">{}</div><div class="side" style="align-self: flex-start; background: #eee">{}</div></div>"#,
            paragraphs("a", 40),
            paragraphs("b", 20)
        ));
        let x = 200.0;
        let found = painted_at(&pages, x);
        assert_eq!(found[0], [(0.0, 300.0, 0.0, 0.0)], "{class}");
        assert_eq!(found[1], [(0.0, 100.0, 0.0, 0.0)], "{class}");
        assert!(found[2].is_empty(), "{class}: {found:?}");
    }
}

#[test]
fn the_container_is_painted_on_every_page_of_its_line() {
    let items = format!(
        r#"<div class="main">{}</div><div class="side">short</div>"#,
        paragraphs("a", 40)
    );
    for class in ["flex", "grid two"] {
        let pages = paginate(&format!(
            r#"<div style="margin-left: 7px"><div class="{class}" style="border: 0 solid; border-width: 10px 0">{items}</div></div>"#
        ));
        // 10 + 800 + 10, and 10px left blank at the foot of the first page.
        assert_fragments(
            &pages,
            7.0,
            &[
                (0.0, 300.0, 10.0, 0.0),
                (0.0, 300.0, 0.0, 0.0),
                (0.0, 230.0, 0.0, 10.0),
            ],
        );
    }
}

#[test]
fn a_clipped_item_does_not_go_on_past_its_end() {
    // 400px of the 800px of text can be seen (`overflow: hidden`), beside 500px of text.
    for class in ["flex", "grid two"] {
        let pages = paginate(&format!(
            r#"<div class="{class}"><div class="main" style="height: 400px; overflow: hidden">{}</div><div class="side">{}</div></div>"#,
            paragraphs("a", 40),
            paragraphs("b", 25)
        ));
        assert_eq!(pages.len(), 2, "{class}");
        assert_flows_from(&pages, "b", 25, 0.0);
        assert_at(&pages, "a20", 1, 80.0);
    }
}

// ===== Margins =====

#[test]
fn a_margin_that_meets_the_foot_of_the_page_does_not_make_another_page() {
    // 30 lines fill two pages, and the margin below the last one is truncated at the break.
    let main = format!(
        r#"{}<p style="margin-bottom: 16px">last</p>"#,
        paragraphs("a", 29)
    );
    for class in ["flex", "grid two"] {
        let pages = paginate(&format!(
            r#"<div class="{class}"><div class="main">{main}</div><div class="side" style="background: #eee">short</div></div>"#
        ));
        assert_eq!(pages.len(), 2, "{class}");
        assert_at(&pages, "last", 1, 280.0);
    }
}

// ===== Alignment =====

#[test]
fn a_short_item_aligned_to_the_end_or_centre_is_within_a_page() {
    // 40 lines, 800px: the 20px item is at 780, or 390.
    for (align, page, top) in [("flex-end", 2, 180.0), ("center", 1, 90.0)] {
        for class in ["flex", "grid two"] {
            let pages = paginate(&format!(
                r#"<div class="{class}"><div class="main">{}</div><div class="side" style="align-self: {align}">short</div></div>"#,
                paragraphs("a", 40)
            ));
            assert_flows_from(&pages, "a", 40, 0.0);
            assert_at(&pages, "short", page, top);
        }
    }
}

#[test]
fn an_unbreakable_item_aligned_across_a_page_break_moves_to_the_next_page_whole() {
    // An 80px item at 530, which is 230 down the second page, where 70px are left.
    let rows = "display: grid; grid-template-rows: 80px 0px";
    for (kind, item) in [
        ("avoid", r#"<div style="height: 80px; break-inside: avoid"><p>s1</p><p>s2</p><p>s3</p><p>s4</p></div>"#.to_string()),
        ("grid", format!(r#"<div style="{rows}"><div>s1<br>s2<br>s3<br>s4</div><div></div></div>"#)),
        ("table", r#"<table style="border-spacing: 0"><tr><td style="padding: 0">s1<br>s2<br>s3<br>s4</td></tr></table>"#.to_string()),
    ] {
        for class in ["flex", "grid two"] {
            let html = format!(
                r#"<div class="{class}"><div class="main">{}</div><div class="side" style="margin-top: 530px; align-self: flex-start">{item}</div></div>"#,
                paragraphs("a", 40)
            );
            let pages = paginate(&html);
            assert_flows_from(&pages, "a", 40, 0.0);
            for i in 1..=4 {
                let top = (i - 1) as f32 * 20.0;
                let (page, found) = position_of(&pages, &format!("s{i}"));
                assert!(
                    page == 2 && (found - top).abs() < 0.1,
                    "{class} {kind}: s{i} should be at {top} on page 2, is at {found} on page {page}"
                );
            }
        }
    }
}

// ===== Rows and lines around a tall one =====

#[test]
fn the_rows_around_a_tall_grid_row_stay_next_to_it() {
    let html = format!(
        r#"<div class="grid two"><div>h1</div><div>h2</div><div>{}</div><div>short</div><div>f1</div><div>f2</div></div><p>after</p>"#,
        paragraphs("a", 40)
    );
    let pages = paginate(&html);
    assert_eq!(pages.len(), 3);
    assert_at(&pages, "h1", 0, 0.0);
    assert_at(&pages, "h2", 0, 0.0);
    assert_flows_from(&pages, "a", 40, 20.0);
    assert_at(&pages, "short", 0, 20.0);
    assert_at(&pages, "f1", 2, 220.0);
    assert_at(&pages, "f2", 2, 220.0);
    assert_at(&pages, "after", 2, 240.0);
}

#[test]
fn the_lines_around_a_tall_flex_line_stay_next_to_it() {
    let html = format!(
        r#"<div class="flex" style="flex-wrap: wrap"><div style="width: 100%">head</div><div class="main">{}</div><div class="side">short</div><div style="width: 100%">foot</div></div><p>after</p>"#,
        paragraphs("a", 40)
    );
    let pages = paginate(&html);
    assert_eq!(pages.len(), 3);
    assert_at(&pages, "head", 0, 0.0);
    assert_flows_from(&pages, "a", 40, 20.0);
    assert_at(&pages, "short", 0, 20.0);
    assert_at(&pages, "foot", 2, 220.0);
    assert_at(&pages, "after", 2, 240.0);
}

#[test]
fn an_item_spanning_a_tall_row_goes_on_beside_it() {
    // A navigation column beside a header and the text: the two rows cannot be parted.
    let html = format!(
        r#"<div class="grid two"><div style="grid-row: span 2; background: #eee">nav</div><div>head</div><div>{}</div></div>"#,
        paragraphs("a", 40)
    );
    let pages = paginate(&html);
    assert_at(&pages, "nav", 0, 0.0);
    assert_at(&pages, "head", 0, 0.0);
    assert_flows_from(&pages, "a", 40, 20.0);
    assert_fragments(
        &pages,
        0.0,
        &[
            (0.0, 300.0, 0.0, 0.0),
            (0.0, 300.0, 0.0, 0.0),
            (0.0, 220.0, 0.0, 0.0),
        ],
    );
}

#[test]
fn an_item_spanning_three_rows_is_split_over_the_pages() {
    // Rows without items of their own share the height of the item.
    let html = format!(
        r#"<div class="grid two"><div style="grid-row: span 3">{}</div><div>r1</div></div><p>after</p>"#,
        paragraphs("a", 40)
    );
    let pages = paginate(&html);
    assert_flows_from(&pages, "a", 40, 0.0);
    assert_at(&pages, "r1", 0, 0.0);
    assert_at(&pages, "after", 2, 200.0);
}

#[test]
fn tall_lines_split_inside_other_tall_lines_and_table_cells() {
    let inner = format!(
        r#"<div class="flex"><div class="side">{}</div><div class="side">{}</div></div>"#,
        paragraphs("a", 40),
        paragraphs("b", 35)
    );
    for html in [
        format!(
            r#"<div class="flex"><div class="main">{inner}</div><div class="side">x</div></div>"#
        ),
        format!(r#"<div class="grid two"><div>{inner}</div><div>x</div></div>"#),
        format!(
            r#"<table style="border-spacing: 0"><tr><td style="padding: 0">{inner}</td><td style="padding: 0; vertical-align: top">x</td></tr></table>"#
        ),
    ] {
        let pages = paginate(&html);
        assert_eq!(pages.len(), 3, "{}", &html[..40]);
        assert_flows_from(&pages, "a", 40, 0.0);
        assert_flows_from(&pages, "b", 35, 0.0);
        assert_at(&pages, "x", 0, 0.0);
    }
}

// ===== What a page cannot split =====

#[test]
fn an_unbreakable_box_in_a_tall_line_moves_to_the_next_page_whole() {
    // The 100px box would be at 250..350.
    let side = r#"<div style="height: 250px">b</div><div style="height: 100px; break-inside: avoid; background: #eee">box</div>"#;
    for class in ["flex", "grid two"] {
        let pages = paginate(&format!(
            r#"<div class="{class}"><div class="main">{}</div><div class="side">{side}</div></div>"#,
            paragraphs("a", 40)
        ));
        assert_flows_from(&pages, "a", 40, 0.0);
        assert_at(&pages, "box", 1, 0.0);
    }
}

#[test]
fn a_line_that_fits_a_page_still_moves_to_the_next_one_whole() {
    let items = format!(
        r#"<div class="main">{}</div><div class="side">short</div>"#,
        paragraphs("a", 15)
    );
    for class in ["flex", "grid two"] {
        let pages = paginate(&format!(
            r#"<div style="height: 100px">above</div><div class="{class}">{items}</div>"#
        ));
        assert_eq!(pages.len(), 2, "{class}");
        assert_flows_from(&pages, "a", 15, 300.0);
        assert_at(&pages, "short", 1, 0.0);
    }
}

// ===== Streaming =====

/// The PDF of a document with 400x300px pages and no margins.
fn pdf(html: &str, mode: Mode) -> Vec<u8> {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.fonts = vec![FontSpec {
        path: std::path::PathBuf::from(FONT_PATH),
        index: 0,
    }];
    let mut engine = Engine::new(options, MemorySink::new());
    let document = format!(
        "<html><head><style>@page {{ size: 400px 300px; margin: 0 }} {CSS}</style></head><body>{html}</body></html>"
    );
    engine.feed(document.as_bytes()).unwrap();
    engine.finish().unwrap()
}

fn page_count(pdf: &[u8]) -> usize {
    let text = String::from_utf8_lossy(pdf);
    let count = text.split("/Count ").nth(1).expect("a page tree");
    count
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap()
}

#[test]
fn a_tall_line_takes_the_same_pages_in_both_modes() {
    let items = format!(
        r#"<div class="main" style="background: #eee">{}</div><div class="side" style="border: 1px solid">short</div>"#,
        paragraphs("a", 40)
    );
    for class in ["flex", "grid two"] {
        // 800px, or 900px below the block above it: three pages, and the line after it on a
        // fourth when the third is full.
        for (above, pages) in [(0, 3), (100, 4)] {
            let html = format!(
                r#"<div style="height: {above}px"></div><div class="{class}">{items}</div><p>after</p>"#
            );
            for mode in [Mode::Batch, Mode::Streaming] {
                assert_eq!(page_count(&pdf(&html, mode)), pages, "{class} {above}");
            }
        }
    }
}
