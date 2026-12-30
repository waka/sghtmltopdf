//! Golden PDF comparison tests, one per page-break pattern.
//!
//! Where the unit tests in `paginate.rs` cover the page-breaking algorithm itself
//! exhaustively, these go through the whole real pipeline (HTML parse, style cascade,
//! pagination, PDF encode) to confirm that each page-break pattern is reflected correctly in
//! the final PDF output, and to catch future regressions.
//!
//! The comparison granularity is the page count derived from the number of `/MediaBox`
//! occurrences, rather than a byte-for-byte match of the PDF (which is fragile, easily
//! shifted by font embedding or object number allocation). It also confirms that the page
//! count `paginate_document` returns matches the page count of the PDF actually written.
//! Detailed checks of patterns such as `break-inside: avoid`, where "the page count does not
//! change but the placement does", are left to the unit tests in `paginate.rs`; here we only
//! confirm that the whole pipeline does not crash and produces a PDF with a sensible page count.

use std::collections::HashMap;

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{
    build_box_tree, layout_document, paginate_document, LaidOutBox, LaidOutContent, PageSettings,
};
use sghtmltopdf::pdf::encode_pdf;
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

fn page_count_in_pdf(bytes: &[u8]) -> usize {
    count_occurrences(bytes, b"/MediaBox")
}

/// Run the whole real pipeline (parse, cascade, pagination, PDF encode) from HTML plus CSS.
/// Returns both the page count `paginate_document` returns and the page count derived from
/// the PDF bytes actually written.
fn build_pdf(html_src: &str, css: &str) -> (usize, Vec<u8>) {
    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet(css);
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let settings = PageSettings::default();

    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    let engine_page_count = pages.len();
    let bytes = encode_pdf(&pages, &styles, &HashMap::new(), &fonts, &settings);

    assert!(bytes.starts_with(b"%PDF-"));
    assert!(count_occurrences(&bytes, b"%%EOF") > 0);
    assert_eq!(
        page_count_in_pdf(&bytes),
        engine_page_count,
        "PDF page count should match the layout engine's own page count"
    );

    (engine_page_count, bytes)
}

#[test]
fn break_before_always_forces_a_second_page_end_to_end() {
    let html_src = r#"<div><p class="a">A</p><p class="b">B</p></div>"#;

    let (without, _) = build_pdf(html_src, ".a, .b { height: 50px; margin: 0; }");
    assert_eq!(
        without, 1,
        "without break-before, both tiny paragraphs should fit on one page"
    );

    let (with, _) = build_pdf(
        html_src,
        ".a, .b { height: 50px; margin: 0; } \
         .b { break-before: always; }",
    );
    assert_eq!(
        with, 2,
        "break-before: always should force a second page end-to-end"
    );
}

#[test]
fn break_after_always_forces_a_second_page_end_to_end() {
    let html_src = r#"<div><p class="a">A</p><p class="b">B</p></div>"#;

    let (without, _) = build_pdf(html_src, ".a, .b { height: 50px; margin: 0; }");
    assert_eq!(without, 1);

    let (with, _) = build_pdf(
        html_src,
        ".a, .b { height: 50px; margin: 0; } \
         .a { break-after: always; }",
    );
    assert_eq!(
        with, 2,
        "break-after: always should force a second page end-to-end"
    );
}

#[test]
fn break_inside_avoid_renders_a_valid_multi_page_pdf_end_to_end() {
    // break-inside: avoid usually only changes "what goes on which page" without changing
    // the total page count (see the unit tests in `paginate.rs` for the detailed checks).
    // Here we confirm that the whole pipeline does not fall apart on this combination of CSS
    // and gives the expected page count.
    let settings = PageSettings::default();
    let filler_height = settings.content_height() - 200.0;
    let html_src = r#"<div class="filler"></div>
           <div class="wrapper">
               <p class="a">A</p><p class="b">B</p><p class="c">C</p><p class="d">D</p>
           </div>"#;
    let css = format!(
        ".filler {{ height: {filler_height}px; margin: 0; }} \
         .wrapper {{ break-inside: avoid; margin: 0; }} \
         .a, .b, .c, .d {{ height: 100px; margin: 0; }}"
    );

    let (page_count, bytes) = build_pdf(html_src, &css);
    assert_eq!(page_count, 2);
    assert!(
        count_occurrences(&bytes, b"/Subtype /CIDFontType2") > 0,
        "font should still be embedded"
    );
}

/// Measure how a paragraph of `word_count` words breaks into lines at an explicit `width`
/// (px): the line count, and that the line heights are uniform. The same idea as the
/// identically named helper in `paginate.rs`'s unit tests: work back from that uniform line
/// height to the `filler` height, to aim at a specific natural break point within the page.
fn measure_paragraph_lines(word_count: usize, width: f32) -> (usize, f32) {
    let words: Vec<String> = (0..word_count).map(|i| format!("word{i}")).collect();
    let html_src = format!(r#"<p class="target">{}</p>"#, words.join(" "));
    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet(&format!(".target {{ width: {width}px; margin: 0; }}"));
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let tree = build_box_tree(&dom, &styles);
    let laid = layout_document(
        &tree,
        &styles,
        &fonts,
        PageSettings::default().content_width(),
    );

    let p = find_tag(&dom, dom.document(), "p").expect("p not found");
    let p_box = find_laid_out(&laid, p).expect("p box not found");
    let LaidOutContent::Inline(lines) = &p_box.content else {
        panic!("expected inline content");
    };
    let height = lines[0].rect.height;
    assert!(
        lines.iter().all(|l| (l.rect.height - height).abs() < 0.01),
        "this test relies on every wrapped line having the same height"
    );
    (lines.len(), height)
}

fn find_tag(dom: &Dom, id: NodeId, tag: &str) -> Option<NodeId> {
    if let NodeData::Element { name, .. } = &dom.node(id).data {
        if &*name.local == tag {
            return Some(id);
        }
    }
    dom.children(id).find_map(|child| find_tag(dom, child, tag))
}

fn find_laid_out(b: &LaidOutBox, target: NodeId) -> Option<&LaidOutBox> {
    if b.node == Some(target) {
        return Some(b);
    }
    if let LaidOutContent::Blocks(children) = &b.content {
        for child in children {
            if let Some(found) = find_laid_out(child, target) {
                return Some(found);
            }
        }
    }
    None
}

#[test]
fn orphans_forces_a_second_page_end_to_end() {
    // Re-confirm through the whole pipeline (as far as PDF encoding) the same scenario as the
    // unit test in `paginate.rs`
    // (`orphans_defers_the_whole_paragraph_when_too_few_lines_would_fit`): naturally only one
    // line fits, which cannot satisfy orphans: 3.
    //
    // The total page count alone cannot prove that orphans really took effect (with no line
    // fitting at all it would split into two pages either way). The detailed check of how the
    // within-page placement changed is left to the unit tests in `paginate.rs`; here we only
    // catch regressions in "the whole pipeline does not fall apart on this combination and
    // gives the expected page count".

    let word_count = 60;
    let width = 200.0;
    let (n, line_height) = measure_paragraph_lines(word_count, width);
    assert!(n >= 4, "expected several wrapped lines, got {n}");

    let settings = PageSettings::default();
    let target_fit = 1usize;
    let orphans = 3;
    let desired_remaining = (target_fit as f32 + 0.5) * line_height;
    let filler_height = settings.content_height() - 8.0 - desired_remaining;

    let words: Vec<String> = (0..word_count).map(|i| format!("word{i}")).collect();
    let html_src = format!(
        r#"<div class="filler"></div><p class="target">{}</p>"#,
        words.join(" ")
    );
    let css = format!(
        ".filler {{ height: {filler_height}px; margin: 0; }} \
         .target {{ width: {width}px; margin: 0; orphans: {orphans}; }}"
    );

    let (page_count, _) = build_pdf(&html_src, &css);
    assert_eq!(
        page_count, 2,
        "orphans: {orphans} should force the whole paragraph onto a second page end-to-end"
    );
}

#[test]
fn widows_forces_lines_forward_end_to_end() {
    let word_count = 60;
    let width = 200.0;
    let (n, line_height) = measure_paragraph_lines(word_count, width);
    assert!(n >= 8, "expected several wrapped lines, got {n}");

    let settings = PageSettings::default();
    // Naturally (n - 1) lines fit on this page and only one is left for the next (which
    // cannot satisfy widows: 3, so the break point should be brought forward). As with the
    // orphans test, this is not a detailed check of the break point but a regression check
    // that the pipeline does not fall apart and gives the expected page count.
    let target_fit = n - 1;
    let desired_remaining = (target_fit as f32 + 0.5) * line_height;
    let filler_height = settings.content_height() - 8.0 - desired_remaining;

    let words: Vec<String> = (0..word_count).map(|i| format!("word{i}")).collect();
    let html_src = format!(
        r#"<div class="filler"></div><p class="target">{}</p>"#,
        words.join(" ")
    );
    let css = format!(
        ".filler {{ height: {filler_height}px; margin: 0; }} \
         .target {{ width: {width}px; margin: 0; widows: 3; }}"
    );

    let (page_count, _) = build_pdf(&html_src, &css);
    assert_eq!(
        page_count, 2,
        "the paragraph should still split across exactly two pages"
    );
}

/// Every text line on the page as (text, in-page y), in document order.
fn text_lines_on_page(page: &sghtmltopdf::layout::Page) -> Vec<(String, f32)> {
    fn walk(b: &LaidOutBox, out: &mut Vec<(String, f32)>) {
        match &b.content {
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                for child in children {
                    walk(child, out);
                }
            }
            LaidOutContent::Grid(grid) => {
                for item in grid.rows.iter().flat_map(|row| &row.items) {
                    walk(item, out);
                }
            }
            LaidOutContent::Table(table) => {
                for cell in table.rows.iter().flat_map(|row| &row.cells) {
                    walk(cell, out);
                }
            }
            LaidOutContent::Inline(lines) => {
                for line in lines {
                    let text: String = line.runs.iter().map(|run| run.text.as_str()).collect();
                    if !text.trim().is_empty() {
                        out.push((text, line.rect.y));
                    }
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for b in &page.boxes {
        walk(b, &mut out);
    }
    out
}

fn paginate(html_src: &str, css: &str) -> Vec<sghtmltopdf::layout::Page> {
    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    paginate_document(&dom, &styles, &test_fonts(), &PageSettings::default())
}

#[test]
fn collapsed_margins_between_siblings_survive_pagination() {
    // The `margin-bottom` and `margin-top` of adjacent siblings collapse, so
    // paragraphs 30px tall with 20px above and below sit 50px apart. Pagination
    // that stacks margin box heights reopens the collapsed 20px and spreads them
    // to 70px, so the same document looks different as soon as it no longer fits
    // on one page.
    let paragraphs: String = (0..40).map(|i| format!("<p>p{i}</p>")).collect();
    let pages = paginate(
        &paragraphs,
        "* { margin: 0; padding: 0 } p { margin: 20px 0; height: 30px }",
    );

    assert!(pages.len() > 1, "40 paragraphs do not fit on one page");
    for (page_index, page) in pages.iter().enumerate() {
        let lines = text_lines_on_page(page);
        assert!(!lines.is_empty(), "page {page_index} is empty");
        for pair in lines.windows(2) {
            let (above, above_y) = &pair[0];
            let (below, below_y) = &pair[1];
            assert!(
                (below_y - above_y - 50.0).abs() < 0.01,
                "{above} and {below} on page {page_index} are {} apart, expected 30px of \
                 height plus the 20px the margins collapsed to",
                below_y - above_y
            );
        }
    }
    assert!(
        (text_lines_on_page(&pages[0])[0].1 - 20.0).abs() < 0.01,
        "the 20px top margin of the first paragraph counts once: {:?}",
        text_lines_on_page(&pages[0])[0]
    );
}

#[test]
fn a_hoisted_top_margin_is_counted_once_whatever_the_nesting_depth() {
    // With no top border or padding on the parent, the `margin-top` of a first
    // child is hoisted out of it and the collapsed value ends up in the
    // `margin.top` of every ancestor. Pagination that adds its own `margin-top`
    // at each level adds the same 40px once per level, pushing the top of the
    // first page down (this document started at 200px instead of 40px).
    let paragraphs: String = (0..60).map(|i| format!("<p>p{i}</p>")).collect();
    let pages = paginate(
        &format!(r#"<div class="wrap"><div class="inner">{paragraphs}</div></div>"#),
        "* { margin: 0; padding: 0 } .inner { margin-top: 40px } p { height: 20px }",
    );

    assert!(pages.len() > 1, "60 paragraphs do not fit on one page");
    let first = &text_lines_on_page(&pages[0])[0];
    assert!(
        (first.1 - 40.0).abs() < 0.01,
        "the first paragraph sits below the 40px that was hoisted out: {first:?}"
    );
}

/// The lines on page 2 of a document that starts with a block filling all but 10px of the
/// first page, followed by `rest`.
fn second_page_lines(rest: &str, css: &str) -> Vec<(String, f32)> {
    let fill = PageSettings::default().content_height() - 10.0;
    let pages = paginate(
        &format!(r#"<div class="fill"></div>{rest}"#),
        &format!("* {{ margin: 0; padding: 0 }} .fill {{ height: {fill}px }} {css}"),
    );
    assert!(
        pages.len() >= 2,
        "the document should run onto a second page"
    );
    text_lines_on_page(&pages[1])
}

#[test]
fn a_top_margin_at_the_top_of_a_page_after_an_unforced_break_is_truncated() {
    // Margins adjoining an unforced break are truncated (CSS Fragmentation 3 section 5.2), as
    // in Chrome: the block that does not fit starts at the very top of the next page.
    let lines = second_page_lines("<p>after</p>", "p { margin-top: 24px }");
    assert_eq!(lines[0], ("after".to_string(), 0.0));

    // Every margin meeting the break goes, the ones hoisted out of first children too.
    let lines = second_page_lines(
        r#"<div class="outer"><div class="inner"><p>after</p></div></div>"#,
        ".outer { margin-top: 24px } .inner { margin-top: 12px } p { margin-top: 30px }",
    );
    assert_eq!(lines[0], ("after".to_string(), 0.0));

    // A table, which goes to the next page through its own path, loses it as well.
    let lines = second_page_lines(
        "<table><tr><td>after</td></tr></table>",
        "table { margin-top: 24px; border-collapse: collapse }",
    );
    assert_eq!(lines[0], ("after".to_string(), 0.0));
}

#[test]
fn only_the_margin_meeting_the_break_is_truncated() {
    // The border and padding stay, and a child margin inside them no longer meets the
    // break. The container's top border does not fit on the first page, so the container
    // starts on the second one rather than leaving its border behind.
    let lines = second_page_lines(
        r#"<div class="box"><p>after</p></div>"#,
        ".box { margin-top: 24px; border-top: 2px solid; padding-top: 6px } p { margin-top: 10px }",
    );
    assert_eq!(lines[0], ("after".to_string(), 18.0));

    // A later sibling keeps its margin.
    let lines = second_page_lines(
        r#"<p class="a">first</p><p class="b">after</p>"#,
        ".a { margin-top: 24px; height: 20px } .b { margin-top: 10px }",
    );
    assert_eq!(lines[1], ("after".to_string(), 30.0));
}

#[test]
fn a_top_margin_after_a_forced_break_is_kept() {
    let pages = paginate(
        r#"<p>first</p><p class="next">after</p>"#,
        "* { margin: 0; padding: 0 } .next { break-before: page; margin-top: 24px }",
    );
    assert_eq!(
        text_lines_on_page(&pages[1])[0],
        ("after".to_string(), 24.0)
    );
}

/// The border boxes of every fragment of `target` on `page`.
fn fragment_border_boxes(
    page: &sghtmltopdf::layout::Page,
    target: NodeId,
) -> Vec<sghtmltopdf::layout::Rect> {
    fn walk(b: &LaidOutBox, target: NodeId, out: &mut Vec<sghtmltopdf::layout::Rect>) {
        if b.node == Some(target) {
            out.push(b.layout.border_box());
        }
        if let LaidOutContent::Blocks(children) = &b.content {
            children.iter().for_each(|c| walk(c, target, out));
        }
    }
    let mut out = Vec::new();
    page.boxes.iter().for_each(|b| walk(b, target, &mut out));
    out
}

#[test]
fn a_split_block_paints_its_decoration_to_the_page_break_and_over_its_declared_height() {
    let html_src = "<header></header>\
        <section><p>ONE</p><p>TWO</p><p>THREE</p></section>\
        <footer>AFTER</footer>";
    let css = "body { margin: 0; font-size: 12px; line-height: 20px; } \
        header { height: 500px; } \
        section { height: 300px; border: 1px solid black; background: #eee; } \
        p { height: 50px; margin: 0; }";
    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let mut settings = PageSettings::default();
    settings.size.width = 400.0;
    settings.size.height = 600.0;
    settings.margin = Default::default();
    let pages = paginate_document(&dom, &styles, &test_fonts(), &settings);
    assert_eq!(pages.len(), 2);

    let section = find_tag(&dom, dom.document(), "section").unwrap();
    let footer = find_tag(&dom, dom.document(), "footer").unwrap();

    // The first fragment continues on the next page, so it runs to the page break rather
    // than stopping under ONE.
    let first = fragment_border_boxes(&pages[0], section);
    assert_eq!(first.len(), 1, "{first:?}");
    assert!(
        (first[0].y + first[0].height - 600.0).abs() < 0.01,
        "the first fragment should reach the page break: {first:?}"
    );

    // The last fragment covers the rest of the 300px height, ending where the footer starts.
    let last = fragment_border_boxes(&pages[1], section);
    assert_eq!(last.len(), 1, "{last:?}");
    let footer_top = pages[1]
        .boxes
        .iter()
        .find_map(|b| find_laid_out(b, footer))
        .map(|f| f.layout.border_box().y)
        .expect("the footer should be on the second page");
    assert!(
        (last[0].y + last[0].height - footer_top).abs() < 0.01,
        "the last fragment should end at the footer top {footer_top}: {last:?}"
    );
}

/// A border is drawn around the padding of the box and everything in it, so it starts above
/// the padding of the boxes inside, whether or not these paint anything themselves.
#[test]
fn a_split_block_paints_its_decoration_from_its_own_top() {
    for inner in ["", "background: #eee;"] {
        let html_src = "<header></header><section><article><div>\
            <p>ONE</p><p>TWO</p><p>THREE</p></div></article></section>";
        let css = format!(
            "body {{ margin: 0; }} header {{ height: 200px; }} \
             section {{ border: 1px solid black; }} \
             article {{ padding-top: 60px; {inner} }} div {{ padding-top: 10px; }} \
             p {{ height: 150px; margin: 0; }}"
        );
        let dom = html::parse(html_src.as_bytes());
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(&css));
        let mut settings = PageSettings::default();
        settings.size.width = 400.0;
        settings.size.height = 600.0;
        settings.margin = Default::default();
        let pages = paginate_document(&dom, &styles, &test_fonts(), &settings);
        assert_eq!(pages.len(), 2);

        let section = find_tag(&dom, dom.document(), "section").unwrap();
        let first = fragment_border_boxes(&pages[0], section);
        assert_eq!(first.len(), 1, "{first:?}");
        // From under the header to the page break.
        assert!((first[0].y - 200.0).abs() < 0.01, "{inner:?}: {first:?}");
        assert!(
            (first[0].height - 400.0).abs() < 0.01,
            "{inner:?}: {first:?}"
        );
        // The last paragraph and the bottom border are on the next page.
        let last = fragment_border_boxes(&pages[1], section);
        assert_eq!(last.len(), 1, "{last:?}");
        assert!(last[0].y.abs() < 0.01, "{inner:?}: {last:?}");
        assert!((last[0].height - 151.0).abs() < 0.01, "{inner:?}: {last:?}");
    }
}
