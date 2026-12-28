//! E2E tests for `opacity`/`transform`.
//!
//! The same approach as `paged_media.rs`, using the `Engine` API directly and checking both
//! batch and streaming modes (`opacity` is implemented as a PDF transparency group, a Form
//! XObject with `/Group /S /Transparency`, so this confirms that `/Subtype /Form` and
//! `/Transparency` really appear in the generated PDF bytes).

mod common;

use common::Pdf;
use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::sink::MemorySink;

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn font_spec() -> FontSpec {
    FontSpec {
        path: FONT_PATH.into(),
        index: 0,
    }
}

fn count_occurrences(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

/// A PDF's content stream is FlateDecode compressed, so searching for an operator inside it
/// such as `cm` requires inflating first
/// (the same logic as the identically named function in `paged_media.rs`).
fn decompressed_stream_bytes(pdf_bytes: &[u8]) -> Vec<u8> {
    fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    let mut out = Vec::new();
    let mut i = 0;
    while let Some(pos) = find_subslice(&pdf_bytes[i..], b"/Length ") {
        let len_start = i + pos + b"/Length ".len();
        let mut len_end = len_start;
        while len_end < pdf_bytes.len() && pdf_bytes[len_end].is_ascii_digit() {
            len_end += 1;
        }
        let Some(length) = std::str::from_utf8(&pdf_bytes[len_start..len_end])
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
        else {
            i = len_end.max(i + pos + 1);
            continue;
        };
        let Some(stream_rel) = find_subslice(&pdf_bytes[len_end..], b"stream\n") else {
            break;
        };
        let data_start = len_end + stream_rel + b"stream\n".len();
        let data_end = data_start + length;
        if data_end > pdf_bytes.len() {
            i = len_end;
            continue;
        }
        let raw = &pdf_bytes[data_start..data_end];

        let mut decoder = flate2::read::ZlibDecoder::new(raw);
        let mut decompressed = Vec::new();
        if std::io::Read::read_to_end(&mut decoder, &mut decompressed).is_ok() {
            out.extend_from_slice(&decompressed);
        } else {
            out.extend_from_slice(raw);
        }
        out.push(b'\n');

        i = data_end;
    }
    out
}

fn build_pdf(html: &str, mode: Mode) -> Vec<u8> {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.fonts = vec![font_spec()];
    let mut engine = Engine::new(options, MemorySink::new());
    engine.feed(html.as_bytes()).unwrap();
    let bytes = engine.finish().unwrap();
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(count_occurrences(&bytes, b"%%EOF") > 0);
    bytes
}

#[test]
fn transform_emits_a_cm_operator_but_a_plain_box_does_not() {
    let with_transform = build_pdf(
        r#"<html><head><style>
             .box { width: 50px; height: 50px; background-color: red; transform: rotate(10deg); }
           </style></head><body><div class="box"></div></body></html>"#,
        Mode::Batch,
    );
    let plain = build_pdf(
        r#"<html><head><style>
             .box { width: 50px; height: 50px; background-color: red; }
           </style></head><body><div class="box"></div></body></html>"#,
        Mode::Batch,
    );
    let with_transform_content = decompressed_stream_bytes(&with_transform);
    let plain_content = decompressed_stream_bytes(&plain);
    // Every page starts with one CTM converting CSS px to pt, so even a page not using
    // `transform` emits one `cm`.
    // `transform` stacks another `cm` on top of that.
    let plain_cm = count_occurrences(&plain_content, b" cm\n");
    assert_eq!(plain_cm, 1, "only the page scale CTM should be present");
    assert!(
        count_occurrences(&with_transform_content, b" cm\n") > plain_cm,
        "transform must emit an additional cm operator"
    );
}

#[test]
fn opacity_below_one_creates_an_isolated_transparency_group_form_xobject() {
    let bytes = build_pdf(
        r#"<html><head><style>
             .box { width: 50px; height: 50px; background-color: red; opacity: 0.5; }
           </style></head><body><div class="box"></div></body></html>"#,
        Mode::Batch,
    );
    assert!(count_occurrences(&bytes, b"/Subtype /Form") > 0);
    assert!(count_occurrences(&bytes, b"/S /Transparency") > 0);
}

#[test]
fn opacity_of_one_does_not_create_a_form_xobject() {
    let bytes = build_pdf(
        r#"<html><head><style>
             .box { width: 50px; height: 50px; background-color: red; }
           </style></head><body><div class="box"></div></body></html>"#,
        Mode::Batch,
    );
    assert_eq!(count_occurrences(&bytes, b"/Subtype /Form"), 0);
}

#[test]
fn nested_opacity_creates_two_form_xobjects() {
    let bytes = build_pdf(
        r#"<html><head><style>
             .outer { width: 100px; height: 100px; background-color: green; opacity: 0.7; }
             .inner { width: 50px; height: 50px; background-color: yellow; opacity: 0.5; }
           </style></head><body>
             <div class="outer"><div class="inner"></div></div>
           </body></html>"#,
        Mode::Batch,
    );
    assert_eq!(count_occurrences(&bytes, b"/Subtype /Form"), 2);
}

#[test]
fn opacity_and_transform_combined_render_a_valid_pdf_end_to_end() {
    let bytes = build_pdf(
        r#"<html><head><style>
             .box {
               width: 80px; height: 40px; background-color: blue;
               opacity: 0.6; transform: rotate(15deg) scale(1.2);
             }
           </style></head><body><div class="box">hi</div></body></html>"#,
        Mode::Batch,
    );
    assert!(count_occurrences(&bytes, b"/Subtype /Form") > 0);
    assert!(count_occurrences(&bytes, b"/S /Transparency") > 0);
}

#[test]
fn opacity_works_end_to_end_in_streaming_mode_too() {
    let bytes = build_pdf(
        r#"<html><head><style>
             .box { width: 50px; height: 50px; background-color: red; opacity: 0.5; }
           </style></head><body><div class="box"></div></body></html>"#,
        Mode::Streaming,
    );
    assert!(count_occurrences(&bytes, b"/Subtype /Form") > 0);
    assert!(count_occurrences(&bytes, b"/S /Transparency") > 0);
}

#[test]
fn transform_works_end_to_end_in_streaming_mode_too() {
    let bytes = build_pdf(
        r#"<html><head><style>
             .box { width: 50px; height: 50px; background-color: red; transform: rotate(10deg); }
           </style></head><body><div class="box"></div></body></html>"#,
        Mode::Streaming,
    );
    let content = decompressed_stream_bytes(&bytes);
    assert!(count_occurrences(&content, b" cm\n") > 0);
}

/// An element right under `<body>` with no background and no border is still drawn with what
/// its own style says, in streaming mode as in batch.
#[test]
fn a_top_level_element_without_a_decoration_keeps_its_style_in_streaming_mode() {
    let element =
        |style: &str| format!("<div style=\"height: 20px; {style}\">Text</div><p>After</p>");
    let table = |style: &str| {
        let cell = "<td style=\"border: 2px solid\">x</td>";
        format!("<table style=\"{style}\"><tr>{cell}{cell}</tr></table>")
    };
    let operators = |html: &str, before: &str, mode| {
        let mut options = EngineOptions::default();
        options.mode = mode;
        options.fonts = vec![font_spec()];
        options.disable_system_fonts = true;
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(format!("{before}{html}").as_bytes()).unwrap();
        let pdf = Pdf::parse(&engine.finish().unwrap());
        pdf.page_operators(pdf.page_count() - 1)
    };
    // The second one moves to a new page, so the element is laid out before its page starts.
    let filler = "<div style=\"height: 1000px\"></div>";
    for before in ["", filler] {
        let plain = operators(&element(""), before, Mode::Batch);
        for style in [
            "opacity: 0.5",
            "transform: rotate(10deg)",
            "overflow: hidden",
            "box-shadow: 2px 2px red",
            "outline: 2px solid red",
            "visibility: hidden",
            "opacity: 0.5; break-before: page",
        ] {
            let html = element(style);
            let batch = operators(&html, before, Mode::Batch);
            assert_ne!(batch, plain, "{style}");
            assert_eq!(operators(&html, before, Mode::Streaming), batch, "{style}");
        }
        let html = table("border-collapse: collapse");
        let batch = operators(&html, before, Mode::Batch);
        assert_ne!(batch, operators(&table(""), before, Mode::Batch));
        assert_eq!(operators(&html, before, Mode::Streaming), batch);
    }
}

/// The header and the footer are documents of their own, so their elements can have the same
/// `NodeId` as each other and as those of the body. Each opacity group has to be drawn where it
/// belongs, also where the total makes the header wait for the end of the PDF.
#[test]
fn opacity_in_the_header_and_the_footer_draws_each_group_in_its_own_place() {
    let body = "<p style=\"opacity: 0.8; background: red\">Body</p>\
                <p style=\"opacity: 0.8; background: red; break-before: page\">Second</p>";
    for mode in [Mode::Batch, Mode::Streaming] {
        for (header, expected) in [
            ("Head", ["BodyHeadinnerFoot", "SecondHeadinnerFoot"]),
            (
                "Head[page]/[topage]",
                ["BodyHead1/2innerFoot", "SecondHead2/2innerFoot"],
            ),
        ] {
            let mut options = EngineOptions::default();
            options.mode = mode;
            options.fonts = vec![font_spec()];
            let header_footer = &mut options.header_footer_html;
            header_footer.header = Some(format!(
                "<p style=\"opacity: 0.5\">{header}<b style=\"opacity: 0.2; \
                 display: inline-block\">inner</b></p>"
            ));
            header_footer.footer = Some("<p style=\"opacity: 0.5\">Foot</p>".to_string());
            header_footer.placeholders.page_token = "[page]".to_string();
            header_footer.placeholders.total_pages_token = "[topage]".to_string();
            let mut engine = Engine::new(options, MemorySink::new());
            engine.feed(body.as_bytes()).unwrap();
            let bytes = engine.finish().unwrap();
            let pdf = Pdf::parse(&bytes);
            assert_eq!(pdf.page_texts(), expected, "{mode:?} {header}");
            // On each page, the body and the footer have one group, and the header has two. A form
            // lists those of its own document only.
            assert_eq!(
                pdf.forms_listed_by_opacity_groups(),
                [1, 1, 1, 1, 2, 2, 2, 2],
                "{mode:?} {header}"
            );
        }
    }
}

/// `body` on pages of 400px by 300px without margins, with `style` in place of `STYLE`.
fn small_pages(body: &str, style: &str, mode: Mode) -> Pdf {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.fonts = vec![font_spec()];
    options.disable_system_fonts = true;
    let mut engine = Engine::new(options, MemorySink::new());
    let html = format!(
        "<!doctype html><style>@page {{ size: 400px 300px; margin: 0 }} \
         html, body, p {{ margin: 0 }} td {{ padding: 0 }}</style>{}",
        body.replace("STYLE", style)
    );
    engine.feed(html.as_bytes()).unwrap();
    Pdf::parse(&engine.finish().unwrap())
}

fn lines(range: std::ops::Range<usize>) -> String {
    range.map(|i| format!("W{i:03}<br>")).collect()
}

fn paragraphs(count: usize) -> String {
    (0..count).map(|i| format!("<p>P{i:03}</p>")).collect()
}

/// A row too tall for a page, reached where the page before it is full, starts on the next page.
/// Its first piece used to be empty and to share that page with the second one, which drew the
/// opacity group of the cell twice and left a blank page at the end.
#[test]
fn a_tall_cell_after_a_full_page_is_drawn_once() {
    let body = format!(
        "<div style=\"height: 300px\">Before</div>\
         <table style=\"padding: 3px\"><tr><td style=\"STYLE\">{}</td></tr></table>",
        lines(16..32)
    );
    for mode in [Mode::Batch, Mode::Streaming] {
        for style in ["", "opacity: 0.5"] {
            let pdf = small_pages(&body, style, mode);
            let texts = pdf.page_texts();
            assert_eq!(texts[0], "Before", "{mode:?} {style}");
            assert_eq!(
                texts[1..].concat(),
                lines(16..32).replace("<br>", ""),
                "{mode:?} {style}"
            );
            assert!(texts.iter().all(|text| !text.is_empty()), "{texts:?}");
            let groups = usize::from(!style.is_empty());
            for page in 1..texts.len() {
                assert_eq!(pdf.page_forms(page).len(), groups, "{mode:?} {style}");
            }
        }
    }
}

/// `opacity` and `transform` apply to all that a split element holds, on every page, whatever
/// it is split as and whether or not it has a background. The pages break where they do without.
#[test]
fn opacity_and_transform_reach_the_content_of_an_element_split_across_pages() {
    let paragraphs = paragraphs(40);
    let overflowing = format!("<div style=\"height: 50px\">{paragraphs}</div>");
    let bodies = [
        ("block", format!("<div style=\"STYLE\">{paragraphs}</div>")),
        (
            "background",
            format!("<div style=\"background: red; STYLE\">{paragraphs}</div>"),
        ),
        (
            "background inside",
            format!(
                "<div style=\"STYLE\"><div style=\"background: red; position: relative; \
                 z-index: 1\">{paragraphs}</div></div>"
            ),
        ),
        (
            "fixed height",
            format!("<div style=\"background: red; height: 350px; STYLE\">{paragraphs}</div>"),
        ),
        ("lines", format!("<p style=\"STYLE\">{}</p>", lines(0..40))),
        (
            "float",
            format!("<div style=\"float: left; STYLE\">{paragraphs}</div>"),
        ),
        (
            "float inside",
            format!("<div style=\"STYLE\"><div style=\"float: left\">{paragraphs}</div>x</div>"),
        ),
        (
            "column flex",
            format!(
                "<div style=\"display: flex; flex-direction: column; STYLE\">{paragraphs}</div>"
            ),
        ),
        (
            "cell",
            format!("<table><tr><td style=\"STYLE\">{paragraphs}</td></tr></table>"),
        ),
        (
            "overflowed cell",
            format!("<table><tr><td style=\"STYLE\">{overflowing}</td></tr></table>"),
        ),
        (
            "overflowed table",
            format!(
                "<table style=\"STYLE\"><tr><td>{overflowing}</td></tr>\
                 <tr><td>Last</td></tr></table>"
            ),
        ),
        (
            "overflowed grid",
            format!(
                "<div style=\"display: grid; STYLE\"><div>{overflowing}</div><p>Last</p></div>"
            ),
        ),
        (
            "overflowed flex item",
            format!("<div style=\"display: flex\"><div style=\"STYLE\">{overflowing}</div></div>"),
        ),
    ];
    let is_text = |operator: &String| matches!(operator.as_str(), "Tj" | "TJ");
    for mode in [Mode::Batch, Mode::Streaming] {
        for (name, body) in &bodies {
            let plain = small_pages(body, "", mode);
            assert!(plain.page_count() > 1, "{name}");
            let faded = small_pages(body, "opacity: 0.5", mode);
            let moved = small_pages(body, "transform: translate(1px, 0)", mode);
            assert_eq!(faded.page_texts(), plain.page_texts(), "{mode:?} {name}");
            assert_eq!(moved.page_texts(), plain.page_texts(), "{mode:?} {name}");
            for page in 0..plain.page_count() {
                let own = faded.page_operators_outside_forms(page);
                assert!(!own.iter().any(is_text), "{mode:?} {name} page {page}");
                // The first `cm` is the scale of the page.
                let own = moved.page_operators_outside_forms(page);
                let before_text = own.iter().take_while(|operator| !is_text(operator));
                let transforms = before_text.filter(|operator| *operator == "cm").count();
                assert_eq!(transforms, 2, "{mode:?} {name} page {page}");
                // The background is on the same pages, and below the text as without.
                let fills = |pdf: &Pdf| {
                    let operators = pdf.page_operators(page);
                    let first = operators.iter().position(|operator| operator == "f");
                    let text = operators.iter().position(is_text);
                    (
                        operators.iter().filter(|operator| *operator == "f").count(),
                        first < text,
                    )
                };
                assert_eq!(fills(&faded), fills(&plain), "{mode:?} {name} page {page}");
            }
        }
    }
}

/// What overflows a table and the rows after it are two groups of one element on one page. Each
/// has a form of its own.
#[test]
fn two_opacity_groups_of_one_element_on_a_page_do_not_share_a_form() {
    let body = format!(
        "<table style=\"STYLE\"><tr><td><div style=\"height: 50px\">{}</div></td></tr>\
         <tr><td>Last</td></tr></table>",
        paragraphs(20)
    );
    for mode in [Mode::Batch, Mode::Streaming] {
        let pdf = small_pages(&body, "opacity: 0.5", mode);
        let forms = pdf.page_forms(1);
        assert_eq!(forms.len(), 2, "{mode:?}");
        assert_ne!(forms[0], forms[1], "{mode:?}");
        assert!(pdf.page_texts()[1].ends_with("P019Last"), "{mode:?}");
    }
}
