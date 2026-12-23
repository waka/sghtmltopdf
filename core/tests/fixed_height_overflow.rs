//! Content that overflows a box with a fixed `height` goes on to the next pages instead of
//! being drawn below the bottom of the page (#216).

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
