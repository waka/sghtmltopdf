//! E2E tests for the anonymous table box generation of CSS2.1 17.2.1.
//!
//! The same approach as `table_rowspan.rs`: catch regressions by going through the real
//! pipeline. The structural checks run against the result of `layout_document` (before pagination).

use std::collections::HashMap;

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{
    build_box_tree, layout_document, paginate_document, LaidOutBox, LaidOutContent, PageSettings,
};
use sghtmltopdf::pdf::{encode_pdf_with_options, LinkSettings, PdfOutputOptions};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn test_fonts() -> FontCollection {
    FontCollection::new(vec![
        Font::load(FONT_PATH).expect("should load bundled test font")
    ])
}

fn layout(html_src: &str) -> LaidOutBox {
    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet("body { margin: 0; }");
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let tree = build_box_tree(&dom, &styles);
    layout_document(
        &tree,
        &styles,
        &fonts,
        PageSettings::default().content_width(),
    )
}

/// Collect the drawn rows (line boxes carrying text) along with their text and position.
fn collect_text_lines(b: &LaidOutBox, out: &mut Vec<(String, f32, f32)>) {
    match &b.content {
        LaidOutContent::Inline(lines) => {
            for line in lines {
                let text: String = line.runs.iter().map(|run| run.text.as_str()).collect();
                if !text.trim().is_empty() {
                    out.push((text, line.rect.x, line.rect.y));
                }
                // The boxes on the line (`inline-block`).
                for atomic in &line.atomics {
                    collect_text_lines(&atomic.content, out);
                }
            }
        }
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            for child in children {
                collect_text_lines(child, out);
            }
        }
        LaidOutContent::Table(table) => {
            if let Some(caption) = table.caption.as_deref() {
                collect_text_lines(caption, out);
            }
            for cell in table.rows.iter().flat_map(|row| &row.cells) {
                collect_text_lines(cell, out);
            }
        }
        LaidOutContent::Grid(grid) => {
            for item in grid.rows.iter().flat_map(|row| &row.items) {
                collect_text_lines(item, out);
            }
        }
        LaidOutContent::Image(_) => {}
    }
}

fn texts(html_src: &str) -> Vec<String> {
    let laid = layout(html_src);
    let mut lines = Vec::new();
    collect_text_lines(&laid, &mut lines);
    lines.into_iter().map(|(text, _, _)| text).collect()
}

/// Go from layout all the way to PDF bytes.
///
/// The creation date is fixed (`--creation-date`), so the same input gives the same bytes. With
/// the wall clock in `/CreationDate`, `/ModDate`, the XMP dates and `/ID`, two calls a second
/// apart differ, and a test comparing two PDFs fails now and then.
fn pdf(html_src: &str) -> Vec<u8> {
    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet("body { margin: 0; }");
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let settings = PageSettings::default();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    let mut output = PdfOutputOptions::default();
    output.metadata.creation_date = Some(0);
    encode_pdf_with_options(
        &pages,
        &styles,
        &HashMap::new(),
        &fonts,
        &settings,
        &LinkSettings::default(),
        &output,
    )
}

/// Go from layout all the way to PDF and confirm it produces a one-page PDF without crashing.
fn renders_to_a_valid_pdf(html_src: &str) {
    assert!(pdf(html_src).starts_with(b"%PDF-"));
}

const CELLS_WITHOUT_A_ROW: &str = r#"<div style="display: table">
    <div style="display: table-cell">alpha</div>
    <div style="display: table-cell">beta</div>
</div>"#;

#[test]
fn table_cells_without_a_row_get_an_anonymous_row() {
    // CSS2.1 17.2.1 rule 2.1. Without a row box, the cells vanished from the output entirely.
    assert_eq!(texts(CELLS_WITHOUT_A_ROW), vec!["alpha", "beta"]);

    let laid = layout(CELLS_WITHOUT_A_ROW);
    let mut lines = Vec::new();
    collect_text_lines(&laid, &mut lines);
    let (_, alpha_x, alpha_y) = lines[0];
    let (_, beta_x, beta_y) = lines[1];
    assert!(
        beta_x > alpha_x,
        "the two cells should sit side by side: alpha at {alpha_x}, beta at {beta_x}"
    );
    assert!(
        (alpha_y - beta_y).abs() < 0.5,
        "both cells belong to the same anonymous row, so they share a baseline row"
    );

    renders_to_a_valid_pdf(CELLS_WITHOUT_A_ROW);
}

#[test]
fn a_plain_block_inside_a_table_gets_an_anonymous_cell_and_row() {
    let html_src = r#"<div style="display: table"><div>alpha</div></div>"#;
    assert_eq!(texts(html_src), vec!["alpha"]);
    renders_to_a_valid_pdf(html_src);
}

#[test]
fn a_plain_block_inside_a_table_row_gets_an_anonymous_cell() {
    // CSS2.1 17.2.1 rule 2.2.
    let html_src = r#"<div style="display: table">
        <div style="display: table-row">
            <div style="display: table-cell">alpha</div>
            <div>beta</div>
        </div>
    </div>"#;
    assert_eq!(texts(html_src), vec!["alpha", "beta"]);
    renders_to_a_valid_pdf(html_src);
}

#[test]
fn consecutive_non_cell_children_share_one_anonymous_cell() {
    // A consecutive run of "children that are not cells" gathers into one anonymous cell
    // (rule 2.2), so they stack vertically. Separate cells would sit side by side.
    let html_src = r#"<div style="display: table">
        <div style="display: table-row">
            <div>alpha</div>
            <div>beta</div>
        </div>
    </div>"#;
    let laid = layout(html_src);
    let mut lines = Vec::new();
    collect_text_lines(&laid, &mut lines);
    assert_eq!(lines.len(), 2);
    let (_, alpha_x, alpha_y) = lines[0];
    let (_, beta_x, beta_y) = lines[1];
    assert!(
        (alpha_x - beta_x).abs() < 0.5,
        "both blocks belong to the same anonymous cell, so they share the left edge"
    );
    assert!(
        beta_y > alpha_y,
        "and stack vertically inside it: {alpha_y} then {beta_y}"
    );
}

#[test]
fn explicit_rows_and_real_table_elements_are_unchanged() {
    let with_row = r#"<div style="display: table">
        <div style="display: table-row">
            <div style="display: table-cell">alpha</div>
            <div style="display: table-cell">beta</div>
        </div>
    </div>"#;
    assert_eq!(texts(with_row), vec!["alpha", "beta"]);
    assert_eq!(
        texts(r#"<table><tr><td>alpha</td><td>beta</td></tr></table>"#),
        vec!["alpha", "beta"]
    );
}

#[test]
fn whitespace_and_column_elements_do_not_create_anonymous_boxes() {
    // Whitespace between rows and cells, and `<colgroup>`/`<col>`, create no anonymous box.
    let html_src = r#"<table>
        <colgroup><col style="width: 50px"><col></colgroup>
        <tr><td>alpha</td><td>beta</td></tr>
    </table>"#;
    assert_eq!(texts(html_src), vec!["alpha", "beta"]);
}

// ---- Missing parents (CSS2.1 17.2.1 rule 3, #178) ----

/// The text lines of `html_src` with their positions, in drawing order.
fn lines(html_src: &str) -> Vec<(String, f32, f32)> {
    let mut lines = Vec::new();
    collect_text_lines(&layout(html_src), &mut lines);
    lines
}

/// Where the line reading `text` was laid out.
fn position(html_src: &str, text: &str) -> (f32, f32) {
    let lines = lines(html_src);
    let found = lines.iter().find(|(t, _, _)| t == text);
    let (_, x, y) =
        found.unwrap_or_else(|| panic!("{text} is not drawn for {html_src}: {lines:?}"));
    (*x, *y)
}

/// `left` and `right` are neighbouring cells of one row.
fn assert_side_by_side(html_src: &str, left: &str, right: &str) {
    let (left_x, left_y) = position(html_src, left);
    let (right_x, right_y) = position(html_src, right);
    assert!(
        right_x > left_x && (left_y - right_y).abs() < 0.5,
        "{left} and {right} should sit side by side for {html_src}: {:?}",
        lines(html_src)
    );
}

/// `upper` is drawn above `lower`.
fn assert_stacked(html_src: &str, upper: &str, lower: &str) {
    assert!(
        position(html_src, lower).1 > position(html_src, upper).1,
        "{lower} should be below {upper} for {html_src}: {:?}",
        lines(html_src)
    );
}

const CELL_A: &str = r#"<p style="display: table-cell">alpha</p>"#;
const CELL_B: &str = r#"<p style="display: table-cell">beta</p>"#;

/// Every case in the table of #178, each followed by `<p>after</p>`.
#[test]
fn table_boxes_outside_a_table_are_drawn() {
    let two_cells = [
        format!("<div>{CELL_A}{CELL_B}</div>"),
        format!("<body>{CELL_A}{CELL_B}"),
        format!(
            r#"<div style="display: table"><div style="display: table-cell"><div>{CELL_A}{CELL_B}</div></div></div>"#
        ),
        format!(r#"<div><div style="display: table-row">{CELL_A}{CELL_B}</div></div>"#),
        // The case of #34, which was drawn already.
        format!(r#"<div style="display: table">{CELL_A}{CELL_B}</div>"#),
    ];
    for case in two_cells {
        let html_src = format!("{case}<p>after</p>");
        assert_eq!(texts(&html_src), ["alpha", "beta", "after"], "{html_src}");
        assert_side_by_side(&html_src, "alpha", "beta");
        assert_stacked(&html_src, "alpha", "after");
        renders_to_a_valid_pdf(&html_src);
    }

    let one_text = [
        r#"<div><div style="display: table-row-group"><div style="display: table-row"><div style="display: table-cell">alpha</div></div></div></div>"#,
        r#"<div><div style="display: table-caption">alpha</div></div>"#,
    ];
    for case in one_text {
        let html_src = format!("{case}<p>after</p>");
        assert_eq!(texts(&html_src), ["alpha", "after"], "{html_src}");
        assert_stacked(&html_src, "alpha", "after");
        renders_to_a_valid_pdf(&html_src);
    }
}

#[test]
fn whitespace_comments_and_hidden_elements_do_not_split_a_run_of_cells() {
    let html_src = format!(
        r#"<div>{CELL_A}
            <!-- a comment --> <span style="display: none">hidden</span>
            {CELL_B}</div>"#
    );
    assert_eq!(texts(&html_src), ["alpha", "beta"]);
    assert_side_by_side(&html_src, "alpha", "beta");
}

#[test]
fn other_content_ends_a_run_of_cells() {
    // Only consecutive table boxes share an anonymous table.
    let expected = ["before", "alpha", "between", "beta", "tail"];
    for between in ["between", "<div>between</div>"] {
        let html_src = format!("<div>before{CELL_A}{between}{CELL_B}tail</div>");
        assert_eq!(texts(&html_src), expected, "{html_src}");
        for pair in expected.windows(2) {
            assert_stacked(&html_src, pair[0], pair[1]);
        }
    }
}

#[test]
fn consecutive_rows_share_one_table_and_its_columns() {
    let row = |a: &str, b: &str| {
        format!(
            r#"<div style="display: table-row"><div style="display: table-cell">{a}</div><div style="display: table-cell">{b}</div></div>"#
        )
    };
    let html_src = format!(
        "<div>{}\n{}</div>",
        row("a much longer label", "one"),
        row("b", "two")
    );
    assert!(
        (position(&html_src, "one").0 - position(&html_src, "two").0).abs() < 0.5,
        "the second column lines up across the rows: {:?}",
        lines(&html_src)
    );
    assert_stacked(&html_src, "one", "two");
}

#[test]
fn a_caption_joins_the_table_of_the_boxes_next_to_it() {
    let top = format!(r#"<div>{CELL_A}<div style="display: table-caption">title</div></div>"#);
    assert_stacked(&top, "title", "alpha");

    let bottom = format!(
        r#"<div><div style="display: table-caption; caption-side: bottom">title</div>{CELL_A}</div>"#
    );
    assert_stacked(&bottom, "alpha", "title");
}

#[test]
fn every_caption_without_a_table_is_drawn() {
    let caption = |text: &str| format!(r#"<div style="display: table-caption">{text}</div>"#);
    let html_src = format!("<div>{}{}</div>", caption("first"), caption("second"));
    assert_eq!(texts(&html_src), ["first", "second"]);
    assert_stacked(&html_src, "first", "second");
    renders_to_a_valid_pdf(&html_src);
}

#[test]
fn a_floated_or_positioned_cell_is_a_block() {
    // CSS2.1 9.7: `float` and `position: absolute` compute `table-cell` to `block`, so the
    // output is that of the same element declared `display: block`.
    for style in ["float: left", "position: absolute"] {
        let doc = |display: &str| {
            format!(r#"<div><p style="display: {display}; {style}">alpha</p>tail</div>"#)
        };
        assert!(pdf(&doc("table-cell")) == pdf(&doc("block")), "{style}");
    }
}

#[test]
fn pseudo_elements_with_a_table_display_are_drawn() {
    for display in ["table-cell", "table-row", "table-caption"] {
        let dom = html::parse(b"<div></div><p>after</p>");
        let author = parse_stylesheet(&format!(
            r#"div::before {{ content: "alpha"; display: {display} }}"#
        ));
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &author);
        let tree = build_box_tree(&dom, &styles);
        let laid = layout_document(
            &tree,
            &styles,
            &test_fonts(),
            PageSettings::default().content_width(),
        );
        let mut lines = Vec::new();
        collect_text_lines(&laid, &mut lines);
        let texts: Vec<&str> = lines.iter().map(|(t, _, _)| t.as_str()).collect();
        assert_eq!(texts, ["alpha", "after"], "{display}");
    }
}

#[test]
fn table_boxes_are_drawn_inside_other_containers() {
    for container in ["inline-block", "flex", "list-item"] {
        let html_src = format!(r#"<div style="display: {container}">{CELL_A}{CELL_B}</div>"#);
        let drawn = texts(&html_src).concat();
        assert!(
            drawn.contains("alpha") && drawn.contains("beta"),
            "{container}: {drawn}"
        );
    }
    // The rows of a table the author turned into a block (a common way to let it scroll).
    let html_src = r#"<table style="display: block"><tr><td>alpha</td><td>beta</td></tr></table>"#;
    assert_eq!(texts(html_src), ["alpha", "beta"]);
    assert_side_by_side(html_src, "alpha", "beta");
}
