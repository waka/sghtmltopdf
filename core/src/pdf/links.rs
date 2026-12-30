//! Links and named destinations: the areas of the links on a page, the annotations written for
//! them, and the names and places of the anchors they go to.

use std::collections::HashMap;
use std::rc::Rc;

use pdf_writer::types::{ActionType, AnnotationType};
use pdf_writer::{Name, Rect as PdfRect};

use crate::html::NodeId;
use crate::img::{percent_decode, resolve_against_base_href};
use crate::layout::{LaidOutBox, LaidOutContent, LineBox, PageSettings};

use super::document::to_pdf_y;
use super::outline::Bookmark;

/// Write one `/Link` annotation. An internal anchor (`#id`) writes a named destination
/// (`/Dest`) in `scope`, the scope of the document the link is in, and an external link a
/// `/URI` action. `is_anchor` tells whether an element has an `id` (see
/// [`link_destination_name`]). With no `scope`, as in a table of contents over several
/// documents, what follows the `#` is already the destination's name.
pub(super) fn write_link_annotation(
    mut annotation: pdf_writer::writers::Annotation<'_>,
    area: &LinkArea,
    scope: Option<DestinationScope>,
    is_anchor: impl Fn(&str) -> bool,
    base_href: Option<&str>,
    scale: f32,
    struct_parent: Option<i32>,
) {
    annotation.subtype(AnnotationType::Link);
    if let Some(key) = struct_parent {
        annotation.struct_parent(key);
    }
    // An annotation's `/Rect` is in page coordinates (unaffected by the content stream's CTM),
    // so the CSS px to pt conversion happens here.
    annotation.rect(PdfRect::new(
        area.x0 * scale,
        area.y0 * scale,
        area.x1 * scale,
        area.y1 * scale,
    ));
    // Remove the default border (some viewers draw a black frame).
    annotation.border(0.0, 0.0, 0.0, None);

    match internal_anchor_target(&area.href) {
        // It only writes a name, so the target may be on a later page not yet written. If the
        // target does not exist, the name never appears in `/Dests` and a viewer simply does
        // nothing on a click.
        Some(id) => {
            let name = match scope {
                Some(scope) => link_destination_name(scope, id, is_anchor),
                None => id.to_owned(),
            };
            annotation.pair(Name(b"Dest"), Name(name.as_bytes()));
        }
        None => {
            // A PDF viewer cannot resolve a relative URL, so it is resolved first when
            // `<base href>` is an absolute URL.
            let uri = resolve_against_base_href(base_href, &area.href);
            annotation
                .action()
                .action_type(ActionType::Uri)
                .uri(pdf_writer::Str(uri.as_bytes()));
        }
    }
}

/// The name of the destination that a link to `#fragment` asks for in `scope`, following
/// "the indicated part" of the HTML Standard: that of the element whose `id` is the fragment
/// as written, and if there is none, that of the element whose `id` is the fragment
/// percent-decoded and read as UTF-8. `is_anchor` tells whether an element has an `id`.
/// When neither does, the name is that of the fragment as written.
fn link_destination_name(
    scope: DestinationScope,
    fragment: &str,
    is_anchor: impl Fn(&str) -> bool,
) -> String {
    if fragment.contains('%') && !is_anchor(fragment) {
        let decoded = percent_decode(fragment);
        let decoded = String::from_utf8_lossy(&decoded);
        if is_anchor(&decoded) {
            return scope.destination_name(&decoded);
        }
    }
    scope.destination_name(fragment)
}

/// Build the name used for the PDF named destination from an anchor's `id`.
///
/// The `id` is kept whole after a prefix, so ids that differ have names that differ (#207).
/// Writing the name object escapes what PDF syntax cannot hold (spaces, `#`, delimiters and
/// non-ASCII bytes) as `#xx`; `pdf_writer::Name` does that.
pub fn anchor_destination_name(id: &str) -> String {
    DestinationScope::FIRST.destination_name(id)
}

/// The namespace of the named destinations of one document in a PDF (#173).
///
/// Element ids repeat between documents, and so would the destination names made from them.
/// Each document gets a scope, and its destinations and the `#id` links inside it are named
/// within it, so a link stays in its own document. The first scope names a destination
/// `a_<id>`, as a PDF of a single document always did; scope `n` names it `a<n>_<id>`. A
/// scope's prefix (`a_`, `a1_`, `a2_`...) is never the start of another scope's, so names
/// from different scopes never collide.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct DestinationScope(u32);

impl DestinationScope {
    /// The 0-based place of the scope's document among the documents of a PDF.
    pub(crate) fn index(self) -> u32 {
        self.0
    }

    /// The scope of the first document, and of a PDF of one document.
    pub(crate) const FIRST: Self = Self(0);

    /// The scope of the document at `index` (0-based) among the documents of a PDF.
    pub(crate) fn new(index: u32) -> Self {
        Self(index)
    }

    /// The name of the destination of the element with this `id` in this scope. See
    /// [`anchor_destination_name`] for how `id` is made into a name.
    pub(crate) fn destination_name(self, id: &str) -> String {
        let mut name = String::with_capacity(id.len() + 4);
        name.push('a');
        if self != Self::FIRST {
            name.push_str(&self.0.to_string());
        }
        name.push('_');
        name.push_str(id);
        name
    }
}

/// The document-wide settings needed to generate link annotations.
#[derive(Debug, Clone)]
pub struct LinkSettings {
    /// The `NodeId` of an anchor target element, mapped to the named destination's name. When
    /// empty, no internal anchor destinations are generated (the links themselves are still
    /// written, but clicking one in a viewer does nothing).
    pub anchor_names: HashMap<NodeId, String>,
    /// The `<base href>`. External links' relative URLs resolve against it.
    pub base_href: Option<String>,
    /// Whether to emit annotations for external links (http(s)) (`--disable-external-links`).
    pub external: bool,
    /// Whether to emit annotations for internal links (`#id`) (`--disable-internal-links`).
    pub internal: bool,
    /// Whether to write a relative URL as-is rather than making it absolute with `<base href>`
    /// (`--keep-relative-links`).
    pub keep_relative: bool,
    /// The outline entry of each element with a `bookmark-level`, keyed by its `NodeId`.
    /// When empty, no `/Outlines` is written. It lives here because, like `anchor_names`, it
    /// is the document-wide table the writers consult as pages come in.
    pub bookmarks: HashMap<NodeId, Bookmark>,
}

impl Default for LinkSettings {
    fn default() -> Self {
        Self {
            anchor_names: HashMap::new(),
            base_href: None,
            external: true,
            internal: true,
            keep_relative: false,
            bookmarks: HashMap::new(),
        }
    }
}

impl LinkSettings {
    /// Remove the kinds that have been disabled from the collected link rectangles.
    pub(super) fn retain_enabled(&self, areas: &mut Vec<LinkArea>) {
        areas.retain(|area| {
            if internal_anchor_target(&area.href).is_some() {
                self.internal
            } else {
                self.external
            }
        });
    }

    /// The `<base href>` handed to the annotations. With `--keep-relative-links` it is
    /// `None`, so it is never used for resolution.
    pub(super) fn annotation_base_href(&self) -> Option<&str> {
        if self.keep_relative {
            None
        } else {
            self.base_href.as_deref()
        }
    }
}

/// One PDF `/Link` annotation (a rectangle within the page plus its destination).
///
/// The rectangle is in PDF coordinates (origin at the bottom left, y upwards, absolute from the page's bottom left).
#[derive(Debug, Clone, PartialEq)]
pub(super) struct LinkArea {
    pub href: Rc<str>,
    /// Whether what follows the `#` of `href` is the destination's name in full, and not the
    /// `id` of an element.
    pub names_destination: bool,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

/// Walk the boxes on a page and collect the `/Link` annotation rectangles of its `<a href>`s.
///
/// An `<a>` with a box of its own (`display: block`, `flex`, `inline-block` and so on, or a
/// flex or grid item) gives its border box, once per page it is split across. An inline `<a>`
/// gives the text runs and atomic boxes (`<img>`, `inline-block`) inside it: consecutive ones
/// of the same link within a line are merged into one rectangle, and what wrapped onto another
/// line becomes a separate rectangle.
///
/// The elements of `back_links`, the headings that link back to the table of contents, give
/// their border box too. A link inside one comes after it, so a viewer puts it on top.
pub(super) fn collect_link_areas(
    b: &LaidOutBox,
    back_links: &HashMap<NodeId, Rc<str>>,
    settings: &PageSettings,
    out: &mut Vec<LinkArea>,
) {
    let back_link = b
        .node
        .and_then(|node| back_links.get(&node))
        // An element can have a box inside another of its own.
        .filter(|href| !out.iter().any(|area| area.href == **href));
    for (href, names_destination) in [(back_link, true), (b.link.as_ref(), false)] {
        let border_box = b.layout.border_box();
        let Some(href) = href.filter(|_| border_box.width > 0.0 && border_box.height > 0.0) else {
            continue;
        };
        let x0 = settings.margin.left + border_box.x;
        out.push(LinkArea {
            href: href.clone(),
            names_destination,
            x0,
            y0: to_pdf_y(settings, border_box.y + border_box.height),
            x1: x0 + border_box.width,
            y1: to_pdf_y(settings, border_box.y),
        });
    }
    match &b.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            for child in children {
                collect_link_areas(child, back_links, settings, out);
            }
        }
        LaidOutContent::Grid(grid) => {
            for child in grid.rows.iter().flat_map(|row| &row.items) {
                collect_link_areas(child, back_links, settings, out);
            }
        }
        LaidOutContent::Table(table) => {
            if let Some(caption) = &table.caption {
                collect_link_areas(caption, back_links, settings, out);
            }
            for row in &table.rows {
                for cell in &row.cells {
                    collect_link_areas(cell, back_links, settings, out);
                }
            }
        }
        LaidOutContent::Inline(lines) => {
            for line in lines {
                push_line_link_areas(line, settings, out);
                for atomic in &line.atomics {
                    collect_link_areas(&atomic.content, back_links, settings, out);
                }
            }
        }
        LaidOutContent::Image(_) => {}
    }
}

/// A run or atomic box of a line, as [`push_line_link_areas`] merges them.
struct LinePiece<'a> {
    link: Option<&'a Rc<str>>,
    /// The rectangle in PDF coordinates.
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

fn push_line_link_areas(line: &LineBox, settings: &PageSettings, out: &mut Vec<LinkArea>) {
    // The runs and the atomic boxes of the line in visual order.
    let mut pieces: Vec<LinePiece<'_>> = Vec::with_capacity(line.runs.len() + line.atomics.len());
    for run in &line.runs {
        let x0 = settings.margin.left + line.rect.x + run.x_offset;
        // The annotation's height is the ascent-to-descent range, relative to the run's
        // baseline (including any `vertical-align` shift).
        let baseline_y = to_pdf_y(settings, line.rect.y + line.baseline) + run.baseline_shift;
        pieces.push(LinePiece {
            link: run.link.as_ref(),
            x0,
            y0: baseline_y - run.descent,
            x1: x0 + run.width,
            y1: baseline_y + run.ascent,
        });
    }
    for atomic in &line.atomics {
        let border_box = atomic.content.layout.border_box();
        let x0 = settings.margin.left + border_box.x;
        pieces.push(LinePiece {
            link: atomic.link.as_ref(),
            x0,
            y0: to_pdf_y(settings, border_box.y + border_box.height),
            x1: x0 + border_box.width,
            y1: to_pdf_y(settings, border_box.y),
        });
    }
    if !line.atomics.is_empty() {
        pieces.sort_by(|a, b| a.x0.total_cmp(&b.x0));
    }

    let mut current: Option<LinkArea> = None;
    for piece in pieces {
        let Some(href) = piece.link else {
            if let Some(area) = current.take() {
                out.push(area);
            }
            continue;
        };
        match &mut current {
            // The rectangle is extended while the same link continues.
            Some(area) if area.href == *href => {
                area.x1 = area.x1.max(piece.x1);
                area.y0 = area.y0.min(piece.y0);
                area.y1 = area.y1.max(piece.y1);
            }
            _ => {
                if let Some(area) = current.take() {
                    out.push(area);
                }
                current = Some(LinkArea {
                    href: href.clone(),
                    names_destination: false,
                    x0: piece.x0,
                    y0: piece.y0,
                    x1: piece.x1,
                    y1: piece.y1,
                });
            }
        }
    }
    if let Some(area) = current {
        out.push(area);
    }
}

/// Walk the boxes on a page and collect where each anchor target (a `NodeId` present in
/// `anchor_names`) first appears (the PDF y coordinate of the top of its border box).
pub(super) fn collect_anchor_positions(
    b: &LaidOutBox,
    anchor_names: &HashMap<NodeId, String>,
    settings: &PageSettings,
    out: &mut Vec<(String, f32, f32)>,
) {
    if let Some(name) = b.node.and_then(|n| anchor_names.get(&n)) {
        if !out.iter().any(|(existing, _, _)| existing == name) {
            let border_box = b.layout.border_box();
            out.push((
                name.clone(),
                settings.margin.left + border_box.x,
                to_pdf_y(settings, border_box.y),
            ));
        }
    }

    match &b.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            for child in children {
                collect_anchor_positions(child, anchor_names, settings, out);
            }
        }
        LaidOutContent::Grid(grid) => {
            for child in grid.rows.iter().flat_map(|row| &row.items) {
                collect_anchor_positions(child, anchor_names, settings, out);
            }
        }
        LaidOutContent::Table(table) => {
            if let Some(caption) = &table.caption {
                collect_anchor_positions(caption, anchor_names, settings, out);
            }
            for row in &table.rows {
                for cell in &row.cells {
                    collect_anchor_positions(cell, anchor_names, settings, out);
                }
            }
        }
        LaidOutContent::Inline(lines) => {
            for line in lines {
                for atomic in &line.atomics {
                    collect_anchor_positions(&atomic.content, anchor_names, settings, out);
                }
            }
        }
        LaidOutContent::Image(_) => {}
    }
}

/// If `href` is an internal anchor (`#id`), return its `id` part.
pub(super) fn internal_anchor_target(href: &str) -> Option<&str> {
    href.strip_prefix('#').filter(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn internal_anchor_targets_are_detected_by_their_hash() {
        assert_eq!(internal_anchor_target("#section-1"), Some("section-1"));
        assert_eq!(internal_anchor_target("#"), None);
        assert_eq!(internal_anchor_target("https://example.com/#frag"), None);
    }

    #[test]
    fn the_first_scope_names_a_destination_as_a_single_document_always_did() {
        for id in ["sec1", "sec 1", "日本語", "a-b_c", "__sgtoc_0"] {
            assert_eq!(
                DestinationScope::FIRST.destination_name(id),
                anchor_destination_name(id)
            );
        }
        assert_eq!(anchor_destination_name("sec1"), "a_sec1");
    }

    #[test]
    fn a_later_scope_puts_its_number_in_the_prefix() {
        assert_eq!(DestinationScope::new(1).destination_name("sec1"), "a1_sec1");
        assert_eq!(
            DestinationScope::new(12).destination_name("sec 1"),
            "a12_sec 1"
        );
    }

    #[test]
    fn no_two_scopes_name_a_destination_alike() {
        // Ids that look like the number of a scope, or of a prefix, are the awkward ones.
        let ids = [
            "x",
            "1_x",
            "11_x",
            "_x",
            "",
            "a",
            "a_x",
            "1",
            "11",
            "sec 1",
            "sec_1",
            "はじめに",
            "おわりに",
        ];
        let mut seen = HashSet::new();
        for scope in (0..120).map(DestinationScope::new) {
            for id in ids {
                let name = scope.destination_name(id);
                assert!(
                    seen.insert(name.clone()),
                    "{name} came out twice (scope {scope:?}, id {id:?})"
                );
            }
        }
    }

    #[test]
    fn a_destination_name_keeps_every_character_of_the_id() {
        // #207: a name that drops characters is shared by ids that differ only in them.
        // Escaping for the PDF syntax is left to the writing of the name object.
        for id in ["sec1", "sec 1", "日本語", "a-b_c", "q&\"<x#/%"] {
            assert_eq!(anchor_destination_name(id), format!("a_{id}"));
        }
    }
}
