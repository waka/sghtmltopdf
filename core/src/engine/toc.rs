//! The table of contents and the bookmarks: collecting the headings, page numbers, and laying out
//! the pages of the table of contents.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::fonts::FontCollection;
use crate::html::{collect_anchor_targets, Dom, NodeData, NodeId};
use crate::img::DocumentImageCache;
use crate::layout::{paginate_document, LaidOutBox, LaidOutContent, PageSettings};
use crate::pdf::{Bookmark, DestinationScope, DocumentSetup, PageRole, StreamingPdfWriter};
use crate::sink::Sink;
use crate::style::{
    compute_styles, extract_author_stylesheet, user_agent_stylesheet, BookmarkLabelPart,
    BookmarkState, ComputedStyle, Display,
};

use super::check_deadline;
use super::error::EngineError;
use super::options::EngineOptions;
use super::overlays::{checked_page_overlays, overlay_fetcher, toc_page_values, OverlayCache};
use super::page_setup::{paginate_shrunk, shrunk_setup};
use super::StandalonePages;

/// The function building the table-of-contents HTML from the list of headings.
///
/// The command supplies one that follows wkhtmltopdf's default table of contents.
pub type TocHtmlBuilder = Rc<dyn Fn(&[TocHeading]) -> String>;

/// The table-of-contents (`--toc`) settings.
///
/// The appearance is entirely up to the HTML that `build_html` returns, so the engine holds
/// only whether it is enabled and the builder.
#[derive(Clone)]
#[non_exhaustive]
pub struct TocSettings {
    /// Whether to insert a table of contents before the body.
    pub enabled: bool,
    /// The function building the table of contents' HTML from the list of headings.
    pub build_html: TocHtmlBuilder,
    /// Whether to link headings back to the table of contents (`--enable-toc-back-links`):
    /// each to the element that `build_html` gives its [`TocHeading::back_anchor`].
    pub back_links: bool,
}

impl Default for TocSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            build_html: Rc::new(|_| String::new()),
            back_links: false,
        }
    }
}

impl std::fmt::Debug for TocSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TocSettings")
            .field("enabled", &self.enabled)
            .field("back_links", &self.back_links)
            .finish_non_exhaustive()
    }
}

/// One heading listed in the table of contents.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TocHeading {
    /// `h1` = 1 ... `h6` = 6.
    pub level: u8,
    /// The heading's text.
    pub title: String,
    /// The 0-based page number within the body. The displayed number is
    /// `body_page + 1 + the TOC page count + page_offset`.
    pub body_page: usize,
    /// The heading's `id`, or `__sgtoc_N` for a heading without one. Link to the heading
    /// with `href="#<anchor>"`, as to any element. It is the value as the document has it,
    /// so escape it for the HTML.
    ///
    /// In a PDF of several documents the same `id` can be in more than one, so the anchor is
    /// the name of the heading's destination in full, which a link names as it is.
    pub anchor: String,
    /// The 0-based place of the heading's document among those of the PDF.
    pub document_index: u32,
    /// With [`TocSettings::back_links`], the `id` to give the heading's entry, which the
    /// heading then links to. As for any link to an `id`, the element has to have a box of its
    /// own, which an inline one such as `<a>` does not.
    pub back_anchor: Option<String>,
}

impl TocHeading {
    /// Set the [`back_anchor`](Self::back_anchor) of the heading that `before` headings of the
    /// PDF come before, and return it. It is also the name of the entry's destination.
    pub(super) fn set_back_anchor(&mut self, before: usize) -> &str {
        self.back_anchor.insert(format!("__sgtocback_{before}"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PageNumberPlan {
    toc_pages: usize,
    body_pages: usize,
    page_offset: usize,
}

impl PageNumberPlan {
    pub(super) fn new<E>(
        cover_pages: usize,
        toc_pages: usize,
        body_pages: usize,
        page_offset: usize,
    ) -> Result<Self, EngineError<E>> {
        let total =
            checked_page_count_add::<E>(toc_pages, body_pages, "the total page count overflowed")?;
        checked_page_count_add::<E>(cover_pages, total, "the physical page count overflowed")?;
        Ok(Self {
            toc_pages,
            body_pages,
            page_offset,
        })
    }

    pub(super) fn displayed_toc_page<E>(&self, toc_index: usize) -> Result<usize, EngineError<E>> {
        checked_page_count_add::<E>(
            checked_page_count_add::<E>(
                self.page_offset,
                toc_index,
                "the TOC page number overflowed",
            )?,
            1,
            "the TOC page number overflowed",
        )
    }

    pub(super) fn displayed_body_page<E>(
        &self,
        body_index: usize,
    ) -> Result<usize, EngineError<E>> {
        checked_page_count_add::<E>(
            checked_page_count_add::<E>(
                self.page_offset,
                checked_page_count_add::<E>(
                    self.toc_pages,
                    body_index,
                    "the body page number overflowed",
                )?,
                "the body page number overflowed",
            )?,
            1,
            "the body page number overflowed",
        )
    }

    pub(super) fn total_pages<E>(&self) -> Result<usize, EngineError<E>> {
        checked_page_count_add::<E>(
            self.toc_pages,
            self.body_pages,
            "the total page count overflowed",
        )
    }
}

pub(super) fn checked_page_count_add<E>(
    lhs: usize,
    rhs: usize,
    message: &'static str,
) -> Result<usize, EngineError<E>> {
    lhs.checked_add(rhs)
        .ok_or(EngineError::PageNumberOverflow(message))
}

/// Pick out the `h1` to `h6` from the body's pages and collect their page numbers and anchor names.
///
/// A heading with no `id` is given an automatic `__sgtoc_<serial>`, which is added to
/// `anchor_ids`.
pub(super) fn collect_headings<'a>(
    dom: &Dom,
    pages: impl IntoIterator<Item = &'a [LaidOutBox]>,
    anchor_ids: &mut HashMap<NodeId, String>,
    serial_start: usize,
    document_index: u32,
) -> Vec<(NodeId, TocHeading)> {
    fn heading_level(dom: &Dom, node: NodeId) -> Option<u8> {
        let NodeData::Element { name, .. } = &dom.node(node).data else {
            return None;
        };
        match &*name.local {
            "h1" => Some(1),
            "h2" => Some(2),
            "h3" => Some(3),
            "h4" => Some(4),
            "h5" => Some(5),
            "h6" => Some(6),
            _ => None,
        }
    }

    fn text_of(dom: &Dom, node: NodeId, out: &mut String) {
        match &dom.node(node).data {
            NodeData::Text { contents } => out.push_str(contents),
            NodeData::Element { .. } => {
                for child in dom.children(node) {
                    text_of(dom, child, out);
                }
            }
            _ => {}
        }
    }

    fn walk(
        dom: &Dom,
        b: &LaidOutBox,
        page_index: usize,
        seen: &mut Vec<NodeId>,
        out: &mut Vec<(NodeId, u8, usize)>,
    ) {
        // A `::before`/`::after` box has no DOM node, and is no heading.
        if let Some(node) = b.node.filter(|node| node.pseudo_element_of().is_none()) {
            if let Some(level) = heading_level(dom, node) {
                if !seen.contains(&node) {
                    seen.push(node);
                    out.push((node, level, page_index));
                }
            }
        }
        // The children are walked with the same structure as `pdf::links::collect_link_areas`.
        match &b.content {
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                for child in children {
                    walk(dom, child, page_index, seen, out);
                }
            }
            LaidOutContent::Grid(grid) => {
                for child in grid.rows.iter().flat_map(|row| &row.items) {
                    walk(dom, child, page_index, seen, out);
                }
            }
            LaidOutContent::Table(table) => {
                if let Some(caption) = &table.caption {
                    walk(dom, caption, page_index, seen, out);
                }
                for row in &table.rows {
                    for cell in &row.cells {
                        walk(dom, cell, page_index, seen, out);
                    }
                }
            }
            LaidOutContent::Inline(lines) => {
                for line in lines {
                    for atomic in &line.atomics {
                        walk(dom, &atomic.content, page_index, seen, out);
                    }
                }
            }
            _ => {}
        }
    }

    let mut found: Vec<(NodeId, u8, usize)> = Vec::new();
    let mut seen: Vec<NodeId> = Vec::new();
    for (index, boxes) in pages.into_iter().enumerate() {
        for b in boxes {
            walk(dom, b, index, &mut seen, &mut found);
        }
    }

    found
        .into_iter()
        .enumerate()
        .map(|(i, (node, level, body_page))| {
            // A heading with no `id` is given an automatic one.
            let id = anchor_ids
                .entry(node)
                .or_insert_with(|| format!("__sgtoc_{}", serial_start + i));
            let anchor = id.clone();
            let mut title = String::new();
            text_of(dom, node, &mut title);
            (
                node,
                TocHeading {
                    level,
                    title: title.split_whitespace().collect::<Vec<_>>().join(" "),
                    body_page,
                    anchor,
                    document_index,
                    back_anchor: None,
                },
            )
        })
        .collect()
}

/// Resolve the outline entry of every element under `root` with a `bookmark-level`: its label
/// from `bookmark-label` (the element's text, `content()`, by default) with the CSS white
/// space collapsed. An element whose label comes out empty gets no entry.
///
/// `display: none` subtrees are skipped, as are `<html>` and `<body>`, which have no box of
/// their own in streaming mode. Streaming calls this per top-level element, before its DOM is
/// released, so `next_order` (each entry's [`Bookmark::order`]) carries on across the calls.
pub(super) fn collect_bookmarks(
    dom: &Dom,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    root: NodeId,
    next_order: &mut usize,
) -> HashMap<NodeId, Bookmark> {
    /// The text of `node` and its descendants, leaving out what `display: none` hides. A
    /// `<br>` and the edges of a block-level child are a space, as the lines they break are.
    fn text_of(
        dom: &Dom,
        styles: &HashMap<NodeId, Rc<ComputedStyle>>,
        node: NodeId,
        out: &mut String,
    ) {
        match &dom.node(node).data {
            NodeData::Text { contents } => out.push_str(contents),
            NodeData::Element { name, .. } => {
                let display = styles.get(&node).map(|s| s.display);
                if display == Some(Display::None) {
                    return;
                }
                let breaks = &*name.local == "br"
                    || !matches!(
                        display,
                        None | Some(Display::Inline | Display::InlineBlock | Display::InlineFlex)
                    );
                if breaks {
                    out.push(' ');
                }
                for child in dom.children(node) {
                    text_of(dom, styles, child, out);
                }
                if breaks {
                    out.push(' ');
                }
            }
            _ => {}
        }
    }

    fn visit(
        dom: &Dom,
        styles: &HashMap<NodeId, Rc<ComputedStyle>>,
        node: NodeId,
        next_order: &mut usize,
        out: &mut HashMap<NodeId, Bookmark>,
    ) {
        if let NodeData::Element { name, attrs, .. } = &dom.node(node).data {
            let Some(style) = styles.get(&node) else {
                return;
            };
            if style.display == Display::None {
                return;
            }
            if let (Some(level), false) = (
                style.bookmark_level,
                matches!(&*name.local, "html" | "body"),
            ) {
                let mut label = String::new();
                match &style.bookmark_label {
                    None => text_of(dom, styles, node, &mut label),
                    Some(parts) => {
                        for part in parts {
                            match part {
                                BookmarkLabelPart::String(s) => label.push_str(s),
                                BookmarkLabelPart::Text => text_of(dom, styles, node, &mut label),
                                BookmarkLabelPart::Attr(name) => {
                                    if let Some(attr) =
                                        attrs.iter().find(|a| &*a.name.local == name)
                                    {
                                        label.push_str(&attr.value);
                                    }
                                }
                            }
                        }
                    }
                }
                // Only CSS white space collapses; a no-break space is part of the label.
                let title = label
                    .split([' ', '\t', '\n', '\r', '\x0c'])
                    .filter(|word| !word.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !title.is_empty() {
                    out.insert(
                        node,
                        Bookmark {
                            level,
                            title,
                            open: style.bookmark_state == BookmarkState::Open,
                            order: *next_order,
                        },
                    );
                    *next_order += 1;
                }
            }
        }
        for child in dom.children(node) {
            visit(dom, styles, child, next_order, out);
        }
    }

    let mut bookmarks = HashMap::new();
    visit(dom, styles, root, next_order, &mut bookmarks);
    bookmarks
}

/// The table of contents, laid out.
pub(super) struct TocPages {
    pub(super) pages: StandalonePages,
    /// Its elements that the headings link back to ([`TocHeading::back_anchor`]), with that
    /// name.
    entries: HashMap<NodeId, String>,
}

impl TocPages {
    /// No table of contents.
    pub(super) fn none() -> Self {
        Self {
            pages: (Vec::new(), HashMap::new(), 1.0),
            entries: HashMap::new(),
        }
    }
}

/// Rebuild the table of contents' pages until the page count converges.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_toc_pages<E>(
    headings: &[TocHeading],
    toc: &TocSettings,
    page_offset: usize,
    fonts: &FontCollection,
    settings: &PageSettings,
    zoom: f32,
    smart_shrinking: bool,
    deadline: Option<std::time::Instant>,
) -> Result<TocPages, EngineError<E>> {
    const MAX_ROUNDS: usize = 3;

    let mut toc_page_count = 1;
    let mut result = TocPages::none();
    let back_anchors: HashSet<&str> = headings
        .iter()
        .filter_map(|heading| heading.back_anchor.as_deref())
        .collect();

    for round in 0..MAX_ROUNDS {
        let numbering = PageNumberPlan::new(0, toc_page_count, 0, page_offset)?;
        let numbered: Vec<TocHeading> = headings
            .iter()
            .map(|h| {
                Ok(TocHeading {
                    body_page: numbering.displayed_body_page(h.body_page)?,
                    ..h.clone()
                })
            })
            .collect::<Result<_, EngineError<E>>>()?;
        let html = (toc.build_html)(&numbered);

        let mut dom = crate::html::parse(html.as_bytes());
        let ua = user_agent_stylesheet();
        let author =
            extract_author_stylesheet(&dom, &overlay_fetcher(false), &DocumentImageCache::new());
        let styles = compute_styles(&dom, &ua, &author);
        if !back_anchors.is_empty() {
            result.entries = collect_anchor_targets(&dom)
                .into_iter()
                .filter(|(_, id)| back_anchors.contains(id.as_str()))
                .collect();
        }
        let (pages, factor) = paginate_shrunk(
            &mut dom,
            &styles,
            settings,
            zoom,
            smart_shrinking,
            deadline,
            |dom, settings| paginate_document(dom, &styles, fonts, settings),
        )?;

        let converged = pages.len() == toc_page_count;
        toc_page_count = pages.len().max(1);
        result.pages = (pages, styles, factor);
        if converged {
            return Ok(result);
        }
        if round + 1 == MAX_ROUNDS {
            eprintln!(
                "warning: the table of contents' page count did not converge (using the last result).\n  \
                 The page numbers in the table of contents may be off by one page"
            );
        }
    }
    Ok(result)
}

pub(super) fn record_streaming_headings<S: Sink>(
    writer: &StreamingPdfWriter<S>,
    page: &crate::layout::Page,
    pending: &mut HashMap<NodeId, TocHeading>,
    headings: &mut Vec<TocHeading>,
) {
    fn walk(
        b: &LaidOutBox,
        body_page: usize,
        pending: &mut HashMap<NodeId, TocHeading>,
        headings: &mut Vec<TocHeading>,
    ) {
        if let Some(mut heading) = b.node.and_then(|node| pending.remove(&node)) {
            heading.body_page = body_page;
            headings.push(heading);
        }
        match &b.content {
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                for child in children {
                    walk(child, body_page, pending, headings);
                }
            }
            LaidOutContent::Grid(grid) => {
                for child in grid.rows.iter().flat_map(|row| &row.items) {
                    walk(child, body_page, pending, headings);
                }
            }
            LaidOutContent::Table(table) => {
                if let Some(caption) = &table.caption {
                    walk(caption, body_page, pending, headings);
                }
                for cell in table.rows.iter().flat_map(|row| &row.cells) {
                    walk(cell, body_page, pending, headings);
                }
            }
            LaidOutContent::Inline(lines) => {
                for atomic in lines.iter().flat_map(|line| &line.atomics) {
                    walk(&atomic.content, body_page, pending, headings);
                }
            }
            LaidOutContent::Image(_) => {}
        }
    }
    for b in &page.boxes {
        walk(b, writer.body_page_count(), pending, headings);
    }
}

/// Write the pages of the table of contents, a separate document whose `NodeId`s must not alias
/// the body's anchors or bookmarks. Its only anchors are the entries the headings link back to.
/// `front` is the setup before smart shrinking.
#[allow(clippy::too_many_arguments)]
pub(super) fn write_toc_pages<S: Sink>(
    writer: &mut StreamingPdfWriter<S>,
    toc: &TocPages,
    front: &DocumentSetup,
    numbering: &PageNumberPlan,
    total_pages: Option<usize>,
    fonts: &FontCollection,
    options: &EngineOptions,
    overlay_cache: &mut OverlayCache,
) -> Result<(), EngineError<S::Error>> {
    let (pages, styles, factor) = &toc.pages;
    writer.begin_document(
        DestinationScope::FIRST,
        shrunk_setup(front, *factor),
        HashMap::new(),
        None,
    );
    writer.name_toc_entries(toc.entries.clone());
    for (index, page) in pages.iter().enumerate() {
        check_deadline(options.deadline)?;
        let number = numbering.displayed_toc_page(index)?;
        if !writer.defers_page_overlays() {
            writer.set_page_overlays(checked_page_overlays(
                options,
                fonts,
                &front.unshrunk,
                &toc_page_values(number, total_pages, index, pages.len(), front),
                overlay_cache,
            )?);
        }
        writer.set_next_page_role(PageRole::Toc);
        writer.set_next_page_number(Some(number));
        writer
            .write_page(page, styles, &HashMap::new(), fonts, total_pages)
            .map_err(EngineError::Io)?;
    }
    Ok(())
}
