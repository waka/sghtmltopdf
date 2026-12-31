//! The default styles of a document without a DOCTYPE (quirks mode).
//!
//! The HTML Standard gives such a document a few more rules ("Rendering", 15.3 and 15.4). Each
//! test compares it with the same document in standards mode plus the CSS of those rules.

mod common;

use std::rc::Rc;

use common::font;
use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode, TocHeading};
use sghtmltopdf::sink::MemorySink;

const MODES: [Mode; 2] = [Mode::Batch, Mode::Streaming];
const HTML4_TRANSITIONAL: &str = r#"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN" "http://www.w3.org/TR/html4/loose.dtd">"#;

/// Where the PDF draws: its text (`Tm`) and image (`cm`) matrices.
fn build(html: &str, mode: Mode, configure: impl FnOnce(&mut EngineOptions)) -> Vec<String> {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.fonts = vec![FontSpec {
        path: font("DejaVuSans.ttf"),
        index: 0,
    }];
    options.disable_system_fonts = true;
    options.output.compress = false;
    configure(&mut options);
    let mut engine = Engine::new(options, MemorySink::new());
    engine.feed(html.as_bytes()).unwrap();
    engine
        .finish()
        .unwrap()
        .split(|&byte| byte == b'\n')
        .filter(|line| line.ends_with(b" Tm") || line.ends_with(b" cm"))
        .map(|line| String::from_utf8_lossy(line).into_owned())
        .collect()
}

fn page(doctype: &str, css: &str, body: &str) -> String {
    format!("{doctype}<html><head><style>{css}</style></head><body>{body}</body></html>")
}

/// Without a DOCTYPE, `body` looks as it does in standards mode with `css`. `css` has to change
/// something there, so that the test says something.
fn assert_quirk(body: &str, css: &str) {
    for mode in MODES {
        let build = |doctype: &str, css: &str| build(&page(doctype, css, body), mode, |_| {});
        let quirks = build("", "");
        assert_eq!(quirks, build("<!DOCTYPE html>", css), "{mode:?}: {body}");
        assert_ne!(quirks, build("<!DOCTYPE html>", ""), "{mode:?}: {body}");
    }
}

/// `body` looks the same with and without a DOCTYPE.
fn assert_no_quirk(body: &str, css: &str) {
    for mode in MODES {
        let build = |doctype: &str| build(&page(doctype, css, body), mode, |_| {});
        assert_eq!(build(""), build("<!DOCTYPE html>"), "{mode:?}: {body}");
    }
}

#[test]
fn the_first_block_of_the_body_or_a_cell_has_no_top_margin() {
    for tag in [
        "p",
        "h1",
        "h3",
        "h6",
        "ul",
        "ol",
        "menu",
        "dl",
        "pre",
        "blockquote",
    ] {
        let first = "#first { margin-top: 0 }";
        assert_quirk(
            &format!("<{tag} id=first>one</{tag}><p>two</p>"),
            &format!("{first} body {{ margin-top: 8px }}"),
        );
        for cell in ["td", "th"] {
            assert_quirk(
                &format!(
                    "<table><tr><{cell}>\n <!-- c -->\n<{tag} id=first>one</{tag}>two</{cell}></tr></table>"
                ),
                first,
            );
        }
    }
}

#[test]
fn a_block_after_text_or_an_element_keeps_its_top_margin() {
    for body in [
        "text<p>one</p>",
        "<div>a</div><p>one</p>",
        "<div><p>one</p></div>",
        "<table><tr><td>text<p>one</p>two</td></tr></table>",
        "<table><tr><td><b>a</b><p>one</p>two</td></tr></table>",
        "<table><tr><td>&nbsp;<p>one</p>two</td></tr></table>",
    ] {
        assert_no_quirk(body, "");
    }
}

#[test]
fn the_last_paragraph_of_a_cell_has_no_bottom_margin() {
    assert_quirk(
        "<table><tr><td>one<p id=last>two</p>\n</td></tr></table><div>x</div>",
        "#last { margin-bottom: 0 }",
    );
    for body in [
        "<table><tr><td>one<p>two</p>three</td></tr></table><div>x</div>",
        "<table><tr><td>one<ul><li>two</ul></td></tr></table><div>x</div>",
        "<div>one</div><p>two</p>",
    ] {
        assert_no_quirk(body, "");
    }
}

#[test]
fn a_blank_block_at_the_edge_has_no_margins() {
    assert_quirk(
        "<table><tr><td><p id=first> </p>one</td></tr></table><div>x</div>",
        "#first { margin: 0 }",
    );
    assert_quirk(
        "<table><tr><td>one<p id=last></p></td></tr></table><div>x</div>",
        "#last { margin: 0 }",
    );
}

#[test]
fn white_space_and_comments_before_the_first_block_of_the_body_do_not_count() {
    let body = "\n <!-- a -->\n <!-- b -->\n <p id=first>one</p>\n <p>two</p>";
    assert_quirk(body, "#first { margin-top: 0 } body { margin-top: 8px }");
}

#[test]
fn a_table_starts_with_the_initial_font_and_alignment() {
    assert_quirk(
        "<div style='font-size: 30px; font-weight: bold; line-height: 3; white-space: pre; text-align: right'>\
         <table width=300><tr><td>one  two</td></tr></table></div>",
        "table { font-size: 16px; font-weight: normal; line-height: normal; white-space: normal; \
         text-align: left }",
    );
}

#[test]
fn a_form_has_a_bottom_margin() {
    assert_quirk(
        "<form>one</form><div>two</div>",
        "form { margin-bottom: 1em }",
    );
}

#[test]
fn an_aligned_image_has_a_margin_of_3px() {
    let img = |align: &str| {
        format!("<div><img align={align} width=20 height=20 src='data:image/svg+xml,<svg xmlns=\"http://www.w3.org/2000/svg\"/>'>text</div>")
    };
    assert_quirk(&img("LEFT"), "img { margin-right: 3px }");
    assert_no_quirk(&img("middle"), "");
}

#[test]
fn a_list_item_outside_a_list_has_its_marker_inside() {
    assert_quirk(
        "<div><li>one</li></div>",
        "li { list-style-position: inside }",
    );
    assert_no_quirk("text<ul><li>one<ol><li>two</ol></ul>", "");
}

#[test]
fn css_wins_over_the_quirks() {
    let body = "<p>one</p><table><tr><td><p>two</p></td></tr></table><form>three</form>x";
    let css = "p, form { margin: 7px 0 } table { font-size: 20px }";
    assert_no_quirk(body, css);

    for mode in MODES {
        let build = |doctype: &str| {
            build(&page(doctype, "", body), mode, |options| {
                options.content.user_stylesheets = vec![css.to_owned()];
            })
        };
        assert_eq!(build(""), build("<!DOCTYPE html>"), "{mode:?}");
    }
}

#[test]
fn limited_quirks_mode_has_the_standard_styles() {
    let body = "<p>one</p><table><tr><td><p>two</p></td></tr></table>x";
    for mode in MODES {
        let build = |doctype: &str| build(&page(doctype, "", body), mode, |_| {});
        assert_eq!(build(HTML4_TRANSITIONAL), build("<!DOCTYPE html>"));
        assert_ne!(build(HTML4_TRANSITIONAL), build(""));
    }
}

#[test]
fn the_cover_the_toc_and_the_header_follow_their_own_doctype() {
    for mode in MODES {
        let build = |cover: &str, toc: &str, header: &str| {
            build("<!DOCTYPE html><h1>Body</h1>", mode, |options| {
                let part = |doctype: &str| {
                    format!(
                        "{doctype}<div style='font-size: 30px'><table><tr><td>Part</table></div>"
                    )
                };
                options.cover_html = Some(part(cover));
                options.toc.enabled = true;
                let toc = part(toc);
                options.toc.build_html = Rc::new(move |_: &[TocHeading]| toc.clone());
                options.header_footer_html.header = Some(part(header));
            })
        };
        let standard = "<!DOCTYPE html>";
        let all = build(standard, standard, standard);
        assert_ne!(all, build("", standard, standard), "{mode:?}: cover");
        assert_ne!(all, build(standard, "", standard), "{mode:?}: toc");
        assert_ne!(all, build(standard, standard, ""), "{mode:?}: header");
    }
}
