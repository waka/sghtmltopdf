//! Several documents in one PDF (#173): `Engine::begin_document`.
//!
//! The expected values come from the rules agreed in the issue: each document starts on a
//! new page; page numbers and `counter(pages)` run across the PDF; CSS and `@page` are each
//! document's own, as are fonts, `id`s and base directories; the cover, header, footer and
//! user style sheets are shared. Where a document is meant to look as it would by itself,
//! the expected value is what converting it by itself gives.

mod common;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use common::{font, Pdf};
use sghtmltopdf::engine::{DocumentOptions, Engine, EngineOptions, FontSpec, Mode, TocHeading};
use sghtmltopdf::sink::MemorySink;

const MODES: [Mode; 2] = [Mode::Batch, Mode::Streaming];

fn options(mode: Mode) -> EngineOptions {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.disable_system_fonts = true;
    // Without a date the PDF carries the current time.
    options.output.metadata.creation_date = Some(0);
    options.fonts = vec![FontSpec {
        path: font("DejaVuSans.ttf"),
        index: 0,
    }];
    options
}

/// A document and the directory its relative references are read from.
struct Doc<'a> {
    html: &'a str,
    base_dir: Option<&'a Path>,
}

fn doc(html: &str) -> Doc<'_> {
    Doc {
        html,
        base_dir: None,
    }
}

fn try_convert(options: EngineOptions, documents: &[Doc<'_>]) -> Result<Vec<u8>, String> {
    let mut engine = Engine::new(options, MemorySink::new());
    for document in documents {
        let mut document_options = DocumentOptions::default();
        document_options.base_dir = document.base_dir.map(Path::to_path_buf);
        engine
            .begin_document(document_options)
            .map_err(|e| e.to_string())?;
        engine
            .feed(document.html.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    engine.finish().map_err(|e| e.to_string())
}

fn convert(options: EngineOptions, documents: &[Doc<'_>]) -> Pdf {
    Pdf::parse(&try_convert(options, documents).unwrap())
}

fn convert_all(mode: Mode, documents: &[&str]) -> Pdf {
    let documents: Vec<Doc<'_>> = documents.iter().map(|html| doc(html)).collect();
    convert(options(mode), &documents)
}

/// A temporary directory holding `files`, removed when dropped.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let path =
            std::env::temp_dir().join(format!("sghtmltopdf-multi-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        for (file, contents) in files {
            std::fs::write(path.join(file), contents).unwrap();
        }
        Self(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const NUMBERED: &str = "<style>@page { @bottom-center { \
                        content: \"p\" counter(page) \"of\" counter(pages) } }</style>";

#[test]
fn each_document_starts_on_a_new_page_and_page_numbers_run_across() {
    let first = format!("{NUMBERED}<p>alpha</p>");
    let second = format!("{NUMBERED}<p>beta</p><p style='break-before: page'>gamma</p>");
    for mode in MODES {
        let pdf = convert_all(mode, &[&first, &second]);
        assert_eq!(
            pdf.page_texts(),
            ["alphap1of3", "betap2of3", "gammap3of3"],
            "{mode:?}"
        );
    }
}

#[test]
fn counter_pages_of_a_later_document_alone_counts_every_page() {
    let second = format!("{NUMBERED}<p>beta</p>");
    for mode in MODES {
        let pdf = convert_all(mode, &["<p>alpha</p>", &second]);
        assert_eq!(pdf.page_texts(), ["alpha", "betap2of2"], "{mode:?}");
    }
}

#[test]
fn page_offset_applies_once_to_the_whole_pdf() {
    for mode in MODES {
        let mut options = options(mode);
        options.page_offset = 3;
        options.extra_page_css =
            Some("@page { @bottom-center { content: \"p\" counter(page) } }".to_owned());
        let pdf = convert(options, &[doc("<p>a</p>"), doc("<p>b</p>")]);
        assert_eq!(pdf.page_texts(), ["ap4", "bp5"], "{mode:?}");
    }
}

#[test]
fn the_shared_html_footer_numbers_the_pages_across_the_documents() {
    for mode in MODES {
        let mut options = options(mode);
        options.header_footer_html.footer = Some("<div>n[page]t[topage]</div>".to_owned());
        options.header_footer_html.placeholders.page_token = "[page]".to_owned();
        options.header_footer_html.placeholders.total_pages_token = "[topage]".to_owned();
        let pdf = convert(options, &[doc("<p>a</p>"), doc("<p>b</p>")]);
        assert_eq!(pdf.page_texts(), ["an1t2", "bn2t2"], "{mode:?}");
    }
}

#[test]
fn each_document_has_its_own_at_page_size_starting_from_the_options() {
    let first = "<style>@page { size: 200px 300px }</style><p>a</p>";
    let second = "<p>b</p>";
    let third = "<style>@page { size: 400px 100px }</style><p>c</p>";
    for mode in MODES {
        let pdf = convert_all(mode, &[first, second, third]);
        let alone = convert_all(mode, &[second]);
        // 1 CSS px is 0.75 pt.
        assert_eq!(pdf.page_size(0), (150.0, 225.0), "{mode:?}");
        assert_eq!(pdf.page_size(1), alone.page_size(0), "{mode:?}");
        assert_eq!(pdf.page_size(2), (300.0, 75.0), "{mode:?}");
    }
}

#[test]
fn css_applies_to_its_own_document_only() {
    let first = "<style>p { display: none } p::after { content: \"x\" }</style><p>a</p>b";
    for mode in MODES {
        let pdf = convert_all(mode, &[first, "<p>visible</p>"]);
        assert_eq!(pdf.page_texts(), ["b", "visible"], "{mode:?}");
    }
}

#[test]
fn at_page_first_is_the_first_page_of_each_document() {
    let html = "<style>@page :first { @bottom-center { content: \"first\" } }</style>\
                <p>a</p><p style='break-before: page'>b</p>";
    for mode in MODES {
        let pdf = convert_all(mode, &[html, html]);
        assert_eq!(pdf.page_texts(), ["afirst", "b", "afirst", "b"], "{mode:?}");
    }
}

#[test]
fn user_style_sheets_apply_to_every_document() {
    for mode in MODES {
        let mut options = options(mode);
        options.content.user_stylesheets = vec!["p::after { content: \"u\" }".to_owned()];
        let pdf = convert(options, &[doc("<p>a</p>"), doc("<p>b</p>")]);
        assert_eq!(pdf.page_texts(), ["au", "bu"], "{mode:?}");
    }
}

#[test]
fn ids_and_internal_links_stay_in_their_own_document() {
    let html = "<a href='#t'>go</a><p id='t' style='break-before: page'>target</p>";
    for mode in MODES {
        let pdf = convert_all(mode, &[html, html]);
        assert_eq!(pdf.link_target_pages(0), [Some(1)], "{mode:?}");
        assert_eq!(pdf.link_target_pages(2), [Some(3)], "{mode:?}");
    }
}

#[test]
fn ids_with_characters_outside_ascii_name_their_own_documents_destinations() {
    // #207 and the percent-encoded links of the HTML Standard, in a document that is not the
    // first: a link finds the element whose id it writes, as written or percent-decoded, and
    // not the one of the same id in another document.
    let html = "<a href='#%E3%81%AF'>a</a><a href='#は'>b</a>\
                <p id='は' style='break-before: page'>target</p>";
    for mode in MODES {
        let pdf = convert_all(mode, &[html, html]);
        assert_eq!(pdf.link_target_pages(0), [Some(1), Some(1)], "{mode:?}");
        assert_eq!(pdf.link_target_pages(2), [Some(3), Some(3)], "{mode:?}");
    }
}

#[test]
fn smart_shrinking_shrinks_each_document_on_its_own() {
    let wide = "<div style='width: 200%'><a href='#t'>wide</a></div><p id='t'>t</p>";
    let fits = "<div><a href='#t'>fits</a></div><p id='t'>t</p>";
    let shrunk = || {
        let mut options = options(Mode::Batch);
        options.smart_shrinking = true;
        options
    };
    for documents in [[wide, fits], [fits, wide]] {
        let pdf = convert(shrunk(), &documents.map(doc));
        for (page, html) in documents.into_iter().enumerate() {
            let alone = convert(shrunk(), &[doc(html)]);
            assert_eq!(pdf.page_scale(page), alone.page_scale(0), "{html}");
            assert_eq!(pdf.page_size(page), alone.page_size(0), "{html}");
            assert_eq!(pdf.link_rects(page), alone.link_rects(0), "{html}");
        }
        assert_ne!(pdf.page_scale(0), pdf.page_scale(1));
    }
}

#[test]
fn zoom_applies_to_every_document() {
    let documents = [
        "<p><a href='#t'>one</a></p><p id='t'>t</p>",
        "<style>@page { size: 400px 300px }</style><p><a href='#t'>two</a></p><p id='t'>t</p>",
    ];
    for mode in MODES {
        let zoomed = || {
            let mut options = options(mode);
            options.output.zoom = 0.8;
            options
        };
        let plain = convert_all(mode, &documents);
        let pdf = convert(zoomed(), &documents.map(doc));
        assert_eq!(pdf.page_texts(), ["onet", "twot"], "{mode:?}");
        for (page, html) in documents.into_iter().enumerate() {
            // Each document keeps its own paper.
            assert_eq!(pdf.page_size(page), plain.page_size(page), "{mode:?}");
            let scale = pdf.page_scale(page);
            assert!(
                (scale - plain.page_scale(page) * 0.8).abs() < 1e-4,
                "{scale}"
            );
            let alone = convert(zoomed(), &[doc(html)]);
            assert_eq!(scale, alone.page_scale(0), "{mode:?}: {html}");
            assert_eq!(pdf.link_rects(page), alone.link_rects(0), "{mode:?}");
        }
        assert_ne!(pdf.page_size(0), pdf.page_size(1));
    }
}

#[test]
fn a_shared_footer_and_margin_boxes_keep_their_size_on_the_pages_of_a_shrunk_document() {
    // They wait for the total, so they are drawn at the end, in a form.
    let mut options = options(Mode::Batch);
    options.smart_shrinking = true;
    options.header_footer_html.footer = Some("<p>[page]/[topage]</p>".to_owned());
    options.header_footer_html.placeholders.page_token = "[page]".to_owned();
    options.header_footer_html.placeholders.total_pages_token = "[topage]".to_owned();
    options.extra_page_css =
        Some("@page { @top-center { content: \"of\" counter(pages) } }".to_owned());
    let documents = [doc("<div style='width: 200%'>a</div>"), doc("<p>b</p>")];
    let pdf = convert(options, &documents);
    assert_eq!(pdf.page_texts(), ["a1/2of2", "b2/2of2"]);
    // The first page is drawn at 1/2 of the scale and the second at 1/1.25. On both, the footer
    // is drawn at 1/1.25 and the margin box at the scale itself.
    let scales = |page: usize| -> Vec<String> {
        String::from_utf8_lossy(&pdf.page_forms(page)[0])
            .lines()
            .filter(|line| line.ends_with(" cm"))
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(scales(0), ["1.6 0 0 1.6 0 0 cm", "2 0 0 2 0 0 cm"]);
    assert_eq!(scales(1), ["1.25 0 0 1.25 0 0 cm"]);
    // The form covers the page, in the px of the page.
    for page in 0..2 {
        let (width, height) = pdf.page_size(page);
        let scale = pdf.page_scale(page);
        let (form_width, form_height) = pdf.form_size(page);
        assert!((form_width * scale - width).abs() < 0.01, "{form_width}");
        assert!((form_height * scale - height).abs() < 0.01, "{form_height}");
    }
}

#[test]
fn a_link_does_not_reach_an_id_of_another_document() {
    let first = "<p id='only-here'>a</p>";
    let second = "<a href='#only-here'>go</a>";
    for mode in MODES {
        let pdf = convert_all(mode, &[first, second]);
        assert_eq!(pdf.link_target_pages(1), [None], "{mode:?}");
    }
}

#[test]
fn the_cover_comes_once_before_the_first_document() {
    for mode in MODES {
        let mut options = options(mode);
        options.cover_html = Some("<p>cover</p>".to_owned());
        let pdf = convert(options, &[doc("<p>a</p>"), doc("<p>b</p>")]);
        assert_eq!(pdf.page_texts(), ["cover", "a", "b"], "{mode:?}");
    }
}

/// As a batch document with no content has one page by itself, so it has one among others.
#[test]
fn an_empty_document_still_has_its_page() {
    for mode in MODES {
        assert_eq!(
            convert_all(mode, &["", "<p>b</p>", ""]).page_texts(),
            ["", "b", ""],
            "{mode:?}"
        );
    }
}

#[test]
fn the_title_and_language_are_those_of_the_first_document() {
    let first = "<html lang='ja'><head><title>One</title></head><body>a</body></html>";
    let second = "<html lang='fr'><head><title>Two</title></head><body>b</body></html>";
    for mode in MODES {
        let pdf = convert_all(mode, &[first, second]);
        assert!(pdf.contains("/Title (One)"), "{mode:?}");
        assert!(!pdf.contains("(Two)"), "{mode:?}");
        assert!(pdf.contains("/Lang (ja)"), "{mode:?}");
        assert!(!pdf.contains("/Lang (fr)"), "{mode:?}");

        let untitled = convert_all(mode, &["<p>a</p>", second]);
        assert!(!untitled.contains("/Title (Two)"), "{mode:?}");
        assert!(!untitled.contains("/Lang"), "{mode:?}");

        let mut options = options(mode);
        options.output.metadata.title = Some("Given".to_owned());
        let given = convert(options, &[doc(first), doc(second)]);
        assert!(given.contains("/Title (Given)"), "{mode:?}");
    }
}

#[test]
fn each_document_reads_its_relative_references_from_its_own_base_dir() {
    let one = Dir::new("own-one", &[("s.css", "p::after { content: \"one\" }")]);
    let two = Dir::new("own-two", &[("s.css", "p::after { content: \"two\" }")]);
    let html = "<link rel='stylesheet' href='s.css'><p>x</p>";
    for mode in MODES {
        let documents = [
            Doc {
                html,
                base_dir: Some(&one.0),
            },
            Doc {
                html,
                base_dir: Some(&two.0),
            },
        ];
        let pdf = convert(options(mode), &documents);
        assert_eq!(pdf.page_texts(), ["xone", "xtwo"], "{mode:?}");
    }
}

#[test]
fn a_document_reads_another_documents_directory_only_if_it_is_allowed() {
    let one = Dir::new("access-one", &[("s.css", "p::after { content: \"one\" }")]);
    let two = Dir::new("access-two", &[]);
    let name = one.0.file_name().unwrap().to_str().unwrap();
    let second = format!("<link rel='stylesheet' href='../{name}/s.css'><p>b</p>");
    for mode in MODES {
        let documents = [
            Doc {
                html: "<p>a</p>",
                base_dir: Some(&one.0),
            },
            Doc {
                html: &second,
                base_dir: Some(&two.0),
            },
        ];
        let pdf = convert(options(mode), &documents);
        assert_eq!(pdf.page_texts(), ["a", "b"], "{mode:?}");

        let mut allowed = options(mode);
        allowed.local_access.allowed_dirs = vec![one.0.clone(), two.0.clone()];
        let pdf = convert(allowed, &documents);
        assert_eq!(pdf.page_texts(), ["a", "bone"], "{mode:?}");
    }
}

#[cfg(feature = "svg")]
fn svg(width: u32) -> String {
    format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{width}' height='10'>\
         <rect width='{width}' height='10'/></svg>"
    )
}

#[cfg(feature = "svg")]
#[test]
fn an_image_of_the_same_name_is_each_documents_own() {
    let one = Dir::new("img-one", &[("i.svg", &svg(20))]);
    let two = Dir::new("img-two", &[("i.svg", &svg(70))]);
    let html = "<img src='i.svg'>";
    for mode in MODES {
        let second = Doc {
            html,
            base_dir: Some(&two.0),
        };
        let alone = convert(options(mode), &[second]);
        let documents = [
            Doc {
                html,
                base_dir: Some(&one.0),
            },
            Doc {
                html,
                base_dir: Some(&two.0),
            },
        ];
        let pdf = convert(options(mode), &documents);
        assert_eq!(pdf.page_forms(1), alone.page_forms(0), "{mode:?}");
        assert_ne!(pdf.page_forms(0), pdf.page_forms(1), "{mode:?}");
    }
}

fn face(family: &str, file: &str) -> String {
    format!("<style>@font-face {{ font-family: {family}; src: url({file}) }}</style>")
}

/// The fonts each page of `documents` draws its text with, with the test fonts as the base
/// directory.
fn page_fonts(mode: Mode, documents: &[&str]) -> Vec<Vec<String>> {
    let fonts = font("");
    let documents: Vec<Doc<'_>> = documents
        .iter()
        .map(|html| Doc {
            html,
            base_dir: Some(&fonts),
        })
        .collect();
    let pdf = convert(options(mode), &documents);
    (0..pdf.page_count()).map(|i| pdf.page_fonts(i)).collect()
}

const USES_X: &str = "<p style='font-family: x'>text</p>";

#[test]
fn a_family_declared_by_an_earlier_document_is_not_available_to_a_later_one() {
    let first = format!("{}{USES_X}", face("x", "DejaVuSans-Bold.ttf"));
    for mode in MODES {
        let pages = page_fonts(mode, &[&first, USES_X]);
        assert_eq!(pages[0], ["DejaVuSans-Bold"], "{mode:?}");
        assert_eq!(pages[1], ["DejaVuSans"], "{mode:?}");
    }
}

#[test]
fn the_same_family_name_means_each_documents_own_file() {
    let first = format!("{}{USES_X}", face("x", "DejaVuSans-Bold.ttf"));
    let second = format!("{}{USES_X}", face("x", "DejaVuSansMono.ttf"));
    for mode in MODES {
        let pages = page_fonts(mode, &[&first, &second]);
        assert_eq!(pages[0], ["DejaVuSans-Bold"], "{mode:?}");
        assert_eq!(pages[1], ["DejaVuSansMono"], "{mode:?}");
    }
}

#[test]
fn a_face_two_documents_declare_serves_both_and_is_embedded_once() {
    let html = format!("{}{USES_X}", face("x", "DejaVuSans-Bold.ttf"));
    for mode in MODES {
        let fonts = font("");
        let documents = [
            Doc {
                html: &html,
                base_dir: Some(&fonts),
            },
            Doc {
                html: &html,
                base_dir: Some(&fonts),
            },
        ];
        let pdf = convert(options(mode), &documents);
        assert_eq!(pdf.page_fonts(0), ["DejaVuSans-Bold"], "{mode:?}");
        assert_eq!(pdf.page_fonts(1), ["DejaVuSans-Bold"], "{mode:?}");
        assert_eq!(pdf.embedded_fonts(), ["DejaVuSans-Bold"], "{mode:?}");
    }
}

#[test]
fn a_character_the_documents_fonts_lack_is_not_taken_from_another_documents_face() {
    // DejaVu Sans has no kana, so by itself the second document cannot draw them.
    let first = format!(
        "{}<p style='font-family: x'>\u{3042}</p>",
        face("x", "NotoSansCJK-Regular.ttc")
    );
    let second = "<p>\u{3042}</p>";
    for mode in MODES {
        let pages = page_fonts(mode, &[&first, second]);
        assert_eq!(pages[1], page_fonts(mode, &[second])[0], "{mode:?}");
        assert_ne!(pages[0], pages[1], "{mode:?}");
    }
}

/// Without `svg-text` the text of an SVG is not drawn at all.
#[cfg(feature = "svg-text")]
#[test]
fn svg_text_is_drawn_with_the_documents_own_fonts() {
    let first = format!("{}{USES_X}", face("x", "DejaVuSans-Bold.ttf"));
    let second = "<svg width='200' height='40'>\
                  <text x='0' y='30' font-family='x' font-size='30'>text</text></svg>";
    for mode in MODES {
        let pages = page_fonts(mode, &[&first, second]);
        assert_eq!(pages[1], ["DejaVuSans"], "{mode:?}");
    }
}

#[test]
fn a_document_with_no_font_of_its_own_does_not_borrow_an_earlier_ones() {
    let first = format!("{}{USES_X}", face("x", "DejaVuSans-Bold.ttf"));
    let fonts = font("");
    for mode in MODES {
        let mut no_fonts = options(mode);
        no_fonts.fonts = Vec::new();
        let documents = [
            Doc {
                html: &first,
                base_dir: Some(&fonts),
            },
            doc("<p>text</p>"),
        ];
        // By itself the second document has no usable font.
        let mut alone = options(mode);
        alone.fonts = Vec::new();
        let alone = try_convert(alone, &[doc("<p>text</p>")]).unwrap_err();
        assert_eq!(
            try_convert(no_fonts, &documents).unwrap_err(),
            alone,
            "{mode:?}"
        );
    }
}

/// `MAX_NODES` is 500,000; a comment is a node that costs nothing to lay out.
#[test]
fn the_node_limit_applies_to_each_document() {
    let comments = |count: usize| format!("<p>a</p>{}", "<!---->".repeat(count));
    let within = comments(300_000);
    assert!(try_convert(options(Mode::Batch), &[doc(&within), doc(&within)]).is_ok());
    let over = comments(500_000);
    assert!(try_convert(options(Mode::Batch), &[doc("<p>a</p>"), doc(&over)]).is_err());
}

/// `EngineOptions::deadline` is for the whole PDF: it keeps counting across the start of a
/// further document, which is not given a deadline of its own.
#[test]
fn the_deadline_covers_the_whole_run() {
    let documents = [doc("<p>a</p>"), doc("<p>b</p>")];
    for mode in MODES {
        // Without a deadline the same documents convert.
        assert!(try_convert(options(mode), &documents).is_ok(), "{mode:?}");

        // A deadline that is far enough for the first document and the start of the second,
        // and passes while the second is being fed.
        let duration = std::time::Duration::from_secs(1);
        let mut engine_options = options(mode);
        engine_options.deadline = Some(std::time::Instant::now() + duration);
        let mut engine = Engine::new(engine_options, MemorySink::new());
        engine.begin_document(DocumentOptions::default()).unwrap();
        engine.feed(b"<p>a</p>").unwrap();
        engine.begin_document(DocumentOptions::default()).unwrap();
        std::thread::sleep(duration + std::time::Duration::from_millis(100));
        let outcome = engine
            .feed(b"<p>b</p>")
            .and_then(|()| engine.finish().map(|_| ()));
        assert!(
            matches!(outcome, Err(sghtmltopdf::engine::EngineError::TimedOut)),
            "{mode:?}: {outcome:?}"
        );
    }
}

#[test]
fn a_failure_in_any_document_fails_the_conversion() {
    let missing = "<img src='no-such-file.png'>";
    for mode in MODES {
        for documents in [[missing, "<p>b</p>"], ["<p>a</p>", missing]] {
            let mut strict = options(mode);
            strict.content.abort_on_media_error = true;
            let documents = documents.map(doc);
            assert!(try_convert(strict, &documents).is_err(), "{mode:?}");
        }
    }
}

#[test]
fn the_outline_covers_every_document_each_starting_at_the_top() {
    let first = "<style>h1 { bookmark-level: 1 }</style><h1>One</h1>";
    // A level-2 heading with no level-1 before it in its own document.
    let second = "<style>h2 { bookmark-level: 2 }</style><h2>Two</h2>";
    for mode in MODES {
        let pdf = convert_all(mode, &[first, second]);
        assert_eq!(
            pdf.outline(),
            [("One".to_owned(), 0, 0), ("Two".to_owned(), 0, 1)],
            "{mode:?}"
        );
    }
}

#[test]
fn a_tagged_pdf_tags_the_elements_of_every_document() {
    let mut tagged = options(Mode::Batch);
    tagged.output.tagged = true;
    let pdf = convert(tagged, &[doc("<h1>a</h1>"), doc("<h1>b</h1>")]);
    assert_eq!(pdf.count("/S /H1"), 2);
}

#[test]
fn a_single_document_begun_explicitly_gives_the_same_bytes() {
    let html = format!("{NUMBERED}<h1 id='t'>a</h1><a href='#t'>go</a>");
    for mode in MODES {
        let mut engine = Engine::new(options(mode), MemorySink::new());
        engine.feed(html.as_bytes()).unwrap();
        let plain = engine.finish().unwrap();
        assert_eq!(
            try_convert(options(mode), &[doc(&html)]).unwrap(),
            plain,
            "{mode:?}"
        );
    }
}

/// Options with a table of contents of one line per heading: a link to it, then its page.
fn with_toc(mode: Mode) -> EngineOptions {
    let mut options = options(mode);
    options.toc.enabled = true;
    options.toc.build_html = Rc::new(|headings| {
        headings
            .iter()
            .map(|h| {
                format!(
                    "<p><a href='#{}'>{}</a> {}</p>",
                    h.anchor, h.title, h.body_page
                )
            })
            .collect()
    });
    options
}

/// `TocHeading::anchor` is what an entry links to (`#anchor`), so its link goes to the page
/// of its heading, whether the heading has an `id` or not.
#[test]
fn a_table_of_contents_entry_links_to_its_heading() {
    let html = "<h1 id='a'>A</h1><h1 style='break-before: page'>B</h1>";
    for mode in MODES {
        let pdf = convert(with_toc(mode), &[doc(html)]);
        assert_eq!(pdf.link_target_pages(0), [Some(1), Some(2)], "{mode:?}");
    }
}

#[test]
fn the_table_of_contents_comes_after_the_cover_and_covers_every_document() {
    // The same `id` in both, and a heading without one in both.
    let first = "<h1 id='s'>One</h1><h1>Auto</h1>";
    let second = "<h1 id='s'>Two</h1><h1>Auto</h1>";
    for mode in MODES {
        let mut options = with_toc(mode);
        options.cover_html = Some("<p>cover</p>".to_owned());
        let pdf = convert(options, &[doc(first), doc(second)]);
        // The page numbers start at the table of contents.
        assert_eq!(
            pdf.page_texts(),
            ["cover", "One2Auto2Two3Auto3", "OneAuto", "TwoAuto"],
            "{mode:?}"
        );
        assert_eq!(
            pdf.link_target_pages(1),
            [Some(2), Some(2), Some(3), Some(3)],
            "{mode:?}"
        );
    }
}

/// With `TocSettings::back_links`, a heading links to the element with its `back_anchor`.
#[test]
fn the_headings_of_every_document_link_back_to_their_entries() {
    let first = "<h1 id='s'>One</h1><h1>Auto</h1>";
    let second = "<h1 id='s'>Two</h1><h1>Auto</h1>";
    for mode in MODES {
        let mut options = with_toc(mode);
        options.toc.back_links = true;
        options.toc.build_html = Rc::new(|headings| {
            // Each entry on a page of its own.
            let entry = |h: &TocHeading| {
                let id = h.back_anchor.as_deref().unwrap();
                format!("<p id='{id}' style='break-after: page'>{}</p>", h.title)
            };
            headings.iter().map(entry).collect()
        });
        let pdf = convert(options, &[doc(first), doc(second)]);
        assert_eq!(
            pdf.page_texts(),
            ["One", "Auto", "Two", "Auto", "OneAuto", "TwoAuto"],
            "{mode:?}"
        );
        assert_eq!(pdf.link_target_pages(4), [Some(0), Some(1)], "{mode:?}");
        assert_eq!(pdf.link_target_pages(5), [Some(2), Some(3)], "{mode:?}");
    }
}

#[test]
fn page_numbers_and_totals_count_the_table_of_contents_of_several_documents() {
    for mode in MODES {
        let mut options = with_toc(mode);
        options.extra_page_css = Some(
            "@page { @bottom-center { content: \"p\" counter(page) \"of\" counter(pages) } }"
                .to_owned(),
        );
        options.header_footer_html.footer = Some("<div>n[page]t[topage]</div>".to_owned());
        options.header_footer_html.placeholders.page_token = "[page]".to_owned();
        options.header_footer_html.placeholders.total_pages_token = "[topage]".to_owned();
        let pdf = convert(options, &[doc("<h1>One</h1>"), doc("<h1>Two</h1>")]);
        let texts = pdf.page_texts();
        assert!(texts[0].contains("p1of3"), "{mode:?} {texts:?}");
        assert_eq!(texts[1..], ["Onen2t3p2of3", "Twon3t3p3of3"], "{mode:?}");
    }
}

/// Without a total nothing but the table of contents' length makes the page numbers wait.
#[test]
fn page_numbers_alone_count_the_table_of_contents_of_several_documents() {
    for mode in MODES {
        let mut options = with_toc(mode);
        options.extra_page_css =
            Some("@page { @top-center { content: \"p\" counter(page) } }".to_owned());
        options.header_footer_html.footer = Some("<div>n[page]</div>".to_owned());
        options.header_footer_html.placeholders.page_token = "[page]".to_owned();
        options.header_footer_html.placeholders.total_pages_token = "[topage]".to_owned();
        let pdf = convert(options, &[doc("<h1>One</h1>"), doc("<h1>Two</h1>")]);
        let texts = pdf.page_texts();
        for (page, expected) in [(1, ["p2", "n2"]), (2, ["p3", "n3"])] {
            for part in expected {
                assert!(texts[page].contains(part), "{mode:?} {texts:?}");
            }
        }
    }
}

/// A heading is drawn in its document with a font only that document has, and is listed with
/// the same characters.
#[test]
fn the_table_of_contents_can_draw_the_headings_of_every_document() {
    let second = format!(
        "{}<h1 style='font-family: x'>\u{3042}</h1>",
        face("x", "NotoSansCJK-Regular.ttc")
    );
    let fonts = font("");
    for mode in MODES {
        let documents = [
            doc("<h1>One</h1>"),
            Doc {
                html: &second,
                base_dir: Some(&fonts),
            },
        ];
        let pdf = convert(with_toc(mode), &documents);
        assert_eq!(pdf.page_texts()[0], "One2\u{3042}3", "{mode:?}");
        // Not as the `.notdef` of a font without it: with the font of the heading.
        for name in pdf.page_fonts(2) {
            assert!(pdf.page_fonts(0).contains(&name), "{mode:?} {name}");
        }
    }
}

#[test]
fn the_outline_points_past_the_table_of_contents() {
    let html = "<style>h1 { bookmark-level: 1 }</style><h1>H</h1>";
    for mode in MODES {
        let pdf = convert(with_toc(mode), &[doc(html), doc(html)]);
        assert_eq!(
            pdf.outline(),
            [("H".to_owned(), 0, 1), ("H".to_owned(), 0, 2)],
            "{mode:?}"
        );
    }
}

/// Options whose header and footer know every placeholder.
fn with_placeholders(mode: Mode) -> EngineOptions {
    let mut options = options(mode);
    let placeholders = &mut options.header_footer_html.placeholders;
    placeholders.page_token = "[page]".to_owned();
    placeholders.total_pages_token = "[topage]".to_owned();
    placeholders.site_page_token = "[sitepage]".to_owned();
    placeholders.site_pages_token = "[sitepages]".to_owned();
    placeholders.title_token = "[title]".to_owned();
    placeholders.doctitle_token = "[doctitle]".to_owned();
    placeholders.webpage_token = "[webpage]".to_owned();
    options
}

/// Convert documents given as where they came from and their HTML.
fn convert_pages_of(options: EngineOptions, documents: &[(&str, &str)]) -> Vec<String> {
    let mut engine = Engine::new(options, MemorySink::new());
    for (webpage, html) in documents {
        let mut document = DocumentOptions::default();
        document.webpage = Some((*webpage).to_owned());
        engine.begin_document(document).unwrap();
        engine.feed(html.as_bytes()).unwrap();
    }
    Pdf::parse(&engine.finish().unwrap()).page_texts()
}

const TWO_PAGES: &str = "<title>One</title><p>x</p><p style='break-before: page'>x</p>";
const ONE_PAGE: &str = "<title>Two</title><p>x</p>";

#[test]
fn the_html_footer_knows_the_page_within_its_document_and_the_titles() {
    for mode in MODES {
        let mut options = with_placeholders(mode);
        options.header_footer_html.footer = Some(
            "<div>[sitepage]/[sitepages]|[page]/[topage]|[title]|[doctitle]|[webpage]</div>"
                .to_owned(),
        );
        assert_eq!(
            convert_pages_of(options, &[("a.html", TWO_PAGES), ("b.html", ONE_PAGE)]),
            [
                "x1/2|1/3|One|One|a.html",
                "x2/2|2/3|One|One|a.html",
                "x1/1|3/3|Two|One|b.html",
            ],
            "{mode:?}"
        );
    }
}

/// Without a page number the footer is laid out once and reused, but not for another title.
#[test]
fn a_footer_with_only_titles_is_each_documents_own() {
    for mode in MODES {
        let mut options = with_placeholders(mode);
        options.header_footer_html.footer = Some("<div>|[title]|[webpage]</div>".to_owned());
        assert_eq!(
            convert_pages_of(options, &[("a", ONE_PAGE), ("b", "<title>B</title>x")]),
            ["x|Two|a", "x|B|b"],
            "{mode:?}"
        );
    }
}

#[test]
fn the_title_option_is_the_pdfs_title_and_not_a_documents() {
    for mode in MODES {
        let mut options = with_placeholders(mode);
        options.output.metadata.title = Some("All".to_owned());
        options.header_footer_html.footer = Some("<div>|[title]|[doctitle]</div>".to_owned());
        assert_eq!(
            convert_pages_of(options, &[("a", ONE_PAGE), ("b", "x")]),
            ["x|Two|All", "x||All"],
            "{mode:?}"
        );
    }
}

/// With no placeholder set, the header and footer are drawn as they are.
#[test]
fn an_empty_placeholder_stands_for_nothing() {
    for mode in MODES {
        let mut options = options(mode);
        options.header_footer_html.header = Some("<div>ab</div>".to_owned());
        options.header_footer_html.footer = Some("<div>cd</div>".to_owned());
        assert_eq!(
            convert_pages_of(options, &[("a", "x")]),
            ["xabcd"],
            "{mode:?}"
        );
    }
}

/// A title is text, also in the HTML of a footer.
#[test]
fn a_title_with_markup_characters_is_drawn_as_text() {
    for mode in MODES {
        let mut options = with_placeholders(mode);
        options.header_footer_html.footer = Some("<div>|[title]</div>".to_owned());
        assert_eq!(
            convert_pages_of(
                options,
                &[("a", "<title>a&lt;b&gt;&amp;[webpage]</title>x")]
            ),
            ["x|a<b>&[webpage]"],
            "{mode:?}"
        );
    }
}

#[test]
fn margin_boxes_of_the_shared_footer_know_the_document_too() {
    for mode in MODES {
        let mut options = with_placeholders(mode);
        options.extra_page_css = Some(
            "@page { @bottom-center { content: counter(sitepage) \"/\" counter(sitepages) \
             \"|[title]|[doctitle]|[webpage]\" } }"
                .to_owned(),
        );
        assert_eq!(
            convert_pages_of(options, &[("a", TWO_PAGES), ("b", ONE_PAGE)]),
            ["x1/2|One|One|a", "x2/2|One|One|a", "x1/1|Two|One|b"],
            "{mode:?}"
        );
    }
}

#[test]
fn a_documents_own_margin_boxes_are_drawn_as_written() {
    let html = "<title>T</title><style>@page { @bottom-center { content: \"[title]\" } }</style>x";
    for mode in MODES {
        assert_eq!(
            convert_pages_of(with_placeholders(mode), &[("a", html)]),
            ["x[title]"],
            "{mode:?}"
        );
    }
}

/// The table of contents belongs to the PDF rather than to a document: it has the PDF's
/// title, and its pages are counted by themselves.
#[test]
fn the_margin_boxes_of_the_table_of_contents_are_titled_as_the_pdf() {
    for mode in MODES {
        let mut options = with_toc(mode);
        options.header_footer_html.placeholders =
            with_placeholders(mode).header_footer_html.placeholders;
        options.extra_page_css = Some(
            "@page { @bottom-center { content: counter(sitepage) \"/\" counter(sitepages) \
             \"|[title]|[webpage]|\" } }"
                .to_owned(),
        );
        let texts = convert_pages_of(
            options,
            &[
                ("a", "<title>A</title><h1>H</h1>"),
                ("b", "<title>B</title>x"),
            ],
        );
        assert_eq!(texts, ["H21/1|A||", "H1/1|A|a|", "x1/1|B|b|"], "{mode:?}");
    }
}

/// The number of a document's pages is not known before it ends, also with no `[topage]`.
#[test]
fn the_pages_of_a_document_are_counted_without_a_total_of_the_pdf() {
    for mode in MODES {
        let mut options = with_placeholders(mode);
        options.header_footer_html.footer = Some("<div>|[sitepage]/[sitepages]</div>".to_owned());
        assert_eq!(
            convert_pages_of(options, &[("a", TWO_PAGES), ("b", ONE_PAGE)]),
            ["x|1/2", "x|2/2", "x|1/1"],
            "{mode:?}"
        );
    }
}

#[test]
fn a_document_ending_inside_an_unclosed_element_or_comment_still_has_its_page() {
    for unclosed in ["<style>p{}", "<title>t", "<script>var a", "<!-- abc"] {
        for mode in MODES {
            for documents in [[unclosed, "<p>z</p>"], ["<p>z</p>", unclosed]] {
                let pdf = convert_all(mode, &documents);
                assert_eq!(pdf.page_count(), 2, "{mode:?}: {documents:?}");
            }
        }
    }
}

/// A footer declaring the family `x` from the test font `file`, and drawing with it. The
/// header and footer do not read local files, so the font is inline.
fn footer_with_face(file: &str) -> String {
    use base64::Engine as _;
    let bytes = std::fs::read(font(file)).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!(
        "<style>@font-face {{ font-family: x; src: url(data:font/ttf;base64,{data}) }}</style>\
         <div style='font-family: x'>f</div>"
    )
}

#[test]
fn a_font_face_of_the_footer_serves_every_document_after_its_own() {
    // The second document declares the family itself, and the body's face wins (#198).
    let second = format!("{}{USES_X}", face("x", "DejaVuSans-Bold.ttf"));
    for mode in MODES {
        let mut options = options(mode);
        options.header_footer_html.footer = Some(footer_with_face("DejaVuSansMono.ttf"));
        // Empty tokens, the default, would match between every character.
        options.header_footer_html.placeholders.page_token = "[page]".to_owned();
        options.header_footer_html.placeholders.total_pages_token = "[topage]".to_owned();
        let fonts = font("");
        let documents = ["<p>a</p>", &second, "<p>c</p>"].map(|html| Doc {
            html,
            base_dir: Some(&fonts),
        });
        let pdf = convert(options, &documents);
        assert_eq!(
            pdf.page_fonts(0),
            ["DejaVuSans", "DejaVuSansMono"],
            "{mode:?}"
        );
        assert_eq!(pdf.page_fonts(1), ["DejaVuSans-Bold"], "{mode:?}");
        assert_eq!(
            pdf.page_fonts(2),
            ["DejaVuSans", "DejaVuSansMono"],
            "{mode:?}"
        );
    }
}

/// A directory holding a copy of the test image `source` as `name`.
fn image_dir(dir: &str, name: &str, source: &str) -> Dir {
    let dir = Dir::new(dir, &[]);
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/images")
        .join(source);
    std::fs::copy(source, dir.0.join(name)).unwrap();
    dir
}

/// Two documents, each showing `i` from its own directory.
fn two_images(mode: Mode, one: &Dir, two: &Dir) -> Pdf {
    let html = "<img src='i'>";
    let documents = [one, two].map(|dir| Doc {
        html,
        base_dir: Some(&dir.0),
    });
    convert(options(mode), &documents)
}

#[test]
fn an_image_two_documents_use_is_embedded_once() {
    // With an alpha channel, one image is two XObjects: the colour and its mask.
    for source in [
        "spike_opaque.png",
        "spike_gradient.jpg",
        "spike_gradient_alpha.png",
    ] {
        let one = image_dir(&format!("shared-one-{source}"), "i", source);
        let two = image_dir(&format!("shared-two-{source}"), "i", source);
        for mode in MODES {
            let alone = two_images_alone(mode, &one);
            let pdf = two_images(mode, &one, &two);
            assert_eq!(
                pdf.count("/Subtype /Image"),
                alone.count("/Subtype /Image"),
                "{mode:?} {source}"
            );
            assert_eq!(pdf.page_images(0).len(), 1, "{mode:?} {source}");
            assert_eq!(pdf.page_images(0), pdf.page_images(1), "{mode:?} {source}");
        }
    }
}

fn two_images_alone(mode: Mode, dir: &Dir) -> Pdf {
    let document = Doc {
        html: "<img src='i'>",
        base_dir: Some(&dir.0),
    };
    convert(options(mode), &[document])
}

#[test]
fn different_images_of_the_same_name_stay_apart() {
    let one = image_dir("apart-one", "i", "spike_opaque.png");
    let two = image_dir("apart-two", "i", "spike_gray.png");
    for mode in MODES {
        let pdf = two_images(mode, &one, &two);
        assert_eq!(pdf.count("/Subtype /Image"), 2, "{mode:?}");
        assert_ne!(pdf.page_images(0), pdf.page_images(1), "{mode:?}");
    }
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_two_documents_use_is_embedded_once() {
    let one = Dir::new("svg-shared-one", &[("i", &svg(20))]);
    let two = Dir::new("svg-shared-two", &[("i", &svg(20))]);
    for mode in MODES {
        let alone = two_images_alone(mode, &one);
        let pdf = two_images(mode, &one, &two);
        assert_eq!(
            pdf.count("/Subtype /Form"),
            alone.count("/Subtype /Form"),
            "{mode:?}"
        );
        assert_eq!(pdf.page_forms(0), pdf.page_forms(1), "{mode:?}");
        assert_eq!(pdf.page_forms(1), alone.page_forms(0), "{mode:?}");
    }
}

/// svg2pdf writes the resources of such an SVG in another order each time.
#[cfg(feature = "svg")]
#[test]
fn an_svg_with_several_resources_is_embedded_once() {
    let mut image = String::from("<svg xmlns='http://www.w3.org/2000/svg' width='80' height='10'>");
    for i in 1..=4 {
        let x = i * 10;
        image += &format!(
            "<linearGradient id='g{i}'><stop offset='0' stop-color='#{i}00'/>\
             <stop offset='1' stop-color='#00{i}'/></linearGradient>\
             <rect x='{x}' width='10' height='5' fill='url(#g{i})'/>\
             <rect x='{x}' y='5' width='10' height='5' opacity='.{i}'/>"
        );
    }
    image += "</svg>";
    let dirs = ["one", "two", "three", "four"]
        .map(|name| Dir::new(&format!("svg-resources-{name}"), &[("i", &image)]));
    for mode in MODES {
        let alone = two_images_alone(mode, &dirs[0]);
        let documents = dirs.each_ref().map(|dir| Doc {
            html: "<img src='i'>",
            base_dir: Some(&dir.0),
        });
        let pdf = convert(options(mode), &documents);
        assert_eq!(
            pdf.count("/Subtype /Form"),
            alone.count("/Subtype /Form"),
            "{mode:?}"
        );
    }
}

#[cfg(feature = "svg-text")]
#[test]
fn an_svg_with_text_is_shared_only_between_documents_with_the_same_fonts() {
    let fonts = font("");
    let forms = |mode, body: &str| {
        let [bold, mono] = ["DejaVuSans-Bold.ttf", "DejaVuSansMono.ttf"].map(|file| {
            let face = face("x", file);
            format!("{face}{USES_X}<svg width='200' height='40'>{body}</svg>")
        });
        let documents = [&bold, &bold, &mono].map(|html| Doc {
            html,
            base_dir: Some(&fonts),
        });
        let pdf = convert(options(mode), &documents);
        assert_eq!(pdf.page_fonts(1), ["DejaVuSans-Bold"], "{mode:?}");
        assert_eq!(pdf.page_fonts(2), ["DejaVuSansMono"], "{mode:?}");
        pdf.count("/Subtype /Form")
    };
    for mode in MODES {
        let text = "<text y='30' font-family='x' font-size='30'>text</text>";
        assert_eq!(forms(mode, text), 2, "{mode:?}");
        // Without text the fonts make no difference.
        assert_eq!(forms(mode, "<rect width='9' height='9'/>"), 1, "{mode:?}");
    }
}

/// The HTML header and footer are on the pages of the table of contents as the margin boxes
/// are, with the same values: those of the PDF, as it belongs to no document.
#[test]
fn the_table_of_contents_has_the_html_header_and_footer() {
    let documents = [
        ("a.html", "<title>A</title><h1>a</h1>"),
        ("b.html", "<title>B</title><h1>b</h1>"),
    ];
    let expected: [&[&str]; 2] = [
        &["a2|1/2|1/1|A||", "a|2/2|1/1|A|a.html|"],
        &[
            "a2b3|1/3|1/1|A||",
            "a|2/3|1/1|A|a.html|",
            "b|3/3|1/1|B|b.html|",
        ],
    ];
    for mode in MODES {
        for (count, expected) in [1, 2].into_iter().zip(expected) {
            let mut options = with_toc(mode);
            options.cover_html = Some("<p>cover</p>".to_owned());
            options.header_footer_html.placeholders =
                with_placeholders(mode).header_footer_html.placeholders;
            options.header_footer_html.footer = Some(
                "<div>|[page]/[topage]|[sitepage]/[sitepages]|[title]|[webpage]|</div>".to_owned(),
            );
            let texts = convert_pages_of(options, &documents[..count]);
            // The cover has none.
            assert_eq!(texts[0], "cover", "{mode:?}");
            assert_eq!(texts[1..], *expected, "{mode:?}");
        }
    }
}

/// Without a placeholder to change them, too, and over a table of contents of two pages,
/// which are counted by themselves.
#[test]
fn every_page_of_the_table_of_contents_has_the_header_and_footer() {
    for mode in MODES {
        let mut options = with_placeholders(mode);
        options.toc.enabled = true;
        options.toc.build_html =
            Rc::new(|_| "<p>x</p><p style='break-before: page'>y</p>".to_owned());
        options.header_footer_html.header = Some("<div>top</div>".to_owned());
        options.header_footer_html.footer = Some("<div>|[sitepage]/[sitepages]|</div>".to_owned());
        let texts = convert_pages_of(options, &[("a", "<h1>a</h1>")]);
        assert_eq!(texts.len(), 3, "{mode:?}: {texts:?}");
        for (page, (body, footer)) in [("x", "|1/2|"), ("y", "|2/2|"), ("a", "|1/1|")]
            .into_iter()
            .enumerate()
        {
            for part in [body, "top", footer] {
                assert!(texts[page].contains(part), "{mode:?}: {texts:?}");
            }
        }
    }
}

#[test]
fn the_margin_boxes_of_the_table_of_contents_of_one_document_are_titled_as_the_pdf() {
    for mode in MODES {
        let mut options = with_toc(mode);
        options.header_footer_html.placeholders =
            with_placeholders(mode).header_footer_html.placeholders;
        options.output.metadata.title = Some("P".to_owned());
        options.extra_page_css =
            Some("@page { @bottom-center { content: \"|[title]|[webpage]|\" } }".to_owned());
        let texts = convert_pages_of(options, &[("a", "<title>A</title><h1>H</h1>")]);
        assert_eq!(texts, ["H2|P||", "H|A|a|"], "{mode:?}");
    }
}

/// Smart shrinking shrinks the cover and the table of contents each on their own, as it does
/// the header and footer on them (#209), so over several documents they are drawn as over one.
#[test]
fn the_cover_and_the_table_of_contents_of_several_documents_are_shrunk_on_their_own() {
    let wide = "<div style='width: 200%'>w</div>";
    let fits = "<div>f</div>";
    // A4 at 0.75 pt a px, on a page 1.25 times wider, or twice as wide.
    for (front, scale) in [(fits, 0.6), (wide, 0.375)] {
        // Smart shrinking is not available in streaming mode.
        let shrunk = || {
            let mut options = with_placeholders(Mode::Batch);
            options.smart_shrinking = true;
            options.toc.enabled = true;
            options.toc.build_html = Rc::new(move |_| front.to_owned());
            options.cover_html = Some(front.to_owned());
            options.header_footer_html.header = Some("<div>top</div>".to_owned());
            options.header_footer_html.footer =
                Some("<div>|[page]|[sitepage]/[sitepages]|</div>".to_owned());
            options
        };
        let alone = convert(shrunk(), &[doc(fits)]);
        assert_eq!(alone.page_scale(0), scale);
        assert_eq!(alone.page_scale(1), scale);
        // The first document is shrunk more or less than the cover and the table of contents.
        for documents in [[wide, fits], [fits, wide]] {
            let pdf = convert(shrunk(), &documents.map(doc));
            assert_eq!(pdf.page_count(), 4);
            for page in [0, 1] {
                let case = format!("{front} before {documents:?}, page {page}");
                assert_eq!(pdf.page_size(page), alone.page_size(page), "{case}");
                assert_eq!(pdf.page_scale(page), alone.page_scale(page), "{case}");
                assert_eq!(
                    pdf.page_placements(page),
                    alone.page_placements(page),
                    "{case}"
                );
            }
        }
    }
}
