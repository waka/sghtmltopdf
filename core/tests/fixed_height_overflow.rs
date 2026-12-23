//! Content that overflows a box with a fixed `height` goes on to the next pages instead of
//! being drawn below the bottom of the page (#216), also inside a table cell, a grid item or a
//! flex item beside others (#231).

use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{
    paginate_document, LaidOutBox, LaidOutContent, Page, PageSettings, PageSize,
};
use sghtmltopdf::sink::MemorySink;
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");
const BASE_CSS: &str = "html, body { margin: 0; font-size: 14px; line-height: 20px } \
                        .block { height: 300px }";
const BLOCKS: &str =
    r#"<div class="block">ONE</div><div class="block">TWO</div><div class="block">THREE</div>"#;

/// Lay `body` out on 400x300 pages with no margin.
fn paginate(body: &str, css: &str) -> Vec<Page> {
    let dom = html::parse(body.as_bytes());
    let author = parse_stylesheet(&format!("{BASE_CSS} {css}"));
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &author);
    let fonts = FontCollection::new(vec![Font::load(FONT_PATH).expect("test font")]);
    let mut settings = PageSettings::default();
    settings.size = PageSize {
        width: 400.0,
        height: 300.0,
    };
    settings.margin = Default::default();
    paginate_document(&dom, &styles, &fonts, &settings)
}

/// The in-page top of every line of text, page by page.
fn line_tops(pages: &[Page]) -> Vec<Vec<f32>> {
    fn walk(b: &LaidOutBox, out: &mut Vec<f32>) {
        match &b.content {
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                children.iter().for_each(|c| walk(c, out));
            }
            LaidOutContent::Grid(grid) => grid
                .rows
                .iter()
                .flat_map(|row| &row.items)
                .for_each(|item| walk(item, out)),
            LaidOutContent::Inline(lines) => out.extend(lines.iter().map(|l| l.rect.y.round())),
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

/// The `(page, top, bottom)` of the border box of every box with a `width`px border box.
fn boxes_of_width(pages: &[Page], width: f32) -> Vec<(usize, f32, f32)> {
    fn walk(b: &LaidOutBox, page: usize, width: f32, out: &mut Vec<(usize, f32, f32)>) {
        let rect = b.layout.border_box();
        if b.has_visible_decoration && (rect.width - width).abs() < 0.01 {
            out.push((page, rect.y.round(), (rect.y + rect.height).round()));
        }
        if let LaidOutContent::Blocks(children) = &b.content {
            children.iter().for_each(|c| walk(c, page, width, out));
        }
    }
    let mut out = Vec::new();
    for (i, page) in pages.iter().enumerate() {
        page.boxes.iter().for_each(|b| walk(b, i, width, &mut out));
    }
    out
}

fn one_line_per_page() -> Vec<Vec<f32>> {
    vec![vec![0.0]; 3]
}

#[test]
fn overflow_of_a_fixed_height_box_goes_on_to_the_next_pages() {
    for css in [
        ".box { height: 50px }",
        "body { height: 50px }",
        "html, body { height: 100% }",
        ".box { height: 50px; break-inside: avoid }",
        ".box { height: 50px; display: flex; flex-direction: column } .block { flex: none }",
        ".box { height: 50px; display: grid; grid-auto-rows: 300px }",
    ] {
        let pages = paginate(&format!(r#"<div class="box">{BLOCKS}</div>"#), css);
        assert_eq!(line_tops(&pages), one_line_per_page(), "{css}");
    }
}

#[test]
fn overflowing_lines_go_on_to_the_next_page() {
    let lines = "x<br>".repeat(20);
    let pages = paginate(
        &format!(r#"<div class="box">{lines}</div>"#),
        ".box { height: 50px }",
    );
    let counts: Vec<usize> = line_tops(&pages).iter().map(Vec::len).collect();
    assert_eq!(counts, [15, 5]);
}

#[test]
fn overflow_that_stays_on_the_page_moves_nothing() {
    let pages = paginate(
        r#"<div class="box"><p>a</p></div><p>b</p>"#,
        ".box { height: 50px } p { margin: 0; height: 200px }",
    );
    assert_eq!(line_tops(&pages), [[0.0, 50.0]]);
}

#[test]
fn a_trailing_margin_does_not_count_as_overflow() {
    let pages = paginate(
        r#"<div class="box"><p>a</p></div>"#,
        ".box { height: 300px } p { margin: 0 0 100px; height: 300px }",
    );
    assert_eq!(line_tops(&pages), [[0.0]]);
}

#[test]
fn clipped_overflow_adds_no_pages() {
    let pages = paginate(
        &format!(r#"<div class="box">{BLOCKS}</div>"#),
        ".box { height: 50px; overflow: hidden }",
    );
    assert_eq!(pages.len(), 1);
}

/// What follows the box comes after the overflow rather than on top of it.
#[test]
fn a_following_sibling_comes_after_the_overflow() {
    let pages = paginate(
        &format!(r#"<div class="box">{BLOCKS}</div><p>after</p>"#),
        ".box { height: 50px } .block { height: 280px } p { margin: 0 }",
    );
    assert_eq!(line_tops(&pages), [vec![0.0], vec![0.0], vec![0.0, 280.0]]);
}

/// The border goes around the declared height, not around the overflow.
#[test]
fn the_decoration_ends_where_the_box_does() {
    let html = format!(r#"<div class="box">{BLOCKS}</div>"#);
    let css = |height: u32| {
        format!(".box {{ box-sizing: border-box; width: 200px; height: {height}px; border: 1px solid }} .block {{ height: 290px }}")
    };
    let pages = paginate(&html, &css(50));
    assert_eq!(pages.len(), 3);
    assert_eq!(boxes_of_width(&pages, 200.0), [(0, 0.0, 50.0)]);

    // A box that itself spans two pages.
    let pages = paginate(&html, &css(400));
    let boxes = boxes_of_width(&pages, 200.0);
    assert_eq!(boxes.len(), 2, "{boxes:?}");
    assert_eq!(boxes[0], (0, 0.0, 300.0));
    assert_eq!((boxes[1].0, boxes[1].1), (1, 0.0));
    assert!(boxes[1].2 < 120.0, "{boxes:?}");
}

/// The parent of an overflowing box ends with it, unless something else in it was pushed down.
#[test]
fn the_decoration_of_an_ancestor_covers_its_own_content() {
    let css = ".outer { width: 200px; background: red } .box { height: 50px } p { margin: 0 }";
    let pages = paginate(
        &format!(r#"<div class="outer"><div class="box">{BLOCKS}</div></div>"#),
        css,
    );
    assert_eq!(boxes_of_width(&pages, 200.0), [(0, 0.0, 50.0)]);

    let short = r#"<div class="block" style="height:200px">a</div>"#.repeat(2);
    let pages = paginate(
        &format!(r#"<div class="outer"><div class="box">{short}</div><p>after</p></div>"#),
        css,
    );
    assert_eq!(line_tops(&pages), [vec![0.0], vec![0.0, 200.0]]);
    assert_eq!(
        boxes_of_width(&pages, 200.0),
        [(0, 0.0, 300.0), (1, 0.0, 220.0)]
    );
}

/// A box whose content does not fit under what precedes it moves with that content.
#[test]
fn the_decoration_moves_with_content_that_does_not_fit() {
    let pages = paginate(
        r#"<div style="height:200px"></div><div class="box"><img style="width:10px;height:150px"></div>"#,
        ".box { width: 200px; height: 50px; background: red } img { display: block }",
    );
    assert_eq!(boxes_of_width(&pages, 200.0), [(1, 0.0, 50.0)]);
}

/// Streaming frees the styles under a box once its last fragment is written. The overflow of
/// a decorated box is drawn after that, and must not lose its background.
#[test]
fn streaming_draws_the_overflow_as_batch_does() {
    let render = |mode: Mode| {
        let mut options = EngineOptions::default();
        options.mode = mode;
        options.fonts = vec![FontSpec {
            path: FONT_PATH.into(),
            index: 0,
        }];
        options.output.compress = false;
        let mut engine = Engine::new(options, MemorySink::new());
        // Enough after the box that its first pages are written, and its styles would be
        // freed, before the page its last block is on.
        let after = "<p style=\"margin: 0; height: 2px\"></p>".repeat(3);
        let html = format!(
            "<style>@page {{ size: 400px 300px; margin: 0 }} {BASE_CSS} \
             .box {{ height: 50px; border: 1px solid }} .block {{ height: 290px; background: #cc0000 }}\
             </style><body><div class=\"box\">{BLOCKS}</div>{after}</body>"
        );
        engine.feed(html.as_bytes()).unwrap();
        let pdf = engine.finish().unwrap();
        let pdf = String::from_utf8_lossy(&pdf).into_owned();
        pdf.split("stream\n")
            .filter(|s| s.starts_with("0.75 0 0 0.75 0 0 cm"))
            .map(|s| (s.matches("BT\n").count(), s.matches("0.8 0 0 rg").count()))
            .collect::<Vec<_>>()
    };
    let batch = render(Mode::Batch);
    assert_eq!(batch.len(), 3);
    assert!(
        batch.iter().all(|&(text, red)| text == 1 && red >= 1),
        "{batch:?}"
    );
    assert_eq!(render(Mode::Streaming), batch);
}

/// The text of every line, page by page.
fn texts(pages: &[Page]) -> Vec<Vec<String>> {
    fn walk(b: &LaidOutBox, out: &mut Vec<String>) {
        match &b.content {
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                children.iter().for_each(|c| walk(c, out));
            }
            LaidOutContent::Grid(grid) => grid
                .rows
                .iter()
                .flat_map(|row| &row.items)
                .for_each(|item| walk(item, out)),
            LaidOutContent::Table(table) => {
                table
                    .rows
                    .iter()
                    .flat_map(|row| &row.cells)
                    .for_each(|cell| walk(cell, out));
                table.caption.iter().for_each(|caption| walk(caption, out));
            }
            LaidOutContent::Inline(lines) => {
                for line in lines {
                    assert!(
                        line.rect.y >= 0.0 && line.rect.y + line.rect.height <= 300.0,
                        "a line is outside its page: {:?}",
                        line.rect
                    );
                    let text: String = line.runs.iter().map(|r| r.text.as_str()).collect();
                    out.push(text.trim().to_string());
                }
            }
            LaidOutContent::Image(_) => {}
        }
    }
    pages
        .iter()
        .map(|page| {
            let mut out = Vec::new();
            page.boxes.iter().for_each(|b| walk(b, &mut out));
            out.retain(|text| !text.is_empty());
            out
        })
        .collect()
}

/// `content` in the three containers that lay boxes side by side, with what goes beside it and
/// in the row below it.
fn side_by_side(content: &str) -> [(&'static str, String); 3] {
    [
        (
            "table",
            format!(
                "<table><tr><td>{content}</td><td>side</td></tr><tr><td>next</td></tr></table>"
            ),
        ),
        (
            "grid",
            format!(
                r#"<div style="display: grid; grid-template-columns: 1fr 1fr">{content}<div>side</div><div>next</div></div>"#
            ),
        ),
        (
            "flex",
            format!(r#"<div style="display: flex">{content}<div>side</div></div><div>next</div>"#),
        ),
    ]
}

/// The three documents of the issue, with the pages Chrome gives them (but for the empty last
/// one it adds after the table).
#[test]
fn overflow_in_a_cell_or_item_goes_on_to_the_next_pages() {
    let content = format!(r#"<div class="box">{BLOCKS}</div>"#);
    let css = ".box { height: 50px }";
    for (html, first) in [
        (
            format!("<table><tr><td>{content}</td></tr></table>"),
            vec!["ONE"],
        ),
        (
            format!(r#"<div style="display: grid">{content}</div>"#),
            vec!["ONE"],
        ),
        (
            format!(r#"<div style="display: flex">{content}<div>side</div></div>"#),
            vec!["ONE", "side"],
        ),
    ] {
        let pages = texts(&paginate(&html, css));
        assert_eq!(pages, [first, vec!["TWO"], vec!["THREE"]], "{html}");
    }
}

/// Padding and borders around the row leave the first block a little too tall for the page. Its
/// text still fits, so the page must not be left empty.
#[test]
fn padding_around_the_row_does_not_leave_its_page_empty() {
    for display in ["grid", "flex"] {
        let pages = texts(&paginate(
            &format!(
                r#"<div style="display: {display}; padding: 3px; border: 1px solid"><div class="box">{BLOCKS}</div><div>side</div></div>"#
            ),
            ".box { height: 50px } div { grid-row: 1 }",
        ));
        assert_eq!(
            pages,
            [vec!["ONE", "side"], vec!["TWO"], vec!["THREE"]],
            "{display}"
        );
    }
}

#[test]
fn clipped_overflow_in_a_cell_or_item_adds_no_pages() {
    for (name, html) in side_by_side(&format!(r#"<div class="box">{BLOCKS}</div>"#)) {
        let pages = paginate(&html, ".box { height: 50px; overflow: hidden }");
        assert_eq!(pages.len(), 1, "{name}");
    }
}

#[test]
fn overflow_of_a_row_that_stays_on_the_page_moves_nothing() {
    for (name, html) in side_by_side(r#"<div class="box"><div class="tall">a</div></div>"#) {
        let pages = texts(&paginate(
            &html,
            ".box { height: 50px } .tall { height: 200px }",
        ));
        assert_eq!(pages, [["a", "side", "next"]], "{name}");
    }
}

/// As outside these containers, what follows comes after the overflow rather than on top of it.
#[test]
fn what_follows_the_row_comes_after_the_overflow() {
    let blocks = r#"<div class="tall">a</div><div class="tall">b</div>"#;
    for (name, html) in side_by_side(&format!(r#"<div class="box">{blocks}</div>"#)) {
        let pages = paginate(&html, ".box { height: 50px } .tall { height: 200px }");
        assert_eq!(
            texts(&pages),
            [vec!["a", "side"], vec!["b", "next"]],
            "{name}"
        );
        let last = &pages[1].boxes.last().unwrap().layout;
        assert!(last.border_box().y >= 200.0, "{name}: {last:?}");
    }
}

/// A row that fits a page together with its overflow moves there whole, like any other row.
#[test]
fn a_row_moves_to_the_next_page_with_overflow_that_fits_there() {
    let lines = "x<br>".repeat(10);
    for (name, html) in side_by_side(&format!(r#"<div class="box">{lines}</div>"#)) {
        let pages = texts(&paginate(
            &format!(r#"<div style="height: 200px">top</div>{html}"#),
            ".box { height: 50px }",
        ));
        assert_eq!(pages.len(), 2, "{name}: {pages:?}");
        assert_eq!(pages[0], ["top"], "{name}");
        assert_eq!(pages[1].iter().filter(|t| *t == "x").count(), 10, "{name}");
    }
}

/// Every cell or item goes on by itself, and lines are split like those of a block.
#[test]
fn each_box_of_a_row_overflows_independently() {
    let lines = "x<br>".repeat(20);
    let two = format!(
        r#"<div class="box">{lines}</div><!-- --><div class="box"><div class="block">a</div><div class="block">b</div><div class="block">c</div></div>"#
    );
    let cells = two.replace("<!-- -->", "</td><td>");
    for html in [
        format!("<table style=\"border-spacing: 0\"><tr><td>{cells}</td></tr></table>"),
        format!(r#"<div style="display: grid; grid-template-columns: 1fr 1fr">{two}</div>"#),
        format!(r#"<div style="display: flex">{two}</div>"#),
    ] {
        let pages = texts(&paginate(&html, ".box { height: 50px } td { padding: 0 }"));
        let counts: Vec<usize> = pages
            .iter()
            .map(|page| page.iter().filter(|t| *t == "x").count())
            .collect();
        assert_eq!(counts, [15, 5, 0], "{html}");
        for (page, text) in pages.iter().zip(["a", "b", "c"]) {
            assert_eq!(page.iter().filter(|t| *t == text).count(), 1, "{pages:?}");
        }
    }
}

/// The head is repeated above the rows that follow, but not above the overflow, which is no row.
/// A row of one line is 22px tall (a 20px line and 1px of cell padding on either side).
#[test]
fn the_head_is_repeated_above_the_rows_after_the_overflow() {
    let paginate_blocks = |height: u32| {
        texts(&paginate(
            &format!(
                r#"<table><thead><tr><th>head</th></tr></thead><tr><td>before</td></tr><tr><td><div class="box">{BLOCKS}</div></td></tr><tr><td>after</td></tr></table>"#
            ),
            &format!(".box {{ height: 50px }} .block {{ height: {height}px }} table {{ border-spacing: 0 }}"),
        ))
    };
    // Two rows and a block fit a page: 44 + 1 + 250, and 250 + 44.
    assert_eq!(
        paginate_blocks(250),
        [
            vec!["head", "before", "ONE"],
            vec!["TWO"],
            vec!["THREE", "head", "after"]
        ]
    );
    // One row and a block do (22 + 1 + 270), two rows and a block do not.
    assert_eq!(
        paginate_blocks(270),
        [
            vec!["head", "before"],
            vec!["head", "ONE"],
            vec!["TWO"],
            vec!["THREE"],
            vec!["head", "after"]
        ]
    );
}

/// The rows a `rowspan` cell spans, and the grid rows an item spans, stay beside it.
#[test]
fn rows_beside_a_spanning_box_stay_with_it() {
    let content = format!(r#"<div class="box">{BLOCKS}</div>"#);
    for html in [
        format!(
            r#"<table><tr><td rowspan="2">{content}</td><td>r1</td></tr><tr><td>r2</td></tr><tr><td>r3</td></tr></table>"#
        ),
        format!(
            r#"<div style="display: grid; grid-template-columns: 1fr 1fr"><div style="grid-row: span 2">{content}</div><div>r1</div><div>r2</div><div>r3</div></div>"#
        ),
    ] {
        let mut pages = texts(&paginate(
            &html,
            ".box { height: 50px } .block { height: 290px }",
        ));
        pages[0].sort();
        assert_eq!(
            pages,
            [
                vec!["ONE", "r1", "r2"],
                vec!["TWO"],
                vec!["THREE"],
                vec!["r3"]
            ],
            "{html}"
        );
    }
}

#[test]
fn a_bottom_caption_comes_after_the_overflow() {
    let pages = texts(&paginate(
        &format!(
            r#"<table><caption style="caption-side: bottom">cap</caption><tr><td><div class="box">{BLOCKS}</div></td></tr></table>"#
        ),
        ".box { height: 50px } .block { height: 250px }",
    ));
    assert_eq!(pages, [vec!["ONE"], vec!["TWO"], vec!["THREE", "cap"]]);
}

/// The table, the grid and the flex container end where their row does, on its page.
#[test]
fn the_decoration_of_the_container_ends_with_the_row() {
    for (name, html) in [
        (
            "table",
            format!(
                r#"<table class="outer"><tr><td><div class="box">{BLOCKS}</div></td></tr></table>"#
            ),
        ),
        (
            "grid",
            format!(
                r#"<div class="outer" style="display: grid"><div class="box">{BLOCKS}</div></div>"#
            ),
        ),
        (
            "flex",
            format!(
                r#"<div class="outer" style="display: flex"><div class="box">{BLOCKS}</div><div>side</div></div>"#
            ),
        ),
    ] {
        let pages = paginate(
            &html,
            ".outer { width: 200px; background: red; border-spacing: 0 } td { padding: 0 } \
             .box { height: 50px }",
        );
        assert_eq!(pages.len(), 3, "{name}");
        assert_eq!(boxes_of_width(&pages, 200.0), [(0, 0.0, 50.0)], "{name}");
    }
}

/// Containers inside one another: the overflow is found through every one of them.
#[test]
fn overflow_is_found_through_nested_containers() {
    let content = format!(r#"<div class="box">{BLOCKS}</div>"#);
    for html in [
        format!(
            r#"<div style="display: flex"><table><tr><td>{content}</td></tr></table><div>side</div></div>"#
        ),
        format!(
            r#"<table><tr><td><div style="display: grid">{content}</div></td><td>side</td></tr></table>"#
        ),
        format!(
            r#"<div style="display: grid; grid-template-columns: 1fr 1fr"><div style="display: flex">{content}<div>side</div></div></div>"#
        ),
    ] {
        let pages = texts(&paginate(
            &html,
            ".box { height: 50px } .block { height: 280px }",
        ));
        assert_eq!(
            pages,
            [vec!["ONE", "side"], vec!["TWO"], vec!["THREE"]],
            "{html}"
        );
    }
}

/// The styles under the container must outlive its last fragment, as for a block.
#[test]
fn streaming_draws_the_overflow_of_a_row_as_batch_does() {
    let content = format!(r#"<div class="box">{BLOCKS}</div>"#);
    for (name, html) in side_by_side(&content) {
        let render = |mode: Mode| {
            let mut options = EngineOptions::default();
            options.mode = mode;
            options.fonts = vec![FontSpec {
                path: FONT_PATH.into(),
                index: 0,
            }];
            options.output.compress = false;
            let mut engine = Engine::new(options, MemorySink::new());
            let after = "<p style=\"margin: 0; height: 2px\"></p>".repeat(3);
            let html = format!(
                "<style>@page {{ size: 400px 300px; margin: 0 }} {BASE_CSS} \
                 .box {{ height: 50px; border: 1px solid }} \
                 .block {{ height: 290px; background: #cc0000 }}</style><body>{html}{after}</body>"
            );
            engine.feed(html.as_bytes()).unwrap();
            let pdf = engine.finish().unwrap();
            String::from_utf8_lossy(&pdf)
                .split("stream\n")
                .filter(|s| s.starts_with("0.75 0 0 0.75 0 0 cm"))
                .map(|s| (s.matches("BT\n").count(), s.matches("0.8 0 0 rg").count()))
                .collect::<Vec<_>>()
        };
        let batch = render(Mode::Batch);
        assert!(batch.len() >= 3, "{name}: {batch:?}");
        assert!(
            batch[..3].iter().all(|&(text, red)| text >= 1 && red >= 1),
            "{name}: {batch:?}"
        );
        assert_eq!(render(Mode::Streaming), batch, "{name}");
    }
}
