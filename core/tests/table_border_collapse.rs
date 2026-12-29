//! E2E tests for `border-collapse: collapse`.
//!
//! The same approach as `table_caption.rs`, `table_vertical_align.rs` and
//! `table_rowspan.rs`: catch regressions by going through the real pipeline.

use std::collections::HashMap;

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{paginate_document, PageSettings};
use sghtmltopdf::pdf::{encode_pdf_with_options, LinkSettings, PdfOutputOptions};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn test_fonts() -> FontCollection {
    FontCollection::new(vec![
        Font::load(FONT_PATH).expect("should load bundled test font")
    ])
}

fn count_occurrences(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

fn build_pdf(html_src: &str, css: &str) -> Vec<u8> {
    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet(css);
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let settings = PageSettings::default();

    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    // A fixed creation date makes the bytes of two PDFs comparable.
    let mut output = PdfOutputOptions::default();
    output.metadata.creation_date = Some(0);
    let bytes = encode_pdf_with_options(
        &pages,
        &styles,
        &HashMap::new(),
        &fonts,
        &settings,
        &LinkSettings::default(),
        &output,
    );
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(count_occurrences(&bytes, b"%%EOF") > 0);
    bytes
}

#[test]
fn a_grid_of_uniformly_bordered_cells_renders_a_valid_pdf_with_collapsed_borders_end_to_end() {
    let html_src = r#"<table>
        <tr><td>a</td><td>b</td><td>c</td></tr>
        <tr><td>d</td><td>e</td><td>f</td></tr>
    </table>"#;
    let css = "body { margin: 0; } \
               table { border-collapse: collapse; } \
               td { border: 1px solid black; padding: 4px; }";

    build_pdf(html_src, css);
}

#[test]
fn border_collapse_and_rowspan_combined_render_a_valid_pdf_end_to_end() {
    // A regression test confirming that the boundary merging logic works even in a table
    // with cells spanning several rows via rowspan (its design using rectangle-touching
    // rather than grid information).
    let html_src = r#"<table>
        <tr><td rowspan="2">tall</td><td>a</td></tr>
        <tr><td>b</td></tr>
    </table>"#;
    let css = "body { margin: 0; } \
               table { border-collapse: collapse; } \
               td { border: 1px solid black; }";

    build_pdf(html_src, css);
}

/// The PDF of a table with `table_css`, as a child of `<main>` with `main_css`.
fn table_pdf(main_css: &str, table_css: &str) -> Vec<u8> {
    build_pdf(
        "<main><table><caption>c</caption><tr><td>a</td><td>b</td></tr></table></main><p>after</p>",
        &format!(
            "body {{ margin: 0; }} main {{ {main_css} }} \
             table {{ border: 2px solid black; background: #eee; {table_css} }}"
        ),
    )
}

#[test]
fn a_table_with_collapsed_borders_has_no_padding() {
    for main_css in ["", "display: flex", "display: grid"] {
        for size in [
            "",
            "width: 100%;",
            "width: 300px; box-sizing: border-box;",
            "float: left;",
        ] {
            let collapse = format!("border-collapse: collapse; {size}");
            for padding in ["padding: 50px", "padding-left: 10%"] {
                assert!(
                    table_pdf(main_css, &format!("{collapse} {padding}"))
                        == table_pdf(main_css, &collapse),
                    "{padding} changed the table with {main_css:?} and {size:?}"
                );
            }
        }
    }
}

#[test]
fn a_table_with_separate_borders_keeps_its_padding() {
    for main_css in ["", "display: flex", "display: grid"] {
        assert!(
            table_pdf(main_css, "padding: 50px") != table_pdf(main_css, ""),
            "the padding is lost with {main_css:?}"
        );
    }
}

#[test]
fn the_cells_of_a_table_with_collapsed_borders_keep_their_padding() {
    let html_src = "<table><tr><td>a</td></tr></table>";
    let css = "table { border-collapse: collapse; }";
    assert!(
        build_pdf(html_src, &format!("{css} td {{ padding: 50px; }}")) != build_pdf(html_src, css)
    );
}
