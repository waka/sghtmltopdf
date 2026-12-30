//! `Mode::Streaming` lays out each child of `<body>` on its own, as soon as it is final. The
//! requirement is that the result matches batch, which lays out `<body>` whole, so every test
//! here takes batch's output as the expected value and compares the text positions (and
//! drawing order) of the two PDFs page by page.
//!
//! - `position: absolute`/`fixed` (#97): a positioned box inside a top-level element used to
//!   be dropped with nothing said, and a top-level one was laid out in the flow.
//! - The flow itself: `<body>`'s top margin was lost, margins between top-level elements did
//!   not collapse, and text or inline elements directly under `<body>` were not wrapped in an
//!   anonymous block (text was not drawn, whitespace took up space).

use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::sink::MemorySink;

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");
/// The colour given to the positioned element, to tell its text apart from the flow's.
const MARK_OP: &str = "0.8 0 0 rg";

fn render(html: &str, mode: Mode) -> Vec<u8> {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.fonts = vec![FontSpec {
        path: std::path::PathBuf::from(FONT_PATH),
        index: 0,
    }];
    // Left uncompressed so the content streams can be read.
    options.output.compress = false;
    let mut engine = Engine::new(options, MemorySink::new());
    engine.feed(html.as_bytes()).unwrap();
    engine.finish().unwrap()
}

/// One entry per text object (`BT` .. `ET`) on a page: its `Tm` line, and whether it is
/// drawn in the mark colour.
type PageTexts = Vec<(String, bool)>;

/// The text objects of every page, in drawing order.
fn page_texts(pdf: &[u8]) -> Vec<PageTexts> {
    let pdf = String::from_utf8_lossy(pdf);
    pdf.split("stream\n")
        .skip(1)
        .map(|s| s.split("endstream").next().unwrap())
        // A page's content stream starts by scaling px to pt.
        .filter(|s| s.starts_with("0.75 0 0 0.75 0 0 cm"))
        .map(|stream| {
            stream
                .split("BT\n")
                .skip(1)
                .map(|text| {
                    let tm = text
                        .lines()
                        .find(|l| l.ends_with(" Tm"))
                        .expect("a text object sets its matrix")
                        .to_string();
                    (tm, text.contains(MARK_OP))
                })
                .collect()
        })
        .collect()
}

/// The `Tm` lines of the marked text, page by page.
fn marked_positions(pages: &[PageTexts]) -> Vec<Vec<String>> {
    pages
        .iter()
        .map(|page| {
            page.iter()
                .filter(|(_, marked)| *marked)
                .map(|(tm, _)| tm.clone())
                .collect()
        })
        .collect()
}

/// Render `html` both ways, check streaming against batch, and return batch's page texts for
/// the caller to check that the case really shows what it is meant to.
fn assert_streaming_matches_batch(html: &str) -> Vec<PageTexts> {
    let batch = page_texts(&render(html, Mode::Batch));
    let streaming = page_texts(&render(html, Mode::Streaming));
    assert_eq!(streaming, batch, "streaming differs from batch for {html}");
    batch
}

// ---- position: absolute / fixed (#97) ----

/// The reproduction from the issue, unchanged but for the mark colour.
#[test]
fn a_nested_absolute_is_drawn_where_batch_draws_it() {
    let batch = assert_streaming_matches_batch(
        r#"<body>
 <div style="position:relative;height:40px">
   <div style="position:absolute;right:0;top:0;color:#cc0000">ABS</div>
 </div>
 <p>tail</p>
</body>"#,
    );
    assert_eq!(marked_positions(&batch)[0].len(), 1, "{batch:?}");
}

/// The issue: "The parent does not need `position: relative`. A plain parent gives the same
/// result." With no positioned ancestor batch puts the box on the first page.
#[test]
fn a_nested_absolute_in_a_plain_parent_is_drawn_where_batch_draws_it() {
    let batch = assert_streaming_matches_batch(
        r#"<body>
 <div style="height:40px">
   <div style="position:absolute;right:0;top:0;color:#cc0000">ABS</div>
 </div>
 <p>tail</p>
</body>"#,
    );
    assert_eq!(marked_positions(&batch)[0].len(), 1, "{batch:?}");
}

/// The ancestor lands on a later page, after the first has been written.
#[test]
fn a_nested_absolute_on_a_later_page_is_drawn_where_batch_draws_it() {
    let batch = assert_streaming_matches_batch(
        r#"<body>
 <div style="height:1200px">tall</div>
 <div style="position:relative;height:40px">
   <div style="position:absolute;right:0;top:10px;color:#cc0000">ABS</div>
 </div>
 <p>tail</p>
</body>"#,
    );
    let marked = marked_positions(&batch);
    assert!(
        marked[0].is_empty() && marked.iter().flatten().count() == 1,
        "batch draws ABS once, after the first page: {marked:?}"
    );
}

/// A positioned box is painted after the in-flow content of its page (CSS 2.1 Appendix E), so
/// the flow of a later top-level element on the same page must not cover it.
#[test]
fn a_nested_absolute_is_drawn_after_the_flow_that_follows_it_on_the_page() {
    let batch = assert_streaming_matches_batch(
        r#"<body>
 <div style="position:relative;height:40px">
   <div style="position:absolute;left:0;top:60px;color:#cc0000">ABS</div>
 </div>
 <p>tail</p>
 <p>more</p>
</body>"#,
    );
    assert!(
        batch[0].last().is_some_and(|(_, marked)| *marked),
        "batch draws ABS last: {batch:?}"
    );
}

/// Each absolute box is drawn once, wherever in the element it sits.
#[test]
fn several_nested_absolutes_are_each_drawn_where_batch_draws_them() {
    let batch = assert_streaming_matches_batch(
        r#"<body>
 <section>
   <div style="position:relative;height:40px">
     <span style="position:absolute;left:0;top:0;color:#cc0000">L</span>
     <span style="position:absolute;right:0;top:0;color:#cc0000">R</span>
   </div>
   <div style="display:flex">
     <div style="position:relative;flex:1;height:40px">
       <span style="position:absolute;right:0;bottom:0;color:#cc0000">F</span>
     </div>
   </div>
 </section>
</body>"#,
    );
    assert_eq!(marked_positions(&batch)[0].len(), 3, "{batch:?}");
}

/// An absolute element directly under `<body>` is out of the flow, as batch lays it out: placed
/// against the page area, it takes no space from the elements around it.
#[test]
fn a_top_level_absolute_is_drawn_where_batch_draws_it() {
    let batch = assert_streaming_matches_batch(
        r#"<body>
 <p>before</p>
 <div style="position:absolute;right:0;top:20px;color:#cc0000">ABS</div>
 <p>after</p>
</body>"#,
    );
    assert_eq!(marked_positions(&batch)[0].len(), 1, "{batch:?}");
}

/// `fixed` repeats on every page in batch. Met before any page is written, streaming can
/// repeat it on every page too, whether it sits directly under `<body>` or inside an element.
#[test]
fn a_fixed_element_met_before_the_first_page_is_written_repeats_on_every_page() {
    for fixed in [
        r#"<div style="position:fixed;left:0;bottom:0;color:#cc0000">FIX</div>"#,
        r#"<div><span style="position:fixed;right:0;top:0;color:#cc0000">FIX</span></div>"#,
    ] {
        let batch = assert_streaming_matches_batch(&format!(
            r#"<body>{fixed}<p>one</p><div style="height:1500px">tall</div><p>two</p></body>"#
        ));
        let marked = marked_positions(&batch);
        assert!(
            marked.len() == 3 && marked.iter().all(|page| page.len() == 1),
            "batch draws FIX once on each of the 3 pages: {marked:?}"
        );
    }
}

// ---- The flow of the children of <body> ----

/// `<body>`'s default 8px top margin stays above the first element.
#[test]
fn the_body_top_margin_is_kept() {
    assert_streaming_matches_batch(r#"<body><div style="height:40px">x</div><p>tail</p></body>"#);
}

/// Adjacent vertical margins of top-level elements collapse (CSS2.1 8.3.1), negative ones
/// included, and the first one collapses with `<body>`'s own.
#[test]
fn margins_between_top_level_elements_collapse() {
    assert_streaming_matches_batch(
        r#"<body><p>a</p><p>b</p><h1>c</h1><div style="margin:-5px 0 30px">d</div><p>e</p></body>"#,
    );
    // A nested first child's margin is lifted through its parent too.
    assert_streaming_matches_batch(r#"<body><div><p>nested</p></div><p>b</p></body>"#);
}

/// With top padding `<body>`'s margin does not collapse with its first child's.
#[test]
fn the_body_margin_does_not_collapse_through_padding() {
    assert_streaming_matches_batch(r#"<body style="padding:5px"><p>a</p><p>b</p></body>"#);
}

/// The positions carry over a page break, natural or forced.
#[test]
fn the_flow_matches_batch_across_page_breaks() {
    let batch = assert_streaming_matches_batch(
        r#"<body><p>a</p><div style="height:1500px">t</div><p>b</p><p>c</p></body>"#,
    );
    assert_eq!(batch.len(), 3, "{batch:?}");
    let batch = assert_streaming_matches_batch(
        r#"<body><p>a</p><p style="break-before:page">b</p><p>c</p></body>"#,
    );
    assert_eq!(batch.len(), 2, "{batch:?}");
}

/// Whitespace between blocks generates no box (CSS2.1 9.2.2.1), so it takes no space.
#[test]
fn whitespace_between_top_level_elements_takes_no_space() {
    assert_streaming_matches_batch(r#"<body><div style="height:40px"></div> <p>tail</p></body>"#);
    assert_streaming_matches_batch("<body>\n <div>a</div>\n   \n <div>b</div>\n</body>");
}

/// Text directly under `<body>` goes in an anonymous block (CSS2.1 9.2.1.1) and is drawn.
#[test]
fn text_directly_under_body_is_drawn() {
    let batch = assert_streaming_matches_batch(r#"<body><div>a</div>hello<div>b</div></body>"#);
    assert_eq!(batch[0].len(), 3, "a, hello and b: {batch:?}");
}

/// A run of text and inline elements directly under `<body>` shares one anonymous block, so
/// it is laid out on one line, as in batch. A `display: none` element does not end the run.
#[test]
fn inline_content_directly_under_body_shares_lines() {
    let html = r#"<body>Hello <b>bold</b> and <i>it</i><p>para</p>tail text</body>"#;
    assert_streaming_matches_batch(html);
    // Three lines in batch: the run before `<p>`, `para` and the run after it.
    let pdf = render(html, Mode::Batch);
    let line_ys: std::collections::BTreeSet<String> = String::from_utf8_lossy(&pdf)
        .lines()
        .filter(|l| l.ends_with(" Tm"))
        .map(|l| l.rsplit(' ').nth(1).unwrap().to_string())
        .collect();
    assert_eq!(line_ys.len(), 3, "{line_ys:?}");
    assert_streaming_matches_batch(
        r#"<body><p>a</p><span style="display:none">x</span>run <b>on</b><p>b</p></body>"#,
    );
}

/// An inline element's vertical margins do not apply (CSS2.1 10.6.1), also directly under
/// `<body>`.
#[test]
fn an_inline_element_directly_under_body_has_no_vertical_margin() {
    assert_streaming_matches_batch(
        r#"<body><div>a</div><span style="margin:20px">s</span><div>b</div></body>"#,
    );
}

// ---- ::before / ::after (#152) ----

/// A `::before`/`::after` box has no DOM node of its own. Streaming draws it where batch does,
/// frees its style once its page is written (the `::before` of the decorated `.block` is
/// complete while `.block` goes on to the next page), and repeats a `fixed` one on every page.
#[test]
fn pseudo_element_boxes_are_drawn_where_batch_draws_them() {
    let batch = assert_streaming_matches_batch(
        r#"<head><style>
 .block { background: #eee }
 .block::before { content: "B"; display: block; color: #cc0000 }
 .abs { position: relative }
 .abs::after { content: "A"; position: absolute; right: 0; top: 0; color: #cc0000 }
 .fixed::before { content: "F"; position: fixed; left: 0; bottom: 0; color: #cc0000 }
</style></head><body><div class="fixed">x</div><div class="abs"><p>one</p></div>
<div class="block"><p>two</p><div style="height:1500px">tall</div></div><p>three</p></body>"#,
    );
    let counts: Vec<usize> = marked_positions(&batch).iter().map(Vec::len).collect();
    assert_eq!(
        counts,
        [3, 1, 1],
        "F on every page, A and B on the first: {batch:?}"
    );
}

// ---- Table boxes without a table (#178) ----

/// Streaming takes the children of `<body>` one at a time, yet consecutive table boxes
/// there share one anonymous table.
#[test]
fn table_boxes_directly_under_body_are_drawn_where_batch_draws_them() {
    let cell = |text: &str| format!(r#"<p style="display: table-cell">{text}</p>"#);
    let caption = |text: &str| format!(r#"<div style="display: table-caption">{text}</div>"#);
    let row = |text: &str| {
        let cell = cell(text);
        format!(r#"<div style="display: table-row">{cell}</div>"#)
    };
    let (a, b) = (cell("alpha"), cell("beta"));
    let many_rows: String = (0..120).map(|i| row(&format!("row {i}"))).collect();
    // Each case with the number of text objects it draws.
    let cases = [
        (format!("<body>{a}{b}<p>after</p></body>"), 3),
        (
            format!("<body>\n{a}\n<!-- c -->\n<span style=\"display:none\">x</span>\n{b}\n</body>"),
            2,
        ),
        (format!("<body>before {a} {b} tail</body>"), 4),
        (
            format!("<body><span>one</span>\n{a}\n<span>two</span></body>"),
            3,
        ),
        (format!("<body>{a}<div>block</div>{b}</body>"), 3),
        (
            format!(
                "<body>{}{}<p>after</p></body>",
                caption("first"),
                caption("second")
            ),
            3,
        ),
        (
            format!("<body><p>head</p>{many_rows}<p>after</p></body>"),
            122,
        ),
    ];
    for (html, count) in cases {
        let batch = assert_streaming_matches_batch(&html);
        assert_eq!(
            batch.iter().map(Vec::len).sum::<usize>(),
            count,
            "{html}: {batch:?}"
        );
    }
}

// ---- break-after: avoid / break-before: avoid between the children of <body> ----

/// The filled rectangles of a page, in drawing order: the colour, the top and the bottom (px
/// from the top of the page).
type PageRects = Vec<(&'static str, f32, f32)>;

const KEEP_PAGE_HEIGHT: f32 = 600.0;

/// Render `body` on 400x600 pages with no margin, and return the boxes of the classes below on
/// every page. `h` avoids a break after it, `n` one before it. `b` is not split.
fn keep_rects(body: &str, mode: Mode) -> Vec<PageRects> {
    const COLORS: [(&str, &str); 5] = [
        ("0 0 1 rg", "filler"),
        ("1 0 0 rg", "h"),
        ("0 1 0 rg", "b"),
        ("0 1 1 rg", "n"),
        ("1 0 1 rg", "pos"),
    ];
    let html = format!(
        "<style>@page {{ size: 400px {KEEP_PAGE_HEIGHT}px; margin: 0 }} \
         body {{ margin: 0; line-height: 20px; font-size: 12px }} \
         .filler {{ background: #00f }} \
         .h {{ background: #f00; height: 20px; break-after: avoid }} \
         .b {{ background: #0f0; break-inside: avoid }} \
         .n {{ background: #0ff; break-before: avoid; break-inside: avoid }} \
         .pos {{ background: #f0f; position: absolute; left: 0; width: 10px; height: 10px }} \
         </style><body>{body}</body>"
    );
    let pdf = render(&html, mode);
    let pdf = String::from_utf8_lossy(&pdf);
    pdf.split("stream\n")
        .skip(1)
        .map(|s| s.split("endstream").next().unwrap())
        .filter(|s| s.starts_with("0.75 0 0 0.75 0 0 cm"))
        .map(|stream| {
            let mut rects = Vec::new();
            let mut color = None;
            for line in stream.lines() {
                if line.ends_with(" rg") {
                    color = COLORS.iter().find(|(op, _)| *op == line);
                } else if let (Some((_, class)), Some(args)) = (color, line.strip_suffix(" re")) {
                    let args: Vec<f32> = args.split(' ').map(|a| a.parse().unwrap()).collect();
                    let bottom = KEEP_PAGE_HEIGHT - args[1];
                    rects.push((*class, bottom - args[3], bottom));
                }
            }
            rects
        })
        .collect()
}

/// Check that both modes draw `body` as `expected` says.
#[track_caller]
fn assert_kept(body: &str, expected: &[PageRects]) {
    assert_eq!(keep_rects(body, Mode::Batch), expected, "batch: {body}");
    assert_eq!(
        keep_rects(body, Mode::Streaming),
        expected,
        "streaming: {body}"
    );
}

const FILLER: &str = r#"<div class="filler" style="height:500px"></div>"#;

/// The page does not break between two siblings when either side of the break says `avoid` (CSS
/// Fragmentation 3 section 3.1), so the upper one moves on with the lower one. Chrome prints
/// these the same way.
#[test]
fn a_top_level_element_moves_to_the_next_page_with_the_one_it_avoids_a_break_with() {
    assert_kept(
        &format!(r#"{FILLER}<div class="h"></div><div class="b" style="height:308px"></div>"#),
        &[
            vec![("filler", 0.0, 500.0)],
            vec![("h", 0.0, 20.0), ("b", 20.0, 328.0)],
        ],
    );
    assert_kept(
        &format!(
            r#"{FILLER}<div class="b" style="height:20px"></div><div class="n" style="height:308px"></div>"#
        ),
        &[
            vec![("filler", 0.0, 500.0)],
            vec![("b", 0.0, 20.0), ("n", 20.0, 328.0)],
        ],
    );
}

/// Every break in a run of siblings is avoided, so the whole run moves on. Chrome prints this
/// the same way.
#[test]
fn a_chain_of_top_level_elements_moves_to_the_next_page_together() {
    assert_kept(
        &format!(
            r#"{FILLER}<div class="h"></div><div class="h"></div>
               <div class="b" style="height:20px"></div><div class="n" style="height:308px"></div>
               <div class="b" style="height:50px"></div>"#
        ),
        &[
            vec![("filler", 0.0, 500.0)],
            vec![
                ("h", 0.0, 20.0),
                ("h", 20.0, 40.0),
                ("b", 40.0, 60.0),
                ("n", 60.0, 368.0),
                ("b", 368.0, 418.0),
            ],
        ],
    );
}

/// Nothing overflows, so nothing moves: the three fill the page exactly.
#[test]
fn a_top_level_element_stays_when_the_next_one_fits_below_it() {
    assert_kept(
        &format!(
            r#"{FILLER}<div class="h"></div><div class="b" style="height:80px"></div>
               <div class="b" style="height:30px"></div>"#
        ),
        &[
            vec![
                ("filler", 0.0, 500.0),
                ("h", 500.0, 520.0),
                ("b", 520.0, 600.0),
            ],
            vec![("b", 0.0, 30.0)],
        ],
    );
}

/// No break satisfies a pair taller than a page, so `avoid` gives way (CSS Fragmentation 3
/// section 4.4), and the element stays where it fits, as docs/src/supports/pagination.md says.
#[test]
fn a_top_level_element_stays_when_the_pair_does_not_fit_a_page() {
    assert_kept(
        &format!(r#"{FILLER}<div class="h"></div><div class="b" style="height:590px"></div>"#),
        &[
            vec![("filler", 0.0, 500.0), ("h", 500.0, 520.0)],
            vec![("b", 0.0, 590.0)],
        ],
    );
}

/// `avoid` has nothing to avoid at the end of the document. The held element is still drawn.
#[test]
fn a_last_top_level_element_that_avoids_a_break_after_it_is_drawn() {
    assert_kept(
        &format!(r#"{FILLER}<div class="h"></div><div class="h"></div>"#),
        &[vec![
            ("filler", 0.0, 500.0),
            ("h", 500.0, 520.0),
            ("h", 520.0, 540.0),
        ]],
    );
}

/// A forced break wins over `avoid` at the same place (CSS Fragmentation 3 section 3.1), so
/// there is nothing to keep together, and the element stays where it fits. Chrome prints these
/// the same way.
#[test]
fn a_forced_break_between_top_level_elements_wins_over_avoid() {
    let expected = |upper, lower| {
        [
            vec![("filler", 0.0, 500.0), (upper, 500.0, 520.0)],
            vec![(lower, 0.0, 308.0)],
        ]
    };
    assert_kept(
        &format!(
            r#"{FILLER}<div class="h"></div>
               <div class="b" style="height:308px;break-before:page"></div>"#
        ),
        &expected("h", "b"),
    );
    assert_kept(
        &format!(
            r#"{FILLER}<div class="b" style="height:20px;break-after:page"></div>
               <div class="n" style="height:308px"></div>"#
        ),
        &expected("b", "n"),
    );
}

/// A forced break before the element puts it at the top of a page, where it stays.
#[test]
fn a_forced_break_before_a_kept_top_level_element_is_taken_once() {
    assert_kept(
        &format!(
            r#"{FILLER}<div class="h" style="break-before:page"></div>
               <div class="b" style="height:570px"></div><div class="b" style="height:40px"></div>"#
        ),
        &[
            vec![("filler", 0.0, 500.0)],
            vec![("h", 0.0, 20.0), ("b", 20.0, 590.0)],
            vec![("b", 0.0, 40.0)],
        ],
    );
}

/// What follows the element may be split, and then only its start has to share the page: here
/// 2 lines of 20px (the initial value of `orphans`). What generates no box in between does not
/// matter, and text directly under `<body>` is a sibling in an anonymous block.
#[test]
fn a_top_level_element_is_kept_with_the_first_lines_of_the_next_one() {
    let lines = "line<br>line<br>line<br>line<br>line<br>line";
    for next in [
        format!("<p style=\"margin:0\">{lines}</p>"),
        format!("\n<!-- c --><p style=\"display:none\">x</p>\n<p style=\"margin:0\">{lines}</p>"),
        lines.to_string(),
    ] {
        // 40px are left below the heading in the first, and 30px in the second.
        for (filler, page) in [(540, 0), (550, 1)] {
            let body = format!(
                r#"<div class="filler" style="height:{filler}px"></div><div class="h"></div>{next}"#
            );
            for mode in [Mode::Batch, Mode::Streaming] {
                let pages = keep_rects(&body, mode);
                let found = pages
                    .iter()
                    .position(|rects| rects.iter().any(|(class, ..)| *class == "h"));
                assert_eq!(found, Some(page), "{mode:?}: {body}");
            }
        }
    }
}

/// An `absolute` box goes with the element that holds it, wherever that ends up, and one whose
/// containing block is the page stays on the first page (CSS 2.1 section 10.1). They are
/// painted in document order above the flow (Appendix E).
#[test]
fn the_positioned_boxes_of_a_kept_top_level_element_move_with_it() {
    assert_kept(
        &format!(
            r#"{FILLER}<div class="h" style="position:relative"><div class="pos" style="top:5px"></div></div>
               <div class="pos" style="top:70px"></div>
               <div class="b" style="position:relative;height:308px"><div class="pos" style="top:100px"></div></div>"#
        ),
        &[
            vec![("filler", 0.0, 500.0), ("pos", 70.0, 80.0)],
            vec![
                ("h", 0.0, 20.0),
                ("b", 20.0, 328.0),
                ("pos", 5.0, 15.0),
                ("pos", 120.0, 130.0),
            ],
        ],
    );
}

/// A `fixed` box repeats on every page (CSS 2.1 section 9.6.1), also when the element that holds
/// it, or the one before it, waits for the next one.
#[test]
fn a_fixed_box_met_while_a_top_level_element_is_kept_repeats_on_every_page() {
    let fixed = r#"<div class="pos" style="position:fixed;top:70px"></div>"#;
    let expected = [
        vec![("filler", 0.0, 500.0), ("pos", 70.0, 80.0)],
        vec![("h", 0.0, 20.0), ("b", 20.0, 328.0), ("pos", 70.0, 80.0)],
    ];
    let next = r#"<div class="b" style="height:308px"></div>"#;
    assert_kept(
        &format!(r#"{FILLER}<div class="h">{fixed}</div>{next}"#),
        &expected,
    );
    assert_kept(
        &format!(r#"{FILLER}<div class="h"></div>{fixed}{next}"#),
        &expected,
    );
}

/// A `b` box for each of `rows` rows of 20px, in an element that can be split between them.
fn keep_rows(rows: usize) -> String {
    let row = r#"<tr><td class="b" style="height:20px;padding:0"></td></tr>"#;
    format!(
        r#"<table style="border-spacing:0;width:100%">{}</table>"#,
        row.repeat(rows)
    )
}

/// `count` boxes of `class` below each other, `height` px each, the first at `top`.
fn stacked(class: &'static str, top: f32, height: f32, count: usize) -> PageRects {
    (0..count)
        .map(|i| {
            let top = top + i as f32 * height;
            (class, top, top + height)
        })
        .collect()
}

/// A long sibling is split, so only its first row has to follow the heading, also when what
/// comes after it avoids a break too (CSS Fragmentation 3 section 4.4: the page breaks where no
/// `avoid` forbids it, before the heading and between the rows). Chrome prints these the same
/// way.
#[test]
fn a_top_level_element_moves_with_the_start_of_a_long_one_in_a_longer_chain() {
    let pages = |filler: f32| {
        [
            vec![("filler", 0.0, filler)],
            [vec![("h", 0.0, 20.0)], stacked("b", 20.0, 20.0, 29)].concat(),
            stacked("b", 0.0, 20.0, 30),
            vec![("b", 0.0, 20.0), ("n", 20.0, 40.0)],
        ]
    };
    let rows = keep_rows(60);
    let last = r#"<div class="n" style="height:20px"></div>"#;
    let filler = r#"<div class="filler" style="height:570px"></div>"#;
    assert_kept(
        &format!(r#"{filler}<div class="h"></div>{rows}{last}"#),
        &pages(570.0),
    );
    // The same chain among the children of an element.
    assert_kept(
        &format!(r#"{filler}<div><div class="h"></div>{rows}{last}</div>"#),
        &pages(570.0),
    );
    // One row fits below the heading, so nothing has to move.
    assert_kept(
        &format!(
            r#"<div class="filler" style="height:560px"></div><div class="h"></div>{rows}{last}"#
        ),
        &[
            vec![
                ("filler", 0.0, 560.0),
                ("h", 560.0, 580.0),
                ("b", 580.0, 600.0),
            ],
            stacked("b", 0.0, 20.0, 30),
            [stacked("b", 0.0, 20.0, 29), vec![("n", 580.0, 600.0)]].concat(),
        ],
    );
}

/// No page holds the chain, so one break in it cannot be avoided. The page breaks before the
/// chain, and then only where a page is full. Chrome prints these the same way.
#[test]
fn a_chain_of_short_top_level_elements_longer_than_a_page_breaks_where_a_page_is_full() {
    let heads = r#"<div class="h"></div>"#.repeat(40);
    let last = r#"<div class="b" style="height:20px"></div>"#;
    let rest = || {
        [
            stacked("h", 0.0, 20.0, 30),
            [stacked("h", 0.0, 20.0, 10), vec![("b", 200.0, 220.0)]].concat(),
        ]
    };
    assert_kept(&format!("{heads}{last}"), &rest());
    // Below a filler, whether 5 elements of the chain fit there or only one.
    for filler in [500, 570] {
        assert_kept(
            &format!(r#"<div class="filler" style="height:{filler}px"></div>{heads}{last}"#),
            &[vec![vec![("filler", 0.0, filler as f32)]], rest().to_vec()].concat(),
        );
    }
}

/// The padding below the only child of an element is no place to break the page, so the
/// elements count whole. Chrome prints this the same way.
#[test]
fn a_chain_of_elements_with_padding_longer_than_a_page_breaks_where_a_page_is_full() {
    let item = r#"<div style="padding:5px 0;break-after:avoid"><div class="b" style="height:20px"></div></div>"#;
    let page: PageRects = (0..20)
        .map(|i| ("b", i as f32 * 30.0 + 5.0, i as f32 * 30.0 + 25.0))
        .collect();
    assert_kept(
        &format!("{FILLER}{}", item.repeat(40)),
        &[vec![("filler", 0.0, 500.0)], page.clone(), page],
    );
}

/// The heading and the table fit on the page, and the element after them does not. Moving the
/// table to that element would part it from the heading, which `break-after: avoid` on the
/// heading rules out. (Chrome keeps the heading there too, and moves the last row on.)
#[test]
fn a_top_level_element_does_not_leave_the_one_before_it_to_stay_with_the_next() {
    assert_kept(
        &format!(
            r#"<div class="filler" style="height:10px"></div><div class="h"></div>{}
               <div class="n" style="height:30px"></div>"#,
            keep_rows(28)
        ),
        &[
            [
                vec![("filler", 0.0, 10.0), ("h", 10.0, 30.0)],
                stacked("b", 30.0, 20.0, 28),
            ]
            .concat(),
            vec![("n", 0.0, 30.0)],
        ],
    );
}

/// What a long chain needs is known only once it has outgrown a page: until then all of it
/// might still move together. A table that fits below the heading stays, whatever comes later.
#[test]
fn a_chain_that_outgrows_a_page_stays_where_its_start_fits() {
    let chain = |last: u32| {
        format!(
            r#"{FILLER}<div class="h"></div>{}<div class="n" style="height:100px"></div>
               <div class="n" style="height:{last}px"></div>"#,
            keep_rows(3)
        )
    };
    let start = [vec![("h", 0.0, 20.0)], stacked("b", 20.0, 20.0, 3)].concat();
    // All of it fits a page.
    assert_kept(
        &chain(420),
        &[
            vec![("filler", 0.0, 500.0)],
            [start, vec![("n", 80.0, 180.0), ("n", 180.0, 600.0)]].concat(),
        ],
    );
    // It does not, and the heading can stay with the first row. (Chrome keeps it there too, and
    // moves the last row on.)
    assert_kept(
        &chain(440),
        &[
            [
                vec![("filler", 0.0, 500.0), ("h", 500.0, 520.0)],
                stacked("b", 520.0, 20.0, 3),
            ]
            .concat(),
            vec![("n", 0.0, 100.0), ("n", 100.0, 540.0)],
        ],
    );
}
