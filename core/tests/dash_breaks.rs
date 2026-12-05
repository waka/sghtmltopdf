//! E2E tests for the break opportunities a dash gives (UAX #14 HY, BA and B2, as Chrome takes
//! them). Each expected line split is what Chrome gives the same markup in a 1px-wide box.

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{
    build_box_tree, layout_document, LaidOutBox, LaidOutContent, PageSettings,
};
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

fn fonts() -> FontCollection {
    FontCollection::new(vec![
        Font::load(FONT_PATH).expect("should load bundled test font")
    ])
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
    match &b.content {
        LaidOutContent::Blocks(children) => children.iter().find_map(|c| find_laid_out(c, target)),
        LaidOutContent::Table(table) => table
            .rows
            .iter()
            .flat_map(|row| &row.cells)
            .find_map(|c| find_laid_out(c, target)),
        _ => None,
    }
}

fn laid_out(html_src: &str, css: &str) -> (Dom, LaidOutBox) {
    let dom = html::parse(html_src.as_bytes());
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
    let tree = build_box_tree(&dom, &styles);
    let laid = layout_document(
        &tree,
        &styles,
        &fonts(),
        PageSettings::default().content_width(),
    );
    (dom, laid)
}

/// The lines of a `<p>` holding `text` in a 1px-wide box, so it wraps at every opportunity.
fn lines(text: &str, extra_css: &str) -> Vec<String> {
    let (dom, laid) = laid_out(
        &format!("<p>{text}</p>"),
        &format!("body {{ margin: 0; }} p {{ margin: 0; width: 1px; }} {extra_css}"),
    );
    let p = find_tag(&dom, dom.document(), "p").expect("p not found");
    let LaidOutContent::Inline(lines) = &find_laid_out(&laid, p).expect("p laid out").content
    else {
        panic!("expected inline content");
    };
    lines
        .iter()
        .map(|line| line.runs.iter().map(|r| r.text.as_str()).collect())
        .collect()
}

#[test]
fn a_hyphen_offers_a_break_after_it() {
    assert_eq!(lines("PB-GL-0050", ""), ["PB-", "GL-", "0050"]);
    assert_eq!(lines("2026-11-30", ""), ["2026-", "11-", "30"]);
    assert_eq!(lines("a--b", ""), ["a-", "-", "b"]);
}

#[test]
fn a_hyphen_read_as_a_minus_sign_keeps_its_number() {
    assert_eq!(lines("-5", ""), ["-5"]);
    assert_eq!(lines("$-1", ""), ["$-1"]);
    // After a letter or a digit it is a hyphen again.
    assert_eq!(lines("x-1", ""), ["x-", "1"]);
}

#[test]
fn no_break_comes_before_closing_punctuation() {
    assert_eq!(lines("a-.b", ""), ["a-.b"]);
    assert_eq!(lines("(a-b)", ""), ["(a-", "b)"]);
    assert_eq!(lines("a-/b", ""), ["a-/b"]);
}

#[test]
fn the_other_dashes() {
    assert_eq!(lines("a\u{2013}b", ""), ["a\u{2013}", "b"]);
    assert_eq!(lines("a\u{2014}b", ""), ["a", "\u{2014}", "b"]);
    // NON-BREAKING HYPHEN.
    assert_eq!(lines("a\u{2011}b", ""), ["a\u{2011}b"]);
}

#[test]
fn a_hyphen_after_a_cjk_character_stays_on_its_line() {
    assert_eq!(lines("あ-い", ""), ["あ-", "い"]);
}

#[test]
fn word_break_keep_all_still_breaks_after_a_hyphen() {
    assert_eq!(lines("PB-GL", "p { word-break: keep-all; }"), ["PB-", "GL"]);
}

#[test]
fn a_hyphenated_code_does_not_hold_its_table_column_open() {
    // The column's min-content width is that of the widest piece the hyphens leave, not of
    // the whole code, so the column narrows as far as `GL-`/`0050`.
    let (dom, laid) = laid_out(
        "<div><table><tr><td>PB-GL-0050</td></tr></table></div><p>0050</p>",
        "body { margin: 0; } div { width: 1px; } td { padding: 0; } p { margin: 0; }",
    );
    let td = find_tag(&dom, dom.document(), "td").unwrap();
    let cell = find_laid_out(&laid, td).unwrap().layout.content.width;
    let p = find_tag(&dom, dom.document(), "p").unwrap();
    let LaidOutContent::Inline(p_lines) = &find_laid_out(&laid, p).unwrap().content else {
        panic!("expected inline content");
    };
    let widest_piece = p_lines[0].rect.width;
    assert!(
        (cell - widest_piece).abs() < 0.5,
        "cell {cell}, widest piece {widest_piece}"
    );
}
