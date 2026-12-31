//! `<center>` and the `align` attribute move the blocks in the element, not only its text
//! ("align descendants" in the "Rendering" section of the HTML Standard).

mod common;

use common::font;
use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::sink::MemorySink;

/// A block of 100px, and a table of the same width.
const BLOCK: &str = "<div style='width: 100px; text-align: left'>x</div>";
const TABLE: &str =
    "<table cellspacing=0 cellpadding=0 style='width: 100px'><tr><td>x</td></tr></table>";

/// How far each text starts from the left edge of `body`, which is 600px wide.
fn text_starts(css: &str, body: &str) -> Vec<f32> {
    let starts = [Mode::Batch, Mode::Streaming].map(|mode| {
        let mut options = EngineOptions::default();
        options.mode = mode;
        options.fonts = vec![FontSpec {
            path: font("DejaVuSans.ttf"),
            index: 0,
        }];
        options.disable_system_fonts = true;
        options.output.compress = false;
        let mut engine = Engine::new(options, MemorySink::new());
        let html = format!(
            "<!DOCTYPE html><style>@page {{ margin: 0 }} body {{ margin: 0; width: 600px }} {css}</style>\
             <body>{body}</body>"
        );
        engine.feed(html.as_bytes()).unwrap();
        engine
            .finish()
            .unwrap()
            .split(|&byte| byte == b'\n')
            .filter(|line| line.ends_with(b" Tm"))
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .map(|line| line.split(' ').nth(4).unwrap().parse().unwrap())
            .collect::<Vec<f32>>()
    });
    assert_eq!(starts[0], starts[1], "batch and streaming: {body}");
    starts[0].clone()
}

#[test]
fn center_and_align_move_blocks_and_tables() {
    for (open, close, expected) in [
        ("<center>", "</center>", 250.0),
        ("<div align=center>", "</div>", 250.0),
        ("<div align=middle>", "</div>", 250.0),
        ("<div align=right>", "</div>", 500.0),
        ("<div align=left>", "</div>", 0.0),
        ("<div style='text-align: -webkit-center'>", "</div>", 250.0),
        ("<div style='text-align: -webkit-right'>", "</div>", 500.0),
        // `text-align` alone aligns only the text.
        ("<div style='text-align: center'>", "</div>", 0.0),
        ("<h1 align=center>", "</h1>", 0.0),
    ] {
        for block in [BLOCK, TABLE] {
            let body = format!("{open}{block}{close}");
            // The table inherits `text-align: center` for its text.
            if block == TABLE && expected == 0.0 && open.contains("center") {
                continue;
            }
            assert_eq!(text_starts("", &body), [expected], "{body}");
        }
    }
}

#[test]
fn align_on_the_parts_of_a_table_moves_the_blocks_in_its_cells() {
    for table in [
        "<table width=600><tr><td align=right>BLOCK</td></tr></table>",
        "<table width=600><tr align=right><td>BLOCK</td></tr></table>",
        "<table width=600><tbody align=right><tr><td>BLOCK</td></tr></tbody></table>",
    ] {
        let css = "table { border-spacing: 0 } td { padding: 0 }";
        assert_eq!(
            text_starts(css, &table.replace("BLOCK", BLOCK)),
            [500.0],
            "{table}"
        );
    }
}

#[test]
fn the_innermost_alignment_wins() {
    for (body, expected) in [
        ("<center><div align=right>BLOCK</div></center>", 500.0),
        ("<center><div align=left>BLOCK</div></center>", 0.0),
        (
            "<center><div style='text-align: left'>BLOCK</div></center>",
            0.0,
        ),
        ("<center><form>BLOCK</form></center>", 250.0),
    ] {
        assert_eq!(
            text_starts("", &body.replace("BLOCK", BLOCK)),
            [expected],
            "{body}"
        );
    }
}

#[test]
fn margins_count_and_auto_margins_win() {
    for (margin, expected) in [
        ("0 0 0 20px", 260.0),
        ("0 20px 0 0", 240.0),
        ("0 0 0 auto", 500.0),
        ("0 auto 0 0", 0.0),
    ] {
        let css = format!("center div {{ margin: {margin} }}");
        let body = format!("<center>{BLOCK}</center>");
        assert_eq!(text_starts(&css, &body), [expected], "{margin}");
    }
}

#[test]
fn a_block_as_wide_as_the_element_stays_in_place() {
    for width in ["auto", "600px", "700px"] {
        let body =
            format!("<center><div style='width: {width}; text-align: left'>x</div></center>");
        assert_eq!(text_starts("", &body), [0.0], "{width}");
    }
}

#[test]
fn a_table_does_not_inherit_the_alignment() {
    let nested = format!("<center><table width=600 cellspacing=0 cellpadding=0><tr><td>a{BLOCK}</td></tr></table></center>");
    assert_eq!(text_starts("", &nested), [0.0, 0.0]);
}

#[test]
fn css_text_align_wins_over_the_element() {
    let body = format!("<center>{BLOCK}</center>");
    assert_eq!(text_starts("center { text-align: right }", &body), [0.0]);
}
