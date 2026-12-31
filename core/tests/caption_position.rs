//! E2E tests for where a `<caption>` goes: outside the border and padding of its table, in a
//! wrapper box that has the margins of the table (CSS 2.1 section 17.4). The expected values
//! are those of Chrome.
//!
//! The page is 300 x 200px with margins of 20px, so its page area is 260 x 160px. The
//! rectangles are in CSS px from the top left of the page area. Every row is 60 x 20px, and
//! every line is 20px high.

mod common;

use common::{font, Pdf};
use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::sink::MemorySink;

const CSS: &str = "
    @page { size: 300px 200px; margin: 20px } body { margin: 0; font-size: 10px; line-height: 20px }
    table { border: 4px solid red; border-spacing: 0; background: yellow }
    caption { background: aqua; padding: 0 }
    td { padding: 0 } td div { width: 60px; height: 20px } p { margin: 0 }";

/// The areas drawn on a page: the left, top, right and bottom of the background of the caption,
/// and those of the border and background of the table.
type Drawn = (Option<[f32; 4]>, Option<[f32; 4]>);

const NOTHING: Drawn = (None, None);

fn drawn(caption: [f32; 4], table: [f32; 4]) -> Drawn {
    (Some(caption), Some(table))
}

fn pdf(mode: Mode, body: &str) -> Vec<u8> {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.fonts = vec![FontSpec {
        path: font("DejaVuSans.ttf"),
        index: 0,
    }];
    options.disable_system_fonts = true;
    options.output.compress = false;
    let mut engine = Engine::new(options, MemorySink::new());
    let html = format!("<!doctype html><style>{CSS}</style><body>{body}</body>");
    engine.feed(html.as_bytes()).unwrap();
    engine.finish().unwrap()
}

/// What is drawn on each page, and whether a clip applied to the caption.
fn read(bytes: &[u8]) -> (Vec<Drawn>, bool) {
    let text = String::from_utf8_lossy(bytes);
    let mut caption_clipped = false;
    let pages = text
        .split("stream\n0.75 0 0 0.75 0 0 cm\n")
        .skip(1)
        .map(|content| {
            let content = content.split("endstream").next().unwrap();
            let (mut caption, mut border, mut background) = (None, None, None);
            let (mut colour, mut path) = (String::new(), Vec::new());
            let mut clips = vec![false];
            for line in content.lines() {
                let mut words: Vec<&str> = line.split(' ').collect();
                let operator = words.pop().unwrap_or_default();
                let n: Vec<f32> = words.iter().filter_map(|word| word.parse().ok()).collect();
                match (operator, n.as_slice()) {
                    ("rg", _) => colour = words.join(" "),
                    ("re", &[x, y, w, h]) => path.extend([(x, y), (x + w, y + h)]),
                    ("m" | "l", &[x, y]) => path.push((x, y)),
                    ("q", _) => clips.push(clips[clips.len() - 1]),
                    ("Q", _) => drop(clips.pop()),
                    ("W", _) => *clips.last_mut().unwrap() = true,
                    ("n", _) => path.clear(),
                    ("f", _) => {
                        let points = path.drain(..).map(|(x, y)| (x - 20.0, 180.0 - y));
                        let area = match colour.as_str() {
                            "0 1 1" => {
                                caption_clipped |= clips[clips.len() - 1];
                                &mut caption
                            }
                            "1 0 0" => &mut border,
                            "1 1 0" => &mut background,
                            _ => continue,
                        };
                        *area = points.fold(*area, |area, (x, y)| {
                            let [left, top, right, bottom] = area.unwrap_or([x, y, x, y]);
                            Some([left.min(x), top.min(y), right.max(x), bottom.max(y)])
                        });
                    }
                    _ => {}
                }
            }
            assert_eq!(rounded(border), rounded(background));
            (caption, border)
        })
        .collect();
    (pages, caption_clipped)
}

fn rounded(area: Option<[f32; 4]>) -> Option<[i32; 4]> {
    area.map(|area| area.map(|v| v.round() as i32))
}

#[track_caller]
fn assert_pages(body: &str, expected: &[Drawn]) {
    let rounded = |pages: &[Drawn]| -> Vec<_> {
        let page = |&(caption, table): &Drawn| (rounded(caption), rounded(table));
        pages.iter().map(page).collect()
    };
    for mode in [Mode::Batch, Mode::Streaming] {
        let (pages, _) = read(&pdf(mode, body));
        assert_eq!(rounded(&pages), rounded(expected), "{mode:?}\n{body}");
    }
}

/// A table of `rows` rows, styled with `css`, with `caption` in its `<caption>`.
fn table(rows: usize, css: &str, caption: &str) -> String {
    let rows = "<tr><td><div>row</div></td></tr>".repeat(rows);
    format!("<table style='{css}'><caption>{caption}</caption>{rows}</table>")
}

fn spacer(height: u32) -> String {
    format!("<div style='height: {height}px'></div>")
}

#[test]
fn a_caption_is_outside_the_border_and_padding_and_as_wide_as_the_border_box() {
    for (css, top, bottom) in [
        (
            "padding: 10px",
            drawn([0.0, 0.0, 88.0, 20.0], [0.0, 20.0, 88.0, 68.0]),
            drawn([0.0, 48.0, 88.0, 68.0], [0.0, 0.0, 88.0, 48.0]),
        ),
        (
            "border-width: 2px 4px 8px 16px; padding: 3px 6px 9px 12px",
            drawn([0.0, 0.0, 98.0, 20.0], [0.0, 20.0, 98.0, 62.0]),
            drawn([0.0, 42.0, 98.0, 62.0], [0.0, 0.0, 98.0, 42.0]),
        ),
        (
            "border-spacing: 5px",
            drawn([0.0, 0.0, 78.0, 20.0], [0.0, 20.0, 78.0, 58.0]),
            drawn([0.0, 38.0, 78.0, 58.0], [0.0, 0.0, 78.0, 38.0]),
        ),
        // The column is wider than the table asks for.
        (
            "width: 30px",
            drawn([0.0, 0.0, 68.0, 20.0], [0.0, 20.0, 68.0, 48.0]),
            drawn([0.0, 28.0, 68.0, 48.0], [0.0, 0.0, 68.0, 28.0]),
        ),
    ] {
        assert_pages(&table(1, css, "cap"), &[top]);
        let css = format!("caption-side: bottom; {css}");
        assert_pages(&table(1, &css, "cap"), &[bottom]);
    }
}

#[test]
fn a_caption_is_inside_the_margins_of_its_table() {
    let body = format!(
        "<p>before</p>{}<p>after</p>",
        table(1, "margin: 15px", "cap")
    );
    let area = [15.0, 55.0, 83.0, 83.0];
    assert_pages(&body, &[drawn([15.0, 35.0, 83.0, 55.0], area)]);
}

#[test]
fn a_table_without_rows_has_its_border_below_the_caption() {
    let area = [0.0, 20.0, 50.0, 48.0];
    assert_pages(
        &table(0, "padding: 10px", "<div style='width: 50px'>cap</div>"),
        &[drawn([0.0, 0.0, 50.0, 20.0], area)],
    );
}

#[test]
fn the_border_box_of_a_table_is_at_least_as_wide_as_its_caption() {
    let caption = "<div style='width: 150px'>cap</div>";
    let area = [0.0, 20.0, 150.0, 68.0];
    let expected = [drawn([0.0, 0.0, 150.0, 20.0], area)];
    for css in ["", "width: 50px", "width: 50px; table-layout: fixed"] {
        let table = table(1, &format!("padding: 10px; {css}"), caption);
        assert_pages(&table, &expected);
        assert_pages(
            &format!("<div style='float: left'>{table}</div>"),
            &expected,
        );
    }
}

#[test]
fn the_height_of_a_table_leaves_out_its_caption() {
    let css = "box-sizing: border-box; height: 100px";
    let area = [0.0, 20.0, 68.0, 120.0];
    assert_pages(
        &table(1, css, "cap"),
        &[drawn([0.0, 0.0, 68.0, 20.0], area)],
    );

    let expected = |caption, bottom| {
        let area = [0.0, 0.0, 68.0, bottom];
        [drawn(caption, area)]
    };
    let css = format!("caption-side: bottom; {css}");
    assert_pages(
        &table(1, &css, "cap"),
        &expected([0.0, 100.0, 68.0, 120.0], 100.0),
    );
    // A stretched flex item is as tall as its line with the caption.
    let table = table(1, "caption-side: bottom", "cap");
    assert_pages(
        &format!("<div style='display: flex; height: 100px'>{table}</div>"),
        &expected([0.0, 80.0, 68.0, 100.0], 80.0),
    );
}

#[test]
fn the_overflow_of_a_table_does_not_clip_its_caption() {
    for side in ["top", "bottom"] {
        let css = format!("overflow: hidden; caption-side: {side}");
        let bytes = pdf(Mode::Batch, &table(1, &css, "cap"));
        assert!(String::from_utf8_lossy(&bytes).contains("\nW\n"));
        let (pages, caption_clipped) = read(&bytes);
        assert!(pages[0].0.is_some());
        assert!(!caption_clipped, "caption-side: {side}");
    }
}

/// Of a table that starts further down the document than its first page.
#[test]
fn a_top_caption_is_on_the_page_where_a_split_table_starts() {
    let first = [0.0, 90.0, 68.0, 160.0];
    let last = [0.0, 0.0, 68.0, 50.0];
    let split = [drawn([0.0, 70.0, 68.0, 90.0], first), (None, Some(last))];
    let table = table(5, "padding: 6px 0", "cap");
    assert_pages(&format!("{}{table}", spacer(70)), &split);

    let body = format!("{}{}{}{table}", spacer(160), spacer(160), spacer(70));
    assert_pages(&body, &[NOTHING, NOTHING, split[0], split[1]]);
    assert_eq!(
        Pdf::parse(&pdf(Mode::Batch, &body)).page_texts(),
        ["", "", "caprowrowrow", "rowrow"]
    );
}

#[test]
fn a_bottom_caption_is_below_the_border_at_a_page_break() {
    let table = |rows| table(rows, "caption-side: bottom; padding: 6px 0", "cap");

    // The rows are split.
    let last = [0.0, 0.0, 68.0, 50.0];
    assert_pages(
        &format!("{}{}", spacer(90), table(5)),
        &[
            (None, Some([0.0, 90.0, 68.0, 160.0])),
            drawn([0.0, 50.0, 68.0, 70.0], last),
        ],
    );
    // All of it fits.
    let whole = [0.0, 60.0, 68.0, 140.0];
    assert_pages(
        &format!("{}{}", spacer(60), table(3)),
        &[drawn([0.0, 140.0, 68.0, 160.0], whole)],
    );
    // Only the caption goes to the next page.
    assert_pages(
        &format!("{}{}", spacer(70), table(3)),
        &[
            (None, Some([0.0, 70.0, 68.0, 150.0])),
            (Some([0.0, 0.0, 68.0, 20.0]), None),
        ],
    );
    // The bottom padding and border go there too.
    let edges = [0.0, 0.0, 68.0, 10.0];
    assert_pages(
        &format!("{}{}", spacer(90), table(3)),
        &[
            (None, Some([0.0, 90.0, 68.0, 160.0])),
            drawn([0.0, 10.0, 68.0, 30.0], edges),
        ],
    );
}
