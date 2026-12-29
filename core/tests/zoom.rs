//! E2E tests for `--zoom` (`PdfOutputOptions::zoom`, issue #215).
//!
//! As in wkhtmltopdf, the content is drawn `zoom` times larger while the paper and the margins
//! keep their size: the page is laid out `1 / zoom` times larger and drawn at `zoom` times the
//! scale. The PDFs are written uncompressed, so the page scale (the first `cm` of a page) and the
//! text positions (`Tm`, in CSS px before that scale) can be read back. A PDF of several
//! documents is in `multi_document.rs`.

mod common;

use std::rc::Rc;

use common::{font, Pdf};
use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode, TocHeading};
use sghtmltopdf::pdf::DEFAULT_SCALE;
use sghtmltopdf::sink::MemorySink;

const MODES: [Mode; 2] = [Mode::Batch, Mode::Streaming];

fn bytes_with(
    html: &str,
    zoom: f32,
    mode: Mode,
    configure: impl FnOnce(&mut EngineOptions),
) -> Vec<u8> {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.fonts = vec![FontSpec {
        path: font("DejaVuSans.ttf"),
        index: 0,
    }];
    options.output.compress = false;
    options.output.zoom = zoom;
    configure(&mut options);
    let mut engine = Engine::new(options, MemorySink::new());
    engine.feed(html.as_bytes()).unwrap();
    engine.finish().unwrap()
}

/// The PDF as text, one char per byte.
fn text_of(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

fn build(html: &str, zoom: f32, mode: Mode) -> String {
    text_of(&bytes_with(html, zoom, mode, |_| {}))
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

/// The scales the first page draws the header and footer HTML, the header line and the margin
/// boxes at, in that order, where they are not the page's own.
fn furniture_scales(pdf: &str) -> Vec<f32> {
    let page = page_scale(pdf);
    let lines: Vec<&str> = pdf.lines().collect();
    lines
        .windows(2)
        .filter(|lines| lines[0] == "q")
        .filter_map(|lines| {
            let parts: Vec<&str> = lines[1].split_whitespace().collect();
            let uniform = parts.len() == 7 && parts[6] == "cm" && parts[0] == parts[3];
            uniform.then(|| parts[0].parse::<f32>().unwrap() * page)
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
    for mode in MODES {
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
fn the_cover_and_the_toc_are_zoomed_too() {
    let html = format!("<p>{}</p>", "word ".repeat(150));
    for mode in MODES {
        let build = |zoom: f32| {
            bytes_with(&html, zoom, mode, |options| {
                options.cover_html = Some(html.clone());
                options.toc.enabled = true;
                let toc = html.clone();
                options.toc.build_html = Rc::new(move |_: &[TocHeading]| toc.clone());
            })
        };
        let bytes = build(0.5);
        let (plain, zoomed) = (Pdf::parse(&build(1.0)), Pdf::parse(&bytes));
        assert_eq!(zoomed.page_count(), 3, "{mode:?}");
        for page in 0..3 {
            let what = format!("{mode:?}: page {page}");
            assert_eq!(zoomed.page_size(page), plain.page_size(page), "{what}");
            assert_close(zoomed.page_scale(page), DEFAULT_SCALE * 0.5, &what);
        }
        // The same text wraps at the same places in all three.
        let starts = text_starts(&text_of(&bytes));
        let (first, rest) = starts.split_at(starts.len() / 3);
        assert_eq!(rest, [first, first].concat(), "{mode:?}");
    }
}

#[test]
fn the_header_and_footer_html_are_zoomed_and_the_header_line_is_not() {
    for mode in MODES {
        let pdf = text_of(&bytes_with("<p>Body</p>", 0.8, mode, |options| {
            options.output.header_line = true;
            options.header_footer_html.placeholders.page_token = "[page]".to_string();
            options.header_footer_html.placeholders.total_pages_token = "[topage]".to_string();
            options.header_footer_html.header = Some("<p>Header</p>".to_string());
            options.header_footer_html.footer = Some("<p>Footer</p>".to_string());
        }));
        assert_eq!(text_starts(&pdf).len(), 3, "{mode:?}: header, body, footer");
        // The header and the footer have the scale of the page, so they need none of their own.
        let scales = furniture_scales(&pdf);
        assert_eq!(scales.len(), 1, "{mode:?}: {scales:?}");
        assert_close(scales[0], DEFAULT_SCALE, &format!("{mode:?}: header line"));
    }
}

#[test]
fn margin_boxes_keep_their_size() {
    // As in wkhtmltopdf, whose text headers and footers are not zoomed.
    for mode in MODES {
        let build = |zoom: f32| {
            text_of(&bytes_with("<p>Body</p>", zoom, mode, |options| {
                options.extra_page_css =
                    Some(r#"@page { @top-center { content: "Head" } }"#.to_string());
            }))
        };
        let (plain, zoomed) = (build(1.0), build(0.8));
        let scales = furniture_scales(&zoomed);
        assert_eq!(scales.len(), 1, "{mode:?}: {scales:?}");
        assert_close(scales[0], DEFAULT_SCALE, &format!("{mode:?}: margin box"));
        // The margin box comes last on the page, in the px of the paper.
        assert_eq!(text_starts(&zoomed).last(), text_starts(&plain).last());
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
    for mode in MODES {
        let paper = media_box(&build(html, 0.5, mode));
        assert_close(paper[2], 400.0 * DEFAULT_SCALE, &format!("{mode:?}: width"));
        assert_close(
            paper[3],
            300.0 * DEFAULT_SCALE,
            &format!("{mode:?}: height"),
        );
    }
}
