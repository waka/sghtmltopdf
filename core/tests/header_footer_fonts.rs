//! E2E tests for `@font-face` rules declared by header/footer HTML.
//!
//! The body is set in DejaVu Sans (`--font`). A footer that declares its own family from the
//! DejaVu Sans Mono file should be drawn with that face, in both the batch and the
//! streaming writer. The subset font's `/BaseFont` carries the PostScript name, so its
//! presence tells which faces the PDF embeds.

use std::path::PathBuf;

use base64::Engine as _;
use sghtmltopdf::engine::{
    Engine, EngineOptions, FontSpec, HeaderFooterHtml, HeaderFooterPlaceholders, Mode,
};
use sghtmltopdf::sink::MemorySink;

const SANS_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");
const MONO_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fonts/DejaVuSansMono.ttf"
);

fn mono_data_uri() -> String {
    let bytes = std::fs::read(MONO_PATH).unwrap();
    format!(
        "data:font/ttf;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

fn convert(footer: &str, mode: Mode, allow_remote_assets: bool) -> Vec<u8> {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.allow_remote_assets = allow_remote_assets;
    options.fonts = vec![FontSpec {
        path: PathBuf::from(SANS_PATH),
        index: 0,
    }];
    let mut header_footer = HeaderFooterHtml::default();
    header_footer.placeholders = HeaderFooterPlaceholders::default();
    header_footer.placeholders.page_token = "[page]".to_string();
    header_footer.placeholders.total_pages_token = "[topage]".to_string();
    header_footer.footer = Some(footer.to_string());
    options.header_footer_html = header_footer;
    let mut engine = Engine::new(options, MemorySink::new());
    engine
        .feed(b"<p>Body</p><p style=\"break-before:page\">Second</p>")
        .unwrap();
    engine.finish().unwrap()
}

fn contains(haystack: &[u8], needle: &str) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

fn footer_with_font_face(src: &str) -> String {
    format!(
        "<style>@font-face {{ font-family: FooterMono; src: url({src}); }}</style>\
         <p style=\"font-family: FooterMono\">Footer [page]/[topage]</p>"
    )
}

#[test]
fn a_footer_font_face_with_a_data_uri_is_applied() {
    let footer = footer_with_font_face(&mono_data_uri());
    for mode in [Mode::Batch, Mode::Streaming] {
        let pdf = convert(&footer, mode, false);
        assert!(contains(&pdf, "DejaVuSansMono"), "{mode:?}");
        assert!(contains(&pdf, "DejaVuSans"), "{mode:?}");
    }
}

#[test]
fn a_footer_font_face_from_a_stylesheet_link_is_applied() {
    let css = format!(
        "@font-face {{ font-family: FooterMono; src: url({}); }}",
        mono_data_uri()
    );
    let link = format!(
        "data:text/css;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(css)
    );
    let footer = format!(
        "<link rel=stylesheet href=\"{link}\">\
         <p style=\"font-family: FooterMono\">Footer [page]/[topage]</p>"
    );
    for mode in [Mode::Batch, Mode::Streaming] {
        let pdf = convert(&footer, mode, false);
        assert!(contains(&pdf, "DejaVuSansMono"), "{mode:?}");
    }
}

#[test]
fn a_footer_without_a_font_face_keeps_using_the_document_fonts() {
    let footer = "<p style=\"font-family: FooterMono\">Footer [page]/[topage]</p>";
    for mode in [Mode::Batch, Mode::Streaming] {
        let pdf = convert(footer, mode, false);
        assert!(!contains(&pdf, "DejaVuSansMono"), "{mode:?}");
    }
}

#[test]
fn a_remote_footer_font_is_not_loaded_unless_remote_assets_are_allowed() {
    // A remote fetch cannot succeed here (the address is refused even when allowed), so
    // neither setting loads the font; this checks that the default stays a quiet fallback.
    let footer = footer_with_font_face("http://127.0.0.1:9/mono.ttf");
    for mode in [Mode::Batch, Mode::Streaming] {
        for allow in [false, true] {
            let pdf = convert(&footer, mode, allow);
            assert!(!contains(&pdf, "DejaVuSansMono"), "{mode:?} {allow}");
        }
    }
}
