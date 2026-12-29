//! `position: absolute`/`fixed` on a child of a flex or grid container.
//!
//! The expected values come from the specs: such a child is out of flow, so it takes no part in
//! flex layout (CSS Flexbox 1 section 4.1) and affects neither the placement of the grid items
//! nor the size of the tracks (CSS Grid 1 section 9). Its offsets are against the padding box of
//! its nearest positioned ancestor (CSS 2.1 section 10.1), and with `auto` offsets it sits where
//! it would as the only item, both boxes taken at their used size (the same two sections).
//!
//! Every document is rendered in both modes: [`Rendered::new`] checks that `Mode::Streaming`
//! draws the same as `Mode::Batch`, whose boxes the tests then measure.

use sghtmltopdf::engine::{Engine, EngineOptions, FontSpec, Mode};
use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html::{self, Dom, NodeData, NodeId};
use sghtmltopdf::layout::{
    paginate_document, LaidOutBox, LaidOutContent, Page, PageSettings, Rect,
};
use sghtmltopdf::sink::MemorySink;
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

/// `.c` is the 300x100 container, `.i` a 50x20 item and `.a` a 40x20 absolute child.
const CSS: &str = "body { margin: 0 } .c { width: 300px; height: 100px } \
    .flex { display: flex } .grid { display: grid } .rel { position: relative } \
    .i { width: 50px; height: 20px } .a { position: absolute; width: 40px; height: 20px } \
    .before::before { content: \"B\"; position: absolute; top: 0; right: 0 }";

struct Rendered {
    dom: Dom,
    pages: Vec<Page>,
}

impl Rendered {
    fn new(body: &str) -> Self {
        let src = format!("<html><head><style>{CSS}</style></head><body>{body}</body></html>");
        assert_eq!(
            page_streams(&src, Mode::Streaming),
            page_streams(&src, Mode::Batch),
            "streaming differs from batch for {body}"
        );

        let dom = html::parse(src.as_bytes());
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(CSS));
        let fonts = FontCollection::new(vec![Font::load(FONT_PATH).expect("bundled test font")]);
        let pages = paginate_document(&dom, &styles, &fonts, &PageSettings::default());
        Self { dom, pages }
    }

    /// The page and the border box of every box of the element with this `id`.
    fn all(&self, id: &str) -> Vec<(usize, Rect)> {
        let node = element_by_id(&self.dom, self.dom.document(), id)
            .unwrap_or_else(|| panic!("no element with id {id:?}"));
        let mut found = Vec::new();
        for (page, p) in self.pages.iter().enumerate() {
            for b in &p.boxes {
                walk(b, &mut |b| {
                    if b.node == Some(node) {
                        found.push((page, b.layout.border_box()));
                    }
                });
            }
        }
        found
    }

    /// The same for an element that must be drawn exactly once.
    fn one(&self, id: &str) -> (usize, Rect) {
        let found = self.all(id);
        assert_eq!(found.len(), 1, "#{id} is drawn once: {found:?}");
        found[0]
    }

    fn xy(&self, id: &str) -> (f32, f32) {
        let (_, rect) = self.one(id);
        (round(rect.x), round(rect.y))
    }

    fn size(&self, id: &str) -> (f32, f32) {
        let (_, rect) = self.one(id);
        (round(rect.width), round(rect.height))
    }

    /// Where `#a` is relative to `#c`, which must be on the same page.
    fn a_from_c(&self) -> (f32, f32) {
        let ((a_page, a), (c_page, c)) = (self.one("a"), self.one("c"));
        assert_eq!(a_page, c_page, "#a is on the page of its container");
        (round(a.x - c.x), round(a.y - c.y))
    }
}

fn round(v: f32) -> f32 {
    (v * 100.0).round() / 100.0
}

fn walk<'a>(b: &'a LaidOutBox, f: &mut dyn FnMut(&'a LaidOutBox)) {
    f(b);
    match &b.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            children.iter().for_each(|c| walk(c, f));
        }
        LaidOutContent::Grid(grid) => {
            let items = grid.rows.iter().flat_map(|row| &row.items);
            items.for_each(|c| walk(c, f));
        }
        LaidOutContent::Table(table) => {
            let cells = table.rows.iter().flat_map(|row| &row.cells);
            cells.for_each(|c| walk(c, f));
        }
        LaidOutContent::Inline(lines) => {
            let atomics = lines.iter().flat_map(|line| &line.atomics);
            atomics.for_each(|a| walk(&a.content, f));
        }
        LaidOutContent::Image(_) => {}
    }
}

fn element_by_id(dom: &Dom, node: NodeId, id: &str) -> Option<NodeId> {
    if let NodeData::Element { attrs, .. } = &dom.node(node).data {
        if attrs
            .iter()
            .any(|a| &*a.name.local == "id" && &*a.value == id)
        {
            return Some(node);
        }
    }
    dom.children(node)
        .find_map(|child| element_by_id(dom, child, id))
}

/// The content stream of every page.
fn page_streams(src: &str, mode: Mode) -> Vec<String> {
    let mut options = EngineOptions::default();
    options.mode = mode;
    options.fonts = vec![FontSpec {
        path: std::path::PathBuf::from(FONT_PATH),
        index: 0,
    }];
    options.output.compress = false;
    let mut engine = Engine::new(options, MemorySink::new());
    engine.feed(src.as_bytes()).unwrap();
    let pdf = engine.finish().unwrap();
    String::from_utf8_lossy(&pdf)
        .split("stream\n")
        .filter(|s| s.starts_with("0.75 0 0 0.75 0 0 cm"))
        .map(|s| s.split("endstream").next().unwrap().to_string())
        .collect()
}

// ---- The child takes no part in the layout of the container ----

/// The document from the report, with sizes: "ZQ" goes to the right edge and "text" stays at the
/// start, as in a block container.
#[test]
fn an_absolute_child_is_placed_by_its_offsets_and_takes_no_room() {
    for display in ["flex", "grid", "block"] {
        let r = Rendered::new(&format!(
            r#"<div class="c rel" style="display:{display}">
              <b id="a" class="a" style="top:0;right:0">ZQ</b><div id="x" class="i">text</div></div>"#
        ));
        assert_eq!(r.xy("a"), (260.0, 0.0), "{display}");
        assert_eq!(r.xy("x"), (0.0, 0.0), "{display}");
    }
}

/// The containing block is the padding box: inside the 5px border, outside the 10px padding.
/// It is 320px wide, so `right: 0` puts the 40px box at 5 + 320 - 40.
#[test]
fn the_offsets_are_against_the_padding_box_of_the_container() {
    for display in ["flex", "grid"] {
        let r = Rendered::new(&format!(
            r#"<div class="c rel {display}" style="padding:10px;border:5px solid">
              <b id="a" class="a" style="top:0;right:0">a</b><div id="x" class="i">x</div></div>"#
        ));
        assert_eq!(r.xy("a"), (285.0, 5.0), "{display}");
        assert_eq!(r.xy("x"), (15.0, 15.0), "{display}");
    }
}

/// The nearest positioned ancestor need not be the container.
#[test]
fn the_offsets_are_against_the_nearest_positioned_ancestor() {
    for display in ["flex", "grid"] {
        let r = Rendered::new(&format!(
            r#"<div class="rel" style="width:400px;padding:30px"><div class="c {display}">
              <b id="a" class="a" style="top:5px;right:0">a</b><div id="x" class="i">x</div>
            </div></div>"#
        ));
        assert_eq!(r.xy("a"), (420.0, 5.0), "{display}");
        assert_eq!(r.xy("x"), (30.0, 30.0), "{display}");
    }
}

/// Two 50px items in 300px with a 20px gap. An out-of-flow child in front, between and after
/// them is neither justified nor followed by a gap.
#[test]
fn absolute_children_do_not_count_in_a_flex_row() {
    for (justify, x, y) in [
        ("flex-start", 0.0, 70.0),
        ("flex-end", 180.0, 250.0),
        ("center", 90.0, 160.0),
        ("space-between", 0.0, 250.0),
    ] {
        let abs = r#"<b class="a" style="top:50px;left:0">a</b>"#;
        let r = Rendered::new(&format!(
            r#"<div class="c rel flex" style="gap:20px;justify-content:{justify}">
              {abs}<div id="x" class="i">x</div>{abs}<div id="y" class="i">y</div>{abs}</div>"#
        ));
        assert_eq!(r.xy("x"), (x, 0.0), "{justify}");
        assert_eq!(r.xy("y"), (y, 0.0), "{justify}");
    }
}

/// A growing item takes all the free space: 300 - 50.
#[test]
fn an_absolute_child_takes_no_free_space_from_a_growing_item() {
    let r = Rendered::new(
        r#"<div class="c rel flex"><div id="x" style="flex:1">x</div>
          <b id="a" class="a" style="top:0;left:0;flex:1">a</b><div class="i">y</div></div>"#,
    );
    assert_eq!(r.one("x").1.width, 250.0);
    assert_eq!(r.size("a"), (40.0, 20.0));
}

/// 20px + a 10px gap + 20px, and what follows starts right below.
#[test]
fn absolute_children_do_not_count_in_a_flex_column() {
    let abs = r#"<b class="a" style="top:0;right:0">a</b>"#;
    let r = Rendered::new(&format!(
        r#"<div id="c" class="rel flex" style="flex-direction:column;gap:10px">
          {abs}<div id="x" class="i">x</div>{abs}<div id="y" class="i">y</div>{abs}</div>
          <div id="after">after</div>"#
    ));
    assert_eq!(r.xy("x"), (0.0, 0.0));
    assert_eq!(r.xy("y"), (0.0, 30.0));
    assert_eq!(r.size("c").1, 50.0);
    assert_eq!(r.xy("after"), (0.0, 50.0));
}

/// The items take the cells in order, as if the absolute children were not there, and no row is
/// added for them.
#[test]
fn absolute_children_take_no_grid_cell_and_add_no_row() {
    let abs = r#"<b class="a" style="top:0;right:0">a</b>"#;
    let r = Rendered::new(&format!(
        r#"<div id="c" class="rel grid" style="grid-template-columns:100px 100px;gap:10px">
          {abs}<div id="x" class="i">x</div>{abs}<div id="y" class="i">y</div>{abs}
          <div id="z" class="i">z</div>{abs}</div><div id="after">after</div>"#
    ));
    assert_eq!(r.xy("x"), (0.0, 0.0));
    assert_eq!(r.xy("y"), (110.0, 0.0));
    assert_eq!(r.xy("z"), (0.0, 30.0));
    assert_eq!(r.size("c").1, 50.0);
    assert_eq!(r.xy("after"), (0.0, 50.0));
}

/// A wide absolute child does not widen the `auto` column it is written in front of.
#[test]
fn an_absolute_child_does_not_size_a_grid_track() {
    let r = Rendered::new(
        r#"<div class="c rel grid" style="grid-template-columns:auto auto;justify-content:start">
          <b class="a" style="top:0;left:0;width:200px">a</b>
          <div id="x" class="i">x</div><div id="y" class="i">y</div></div>"#,
    );
    assert_eq!(r.xy("y"), (50.0, 0.0));
}

/// With nothing in flow the container is empty, so it has no height of its own.
#[test]
fn an_only_child_that_is_absolute_leaves_the_container_empty() {
    for display in ["flex", "grid"] {
        let r = Rendered::new(&format!(
            r#"<div id="c" class="rel {display}" style="width:300px">
              <b id="a" class="a" style="top:0;right:0">a</b></div><div id="after">after</div>"#
        ));
        assert_eq!(r.xy("a"), (260.0, 0.0), "{display}");
        assert_eq!(r.xy("after"), (0.0, 0.0), "{display}");
    }
}

/// An explicit row is there whether or not an item is in it (CSS Grid 1 section 7.1).
#[test]
fn an_only_child_that_is_absolute_leaves_the_explicit_grid_rows() {
    let r = Rendered::new(
        r#"<div id="c" class="rel grid" style="grid-template-rows:50px 30px">
          <b id="a" class="a" style="top:0;left:0">a</b></div><div id="after">after</div>"#,
    );
    assert_eq!(r.size("c").1, 80.0);
    assert_eq!(r.xy("after"), (0.0, 80.0));
}

/// `fixed` is against the page area and repeats on every page (CSS 2.1 section 10.1 and 9.6.1).
#[test]
fn a_fixed_child_is_placed_on_every_page() {
    for display in ["flex", "grid"] {
        let r = Rendered::new(&format!(
            r#"<div style="height:50px">top</div><div class="c rel {display}">
              <b id="a" class="a" style="position:fixed;top:10px;left:20px">a</b>
              <div id="x" class="i">x</div></div>
            <div style="height:800px">one</div><div style="height:800px">two</div>"#
        ));
        assert!(r.pages.len() >= 2, "{display}");
        let found: Vec<_> = r
            .all("a")
            .iter()
            .map(|(page, b)| (*page, b.x, b.y))
            .collect();
        let expected: Vec<_> = (0..r.pages.len()).map(|page| (page, 20.0, 10.0)).collect();
        assert_eq!(found, expected, "{display}");
        assert_eq!(r.xy("x"), (0.0, 50.0), "{display}");
    }
}

/// The natural width is that of the in-flow items and the gaps between them.
#[test]
fn an_absolute_child_does_not_widen_a_shrink_to_fit_container() {
    let abs = r#"<b class="a" style="top:0;left:0;width:200px">a</b>"#;
    for (style, width) in [
        ("display:flex;gap:10px", 110.0),
        ("display:flex;gap:10px;flex-direction:column", 50.0),
        (
            "display:grid;gap:10px;grid-template-columns:auto auto",
            110.0,
        ),
        ("display:grid;gap:10px", 50.0),
    ] {
        // The second wrapper is narrower than the content, so the width is the min-content one.
        for wrapper in ["width:500px", "width:20px"] {
            let r = Rendered::new(&format!(
                r#"<div style="{wrapper}"><div id="c" class="rel" style="float:left;{style}">
                  {abs}<div class="i">x</div>{abs}<div class="i">y</div></div></div>"#
            ));
            assert_eq!(r.size("c").0, width, "{style} in {wrapper}");
        }
    }
}

/// `::before` and `::after` are children of the container like any other.
#[test]
fn an_absolute_pseudo_element_is_not_an_item() {
    for display in ["flex", "grid"] {
        let r = Rendered::new(&format!(
            r#"<div class="c rel before {display}"><div id="x" class="i">x</div></div>"#
        ));
        assert_eq!(r.xy("x"), (0.0, 0.0), "{display}");
    }
}

/// Measuring lays the same boxes out over and over; the child must still come out once.
#[test]
fn an_absolute_child_of_a_nested_container_is_drawn_once() {
    let inner = r#"<div class="rel flex"><b id="a" class="a" style="top:0;left:0">a</b>
        <div class="grid rel"><b id="b" class="a" style="top:0;left:0">b</b>text</div></div>"#;
    for outer in [
        format!(r#"<div class="flex"><div class="flex">{inner}</div></div>"#),
        format!(r#"<div class="grid"><div class="grid">{inner}</div></div>"#),
        format!(r#"<table><tr><td>{inner}</td></tr></table>"#),
        format!(r#"<p>x <span style="display:inline-block">{inner}</span></p>"#),
    ] {
        let r = Rendered::new(&outer);
        r.one("a");
        r.one("b");
    }
}

/// Positioned boxes are painted in tree order (CSS 2.1 Appendix E): a backdrop in front of the
/// items must not cover a badge inside one of them, and one after them must.
#[test]
fn absolute_children_are_painted_in_tree_order() {
    for display in ["flex", "grid"] {
        let r = Rendered::new(&format!(
            r#"<div class="c rel {display}"><i id="back" class="a" style="top:0;left:0">1</i>
              <div class="i rel"><i id="badge" class="a" style="top:0;left:0">2</i></div>
              <i id="front" class="a" style="top:0;left:0">3</i></div>"#
        ));
        let ids = ["back", "badge", "front"];
        let nodes = ids.map(|id| element_by_id(&r.dom, r.dom.document(), id));
        let order: Vec<_> = r.pages[0]
            .boxes
            .iter()
            .filter_map(|b| nodes.iter().position(|&n| n == b.node))
            .map(|i| ids[i])
            .collect();
        assert_eq!(order, ids, "{display}");
    }
}

// ---- In a container that is out of flow itself ----

/// An absolutely positioned box is the containing block of the ones in it (CSS 2.1 section
/// 10.1), here a 200x100 box at (50, 60). They are painted over it, as it comes first.
#[test]
fn an_absolute_child_of_an_absolute_container_is_drawn_in_it() {
    for display in ["flex", "grid", "block"] {
        let r = Rendered::new(&format!(
            r#"<div id="c" style="display:{display};position:absolute;left:50px;top:60px;
                width:200px;height:100px">
              <div id="a" class="a" style="top:5px;right:0">a<b id="b" class="a"
                style="left:10px;top:3px">b</b></div><div class="i">x</div></div>"#
        ));
        assert_eq!(r.xy("a"), (210.0, 65.0), "{display}");
        assert_eq!(r.xy("b"), (220.0, 68.0), "{display}");
        let order: Vec<_> = r.pages[0].boxes.iter().filter_map(|b| b.node).collect();
        let expected =
            ["c", "a", "b"].map(|id| element_by_id(&r.dom, r.dom.document(), id).unwrap());
        assert!(order.ends_with(&expected), "{display}: {order:?}");
    }
}

/// `fixed` repeats on every page with all that is in it. The box is 100px high and ends 10px
/// above the bottom of the page area.
#[test]
fn an_absolute_child_of_a_fixed_container_is_drawn_on_every_page() {
    let page_height = PageSettings::default().content_height();
    for display in ["flex", "grid", "block"] {
        let r = Rendered::new(&format!(
            r#"<div id="c" style="display:{display};position:fixed;left:50px;bottom:10px;
                width:200px;height:100px">
              <b id="a" class="a" style="top:5px;right:0">a</b><div class="i">x</div></div>
            <div style="height:800px">one</div><div style="height:800px">two</div>"#
        ));
        assert!(r.pages.len() >= 2);
        let found: Vec<_> = r
            .all("a")
            .iter()
            .map(|(page, b)| (*page, round(b.x), round(b.y)))
            .collect();
        let y = round(page_height - 10.0 - 100.0 + 5.0);
        let expected: Vec<_> = (0..r.pages.len()).map(|page| (page, 210.0, y)).collect();
        assert_eq!(found, expected, "{display}");
    }
}

// ---- `auto` offsets: the static position ----

/// A 40x20 child of a 300x100 container, as if it were the only item.
#[test]
fn auto_offsets_align_the_child_in_a_flex_container_as_its_only_item() {
    for (style, child, expected) in [
        ("", "", (0.0, 0.0)),
        (
            "justify-content:center;align-items:center",
            "",
            (130.0, 40.0),
        ),
        (
            "justify-content:flex-end;align-items:flex-end",
            "",
            (260.0, 80.0),
        ),
        // Fallback alignment for a single item: CSS Flexbox 1 section 8.2.
        ("justify-content:space-between", "", (0.0, 0.0)),
        ("justify-content:space-around", "", (130.0, 0.0)),
        ("justify-content:space-evenly", "", (130.0, 0.0)),
        ("align-items:flex-end", "align-self:center", (0.0, 40.0)),
        // The main axis is vertical.
        (
            "flex-direction:column;justify-content:flex-end;align-items:center",
            "",
            (130.0, 80.0),
        ),
        // The main axis, or the cross axis, is reversed.
        ("flex-direction:row-reverse", "", (260.0, 0.0)),
        (
            "flex-direction:row-reverse;justify-content:flex-end",
            "",
            (0.0, 0.0),
        ),
        ("flex-direction:column-reverse", "", (0.0, 80.0)),
        (
            "flex-wrap:wrap-reverse;align-items:flex-start",
            "",
            (0.0, 80.0),
        ),
        // An `auto` margin counts as zero here, any other is part of the box.
        ("justify-content:center", "margin:auto", (130.0, 0.0)),
        (
            "justify-content:flex-end;align-items:flex-end",
            "margin:5px",
            (255.0, 75.0),
        ),
        // Only the `auto` axis is static.
        (
            "justify-content:center;align-items:center",
            "top:5px",
            (130.0, 5.0),
        ),
        (
            "justify-content:center;align-items:center",
            "right:5px",
            (255.0, 40.0),
        ),
    ] {
        let r = Rendered::new(&format!(
            r#"<div id="c" class="c rel flex" style="{style}">
              <div class="i">x</div><b id="a" class="a" style="{child}">a</b></div>"#
        ));
        assert_eq!(r.a_from_c(), expected, "{style} / {child}");
    }
}

#[test]
fn auto_offsets_align_the_child_in_the_content_box_of_a_grid_container() {
    for (style, child, expected) in [
        ("", "", (0.0, 0.0)),
        ("justify-items:center;align-items:center", "", (130.0, 40.0)),
        ("", "justify-self:end;align-self:end", (260.0, 80.0)),
        ("justify-items:center", "justify-self:start", (0.0, 0.0)),
        (
            "justify-items:center;align-items:center",
            "top:5px",
            (130.0, 5.0),
        ),
    ] {
        let r = Rendered::new(&format!(
            r#"<div id="c" class="c rel grid" style="grid-template-columns:100px 200px;{style}">
              <div class="i">x</div><b id="a" class="a" style="{child}">a</b></div>"#
        ));
        assert_eq!(r.a_from_c(), expected, "{style} / {child}");
    }
}

/// The content box, not the padding box, and at the used height of the container: 60px from the
/// item, or what an outer flex container stretches it to.
#[test]
fn the_static_position_is_in_the_content_box_at_its_used_size() {
    for display in ["flex", "grid"] {
        let inner = |style: &str| {
            format!(
                r#"<div id="c" class="rel {display}" style="width:300px;align-items:center;{style}">
                  <div class="i" style="height:60px">x</div><b id="a" class="a">a</b></div>"#
            )
        };
        let r = Rendered::new(&inner("padding:10px;border:5px solid"));
        assert_eq!(r.a_from_c(), (15.0, 35.0), "{display}");

        let r = Rendered::new(&format!(
            r#"<div class="flex" style="height:100px">{}</div>"#,
            inner("")
        ));
        assert_eq!(r.a_from_c(), (0.0, 40.0), "{display} stretched");
    }
}

/// The static position follows the container: to the page it is on, with no positioned ancestor
/// at all, and with an ancestor or the container itself moved by `position: relative`.
#[test]
fn the_static_position_follows_the_container() {
    let centred = "justify-content:center;justify-items:center;align-items:center";
    for display in ["flex", "grid"] {
        let c = |class: &str, style: &str| {
            format!(
                r#"<div id="c" class="c {class} {display}" style="{centred};{style}">
                  <div class="i">x</div><b id="a" class="a">a</b></div>"#
            )
        };
        let r = Rendered::new(&format!(
            r#"<div style="height:600px">one</div><div style="height:600px">two</div>{}"#,
            c("", "")
        ));
        assert_eq!(r.one("c").0, 1, "the container is on the second page");
        assert_eq!(r.a_from_c(), (130.0, 40.0), "{display}");

        let moved = "position:relative;left:30px;top:20px";
        for html in [
            format!(r#"<div style="{moved};padding:7px">{}</div>"#, c("", "")),
            c("", moved),
        ] {
            assert_eq!(Rendered::new(&html).a_from_c(), (130.0, 40.0), "{html}");
        }
    }
}

// ---- Containers taller than a page ----

/// A container with nothing to paint, split over pages. The child is still placed, on the page
/// the container starts on.
#[test]
fn an_absolute_child_of_a_container_split_over_pages_is_drawn() {
    for class in ["rel flex", "rel grid", "flex", "grid"] {
        let item = r#"<div class="i" style="height:300px">x</div>"#;
        let offsets = if class.starts_with("rel") {
            "top:0;right:0"
        } else {
            ""
        };
        let r = Rendered::new(&format!(
            r#"<div style="height:100px">top</div>
              <div id="c" class="{class}" style="width:300px;flex-direction:column">
              <b id="a" class="a" style="{offsets}">a</b>{}</div>"#,
            item.repeat(5)
        ));
        assert!(r.pages.len() > 1);
        let x = if offsets.is_empty() { 0.0 } else { 260.0 };
        assert_eq!(r.one("a").0, 0, "{class}");
        assert_eq!(r.xy("a"), (x, 100.0), "{class}");
    }
}

/// Loose text is one anonymous item. It is alone in its line, so it is split like the content of
/// an element would be, and every line stays inside the page area.
#[test]
fn loose_text_beside_an_absolute_child_is_split_over_pages() {
    let text = "word ".repeat(1500);
    let r = Rendered::new(&format!(
        r#"<div id="c" class="rel flex">{text}<b id="a" class="a" style="top:0;right:0">a</b></div>"#
    ));
    assert_eq!(r.one("a").0, 0);
    let page_height = PageSettings::default().content_height();
    let mut words = 0;
    for page in &r.pages {
        for b in &page.boxes {
            walk(b, &mut |b| {
                let LaidOutContent::Inline(lines) = &b.content else {
                    return;
                };
                for line in lines {
                    let bottom = line.rect.y + line.rect.height;
                    assert!(bottom <= page_height + 0.01, "a line ends at {bottom}");
                    let text: String = line.runs.iter().map(|run| run.text.as_str()).collect();
                    words += text.matches("word").count();
                }
            });
        }
    }
    assert_eq!(words, 1500);
}
