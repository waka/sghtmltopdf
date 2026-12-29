//! E2E tests for smart shrinking (`--enable-smart-shrinking`, issue #209).
//!
//! As in wkhtmltopdf, a document is laid out on a page at least 1.25 times wider, and as wide as
//! its content when that is wider (at most twice as wide), then drawn at the scale that keeps
//! the paper size. The cover, the table of contents and the header and footer HTML each have a
//! scale of their own, and the margin boxes keep that of the paper. The PDFs are written
//! uncompressed, so the page scale (the first `cm` of a page) and the text positions (`Tm`, in
//! CSS px before that scale) can be read back.

use std::path::PathBuf;
use std::rc::Rc;

use sghtmltopdf::engine::{Engine, EngineError, EngineOptions, FontSpec, Mode, TocHeading};
use sghtmltopdf::pdf::DEFAULT_SCALE;
use sghtmltopdf::sink::MemorySink;
use sghtmltopdf::PageSettings;

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn try_build_with(
    html: &str,
    smart_shrinking: bool,
    mode: Mode,
    configure: impl FnOnce(&mut EngineOptions),
) -> Result<Vec<u8>, EngineError<std::io::Error>> {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.fonts = vec![FontSpec {
        path: PathBuf::from(FONT_PATH),
        index: 0,
    }];
    options.output.compress = false;
    options.smart_shrinking = smart_shrinking;
    configure(&mut options);
    let mut engine = Engine::new(options, MemorySink::new());
    engine.feed(html.as_bytes())?;
    engine.finish()
}

/// The PDF as text, one char per byte.
fn build_with(
    html: &str,
    smart_shrinking: bool,
    configure: impl FnOnce(&mut EngineOptions),
) -> String {
    let bytes = try_build_with(html, smart_shrinking, Mode::Batch, configure).unwrap();
    bytes.iter().map(|&b| b as char).collect()
}

fn build(html: &str, smart_shrinking: bool) -> String {
    build_with(html, smart_shrinking, |_| {})
}

/// A table of `columns` columns that cannot wrap (about 110px each), on an A4 page (794px wide)
/// whose content area is 602px wide.
fn wide_table_of(columns: usize) -> String {
    let cells: String = (0..columns)
        .map(|i| format!(r#"<td style="white-space: nowrap">Column {i} value</td>"#))
        .collect();
    format!("<h1>Wide</h1><table><tr>{cells}</tr></table><p>After the table</p>")
}

/// About 1000px: it fits once the page is laid out 1.7 times wider.
fn wide_table() -> String {
    wide_table_of(9)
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

/// Each `s 0 0 s 0 0 cm` that comes right after the line `previous`.
fn scales_after(pdf: &str, previous: &str) -> Vec<f32> {
    let lines: Vec<&str> = pdf.lines().collect();
    lines
        .windows(2)
        .filter(|lines| lines[0] == previous)
        .filter_map(|lines| {
            let parts: Vec<&str> = lines[1].split_whitespace().collect();
            let uniform = parts.len() == 7 && parts[6] == "cm" && parts[0] == parts[3];
            (uniform && parts[1..3] == ["0", "0"] && parts[4..6] == ["0", "0"])
                .then(|| parts[0].parse().ok())
                .flatten()
        })
        .collect()
}

/// The scale of each page, which its content starts with.
fn page_scales(pdf: &str) -> Vec<f32> {
    scales_after(pdf, "stream")
}

/// The scale of the first page.
fn page_scale(pdf: &str) -> f32 {
    page_scales(pdf)[0]
}

/// The scales of what the first page draws at another scale than its own: the header and
/// footer HTML, the header line and the margin boxes, in that order.
fn furniture_scales(pdf: &str) -> Vec<f32> {
    let page = page_scale(pdf);
    scales_after(pdf, "q").iter().map(|s| s * page).collect()
}

fn assert_scales(actual: &[f32], expected: &[f32]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!((a - e).abs() < 1e-3, "{actual:?} instead of {expected:?}");
    }
}

/// The scale of a document that fits the page.
const FITS: f32 = DEFAULT_SCALE / 1.25;
/// The scale of a document at least twice as wide as the page.
const WIDEST: f32 = DEFAULT_SCALE / 2.0;

/// The x of every text line start, in CSS px (`1 0 0 1 x y Tm`).
fn text_starts(pdf: &str) -> Vec<f32> {
    pdf.lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            (parts.len() == 7 && parts[6] == "Tm")
                .then(|| parts[4].parse().ok())
                .flatten()
        })
        .collect()
}

/// How far below the top of the page area a y in pt (from the bottom of the A4 paper) is, in
/// the CSS px of a page drawn at `scale`. The margin keeps its size on the paper.
fn px_below_page_area_top(y: f32, scale: f32) -> f32 {
    let settings = PageSettings::default();
    let paper_top = settings.size.height * DEFAULT_SCALE;
    (paper_top - settings.margin.top * DEFAULT_SCALE - y) / scale
}

/// The top of each link annotation to `#target`, in pt: its `/Rect` comes before its `/Dest`.
fn link_tops(pdf: &str) -> Vec<f32> {
    pdf.match_indices("/Dest /a_target")
        .map(|(at, _)| {
            let rect = &pdf[pdf[..at].rfind("/Rect [").unwrap()..at];
            array_after(rect, "/Rect")[3].parse().unwrap()
        })
        .collect()
}

#[test]
fn a_document_wider_than_the_page_is_shrunk_to_fit_the_paper() {
    let off = build(&wide_table(), false);
    let on = build(&wide_table(), true);

    // The paper does not change, the scale does.
    for (on, off) in media_box(&on).iter().zip(media_box(&off)) {
        assert!((on - off).abs() < 0.01, "paper {on} instead of {off}");
    }
    assert!((page_scale(&off) - DEFAULT_SCALE).abs() < 1e-4);
    let scale = page_scale(&on);
    assert!(
        scale < DEFAULT_SCALE / 1.5 && scale > DEFAULT_SCALE / 2.0,
        "the table is 1.5 to 2 times the content width: scale {scale}"
    );

    // Without it the last columns start past the paper's right edge, with it every text does not.
    let paper_width = PageSettings::default().size.width * DEFAULT_SCALE;
    assert!(text_starts(&off)
        .iter()
        .any(|x| x * DEFAULT_SCALE > paper_width));
    for x in text_starts(&on) {
        assert!(
            x * scale < paper_width,
            "text at {x}px drawn past the paper"
        );
    }
}

#[test]
fn a_document_that_fits_is_laid_out_1_25_times_wider() {
    // As in wkhtmltopdf, the page is always laid out at least 1.25 times wider and drawn at 0.8.
    let html = "<h1>Narrow</h1><table><tr><td>a</td><td>b</td></tr></table>";
    let off = build(html, false);
    let on = build(html, true);
    let scale = page_scale(&on);
    assert!((scale - DEFAULT_SCALE / 1.25).abs() < 1e-4, "scale {scale}");
    // Laid out the same, only further right by the margin, which is 1.25 times wider in px.
    let (on, off) = (text_starts(&on), text_starts(&off));
    let shift = on[0] - off[0];
    assert!(shift > 0.0);
    for (on, off) in on.iter().zip(&off) {
        assert!(
            (on - off - shift).abs() < 0.01,
            "{on} instead of {off} + {shift}"
        );
    }
}

#[test]
fn the_page_is_laid_out_at_most_twice_as_wide_as_the_paper() {
    // About 2200px of columns: the page is laid out 1588px wide (twice A4) and the rest is cut.
    let scale = page_scale(&build(&wide_table_of(20), true));
    assert!((scale - DEFAULT_SCALE / 2.0).abs() < 1e-3, "scale {scale}");
}

#[test]
fn the_limit_is_twice_the_page_width_whatever_the_zoom() {
    // `--zoom 0.8`: wkhtmltopdf still shrinks such a page by 2, and keeps the paper.
    let zoom = 0.8;
    let zoomed = |options: &mut EngineOptions| options.output.zoom = zoom;
    let pdf = build_with(&wide_table_of(20), true, zoomed);
    let scale = page_scale(&pdf);
    assert!(
        (scale - DEFAULT_SCALE * zoom / 2.0).abs() < 1e-3,
        "scale {scale}"
    );
    let plain = build(&wide_table_of(20), true);
    for (zoomed, plain) in media_box(&pdf).iter().zip(media_box(&plain)) {
        assert!(
            (zoomed - plain).abs() < 0.01,
            "paper {zoomed} instead of {plain}"
        );
    }
}

#[test]
fn a_box_wider_than_the_page_area_is_laid_out_again_once() {
    // A box 1.2 times as wide as the page area is 1.2 times as wide again on any wider page.
    // As in wkhtmltopdf, the page laid out 1.25 times wider is laid out again once, 1.2 times
    // wider still, not until the box stops growing.
    let html = r#"<style>body { margin: 0 }</style><div style="width: 120%">Wide</div>"#;
    let scale = page_scale(&build(html, true));
    assert!((scale - DEFAULT_SCALE / 1.5).abs() < 1e-3, "scale {scale}");
}

#[test]
fn only_a_rounding_error_past_the_page_area_does_not_shrink_the_page_further() {
    let wider_by = |px: &str| {
        let html = format!(
            r#"<style>body {{ margin: 0 }}</style>
            <div style="width: calc(100% + {px}); height: 50px"></div>"#
        );
        page_scale(&build(&html, true))
    };
    assert_eq!(wider_by("0.005px"), FITS);
    // A border 1px past it would be cut.
    assert!(wider_by("1px") < FITS);
}

#[test]
fn a_page_narrower_than_its_margins_is_not_shrunk_further() {
    for content in ["", "<p>Label</p>"] {
        let html = format!("<style>@page {{ size: 50mm 90mm }}</style>{content}");
        assert_scales(&[page_scale(&build(&html, true))], &[FITS]);
    }
}

#[test]
fn text_that_runs_past_its_box_shrinks_the_page() {
    // The paragraph is as wide as the page area, but its line cannot wrap.
    let html = format!(
        r#"<p style="white-space: nowrap">{}</p>"#,
        "a long line that cannot wrap ".repeat(8)
    );
    let scale = page_scale(&build(&html, true));
    assert!(scale < DEFAULT_SCALE / 1.5, "scale {scale}");
}

#[test]
fn a_wide_inline_block_shrinks_the_page() {
    // The inline-block is a box on a line, not a box of the flow: it is measured too.
    let html = r#"<p><span style="display: inline-block; width: 1000px">Wide</span></p>"#;
    let scale = page_scale(&build(html, true));
    assert!(scale < DEFAULT_SCALE / 1.5, "scale {scale}");
}

#[test]
fn content_clipped_by_its_box_does_not_shrink_the_page() {
    // The wide table sits in a box that clips it: nothing is drawn past the page area, so the
    // page is only laid out 1.25 times wider, as for any document.
    let html = format!(r#"<div style="overflow: hidden">{}</div>"#, wide_table());
    let scale = page_scale(&build(&html, true));
    assert!((scale - DEFAULT_SCALE / 1.25).abs() < 1e-4, "scale {scale}");
}

#[test]
fn overflow_on_the_body_does_not_stop_the_page_from_shrinking() {
    // The body's `overflow` applies to the viewport, which printing does not clip, so the table
    // is measured and nothing is cut, as in wkhtmltopdf.
    let html = format!("<style>body {{ overflow: hidden }}</style>{}", wide_table());
    let scale = page_scale(&build(&html, true));
    assert!(scale < DEFAULT_SCALE / 1.5, "scale {scale}");
}

#[test]
fn overflow_on_the_root_element_does_not_stop_the_page_from_shrinking() {
    // The root element's `overflow` applies to the viewport, which printing does not clip.
    let html = format!("<style>html {{ overflow: hidden }}</style>{}", wide_table());
    let scale = page_scale(&build(&html, true));
    assert!(scale < DEFAULT_SCALE / 1.5, "scale {scale}");
}

#[test]
fn the_body_clips_when_the_root_element_clips_too() {
    // The body's `overflow` applies to the viewport only when the root's is `visible`. Here it
    // clips the table, so the page is only laid out 1.25 times wider, as in wkhtmltopdf.
    let html = format!(
        "<style>html, body {{ overflow: hidden }}</style>{}",
        wide_table()
    );
    let scale = page_scale(&build(&html, true));
    assert!((scale - DEFAULT_SCALE / 1.25).abs() < 1e-4, "scale {scale}");
}

#[test]
fn a_fixed_box_does_not_shrink_the_page() {
    // As in wkhtmltopdf, a fixed box is placed against each page and is not measured.
    let html = r#"<p>Text</p><div style="position: fixed; left: 1000px">Fixed</div>"#;
    let scale = page_scale(&build(html, true));
    assert!((scale - DEFAULT_SCALE / 1.25).abs() < 1e-4, "scale {scale}");
}

#[test]
fn links_the_toc_and_bookmarks_point_at_their_heading_on_a_shrunk_page() {
    let html = format!(
        r##"<p><a href="#target">To the heading</a></p>{}
        <h2 id="target" style="break-before: page; bookmark-level: 1">Target</h2><p>After</p>"##,
        wide_table()
    );
    let toc = |options: &mut EngineOptions| {
        options.toc.enabled = true;
        options.toc.build_html = Rc::new(|headings: &[TocHeading]| {
            headings
                .iter()
                .map(|h| format!(r##"<p><a href="#{}">{}</a></p>"##, h.anchor, h.title))
                .collect()
        });
    };
    let off = build_with(&html, false, toc);
    let on = build_with(&html, true, toc);
    // The table of contents fits its page, and is shrunk less than the document.
    let (scale_off, scales_on) = (page_scale(&off), page_scales(&on));
    let (toc_scale, scale_on) = (scales_on[0], scales_on[1]);
    assert_scales(&[toc_scale], &[FITS]);
    assert!(scale_on < toc_scale, "the document is shrunk");

    // On the shrunk page, everything is as far below the top of the page area as without
    // shrinking, in the page's CSS px: the heading's destination, its bookmark, and the link in
    // the body and the TOC entry that go to it.
    let destination = |pdf: &str| array_after(pdf, "/a_target ").join(" ");
    let top =
        |destination: &str| -> f32 { destination.split(' ').nth(5).unwrap().parse().unwrap() };
    let (dest_off, dest_on) = (destination(&off), destination(&on));
    let (below_off, below_on) = (
        px_below_page_area_top(top(&dest_off), scale_off),
        px_below_page_area_top(top(&dest_on), scale_on),
    );
    assert!(
        (below_on - below_off).abs() < 0.5,
        "the destination is {below_on}px below the top instead of {below_off}px"
    );
    let bookmark =
        |pdf: &str| array_after(&pdf[pdf.find("/Title (Target)").unwrap()..], "/Dest").join(" ");
    assert_eq!(
        bookmark(&on),
        dest_on,
        "the bookmark goes where the links go"
    );

    let (links_off, links_on) = (link_tops(&off), link_tops(&on));
    assert_eq!((links_off.len(), links_on.len()), (2, 2));
    // The entry of the table of contents, then the link in the body.
    for ((off, on), scale_on) in links_off.iter().zip(&links_on).zip([toc_scale, scale_on]) {
        let (below_off, below_on) = (
            px_below_page_area_top(*off, scale_off),
            px_below_page_area_top(*on, scale_on),
        );
        assert!(
            (below_on - below_off).abs() < 0.5,
            "a link is {below_on}px below the top instead of {below_off}px"
        );
    }
}

/// A table of contents that is only as wide as `html`.
fn toc_of(html: String) -> impl FnOnce(&mut EngineOptions) {
    move |options| {
        options.toc.enabled = true;
        options.toc.build_html = Rc::new(move |_: &[TocHeading]| html.clone());
    }
}

#[test]
fn the_cover_the_toc_and_the_document_are_each_shrunk_on_their_own() {
    let (fits, widest) = ("<p>Fits</p>".to_string(), wide_table_of(20));
    for (cover, toc, body) in [
        (&fits, &fits, &widest),
        (&fits, &widest, &fits),
        (&widest, &fits, &fits),
    ] {
        let pdf = build_with(body, true, |options| {
            options.cover_html = Some(cover.clone());
            toc_of(toc.clone())(options);
        });
        let scale = |html: &String| if *html == fits { FITS } else { WIDEST };
        assert_scales(&page_scales(&pdf), &[scale(cover), scale(toc), scale(body)]);
        // The paper is the same for all three.
        let boxes: Vec<&str> = pdf
            .match_indices("/MediaBox")
            .map(|(at, _)| &pdf[at..at + pdf[at..].find(']').unwrap()])
            .collect();
        assert_eq!(boxes.len(), 3);
        assert!(boxes.iter().all(|b| *b == boxes[0]), "{boxes:?}");
    }
}

#[test]
fn a_link_of_the_cover_is_placed_at_the_scale_of_the_cover() {
    // The `%` makes the link wait for the end of the PDF, when the document's scale is in use.
    let rect = |body: &str| {
        let pdf = build_with(body, true, |options| {
            options.cover_html = Some(r##"<p><a href="#100%25">Link</a></p>"##.to_string());
        });
        array_after(&pdf, "/Rect").join(" ")
    };
    assert_eq!(rect(&wide_table_of(20)), rect("<p>Fits</p>"));
}

#[test]
fn the_header_and_footer_html_are_each_shrunk_on_their_own() {
    let (fits, widest) = ("<p>Fits</p>".to_string(), wide_table_of(20));
    let scales = |header: &String, footer: &String, body: &String| {
        furniture_scales(&build_with(body, true, |options| {
            options.output.header_line = true;
            options.header_footer_html.placeholders.page_token = "[page]".to_string();
            options.header_footer_html.placeholders.total_pages_token = "[topage]".to_string();
            options.header_footer_html.header = Some(header.clone());
            options.header_footer_html.footer = Some(footer.clone());
        }))
    };
    // The header line, drawn last, has the scale of the paper. What has that of the page needs no
    // scale of its own.
    assert_scales(&scales(&fits, &fits, &widest), &[FITS, FITS, DEFAULT_SCALE]);
    assert_scales(&scales(&widest, &fits, &fits), &[WIDEST, DEFAULT_SCALE]);
    assert_scales(&scales(&fits, &widest, &fits), &[WIDEST, DEFAULT_SCALE]);
}

#[test]
fn the_header_html_is_clipped_to_the_margin_it_has_on_the_paper() {
    let pdf = build_with(&wide_table_of(20), true, |options| {
        options.header_footer_html.header = Some("<p>Fits</p>".to_string());
        options.header_footer_html.placeholders.page_token = "[page]".to_string();
        options.header_footer_html.placeholders.total_pages_token = "[topage]".to_string();
    });
    // `x y width height re`, then `W`, in the px of the header.
    let lines: Vec<&str> = pdf.lines().collect();
    let clip = lines.windows(2).find(|lines| lines[1] == "W").unwrap()[0];
    let clip: Vec<f32> = clip
        .split_whitespace()
        .take(4)
        .map(|n| n.parse().unwrap())
        .collect();
    let settings = PageSettings::default();
    let margin = [
        settings.margin.left,
        settings.size.height - settings.margin.top,
        settings.content_width(),
        settings.margin.top,
    ];
    for (actual, expected) in clip.iter().zip(margin) {
        assert!((actual - expected * 1.25).abs() < 0.01, "{clip:?}");
    }
}

#[test]
fn margin_boxes_and_the_header_line_are_not_shrunk() {
    // As in wkhtmltopdf, whose text headers and footers keep their size.
    let furniture = |options: &mut EngineOptions| {
        options.extra_page_css = Some(r#"@page { @top-center { content: "Head" } }"#.to_string());
        options.output.header_line = true;
    };
    // The margin box and the line come last on the page, in the px of the unshrunk paper.
    let drawn = |pdf: &str| {
        let line = pdf.lines().rfind(|l| l.ends_with(" l")).unwrap();
        (*text_starts(pdf).last().unwrap(), line.to_string())
    };
    let html = wide_table_of(20);
    let off = build_with(&html, false, furniture);
    let on = build_with(&html, true, furniture);
    assert_scales(&furniture_scales(&on), &[DEFAULT_SCALE, DEFAULT_SCALE]);
    assert_eq!(drawn(&on), drawn(&off));
}

#[test]
fn smart_shrinking_cannot_be_used_in_streaming_mode() {
    match try_build_with(&wide_table(), true, Mode::Streaming, |_| {}) {
        Err(EngineError::UnsupportedInStreamingMode(message)) => {
            assert!(message.contains("smart shrinking"), "{message}");
        }
        other => panic!("expected UnsupportedInStreamingMode, got {other:?}"),
    }
}
