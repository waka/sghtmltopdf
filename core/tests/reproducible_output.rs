//! The same document converted again with the same options and creation date gives the same
//! PDF, byte for byte.
//!
//! Each conversion makes hash maps of its own, and `HashMap` gives each its own order, so
//! converting several times in one process shows an order taken from one of them.

mod common;

use std::path::PathBuf;

use common::font;
use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::sink::MemorySink;

const RUNS: usize = 6;

/// Convert `html` with the `tests` directory as the base of its references.
fn convert(mode: Mode, html: &str) -> Vec<u8> {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.disable_system_fonts = true;
    options.base_dir = Some(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests")));
    options.output.metadata.creation_date = Some(0);
    options.fonts = vec![FontSpec {
        path: font("DejaVuSans.ttf"),
        index: 0,
    }];
    let mut engine = Engine::new(options, MemorySink::new());
    engine.feed(html.as_bytes()).unwrap();
    engine.finish().unwrap()
}

/// Convert `html` several times, and return the PDF of each mode.
#[track_caller]
fn assert_reproducible(html: &str) -> [Vec<u8>; 2] {
    [Mode::Batch, Mode::Streaming].map(|mode| {
        let first = convert(mode, html);
        for run in 2..=RUNS {
            let again = convert(mode, html);
            let differs = first.iter().zip(&again).position(|(a, b)| a != b);
            assert!(
                first == again,
                "{mode:?}: conversion {run} differs from the first at byte {differs:?}"
            );
        }
        first
    })
}

fn count(pdf: &[u8], needle: &str) -> usize {
    pdf.windows(needle.len())
        .filter(|w| *w == needle.as_bytes())
        .count()
}

const RASTER_IMAGES: [&str; 6] = [
    "spike_gradient.jpg",
    "spike_opaque.png",
    "spike_gradient_alpha.png",
    "spike_gray.png",
    "spike_opaque.webp",
    "spike_gradient_alpha.webp",
];

#[test]
fn a_document_with_images_and_background_images_is_reproducible() {
    let mut html = String::new();
    for image in RASTER_IMAGES {
        html += &format!(
            "<img src='fixtures/images/{image}' width='40'>\
             <div style='background-image: url(fixtures/images/{image})'>text</div>"
        );
    }
    for pdf in assert_reproducible(&html) {
        // The six images, and the masks of the two with an alpha channel.
        assert_eq!(count(&pdf, "/Subtype /Image"), 8);
    }
}

/// An SVG with several gradients and opacities, each a resource of its own.
#[cfg(feature = "svg")]
fn svg_with_resources(width: u32) -> String {
    let mut svg = format!("<svg xmlns='http://www.w3.org/2000/svg' width='{width}' height='10'>");
    for i in 1..=5 {
        let x = i * 10;
        svg += &format!(
            "<linearGradient id='g{i}'><stop offset='0' stop-color='rgb({x},0,0)'/>\
             <stop offset='1' stop-color='rgb(0,0,{x})' stop-opacity='.{i}'/></linearGradient>\
             <rect x='{x}' width='10' height='5' fill='url(#g{i})'/>\
             <g opacity='.{i}'><rect x='{x}' y='5' width='10' height='5'/></g>"
        );
    }
    svg + "</svg>"
}

#[cfg(feature = "svg")]
#[test]
fn a_document_with_svg_images_is_reproducible() {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;

    let url = |width| {
        let svg = STANDARD.encode(svg_with_resources(width));
        format!("data:image/svg+xml;base64,{svg}")
    };
    let html = format!(
        "<img src='{}'><div style='background-image: url({})'>text</div>{}",
        url(80),
        url(90),
        svg_with_resources(100)
    );
    for pdf in assert_reproducible(&html) {
        // At least the gradients of the three.
        assert!(count(&pdf, "/ShadingType") >= 15);
    }
}

/// The fonts of an SVG are several objects each.
#[cfg(feature = "svg-text")]
#[test]
fn a_document_with_several_fonts_in_an_svg_is_reproducible() {
    let html = "<style>\
                @font-face { font-family: bold; src: url(fonts/DejaVuSans-Bold.ttf) }\
                @font-face { font-family: mono; src: url(fonts/DejaVuSansMono.ttf) }\
                </style>\
                <svg xmlns='http://www.w3.org/2000/svg' width='200' height='90'>\
                <text y='20'>one</text>\
                <text y='50' font-family='bold'>two</text>\
                <text y='80' font-family='mono'>three</text></svg>";
    for pdf in assert_reproducible(html) {
        assert_eq!(count(&pdf, "/Subtype /Type0"), 3);
    }
}
