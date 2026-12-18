//! E2E tests for `--zoom` (`PdfOutputOptions::zoom`, issue #215).
//!
//! As in wkhtmltopdf, the content is drawn `zoom` times larger while the paper and the margins
//! keep their size: the page is laid out `1 / zoom` times larger and drawn at `zoom` times the
//! scale. The PDFs are written uncompressed, so the page scale (the first `cm` of a page) and the
//! text positions (`Tm`, in CSS px before that scale) can be read back.

use std::path::PathBuf;

use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::pdf::DEFAULT_SCALE;
use sghtmltopdf::sink::MemorySink;

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

/// The PDF as text, one char per byte.
fn build(html: &str, zoom: f32, mode: Mode) -> String {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.fonts = vec![FontSpec {
        path: PathBuf::from(FONT_PATH),
        index: 0,
    }];
    options.output.compress = false;
    options.output.zoom = zoom;
    let mut engine = Engine::new(options, MemorySink::new());
    engine.feed(html.as_bytes()).unwrap();
    let bytes = engine.finish().unwrap();
    bytes.iter().map(|&b| b as char).collect()
}

/// The tokens of the first `[...]` after `key` in `text`.
fn array_after<'a>(text: &'a str, key: &str) -> Vec<&'a str> {
    let rest = &text[text.find(key).unwrap_or_else(|| panic!("no {key}")) + key.len()..];
    let rest = &rest[rest.find('[').unwrap() + 1..];
    rest[..rest.find(']').unwrap()].split_whitespace().collect()
}

/// The first page's `/MediaBox`, in pt.
fn media_box(pdf: &str) -> Vec<f32> {
    array_after(pdf, "/MediaBox")
        .iter()
        .map(|n| n.parse().unwrap())
        .collect()
}

/// The scale of the first page: the first `s 0 0 s 0 0 cm` of its content.
fn page_scale(pdf: &str) -> f32 {
    pdf.lines()
        .find_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            let uniform = parts.len() == 7 && parts[6] == "cm" && parts[0] == parts[3];
            (uniform && parts[1..3] == ["0", "0"] && parts[4..6] == ["0", "0"])
                .then(|| parts[0].parse().ok())
                .flatten()
        })
        .expect("a page scale")
}

/// The `(x, y)` of every text line start, in CSS px (`1 0 0 1 x y Tm`).
fn text_starts(pdf: &str) -> Vec<(f32, f32)> {
    pdf.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            (parts.len() == 7 && parts[6] == "Tm")
                .then(|| Some((parts[4].parse().ok()?, parts[5].parse().ok()?)))
                .flatten()
        })
        .collect()
}

fn assert_close(actual: f32, expected: f32, what: &str) {
    assert!(
        (actual - expected).abs() < 0.01,
        "{what}: {actual} instead of {expected}"
    );
}

#[test]
fn zoom_draws_the_content_smaller_and_keeps_the_paper_and_the_margins() {
    // The body's margin is content, so it is zoomed too.
    let html = "<style>body { margin: 0 }</style><p>Zoomed</p>";
    for mode in [Mode::Batch, Mode::Streaming] {
        let plain = build(html, 1.0, mode);
        let zoomed = build(html, 0.8, mode);

        for (zoomed, plain) in media_box(&zoomed).iter().zip(media_box(&plain)) {
            assert_close(*zoomed, plain, &format!("{mode:?}: paper"));
        }
        assert_close(
            page_scale(&plain),
            DEFAULT_SCALE,
            &format!("{mode:?}: scale"),
        );
        assert_close(
            page_scale(&zoomed),
            DEFAULT_SCALE * 0.8,
            &format!("{mode:?}: zoomed scale"),
        );

        // The left margin keeps its size on the paper: the text starts at the same x in pt.
        let (plain_x, _) = text_starts(&plain)[0];
        let (zoomed_x, _) = text_starts(&zoomed)[0];
        assert_close(
            zoomed_x * DEFAULT_SCALE * 0.8,
            plain_x * DEFAULT_SCALE,
            &format!("{mode:?}: left edge of the text in pt"),
        );
    }
}

#[test]
fn a_zoomed_out_page_fits_more_on_a_line() {
    // About 1000px of text on a page area 602px wide: two lines, or one at zoom 0.5, where the
    // page area is laid out 1204px wide.
    let html = format!("<p>{}</p>", "word ".repeat(150));
    let lines = |pdf: &str| {
        let mut ys: Vec<f32> = text_starts(pdf).iter().map(|&(_, y)| y).collect();
        ys.dedup();
        ys.len()
    };
    let plain = lines(&build(&html, 1.0, Mode::Batch));
    let zoomed = lines(&build(&html, 0.5, Mode::Batch));
    assert!(
        plain > zoomed,
        "{zoomed} lines at zoom 0.5, {plain} at zoom 1"
    );
}

#[test]
fn an_at_page_size_keeps_its_paper_size() {
    let html = "<style>@page { size: 400px 300px; margin: 0 }</style><p>Small page</p>";
    for mode in [Mode::Batch, Mode::Streaming] {
        let paper = media_box(&build(html, 0.5, mode));
        assert_close(paper[2], 400.0 * DEFAULT_SCALE, &format!("{mode:?}: width"));
        assert_close(
            paper[3],
            300.0 * DEFAULT_SCALE,
            &format!("{mode:?}: height"),
        );
    }
}
