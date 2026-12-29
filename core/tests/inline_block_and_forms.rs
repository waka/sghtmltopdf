//! E2E tests for `display: inline-block` and the static rendering of form elements.

use std::collections::HashMap;

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{
    build_box_tree, layout_document, paginate_document, LaidOutBox, LaidOutContent, LineBox,
    PageSettings,
};
use sghtmltopdf::pdf::encode_pdf;
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn test_fonts() -> FontCollection {
    FontCollection::new(vec![
        Font::load(FONT_PATH).expect("should load bundled test font")
    ])
}

fn layout(html_src: &str, css: &str) -> (Dom, LaidOutBox) {
    let dom = html::parse(html_src.as_bytes());
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet(css);
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let tree = build_box_tree(&dom, &styles);
    let laid = layout_document(
        &tree,
        &styles,
        &fonts,
        PageSettings::default().content_width(),
    );
    (dom, laid)
}

/// Collect every line box in the document in order of appearance.
fn all_lines(b: &LaidOutBox) -> Vec<LineBox> {
    fn walk(b: &LaidOutBox, out: &mut Vec<LineBox>) {
        match &b.content {
            LaidOutContent::Inline(lines) => out.extend(lines.iter().cloned()),
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                for c in children {
                    walk(c, out);
                }
            }
            LaidOutContent::Grid(grid) => {
                for c in grid.rows.iter().flat_map(|row| &row.items) {
                    walk(c, out);
                }
            }
            LaidOutContent::Table(table) => {
                for row in &table.rows {
                    for cell in &row.cells {
                        walk(cell, out);
                    }
                }
            }
            LaidOutContent::Image(_) => {}
        }
    }
    let mut out = Vec::new();
    walk(b, &mut out);
    out
}

fn find_tag(dom: &Dom, id: NodeId, tag: &str) -> Option<NodeId> {
    if let NodeData::Element { name, .. } = &dom.node(id).data {
        if &*name.local == tag {
            return Some(id);
        }
    }
    dom.children(id).find_map(|c| find_tag(dom, c, tag))
}

fn find_laid_out(b: &LaidOutBox, target: NodeId) -> Option<&LaidOutBox> {
    if b.node == Some(target) {
        return Some(b);
    }
    match &b.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            children.iter().find_map(|c| find_laid_out(c, target))
        }
        LaidOutContent::Grid(grid) => grid
            .rows
            .iter()
            .flat_map(|row| &row.items)
            .find_map(|item| find_laid_out(item, target)),
        _ => None,
    }
}

// ===== display: inline-block =====

#[test]
fn an_inline_block_sits_on_the_same_line_as_the_surrounding_text() {
    let (_, laid) = layout(
        r#"<p>before <span class="ib">box</span> after</p>"#,
        "body { margin: 0; } .ib { display: inline-block; width: 40px; height: 20px; }",
    );
    let lines = all_lines(&laid);
    assert_eq!(lines.len(), 1, "everything must fit on one line");
    assert_eq!(lines[0].atomics.len(), 1);
    // There is text either side of the box (that is, it sits part-way through the line).
    let atomic = &lines[0].atomics[0];
    assert!(atomic.x_offset > 0.0, "the box should follow 'before'");
    assert_eq!(atomic.margin_box_width, 40.0);
}

#[test]
fn an_inline_block_grows_the_line_and_its_block() {
    let (dom, laid) = layout(
        r#"<p>text</p><p>text <span class="ib">box</span></p>"#,
        "body { margin: 0; } p { margin: 0; } .ib { display: inline-block; width: 40px; height: 60px; }",
    );
    let mut ps = Vec::new();
    fn collect(dom: &Dom, id: NodeId, out: &mut Vec<NodeId>) {
        if let NodeData::Element { name, .. } = &dom.node(id).data {
            if &*name.local == "p" {
                out.push(id);
            }
        }
        for c in dom.children(id) {
            collect(dom, c, out);
        }
    }
    collect(&dom, dom.document(), &mut ps);

    let plain = find_laid_out(&laid, ps[0]).unwrap();
    let with_box = find_laid_out(&laid, ps[1]).unwrap();
    assert!(
        with_box.layout.content.height >= 60.0,
        "the paragraph must be at least as tall as the box, got {}",
        with_box.layout.content.height
    );
    assert!(with_box.layout.content.height > plain.layout.content.height);
    // The next paragraph does not overlap (the box's height is reflected in the parent's flow).
    assert!(with_box.layout.content.y >= plain.layout.content.y + plain.layout.content.height);
}

#[test]
fn a_line_containing_only_inline_blocks_still_takes_space() {
    // Regression test: a line with no text run at all used to be discarded whole.
    let (dom, laid) = layout(
        r#"<p><span class="ib">a</span></p><p>after</p>"#,
        "body { margin: 0; } p { margin: 0; } .ib { display: inline-block; width: 30px; height: 30px; }",
    );
    let lines = all_lines(&laid);
    assert_eq!(lines.len(), 2, "the box-only line must exist");
    assert_eq!(lines[0].atomics.len(), 1);
    assert!(lines[0].rect.height >= 30.0, "got {}", lines[0].rect.height);

    let after = find_tag(&dom, dom.document(), "p").unwrap();
    let _ = after;
    assert!(
        lines[1].rect.y >= lines[0].rect.y + lines[0].rect.height,
        "the following text must not overlap the box"
    );
}

#[test]
fn inline_blocks_wrap_to_the_next_line_when_they_do_not_fit() {
    let (_, laid) = layout(
        r#"<p><span class="ib">a</span> <span class="ib">b</span> <span class="ib">c</span></p>"#,
        "body { margin: 0; } p { width: 150px; } \
         .ib { display: inline-block; width: 70px; height: 10px; }",
    );
    let lines = all_lines(&laid);
    assert!(lines.len() >= 2, "three 70px boxes cannot fit in 150px");
    assert!(lines.iter().all(|l| !l.atomics.is_empty()));
}

/// Assert that no line starts above the bottom of the line before it.
fn assert_lines_do_not_overlap(lines: &[LineBox]) {
    for pair in lines.windows(2) {
        assert!(
            pair[1].rect.y >= pair[0].rect.y + pair[0].rect.height - 0.01,
            "a line at y={} overlaps the previous line ({} to {})",
            pair[1].rect.y,
            pair[0].rect.y,
            pair[0].rect.y + pair[0].rect.height
        );
    }
}

#[test]
fn text_wrapping_after_a_line_filling_inline_block_goes_below_it() {
    // #91: the text after the box was drawn at the start of the box's line.
    let (_, laid) = layout(
        r#"<p>Some words first <span class="ib"></span> tail and more words after it</p>"#,
        "body { margin: 0; } p { width: 200px; } \
         .ib { display: inline-block; width: 200px; height: 60px; }",
    );
    let lines = all_lines(&laid);
    assert!(lines.len() >= 3, "text, the box, then the trailing text");
    assert_eq!(
        lines[1].atomics.len(),
        1,
        "the box should be on a line of its own"
    );
    assert!(lines[1].rect.height >= 60.0);
    assert_lines_do_not_overlap(&lines);
}

#[test]
fn text_wrapping_after_a_tall_inline_block_mid_line_goes_below_it() {
    // The box shares its line with the start of the trailing text, and the rest wraps.
    let (_, laid) = layout(
        r#"<p><span class="ib"></span> tail and more words after it</p>"#,
        "body { margin: 0; } p { width: 200px; } \
         .ib { display: inline-block; width: 150px; height: 60px; }",
    );
    let lines = all_lines(&laid);
    assert!(lines.len() >= 2, "the trailing text should wrap");
    assert_eq!(lines[0].atomics.len(), 1);
    assert!(lines[0].rect.height >= 60.0);
    assert_lines_do_not_overlap(&lines);
}

#[test]
fn a_br_after_a_tall_inline_block_starts_the_next_line_below_it() {
    let (_, laid) = layout(
        r#"<p><span class="ib"></span> tail<br>after the br</p>"#,
        "body { margin: 0; } .ib { display: inline-block; width: 50px; height: 60px; }",
    );
    let lines = all_lines(&laid);
    assert_eq!(lines.len(), 2);
    assert!(lines[0].rect.height >= 60.0);
    assert_lines_do_not_overlap(&lines);
}

#[test]
fn an_inline_block_uses_its_content_width_when_width_is_auto() {
    let (_, laid) = layout(
        r#"<p><span class="ib">short</span></p>"#,
        "body { margin: 0; } .ib { display: inline-block; padding: 0 5px; }",
    );
    let lines = all_lines(&laid);
    let atomic = &lines[0].atomics[0];
    assert!(
        atomic.margin_box_width > 10.0 && atomic.margin_box_width < 200.0,
        "shrink-to-fit width should follow the content, got {}",
        atomic.margin_box_width
    );
}

#[test]
fn vertical_align_top_aligns_the_box_with_the_top_of_the_line() {
    let (_, laid) = layout(
        r#"<p><span class="tall">t</span><span class="short">s</span></p>"#,
        "body { margin: 0; } p { margin: 0; } \
         .tall { display: inline-block; width: 20px; height: 60px; } \
         .short { display: inline-block; width: 20px; height: 10px; vertical-align: top; }",
    );
    let line = &all_lines(&laid)[0];
    let short = line
        .atomics
        .iter()
        .find(|a| a.margin_box_height <= 20.0)
        .expect("short box");
    // Its top edge coincides with the top of the line.
    assert!(
        (short.content.layout.border_box().y - line.rect.y).abs() < 0.01,
        "expected {}, got {}",
        line.rect.y,
        short.content.layout.border_box().y
    );
}

/// The baseline of the line around the box of `x <span class="ib">{content}</span>`, and the
/// box.
fn line_around_inline_block(content: &str, css: &str) -> (f32, LaidOutBox) {
    let (_, laid) = layout(
        &format!(r#"<div>x <span class="ib">{content}</span></div>"#),
        &format!(
            "body, p, ul {{ margin: 0; line-height: 20px; }} \
             .ib {{ display: inline-block; padding: 3px; margin: 5px 0 7px; }} {css}"
        ),
    );
    let line = &all_lines(&laid)[0];
    (line.rect.y + line.baseline, line.atomics[0].content.clone())
}

/// The baseline of the line of `b` that holds the text `HERE`.
fn baseline_of_here(b: &LaidOutBox) -> f32 {
    all_lines(b)
        .iter()
        .find(|l| l.runs.iter().any(|r| r.text.contains("HERE")))
        .map(|l| l.rect.y + l.baseline)
        .expect("a line with the text HERE")
}

#[test]
fn an_inline_block_sits_on_the_baseline_of_its_last_line() {
    // CSS2.1 section 10.8.1. Where the specification leaves it open (flex, grid), as Chrome.
    for (content, css) in [
        ("HERE", ""),
        ("a<br>HERE", ""),
        ("HERE", ".ib { height: 80px; }"),
        ("<div>a</div><div>HERE</div>", ""),
        ("<ul><li>a</li><li>HERE</li></ul>", ""),
        (r#"HERE<div style="height: 30px"></div>"#, ""),
        (r#"<div>HERE</div><div style="float: left">a</div>"#, ""),
        (
            r#"<div>HERE</div><div style="position: absolute">a</div>"#,
            "",
        ),
        ("<div>HERE</div><table><tr><td>a</td></tr></table>", ""),
        ("<table><tr><td>a</td></tr></table><div>HERE</div>", ""),
        (r#"<div style="display: flex">HERE<p>a<br>b</p></div>"#, ""),
        (
            r#"<div style="display: grid"><p>HERE</p><p>a</p></div>"#,
            "",
        ),
        (
            r#"HERE <span style="display: inline-block; height: 40px; width: 9px"></span>"#,
            "",
        ),
    ] {
        let (line_baseline, b) = line_around_inline_block(content, css);
        let own = baseline_of_here(&b);
        assert!(
            (own - line_baseline).abs() < 0.01,
            "{content} {css}: the text is on {own}, the line on {line_baseline}"
        );
    }
}

#[test]
fn a_relative_offset_inside_an_inline_block_does_not_move_its_baseline() {
    let content = r#"<div style="position: relative; top: 12px">HERE</div>"#;
    let (line_baseline, b) = line_around_inline_block(content, "");
    assert!((baseline_of_here(&b) - 12.0 - line_baseline).abs() < 0.01);
}

#[test]
fn the_empty_line_of_a_br_is_the_last_line_of_an_inline_block() {
    let (line_baseline, b) = line_around_inline_block("HERE<br><br>", "");
    assert!((baseline_of_here(&b) + 20.0 - line_baseline).abs() < 0.01);
}

#[test]
fn an_inline_block_with_no_line_or_that_clips_sits_on_its_bottom_margin_edge() {
    for (content, css) in [
        ("", ".ib { width: 9px; height: 40px; }"),
        ("a", ".ib { overflow: hidden; }"),
        ("a", ".ib { overflow: auto; }"),
        ("<table><tr><td>a</td></tr></table>", ""),
    ] {
        let (line_baseline, b) = line_around_inline_block(content, css);
        let border_box = b.layout.border_box();
        let bottom = border_box.y + border_box.height + 7.0;
        assert!(
            (bottom - line_baseline).abs() < 0.01,
            "{content} {css}: the box ends at {bottom}, the line is on {line_baseline}"
        );
    }
}

#[test]
fn a_line_holds_what_an_inline_block_has_below_its_baseline() {
    // The padding and the margin below the text go under the baseline, and the next line
    // starts below them.
    let (_, laid) = layout(
        r#"<p>x <span class="ib">a</span><br>after</p>"#,
        "body, p { margin: 0; line-height: 20px; } \
         .ib { display: inline-block; padding-bottom: 30px; margin-bottom: 10px; }",
    );
    let lines = all_lines(&laid);
    assert_eq!(lines[0].rect.height, 60.0);
    assert_lines_do_not_overlap(&lines);
}

// ===== Form elements =====

#[test]
fn a_text_input_renders_its_value_inside_a_box() {
    let (dom, laid) = layout(
        r#"<p><input type="text" value="Taro"></p>"#,
        "body { margin: 0; }",
    );
    let line = &all_lines(&laid)[0];
    assert_eq!(line.atomics.len(), 1, "the input is an atomic box");

    let input = find_tag(&dom, dom.document(), "input").unwrap();
    let _ = input;
    let inner = &line.atomics[0].content;
    assert_eq!(inner.layout.border.top, 1.0, "the input has a border");
    let LaidOutContent::Inline(inner_lines) = &inner.content else {
        panic!("expected inline content inside the input");
    };
    let text: String = inner_lines[0]
        .runs
        .iter()
        .map(|r| r.text.as_str())
        .collect();
    assert_eq!(text, "Taro");
}

#[test]
fn a_text_input_falls_back_to_its_placeholder() {
    let (_, laid) = layout(
        r#"<p><input type="text" placeholder="your name"></p>"#,
        "body { margin: 0; }",
    );
    let inner = &all_lines(&laid)[0].atomics[0].content;
    let LaidOutContent::Inline(inner_lines) = &inner.content else {
        panic!("expected inline content");
    };
    let text: String = inner_lines[0]
        .runs
        .iter()
        .map(|r| r.text.as_str())
        .collect();
    // The UA rule for `input` is `white-space: pre`, so whitespace in the value survives.
    assert_eq!(text, "your name");
}

#[test]
fn a_select_shows_the_selected_option() {
    let (_, laid) = layout(
        r#"<p><select><option>first</option><option selected>second</option></select></p>"#,
        "body { margin: 0; }",
    );
    let inner = &all_lines(&laid)[0].atomics[0].content;
    let LaidOutContent::Inline(inner_lines) = &inner.content else {
        panic!("expected inline content");
    };
    let text: String = inner_lines[0]
        .runs
        .iter()
        .map(|r| r.text.as_str())
        .collect();
    assert_eq!(text, "second");
}

#[test]
fn a_select_without_a_selected_option_shows_the_first_one() {
    let (_, laid) = layout(
        r#"<p><select><option>alpha</option><option>beta</option></select></p>"#,
        "body { margin: 0; }",
    );
    let inner = &all_lines(&laid)[0].atomics[0].content;
    let LaidOutContent::Inline(inner_lines) = &inner.content else {
        panic!("expected inline content");
    };
    let text: String = inner_lines[0]
        .runs
        .iter()
        .map(|r| r.text.as_str())
        .collect();
    assert_eq!(text, "alpha");
}

#[test]
fn a_submit_button_uses_a_default_label() {
    let (_, laid) = layout(r#"<p><input type="submit"></p>"#, "body { margin: 0; }");
    let inner = &all_lines(&laid)[0].atomics[0].content;
    let LaidOutContent::Inline(inner_lines) = &inner.content else {
        panic!("expected inline content");
    };
    let text: String = inner_lines[0]
        .runs
        .iter()
        .map(|r| r.text.as_str())
        .collect();
    assert_eq!(text, "Submit");
}

#[test]
fn a_checkbox_is_a_small_square_without_text() {
    let (_, laid) = layout(
        r#"<p><input type="checkbox" checked> label</p>"#,
        "body { margin: 0; }",
    );
    let line = &all_lines(&laid)[0];
    let checkbox = &line.atomics[0];
    assert!(
        checkbox.margin_box_width < 20.0 && checkbox.margin_box_height < 20.0,
        "got {}x{}",
        checkbox.margin_box_width,
        checkbox.margin_box_height
    );
    let LaidOutContent::Inline(inner_lines) = &checkbox.content.content else {
        panic!("expected inline content");
    };
    assert!(inner_lines.is_empty(), "a checkbox has no text of its own");
    // The label text stays on the same line as an ordinary run.
    let label: String = line.runs.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(label, "label");
}

#[test]
fn a_hidden_input_is_not_rendered() {
    let (_, laid) = layout(
        r#"<p><input type="hidden" value="secret">visible</p>"#,
        "body { margin: 0; }",
    );
    let line = &all_lines(&laid)[0];
    assert!(line.atomics.is_empty());
    let text: String = line.runs.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(text, "visible");
}

#[test]
fn a_form_encodes_to_a_valid_pdf() {
    let dom = html::parse(
        br#"<form>
              <p>Name: <input type="text" value="Taro"></p>
              <p>Type: <select><option selected>Company</option></select></p>
              <p><input type="checkbox" checked> Yes <input type="radio"> No</p>
              <p><textarea>free text</textarea></p>
              <p><button>Send</button> <input type="submit"> <input value="x" disabled></p>
            </form>"#,
    );
    let ua = user_agent_stylesheet();
    let author = parse_stylesheet("");
    let styles = compute_styles(&dom, &ua, &author);
    let fonts = test_fonts();
    let settings = PageSettings::default();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    let bytes = encode_pdf(&pages, &styles, &HashMap::new(), &fonts, &settings);

    assert!(bytes.starts_with(b"%PDF-"));
    assert!(bytes.windows(5).any(|w| w == b"%%EOF"));
}

// ===== Inline `<img>` =====

fn jpeg_data_uri() -> String {
    use base64::Engine;
    let jpeg = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/images/spike_gradient.jpg"
    ))
    .expect("fixture image");
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
    format!("data:image/jpeg;base64,{b64}")
}

fn layout_with_images(html_src: &str, css: &str) -> (Dom, LaidOutBox) {
    use sghtmltopdf::layout::{build_box_tree, resolve_images};
    use sghtmltopdf::pdf::ImageAssetCache;
    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let fonts = test_fonts();
    let mut tree = build_box_tree(&dom, &styles);
    let cache = ImageAssetCache::new(std::path::PathBuf::from("."), false);
    resolve_images(&mut tree, &dom, &styles, &cache);
    let laid = layout_document(
        &tree,
        &styles,
        &fonts,
        PageSettings::default().content_width(),
    );
    (dom, laid)
}

#[test]
fn an_inline_image_sits_on_the_same_line_as_the_text() {
    let html_src = format!(
        r#"<p>icon <img src="{}" width="40" height="30"> text</p>"#,
        jpeg_data_uri()
    );
    let (_, laid) = layout_with_images(&html_src, "body { margin: 0; }");
    let lines = all_lines(&laid);
    assert_eq!(lines.len(), 1, "the image must not force its own line");
    assert_eq!(
        lines[0].atomics.len(),
        1,
        "the image is an atomic inline box"
    );
    // There is text either side of the image.
    let text: String = lines[0].runs.iter().map(|r| r.text.as_str()).collect();
    assert_eq!(text, "icontext");
}

#[test]
fn an_inline_image_uses_its_attribute_size() {
    let html_src = format!(
        r#"<p><img src="{}" width="40" height="30"></p>"#,
        jpeg_data_uri()
    );
    let (_, laid) = layout_with_images(&html_src, "body { margin: 0; }");
    let atomic = &all_lines(&laid)[0].atomics[0];
    assert_eq!(atomic.margin_box_width, 40.0);
    assert_eq!(atomic.margin_box_height, 30.0);
    match &atomic.content.content {
        LaidOutContent::Image(Some(_)) => {}
        other => panic!("expected an embedded image, got {other:?}"),
    }
}

#[test]
fn a_block_image_still_takes_its_own_line() {
    // An `<img>` with an explicit `display: block` is still a block replaced element.
    let html_src = format!(
        r#"<p>before</p><img src="{}" width="40" height="30" style="display: block;"><p>after</p>"#,
        jpeg_data_uri()
    );
    let (_, laid) = layout_with_images(&html_src, "body { margin: 0; }");
    // A block image does not sit on the line (atomics).
    let lines = all_lines(&laid);
    assert!(
        lines.iter().all(|l| l.atomics.is_empty()),
        "a block image should not be an atomic inline box"
    );
}

#[test]
fn a_vertical_align_applies_to_an_inline_image() {
    let html_src = format!(
        r#"<p>x<img src="{}" width="20" height="40" style="vertical-align: top;"></p>"#,
        jpeg_data_uri()
    );
    let (_, laid) = layout_with_images(&html_src, "body { margin: 0; } p { margin: 0; }");
    let line = &all_lines(&laid)[0];
    let img = &line.atomics[0];
    // Top alignment: the image's top edge coincides with the top of the line.
    assert!(
        (img.content.layout.border_box().y - line.rect.y).abs() < 0.01,
        "expected {}, got {}",
        line.rect.y,
        img.content.layout.border_box().y
    );
}

/// Where CSS 2.2 section 10.8.1 puts the vertical midpoint of a `vertical-align: middle` box:
/// the line's baseline raised by half the x-height of the surrounding 20px text.
fn middle_target_y(line: &LineBox) -> f32 {
    let x_height = Font::load(FONT_PATH)
        .expect("should load bundled test font")
        .x_height(20.0);
    line.rect.y + line.baseline - x_height / 2.0
}

fn vertical_midpoint(line: &LineBox, index: usize) -> f32 {
    let border_box = line.atomics[index].content.layout.border_box();
    border_box.y + border_box.height / 2.0
}

#[test]
fn vertical_align_middle_centers_an_inline_image_on_the_x_height() {
    let html_src = format!(
        r#"<p>x<img src="{}" width="20" height="40" style="vertical-align: middle;"></p>"#,
        jpeg_data_uri()
    );
    let (_, laid) = layout_with_images(
        &html_src,
        "body { margin: 0; } p { margin: 0; font-size: 20px; }",
    );
    let line = &all_lines(&laid)[0];
    let expected = middle_target_y(line);
    assert!(
        (vertical_midpoint(line, 0) - expected).abs() < 0.01,
        "expected the image's midpoint at {expected}, got {}",
        vertical_midpoint(line, 0)
    );
}

#[test]
fn vertical_align_middle_centers_an_inline_block_on_the_x_height() {
    let (_, laid) = layout(
        r#"<p>x<span class="box"></span></p>"#,
        "body { margin: 0; } p { margin: 0; font-size: 20px; } \
         .box { display: inline-block; width: 20px; height: 60px; vertical-align: middle; }",
    );
    let line = &all_lines(&laid)[0];
    let expected = middle_target_y(line);
    assert!(
        (vertical_midpoint(line, 0) - expected).abs() < 0.01,
        "expected the box's midpoint at {expected}, got {}",
        vertical_midpoint(line, 0)
    );
}

#[test]
fn a_middle_aligned_image_does_not_push_the_text_down_like_a_baseline_one() {
    // Baseline alignment puts the whole 40px image above the baseline, so the text sits at
    // the bottom of the line. Middle alignment splits the image around the text instead.
    let html_src = |align: &str| {
        format!(
            r#"<p>x<img src="{}" width="20" height="40" style="vertical-align: {align};"></p>"#,
            jpeg_data_uri()
        )
    };
    let css = "body { margin: 0; } p { margin: 0; font-size: 20px; }";
    let (_, baseline_laid) = layout_with_images(&html_src("baseline"), css);
    let (_, middle_laid) = layout_with_images(&html_src("middle"), css);
    let baseline_line = &all_lines(&baseline_laid)[0];
    let middle_line = &all_lines(&middle_laid)[0];
    assert!(
        middle_line.baseline < baseline_line.baseline,
        "middle should raise the text: baseline {} vs middle {}",
        baseline_line.baseline,
        middle_line.baseline
    );
}

#[test]
fn a_middle_aligned_image_alone_on_its_line_is_laid_out() {
    let html_src = format!(
        r#"<p><img src="{}" width="20" height="40" style="vertical-align: middle;"></p>"#,
        jpeg_data_uri()
    );
    let (_, laid) = layout_with_images(&html_src, "body { margin: 0; } p { margin: 0; }");
    let line = &all_lines(&laid)[0];
    assert!(
        line.rect.height >= 40.0,
        "the line should still hold the image, got {}",
        line.rect.height
    );
}

/// The line a bare `x` lays out to under `css`, for comparing where the text sits.
fn text_only_line(css: &str) -> LineBox {
    let (_, laid) = layout("<p>x</p>", css);
    all_lines(&laid)[0].clone()
}

fn image_line(align: &str, with_text: bool, css: &str) -> LineBox {
    let html_src = format!(
        r#"<p>{}<img src="{}" width="20" height="40" style="vertical-align: {align};"></p>"#,
        if with_text { "x" } else { "" },
        jpeg_data_uri()
    );
    let (_, laid) = layout_with_images(&html_src, css);
    all_lines(&laid)[0].clone()
}

#[test]
fn a_top_aligned_image_leaves_the_text_at_the_top_of_the_line() {
    let css = "body { margin: 0; } p { margin: 0; font-size: 20px; }";
    let text = text_only_line(css);
    let line = image_line("top", true, css);
    assert!(
        (line.rect.height - 40.0).abs() < 0.01,
        "the line should be as tall as the image, got {}",
        line.rect.height
    );
    assert!(
        (line.baseline - text.baseline).abs() < 0.01,
        "the text should keep its own baseline {}, got {}",
        text.baseline,
        line.baseline
    );
}

#[test]
fn a_bottom_aligned_image_leaves_the_text_at_the_bottom_of_the_line() {
    let css = "body { margin: 0; } p { margin: 0; font-size: 20px; }";
    let text = text_only_line(css);
    let line = image_line("bottom", true, css);
    assert!(
        (line.rect.height - 40.0).abs() < 0.01,
        "the line should be as tall as the image, got {}",
        line.rect.height
    );
    let below = line.rect.height - line.baseline;
    let text_below = text.rect.height - text.baseline;
    assert!(
        (below - text_below).abs() < 0.01,
        "the text should keep its own descent {text_below} below the baseline, got {below}"
    );
}

#[test]
fn a_top_aligned_image_alone_on_its_line_is_only_as_tall_as_the_image() {
    let line = image_line("top", false, "body { margin: 0; } p { margin: 0; }");
    assert!(
        (line.rect.height - 40.0).abs() < 0.01,
        "expected 40, got {}",
        line.rect.height
    );
}

#[test]
fn an_inline_image_is_embedded_in_the_pdf() {
    // Image resolution goes through the whole `Engine` pipeline (`paginate_document` rebuilds
    // the box tree internally, so calling `resolve_images` from the test has no effect).
    use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
    use sghtmltopdf::sink::MemorySink;

    let html_src = format!(
        r#"<html><body><p>logo <img src="{}" width="32" height="24"> here</p></body></html>"#,
        jpeg_data_uri()
    );
    let mut options = EngineOptions::default();
    options.mode = Mode::Batch;
    options.fonts = vec![FontSpec {
        path: std::path::PathBuf::from(FONT_PATH),
        index: 0,
    }];
    let mut engine = Engine::new(options, MemorySink::new());
    engine.feed(html_src.as_bytes()).unwrap();
    let bytes = engine.finish().unwrap();

    assert!(bytes.starts_with(b"%PDF-"));
    assert!(
        bytes.windows(10).any(|w| w == b"/DCTDecode"),
        "the inline JPEG must be embedded as an image XObject"
    );
}

// ===== `text-align` and an inline `<img>` (issue #19) =====

/// `text-align: right` moves the text on a line to the right edge, but the `<img>` stayed at
/// the left (issue #19). A replaced element sits on the same line as the text, so it has to
/// be moved the same way.
#[test]
fn text_align_right_moves_an_inline_image_to_the_right_edge() {
    let html_src = format!(r#"<div class="box"><img src="{}"></div>"#, jpeg_data_uri());
    let css = "body { margin: 0; } \
               .box { text-align: right; width: 400px; } \
               img { width: 40px; height: 40px; }";
    let (_, laid) = layout_with_images(&html_src, css);
    let lines = all_lines(&laid);
    assert_eq!(lines.len(), 1);
    let img = &lines[0].atomics[0];
    // The container is 400px wide and the image 40px, so its left edge lands at 360px (issue #19's expected value).
    assert!(
        (img.content.layout.border_box().x - 360.0).abs() < 0.01,
        "expected the image at x=360, got x={}",
        img.content.layout.border_box().x
    );
}

#[test]
fn text_align_center_moves_an_inline_image_to_the_middle() {
    let html_src = format!(r#"<div class="box"><img src="{}"></div>"#, jpeg_data_uri());
    let css = "body { margin: 0; } \
               .box { text-align: center; width: 400px; } \
               img { width: 40px; height: 40px; }";
    let (_, laid) = layout_with_images(&html_src, css);
    let img = &all_lines(&laid)[0].atomics[0];
    // (400 - 40) / 2 = 180
    assert!(
        (img.content.layout.border_box().x - 180.0).abs() < 0.01,
        "expected the image at x=180, got x={}",
        img.content.layout.border_box().x
    );
}

/// Issue #19's "other observation": with text and an image on the same line, only the text
/// moved right, stranding the image on the left and separating the two.
#[test]
fn text_align_right_keeps_text_and_an_inline_image_together_at_the_right_edge() {
    let html_src = format!(
        r#"<div class="box">WORD<img src="{}"></div>"#,
        jpeg_data_uri()
    );
    let css = "body { margin: 0; } \
               .box { text-align: right; width: 400px; } \
               img { width: 40px; height: 40px; }";
    let (_, laid) = layout_with_images(&html_src, css);
    let lines = all_lines(&laid);
    assert_eq!(lines.len(), 1);
    let line = &lines[0];
    let word = &line.runs[0];
    let img = &line.atomics[0];
    let img_box = img.content.layout.border_box();
    // The image's right edge touches the container's, and the text follows immediately before it.
    assert!(
        (img_box.x + img_box.width - 400.0).abs() < 0.01,
        "expected the image's right edge at 400, got {}",
        img_box.x + img_box.width
    );
    assert!(
        (line.rect.x + word.x_offset + word.width - img_box.x).abs() < 0.01,
        "expected the text to end where the image starts (text end {}, image x {})",
        line.rect.x + word.x_offset + word.width,
        img_box.x
    );
}

#[test]
fn text_align_right_moves_an_inline_image_wrapped_in_a_span() {
    let html_src = format!(
        r#"<div class="box"><span><img src="{}"></span></div>"#,
        jpeg_data_uri()
    );
    let css = "body { margin: 0; } \
               .box { text-align: right; width: 400px; } \
               img { width: 40px; height: 40px; }";
    let (_, laid) = layout_with_images(&html_src, css);
    let img = &all_lines(&laid)[0].atomics[0];
    assert!(
        (img.content.layout.border_box().x - 360.0).abs() < 0.01,
        "expected the image at x=360, got x={}",
        img.content.layout.border_box().x
    );
}

/// The UA stylesheet gives `input` itself `text-align: left`, but that is how the box's
/// contents are aligned; where the box goes is decided by the container's `text-align`.
#[test]
fn text_align_right_moves_a_lone_input_despite_its_own_ua_text_align() {
    let html_src = r#"<p class="box"><input></p>"#;
    let css = "body { margin: 0; } .box { text-align: right; width: 400px; } \
               input { width: 40px; }";
    let (_, laid) = layout(html_src, css);
    let input = &all_lines(&laid)[0].atomics[0];
    let b = input.content.layout.border_box();
    assert!(
        (b.x + b.width - 400.0).abs() < 0.01,
        "expected the input's right edge at 400, got {}",
        b.x + b.width
    );
    assert!(
        b.x > 300.0,
        "the input must have moved right, got x={}",
        b.x
    );
}

/// Conversely, the `text-align: center` the UA stylesheet gives `button` must not leak into
/// the box's own placement (the container stays `left`).
#[test]
fn a_lone_button_is_not_centered_by_its_own_ua_text_align() {
    let html_src = r#"<p class="box"><button>ok</button></p>"#;
    let css = "body { margin: 0; } .box { width: 400px; }";
    let (_, laid) = layout(html_src, css);
    let button = &all_lines(&laid)[0].atomics[0];
    assert!(
        button.content.layout.border_box().x.abs() < 0.01,
        "expected the button at x=0, got x={}",
        button.content.layout.border_box().x
    );
}

/// `text-align` is a property applying to the block container, and an inline box merely
/// inherits it, so a value written on a `<span>` in the line must not beat the container's.
/// The IFC representative was read from the first text span, so the first span's `left` won.
#[test]
fn the_containers_text_align_wins_over_a_text_align_on_an_inline_span() {
    let html_src = r#"<div class="box"><span class="inner">WORD</span></div>"#;
    let css = "body { margin: 0; } \
               .box { text-align: right; width: 400px; } \
               .inner { text-align: left; }";
    let (_, laid) = layout(html_src, css);
    let lines = all_lines(&laid);
    assert_eq!(lines.len(), 1);
    let line = &lines[0];
    let word = &line.runs[0];
    assert!(
        (line.rect.x + word.x_offset + word.width - 400.0).abs() < 0.01,
        "expected the word's right edge at 400, got {}",
        line.rect.x + word.x_offset + word.width
    );
}

// ===== display: inline-flex =====

/// The y of the first text baseline inside `b` (the first line of the first item that has one).
fn first_baseline_y(b: &LaidOutBox) -> Option<f32> {
    match &b.content {
        LaidOutContent::Inline(lines) => lines
            .iter()
            .find(|l| !l.runs.is_empty())
            .map(|l| l.rect.y + l.baseline),
        LaidOutContent::Blocks(items) | LaidOutContent::Flex(items) => {
            items.iter().find_map(first_baseline_y)
        }
        _ => None,
    }
}

#[test]
fn an_inline_flex_is_an_atomic_box_with_its_padding_and_background() {
    // The issue's pill: padding and background must survive, and the box joins the line.
    let css = "body { margin: 0; } p { margin: 0; } \
               .pill { display: inline-flex; padding: 4px 60px; background: black; color: white; }";
    let (_, laid) = layout(r#"<p>Before <span class="pill">X</span> after</p>"#, css);
    let lines = all_lines(&laid);
    assert_eq!(lines.len(), 1, "everything must fit on one line");
    assert_eq!(
        lines[0].atomics.len(),
        1,
        "the pill is an atomic inline box"
    );
    let atomic = &lines[0].atomics[0];
    assert!(
        atomic.margin_box_width > 120.0,
        "width {} must include the 60px side padding",
        atomic.margin_box_width
    );
    assert!(atomic.content.has_visible_decoration);
    assert!(
        atomic.x_offset > 0.0,
        "text 'Before' precedes the box on the line"
    );
    assert!(
        lines[0].runs.iter().any(|r| r.text.contains("after")),
        "the text after the pill stays on the same line"
    );
}

#[test]
fn an_inline_flex_with_one_child_is_as_wide_as_the_same_inline_block() {
    let css = |display: &str| {
        format!(
            "body {{ margin: 0; }} p {{ margin: 0; }} \
             .pill {{ display: {display}; padding: 4px 60px; background: black; }}"
        )
    };
    let html_src = r#"<p>Before <span class="pill">X</span> after</p>"#;
    let flex = all_lines(&layout(html_src, &css("inline-flex")).1);
    let block = all_lines(&layout(html_src, &css("inline-block")).1);
    assert_eq!(
        flex[0].atomics[0].margin_box_width,
        block[0].atomics[0].margin_box_width
    );
    assert_eq!(flex[0].atomics[0].x_offset, block[0].atomics[0].x_offset);
}

#[test]
fn a_tailwind_style_badge_lays_out_its_icon_and_label_in_a_row() {
    let css = "body { margin: 0; } p { margin: 0; } \
               .badge { display: inline-flex; align-items: center; gap: 4px; padding: 2px 8px; \
                        border-radius: 9999px; background: #dbeafe; } \
               .icon { width: 10px; height: 10px; background: #1e40af; }";
    let (_, laid) = layout(
        r#"<p>Status: <span class="badge"><span class="icon"></span>Active</span> since Monday.</p>"#,
        css,
    );
    let lines = all_lines(&laid);
    assert_eq!(lines.len(), 1);
    let atomic = &lines[0].atomics[0];
    let LaidOutContent::Flex(items) = &atomic.content.content else {
        panic!("the badge contents must be laid out as a flex container");
    };
    assert_eq!(items.len(), 2, "the icon box and the anonymous text item");
    let (icon, label) = (&items[0], &items[1]);
    let icon_right = icon.layout.border_box().x + icon.layout.border_box().width;
    assert!(
        (label.layout.border_box().x - icon_right - 4.0).abs() < 0.01,
        "the label sits 4px (gap) after the icon"
    );
    // The row is as wide as padding + icon + gap + label.
    let label_width = label.layout.border_box().width;
    assert!(
        (atomic.margin_box_width - (16.0 + 10.0 + 4.0 + label_width)).abs() < 0.01,
        "the badge is {} wide; the label is {label_width}",
        atomic.margin_box_width
    );
    // The icon's declared width counts towards the shrink-to-fit width, so it is not squeezed.
    assert_eq!(icon.layout.border_box().width, 10.0);
}

#[test]
fn text_inside_an_inline_flex_shares_the_baseline_of_the_surrounding_text() {
    let css = "body { margin: 0; } p { margin: 0; } \
               .pill { display: inline-flex; align-items: center; padding: 12px 10px; \
                       background: #2563eb; color: white; }";
    let (_, laid) = layout(r#"<p>Tags: <span class="pill">New</span> end</p>"#, css);
    let lines = all_lines(&laid);
    assert_eq!(lines.len(), 1);
    let line = &lines[0];
    let inner = first_baseline_y(&line.atomics[0].content).expect("the pill holds text");
    let line_baseline = line.rect.y + line.baseline;
    assert!(
        (inner - line_baseline).abs() < 0.01,
        "the pill's text baseline {inner} must sit on the line baseline {line_baseline}"
    );
}

#[test]
fn two_inline_flex_pills_share_a_line_with_the_text_around_them() {
    let css = "body { margin: 0; } p { margin: 0; } \
               .pill { display: inline-flex; padding: 3px 10px; margin: 0 4px; background: #16a34a; }";
    let (_, laid) = layout(
        r#"<p>Tags: <span class="pill">One</span> between <span class="pill">Two</span> and more</p>"#,
        css,
    );
    let lines = all_lines(&laid);
    assert_eq!(lines.len(), 1);
    let atomics = &lines[0].atomics;
    assert_eq!(atomics.len(), 2);
    assert!(
        atomics[1].x_offset >= atomics[0].x_offset + atomics[0].margin_box_width,
        "the second pill follows the first without overlapping it"
    );
    let text: String = lines[0].runs.iter().map(|r| r.text.as_str()).collect();
    assert!(text.contains("Tags:") && text.contains("between") && text.contains("more"));
}

#[test]
fn an_inline_flex_column_stacks_its_items_and_is_as_wide_as_the_widest() {
    let css = |direction: &str| {
        format!(
            "body {{ margin: 0; }} p {{ margin: 0; }} \
             .box {{ display: inline-flex; flex-direction: {direction}; }}"
        )
    };
    let html_src =
        r#"<p>L <span class="box"><span>First</span><span>Second longer</span></span> R</p>"#;
    let col = all_lines(&layout(html_src, &css("column")).1);
    let row = all_lines(&layout(html_src, &css("row")).1);
    let (col, row) = (&col[0].atomics[0], &row[0].atomics[0]);
    assert!(
        col.margin_box_height > row.margin_box_height * 1.5,
        "column {} must be about two lines tall, row {} one",
        col.margin_box_height,
        row.margin_box_height
    );
    assert!(
        col.margin_box_width < row.margin_box_width,
        "stacked items need only the widest item's width"
    );
}

#[test]
fn a_floated_inline_flex_is_blockified_and_floated() {
    let css = "body { margin: 0; } p { margin: 0; } \
               .f { display: inline-flex; float: right; width: 100px; height: 20px; background: red; }";
    let (_, laid) = layout(r#"<p><span class="f">x</span>text</p>"#, css);
    let lines = all_lines(&laid);
    assert!(
        lines.iter().all(|l| l.atomics.is_empty()),
        "a float is not an inline box on the line"
    );
}

#[test]
fn an_absolutely_positioned_inline_flex_is_not_an_inline_box() {
    let css = "body { margin: 0; } p { margin: 0; } \
               .a { display: inline-flex; position: absolute; top: 5px; left: 5px; width: 100px; \
                    height: 20px; background: red; }";
    let (_, laid) = layout(r#"<p>text<span class="a">x</span></p>"#, css);
    let lines = all_lines(&laid);
    assert!(lines.iter().all(|l| l.atomics.is_empty()));
}

#[test]
fn an_inline_flex_child_of_a_flex_container_is_a_flex_item_and_a_flex_container() {
    let css = "body { margin: 0; } .row { display: flex; } \
               .c { display: inline-flex; flex-direction: column; width: 80px; }";
    let (_, laid) = layout(
        r#"<div class="row"><span class="c"><i>a</i><i>b</i></span><span class="c">z</span></div>"#,
        css,
    );
    fn find_row(b: &LaidOutBox) -> Option<&Vec<LaidOutBox>> {
        match &b.content {
            LaidOutContent::Flex(items) => Some(items),
            LaidOutContent::Blocks(c) => c.iter().find_map(find_row),
            _ => None,
        }
    }
    let items = find_row(&laid).expect("the row is a flex container");
    assert_eq!(items.len(), 2);
    assert!(
        matches!(items[0].content, LaidOutContent::Flex(_)),
        "the item is itself a flex container"
    );
    assert_eq!(items[0].layout.border_box().width, 80.0);
    assert!(
        items[1].layout.border_box().x >= 80.0,
        "items sit side by side"
    );
}

#[test]
fn an_inline_elements_generated_content_moves_with_it() {
    let (_, laid) = layout(
        r#"<p>a <span class="s">x</span></p>"#,
        "body { margin: 0; } .s { vertical-align: super; } .s::before { content: \"b\"; }",
    );
    let lines = all_lines(&laid);
    let shift_of = |c: char| {
        lines[0]
            .runs
            .iter()
            .find(|run| run.text.contains(c))
            .unwrap_or_else(|| panic!("no run with {c:?}"))
            .baseline_shift
    };
    assert_ne!(shift_of('x'), shift_of('a'), "the span should be raised");
    assert_eq!(
        shift_of('b'),
        shift_of('x'),
        "::before should move with the span"
    );
}

#[test]
fn an_inside_list_marker_is_not_shifted_by_the_list_items_vertical_align() {
    let height = |align: &str| {
        let css = format!(
            "body {{ margin: 0; }} li {{ list-style-position: inside; vertical-align: {align}; }}"
        );
        let (_, laid) = layout(r#"<ul><li>x</li></ul>"#, &css);
        all_lines(&laid)[0].rect.height
    };
    let baseline = height("baseline");
    for align in ["middle", "top", "bottom"] {
        assert!(
            (height(align) - baseline).abs() < 0.01,
            "{align}: {} vs baseline {baseline}",
            height(align)
        );
    }
}
