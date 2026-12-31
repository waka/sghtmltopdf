//! E2E tests for colours with an alpha, in what is drawn with them: borders, outlines, text and
//! its lines.

mod common;

use common::Pdf;
use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::sink::MemorySink;

/// The `ExtGState` of an alpha of 0.5, and of 0.
const HALF: &str = "GSA10";
const ZERO: &str = "GSA0";

fn render(html: &str, mode: Mode) -> Pdf {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.fonts = vec![FontSpec {
        path: common::font("DejaVuSans.ttf"),
        index: 0,
    }];
    options.disable_system_fonts = true;
    let mut engine = Engine::new(options, MemorySink::new());
    engine.feed(html.as_bytes()).unwrap();
    Pdf::parse(&engine.finish().unwrap())
}

/// What `html` paints, in both modes, with `COLOR` replaced by `color`.
fn paints(html: &str, color: &str) -> Vec<(String, String)> {
    let html = html.replace("COLOR", color);
    let batch = render(&html, Mode::Batch).page_paints(0);
    assert_eq!(render(&html, Mode::Streaming).page_paints(0), batch);
    batch
}

#[test]
fn borders_and_outlines_are_drawn_with_the_alpha_of_their_color() {
    for (name, html) in [
        ("solid", "<div style='border: 4px solid COLOR'></div>"),
        (
            "one side",
            "<div style='border-top: 4px solid COLOR'></div>",
        ),
        ("double", "<div style='border: 6px double COLOR'></div>"),
        ("dashed", "<div style='border: 4px dashed COLOR'></div>"),
        ("groove", "<div style='border: 4px groove COLOR'></div>"),
        (
            "rounded",
            "<div style='border: 4px solid COLOR; border-radius: 8px'></div>",
        ),
        ("outline", "<div style='outline: 4px solid COLOR'></div>"),
        (
            "collapsed",
            "<table style='border-collapse: collapse'>\
             <tr><td style='border: 4px solid COLOR'><td style='border: 4px solid COLOR'></table>",
        ),
        (
            "currentcolor",
            "<div style='color: COLOR; border: 4px solid'></div>",
        ),
    ] {
        let opaque = paints(html, "red");
        assert!(!opaque.is_empty(), "{name}");
        assert!(opaque.iter().all(|(_, state)| state.is_empty()), "{name}");

        let half: Vec<_> = opaque
            .iter()
            .map(|(operator, _)| (operator.clone(), HALF.to_string()))
            .collect();
        assert_eq!(paints(html, "rgb(255 0 0 / 50%)"), half, "{name}");

        assert_eq!(paints(html, "transparent"), [], "{name}");
    }
}

#[test]
fn an_alpha_applies_only_to_its_own_side() {
    let sides = "<div style='border: 4px solid; border-color: red COLOR blue transparent'></div>";
    let states: Vec<String> = paints(sides, "rgb(0 0 0 / 50%)")
        .into_iter()
        .map(|(_, state)| state)
        .collect();
    assert_eq!(states, ["", HALF, ""]);
}

#[test]
fn text_and_its_lines_are_drawn_with_the_alpha_of_the_color() {
    let html = "<p>a<span style='color: COLOR; text-decoration: underline line-through'>b</span>c";
    let text = |state: &str| ("TJ".to_string(), state.to_string());
    let line = |state: &str| ("S".to_string(), state.to_string());

    let half = paints(html, "rgb(0 0 0 / 50%)");
    assert_eq!(
        half,
        [text(""), text(HALF), text("GSA20"), line(HALF), line(HALF)]
    );

    // Transparent text stays in the PDF, so that it can be selected and searched.
    let transparent = paints(html, "transparent");
    assert_eq!(transparent, [text(""), text(ZERO), text("GSA20")]);
    let pdf = render(&html.replace("COLOR", "transparent"), Mode::Batch);
    assert_eq!(pdf.page_texts(), ["abc"]);
}

#[test]
fn what_follows_text_with_an_alpha_is_opaque() {
    let html = "<p style='color: COLOR'>a</p><p>b</p><div style='border-top: 1px solid'></div>";
    let states: Vec<String> = paints(html, "rgb(0 0 0 / 50%)")
        .into_iter()
        .map(|(_, state)| state)
        .collect();
    assert_eq!(states, [HALF, "GSA20", "GSA20"]);
}

#[test]
fn markers_emphasis_marks_and_margin_boxes_have_the_alpha_of_their_color() {
    for (name, html) in [
        ("marker", "<ol style='color: COLOR'><li></li></ol>"),
        (
            "emphasis",
            "<p style='color: transparent; text-emphasis: circle COLOR'>a</p>",
        ),
        (
            "margin box",
            "<style>@page { @top-left { content: 'a'; color: COLOR } }</style>\
             <p style='color: transparent'>b</p>",
        ),
    ] {
        let drawn = paints(html, "rgb(0 0 0 / 50%)");
        assert!(
            drawn.iter().any(|(_, state)| state == HALF),
            "{name}: {drawn:?}"
        );
        assert!(
            drawn
                .iter()
                .all(|(_, state)| state == HALF || state == ZERO),
            "{name}: {drawn:?}"
        );
    }
}
