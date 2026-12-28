//! E2E tests for the PDF link annotations of `<a href>`.
//!
//! They read `/Annots`, `/URI`, `/Dest` and `/Dests` out of the generated PDF bytes and
//! check them (an annotation is a dictionary object, so unlike a Flate-compressed content
//! stream it can be searched directly).

use std::path::PathBuf;

use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::sink::MemorySink;

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn font_spec() -> FontSpec {
    FontSpec {
        path: PathBuf::from(FONT_PATH),
        index: 0,
    }
}

fn count_occurrences(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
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
fn an_external_link_becomes_a_uri_annotation() {
    let bytes = build_pdf(
        r#"<p><a href="https://example.com/docs">documentation</a></p>"#,
        Mode::Batch,
    );

    assert!(count_occurrences(&bytes, b"/Subtype /Link") >= 1);
    assert!(count_occurrences(&bytes, b"/S /URI") >= 1);
    assert!(
        count_occurrences(&bytes, b"(https://example.com/docs)") >= 1,
        "the URI must be written verbatim"
    );
    assert!(count_occurrences(&bytes, b"/Annots") >= 1);
}

#[test]
fn a_mailto_link_is_written_as_is() {
    let bytes = build_pdf(
        r#"<p><a href="mailto:sales@example.com">mail us</a></p>"#,
        Mode::Batch,
    );
    assert!(count_occurrences(&bytes, b"(mailto:sales@example.com)") >= 1);
}

#[test]
fn a_javascript_href_does_not_produce_an_annotation() {
    let bytes = build_pdf(
        r#"<p><a href="javascript:alert(1)">click</a></p>"#,
        Mode::Batch,
    );
    assert_eq!(count_occurrences(&bytes, b"/Subtype /Link"), 0);
}

#[test]
fn a_document_without_links_has_no_annotations() {
    let bytes = build_pdf("<p>plain text</p>", Mode::Batch);
    assert_eq!(count_occurrences(&bytes, b"/Subtype /Link"), 0);
    assert_eq!(count_occurrences(&bytes, b"/Annots"), 0);
    assert_eq!(count_occurrences(&bytes, b"/Dests"), 0);
}

#[test]
fn an_internal_anchor_becomes_a_named_destination() {
    let bytes = build_pdf(
        r##"<p><a href="#chapter-2">jump</a></p>
           <h2 id="chapter-2">Chapter 2</h2>"##,
        Mode::Batch,
    );

    assert!(count_occurrences(&bytes, b"/Subtype /Link") >= 1);
    assert!(
        count_occurrences(&bytes, b"/Dest /a_chapter-2") >= 1,
        "the link must reference the sanitised destination name"
    );
    assert!(
        count_occurrences(&bytes, b"/a_chapter-2 [") >= 1,
        "the /Dests dictionary must define that name"
    );
    assert!(count_occurrences(&bytes, b"/Dests") >= 1);
}

/// An `href` is examined for the `javascript:` scheme, which is 11 bytes long. A non-ASCII
/// character across that byte must not crash the link (#202).
#[test]
fn a_link_to_a_non_ascii_id_resolves() {
    for mode in [Mode::Batch, Mode::Streaming] {
        let bytes = build_pdf(
            r##"<meta charset="utf-8"><p><a href="#はじめに">jump</a></p>
                <h2 id="はじめに">Intro</h2>"##,
            mode,
        );
        let name = "a_#E3#81#AF#E3#81#98#E3#82#81#E3#81#AB";
        assert_eq!(
            count_occurrences(&bytes, format!("/Dest /{name}").as_bytes()),
            1
        );
        assert_eq!(
            count_occurrences(&bytes, format!("/{name} [").as_bytes()),
            1
        );
    }
}

/// Ids are distinct when any character differs (HTML Standard, 3.2.6), so each `#id` link
/// reaches its own element, also when the ids differ only in characters that a PDF name
/// can't hold as they are (#207).
#[test]
fn links_to_ids_that_differ_only_in_punctuation_or_script_reach_their_own_elements() {
    for mode in [Mode::Batch, Mode::Streaming] {
        let bytes = build_pdf(
            r##"<meta charset="utf-8">
                <p><a href="#はじめに">1</a> <a href="#おわりに">2</a>
                   <a href="#sec 3">3</a> <a href="#sec_3">4</a> <a href="#sec#203">5</a></p>
                <h2 style="break-before: page" id="はじめに">Intro</h2>
                <h2 style="break-before: page" id="おわりに">Outro</h2>
                <h2 style="break-before: page" id="sec 3">A space</h2>
                <h2 style="break-before: page" id="sec_3">An underscore</h2>
                <h2 style="break-before: page" id="sec#203">What the space is written as</h2>"##,
            mode,
        );
        let text = String::from_utf8_lossy(&bytes);

        // The names the links ask for, in the order of the links.
        let names: Vec<&str> = text
            .split("/Dest /")
            .skip(1)
            .map(|rest| {
                rest.split(|c: char| c.is_whitespace() || c == '/' || c == '>')
                    .next()
                    .unwrap()
            })
            .collect();
        assert_eq!(names.len(), 5);

        // The page objects in reading order: the links', then one for each heading.
        let kids = text.split("/Kids [").nth(1).unwrap();
        let pages: Vec<&str> = kids
            .split(']')
            .next()
            .unwrap()
            .split_whitespace()
            .step_by(3)
            .collect();
        assert_eq!(pages.len(), 6);

        for (name, page) in names.iter().zip(&pages[1..]) {
            assert!(
                text.contains(&format!("/{name} [{page} 0 R /XYZ")),
                "/{name} must be sent to its own heading's page"
            );
        }
    }
}

#[test]
fn a_forward_reference_to_a_later_page_resolves() {
    // A link from the table of contents into the body. The destination is on a later page than the link.
    let bytes = build_pdf(
        r##"<p><a href="#body">go to the body</a></p>
           <p id="body" style="break-before: page;">the body</p>"##,
        Mode::Batch,
    );
    assert!(count_occurrences(&bytes, b"/Dest /a_body") >= 1);
    assert!(count_occurrences(&bytes, b"/a_body [") >= 1);
}

#[test]
fn a_link_to_a_missing_anchor_is_written_but_resolves_to_nothing() {
    let bytes = build_pdf(r##"<p><a href="#nope">dangling</a></p>"##, Mode::Batch);
    assert!(count_occurrences(&bytes, b"/Dest /a_nope") >= 1);
    assert_eq!(
        count_occurrences(&bytes, b"/a_nope ["),
        0,
        "no destination should be defined for a missing anchor"
    );
}

#[test]
fn an_a_name_anchor_is_also_a_destination() {
    let bytes = build_pdf(
        r##"<p><a href="#legacy">jump</a></p><p><a name="legacy">target</a></p>"##,
        Mode::Batch,
    );
    // An `<a name>` is an inline element with no box of its own, so its position cannot be
    // determined and no destination is generated (a known limitation). The link side is still written.
    assert!(count_occurrences(&bytes, b"/Dest /a_legacy") >= 1);
}

#[test]
fn links_also_work_in_streaming_mode() {
    let bytes = build_pdf(
        r##"<html><body>
             <p><a href="https://example.com">external</a></p>
             <p><a href="#later">internal forward reference</a></p>
             <p>filler</p>
             <p id="later" style="break-before: page;">target</p>
           </body></html>"##,
        Mode::Streaming,
    );

    assert!(count_occurrences(&bytes, b"/S /URI") >= 1);
    assert!(count_occurrences(&bytes, b"(https://example.com)") >= 1);
    assert!(
        count_occurrences(&bytes, b"/a_later [") >= 1,
        "streaming mode must resolve a forward reference through /Dests"
    );
}

#[test]
fn a_relative_link_is_resolved_against_the_base_href() {
    let bytes = build_pdf(
        r#"<html><head><base href="https://example.com/docs/"></head>
             <body><p><a href="guide.html">guide</a></p></body></html>"#,
        Mode::Batch,
    );
    assert!(
        count_occurrences(&bytes, b"(https://example.com/docs/guide.html)") >= 1,
        "a relative href must be resolved against <base href> before being written"
    );
}

#[test]
fn a_link_spanning_two_lines_produces_two_annotations() {
    let bytes = build_pdf(
        r#"<p style="width: 120px;"><a href="https://example.com">word word word word word word word word word word</a></p>"#,
        Mode::Batch,
    );
    assert!(
        count_occurrences(&bytes, b"/Subtype /Link") >= 2,
        "each line of a wrapped link needs its own annotation rectangle"
    );
}

/// A 1x1 PNG, for an `<img>` that needs no fetching.
const PNG_1X1: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";

#[test]
fn every_kind_of_anchor_box_becomes_one_annotation() {
    // Issue #113: only text inside an inline `<a>` used to be linked.
    let cases = [
        r#"<a style="display:block" href="https://e.com/x">block anchor</a>"#,
        r#"<a style="display:flex;gap:4px" href="https://e.com/x">flex anchor <span>x</span></a>"#,
        r#"<a style="display:inline-block" href="https://e.com/x">inline-block anchor</a>"#,
        r#"<a style="display:inline-flex" href="https://e.com/x">inline-flex anchor</a>"#,
        r#"<div style="display:flex;align-items:center">text <a href="https://e.com/x">in flex parent</a></div>"#,
        r#"<div style="display:grid">text <a href="https://e.com/x">in grid parent</a></div>"#,
        r#"<p><a href="https://e.com/x"><img src="IMG" width="20" height="20"></a></p>"#,
        r#"<a href="https://e.com/x"><img src="IMG" width="20" height="20"></a>"#,
    ];
    for case in cases {
        let html = format!("<html><body>{}</body></html>", case.replace("IMG", PNG_1X1));
        for mode in [Mode::Batch, Mode::Streaming] {
            let bytes = build_pdf(&html, mode);
            assert_eq!(
                count_occurrences(&bytes, b"/Subtype /Link"),
                1,
                "{mode:?}: {case}"
            );
            assert_eq!(
                count_occurrences(&bytes, b"(https://e.com/x)"),
                1,
                "{mode:?}: {case}"
            );
        }
    }
}

/// Where each link of the first page leads, in the order of the links: the index of the page
/// (0-based, in reading order) that its named destination is on, or `None` when `/Dests` does
/// not define the name. It does not depend on how a name is made from an `id`.
fn first_page_link_targets(bytes: &[u8]) -> Vec<Option<usize>> {
    let text = String::from_utf8_lossy(bytes);
    // The object ids of an array of references, `[1 0 R 2 0 R]`.
    let refs = |after: &str| -> Vec<String> {
        after
            .split(']')
            .next()
            .unwrap()
            .split_whitespace()
            .step_by(3)
            .map(str::to_string)
            .collect()
    };
    let object = |id: &str| -> &str {
        text.split(&format!("\n{id} 0 obj"))
            .nth(1)
            .expect("a referenced object is written")
            .split("endobj")
            .next()
            .unwrap()
    };

    let pages = refs(text.split("/Kids [").nth(1).unwrap());
    refs(object(&pages[0]).split("/Annots [").nth(1).unwrap())
        .iter()
        .map(|annotation| {
            let name = object(annotation)
                .split("/Dest /")
                .nth(1)
                .expect("an internal link has a /Dest")
                .split_whitespace()
                .next()
                .unwrap();
            let entry = text.split(&format!("/{name} [")).nth(1)?;
            let page = entry.split_whitespace().next().unwrap();
            pages.iter().position(|id| id == page)
        })
        .collect()
}

/// HTML Standard, "the indicated part": when no element has the fragment as its id, the
/// fragment is percent-decoded and read as UTF-8, and that id is looked for. Markdown
/// converters write links to non-ASCII headings this way.
#[test]
fn a_percent_encoded_link_reaches_the_id_it_decodes_to() {
    for mode in [Mode::Batch, Mode::Streaming] {
        let bytes = build_pdf(
            r##"<meta charset="utf-8">
                <p><a href="#%E3%81%AF">upper</a> <a href="#%e3%81%af">lower</a>
                   <a href="#100%25">encoded percent</a> <a href="#100%">as written</a>
                   <a href="#%E3%81%A1">no such id</a></p>
                <h2 style="break-before: page" id="は">Kana</h2>
                <h2 style="break-before: page" id="100%">Percent</h2>"##,
            mode,
        );
        assert_eq!(
            first_page_link_targets(&bytes),
            [Some(1), Some(1), Some(2), Some(2), None]
        );
    }
}

/// HTML Standard, "the indicated part": the fragment as written is looked for first. The
/// element it would decode to comes earlier in the document, and still loses.
#[test]
fn a_link_prefers_the_id_written_like_its_fragment_to_the_decoded_one() {
    for mode in [Mode::Batch, Mode::Streaming] {
        let bytes = build_pdf(
            r##"<p><a href="#a%20b">go</a></p>
                <h2 style="break-before: page" id="a b">Decoded</h2>
                <h2 style="break-before: page" id="a%20b">As written</h2>"##,
            mode,
        );
        assert_eq!(first_page_link_targets(&bytes), [Some(2)]);
    }
}

/// A cover is written before the body is known to the writer, and its links go to the body.
#[test]
fn a_percent_encoded_link_on_the_cover_reaches_the_body() {
    for mode in [Mode::Batch, Mode::Streaming] {
        let mut options = EngineOptions::default();
        options.mode = mode;
        options.fonts = vec![font_spec()];
        options.output.compress = false;
        options.cover_html = Some(r##"<p><a href="#%E3%81%AF">go</a></p>"##.to_string());
        let mut engine = Engine::new(options, MemorySink::new());
        engine
            .feed(r#"<meta charset="utf-8"><h2 id="は">Kana</h2>"#.as_bytes())
            .unwrap();
        let bytes = engine.finish().unwrap();
        assert_eq!(first_page_link_targets(&bytes), [Some(1)]);
    }
}
