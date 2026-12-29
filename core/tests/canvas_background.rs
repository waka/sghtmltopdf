//! E2E tests for the background of the canvas: that of `<html>`, or of `<body>` where `<html>`
//! has none (CSS 2.1 section 14.2).
//!
//! The page is 300 x 200px with margins of 20px, so its page area is 260 x 160px. The
//! rectangles are in CSS px from the top left of the page area.

mod common;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;

use common::font;
use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec};
use sghtmltopdf::sink::MemorySink;

/// 20 x 16px.
const PNG_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/images/spike_opaque.png"
);

const PAGE_AREA: [f32; 4] = [0.0, 0.0, 260.0, 160.0];
const RED: [f32; 3] = [1.0, 0.0, 0.0];
const BLUE: [f32; 3] = [0.0, 0.0, 1.0];
/// `<body>` is then 120 x 60px, 10px from each edge of the root element.
const BODY_BOX: &str = "margin: 10px; width: 120px; height: 60px;";

/// What is drawn on a page: filled rectangles with their colour, and images.
#[derive(Debug, Default, PartialEq)]
struct Drawn {
    fills: Vec<([f32; 3], [f32; 4])>,
    images: Vec<[f32; 4]>,
}

fn options() -> EngineOptions {
    let mut options = EngineOptions::default();
    options.fonts = vec![FontSpec {
        path: font("DejaVuSans.ttf"),
        index: 0,
    }];
    options.disable_system_fonts = true;
    options.output.compress = false;
    options
}

fn pdf(options: EngineOptions, css: &str, body: &str) -> Vec<u8> {
    let html = format!(
        "<!doctype html><style>@page {{ size: 300px 200px; margin: 20px }} \
         body {{ margin: 0; font-size: 10px; line-height: 20px }} {css}</style><body>{body}</body>"
    );
    let mut engine = Engine::new(options, MemorySink::new());
    engine.feed(html.as_bytes()).unwrap();
    engine.finish().unwrap()
}

/// What `css` and `body` draw, page by page.
fn draw_with(options: EngineOptions, css: &str, body: &str) -> Vec<Drawn> {
    let bytes = pdf(options, css, body);
    let text = String::from_utf8_lossy(&bytes);
    text.split("stream\n0.75 0 0 0.75 0 0 cm\n")
        .skip(1)
        .map(|content| {
            let content = content.split("endstream").next().unwrap();
            let from_page_area = |x: f32, y: f32, w: f32, h: f32| [x - 20.0, 180.0 - y - h, w, h];
            let mut drawn = Drawn::default();
            let (mut colour, mut rect, mut image) = ([0.0; 3], None, None);
            for line in content.lines() {
                let mut words: Vec<&str> = line.split(' ').collect();
                let operator = words.pop().unwrap_or_default();
                let n: Vec<f32> = words.iter().filter_map(|word| word.parse().ok()).collect();
                match (operator, n.as_slice()) {
                    ("rg", &[r, g, b]) => colour = [r, g, b],
                    ("re", &[x, y, w, h]) => rect = Some(from_page_area(x, y, w, h)),
                    ("n", _) => rect = None,
                    ("f", _) => drawn.fills.extend(rect.take().map(|rect| (colour, rect))),
                    ("cm", &[w, _, _, h, x, y]) => image = Some(from_page_area(x, y, w, h)),
                    ("Do", _) => drawn.images.extend(image.take()),
                    _ => {}
                }
            }
            drawn
        })
        .collect()
}

fn draw(css: &str, body: &str) -> Vec<Drawn> {
    draw_with(options(), css, body)
}

fn image_url() -> String {
    let bytes = std::fs::read(PNG_PATH).expect("fixture image should exist");
    format!("url(data:image/png;base64,{})", STANDARD.encode(bytes))
}

#[test]
fn the_background_colour_of_body_covers_the_page_area_of_every_page() {
    let css = format!("body {{ {BODY_BOX} background: red }}");
    let pages = draw(&css, "one<div style='break-before: page'>two</div>");
    assert_eq!(pages.len(), 2);
    for page in &pages {
        assert_eq!(page.fills, [(RED, PAGE_AREA)]);
    }
}

#[test]
fn a_page_that_only_a_float_reaches_has_the_background_of_the_canvas() {
    let lines = "line<br>".repeat(12);
    let pages = draw(
        "body { background: red }",
        &format!("<div style='float: left'>{lines}</div>"),
    );
    assert_eq!(pages.len(), 2);
    for page in &pages {
        assert_eq!(page.fills, [(RED, PAGE_AREA)]);
    }
}

#[test]
fn the_background_image_of_body_is_sized_and_positioned_from_the_root_element() {
    let url = image_url();
    // The root element is as wide as the page area, and holds the margins of `<body>`.
    for (background, expected) in [
        ("0 0 / 100% 100%", [0.0, 0.0, 260.0, 80.0]),
        ("right bottom", [240.0, 64.0, 20.0, 16.0]),
        ("center", [120.0, 32.0, 20.0, 16.0]),
        ("0 0 / contain", [0.0, 0.0, 100.0, 80.0]),
    ] {
        let css = format!("body {{ {BODY_BOX} background: {url} no-repeat {background} }}");
        assert_eq!(draw(&css, "")[0].images, [expected], "{background}");
    }
}

#[test]
fn the_background_image_of_body_repeats_over_the_page_area() {
    let css = format!("body {{ {BODY_BOX} background: {} }}", image_url());
    let images = &draw(&css, "")[0].images;
    // 13 columns of 20px by 10 rows of 16px.
    assert_eq!(images.len(), 13 * 10);
    assert_eq!(images.first(), Some(&[0.0, 0.0, 20.0, 16.0]));
    assert_eq!(images.last(), Some(&[240.0, 144.0, 20.0, 16.0]));
}

#[test]
fn body_keeps_its_background_when_the_root_element_has_one() {
    let body_box = [10.0, 10.0, 120.0, 60.0];
    let css = format!("html {{ background: red }} body {{ {BODY_BOX} background: blue }}");
    assert_eq!(
        draw(&css, "")[0].fills,
        [(RED, PAGE_AREA), (BLUE, body_box)]
    );

    let css = format!(
        "html {{ background: {} no-repeat }} body {{ {BODY_BOX} background: blue }}",
        image_url()
    );
    let page = &draw(&css, "")[0];
    assert_eq!(page.images, [[0.0, 0.0, 20.0, 16.0]]);
    assert_eq!(page.fills, [(BLUE, body_box)]);
}

#[test]
fn no_background_is_painted_for_a_hidden_root_a_body_with_no_box_or_no_backgrounds() {
    let nothing = [Drawn::default()];
    assert_eq!(draw("body { display: none; background: red }", ""), nothing);
    assert_eq!(
        draw(
            "html { visibility: hidden } body { background: red }",
            "<p></p>"
        ),
        nothing
    );
    let mut options = options();
    options.content.draw_backgrounds = false;
    assert_eq!(
        draw_with(options, "body { background: red }", "<p></p>"),
        nothing
    );
}

#[test]
fn a_cover_has_the_background_of_its_own_canvas() {
    let mut options = options();
    options.cover_html = Some("<body style='background: blue'></body>".to_owned());
    let pages = draw_with(options, "body { background: red }", "");
    let fills: Vec<_> = pages.iter().map(|page| page.fills.as_slice()).collect();
    assert_eq!(fills, [[(BLUE, PAGE_AREA)], [(RED, PAGE_AREA)]]);
}

#[test]
fn the_background_of_the_canvas_is_an_artifact_in_a_tagged_pdf() {
    let mut options = options();
    options.output.tagged = true;
    let bytes = pdf(options, "body { background: red }", "<p>text</p>");
    let text = String::from_utf8_lossy(&bytes);
    let fill = text.find("20 20 260 160 re\nf\n").expect("the page area");
    let before = text[..fill].lines().rev();
    let marked = before.take_while(|line| *line != "EMC");
    assert!(marked.into_iter().any(|line| line == "/Artifact BMC"));
}
