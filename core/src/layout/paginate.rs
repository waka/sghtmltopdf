//! Splitting the laid-out box tree according to the height left on the page.
//!
//! It honours `break-before`/`break-after`/`break-inside`/`orphans`/`widows`, and where a
//! box does not fit on the page it tries to split it in this order of preference:
//! 1. If `break-inside: avoid` and it is small enough to fit a whole page, move it whole to
//!    the top of the next page rather than splitting it
//! 2. If it is a block container, re-place it child box by child box (each child's
//!    `break-before`/`break-after: always` acts as a forced break at this granularity)
//! 3. If it is multi-line inline content, split it line box by line box
//!    ([`compute_orphans_widows_breaks`] adjusts the break points in advance so
//!    `orphans`/`widows` are satisfied)
//! 4. Anything still indivisible (an empty element, single-line content) is moved whole to
//!    the top of the next page (something too large for one page simply overflows)
//!
//! A descendant's `break-before`/`break-after: always` must not be missed even when the
//! ancestor's subtree fits in the height left on the page (a forced break is an explicit
//! setting, independent of overflow). [`subtree_requires_child_walk`] decides in advance
//! whether such a forced break exists inside the subtree, and if it does, falls back to
//! per-child placement rather than the fast path of "place it as a single leaf".
//!
//! Even where a container is itself split across pages, its background and borders are
//! reproduced on each page its children actually landed on (a simple box fragmentation; see
//! [`place_split`]). "Given break points already decided, how the container's decoration
//! carries over" follows these simple rules:
//! - The top margin, border and padding apply to the first fragment only
//! - The bottom margin, border and padding apply to the last fragment only
//! - The left and right borders and padding apply to every fragment
//!
//! The children themselves are placed directly on the page, beside that fragment. Only where
//! the container's `opacity` or `transform` applies to them as well does the fragment hold them
//! (see [`UnitFragment`]).
//! - The background colour is painted over each fragment's real content extent
//!
//! A subtree that fits on one page without crossing a boundary, and contains no forced
//! break, is placed with its original structure intact.

use std::collections::HashMap;
use std::rc::Rc;

use crate::fonts::FontCollection;
use crate::html::{Dom, NodeId};
use crate::style::{BreakBetween, BreakInside, ComputedStyle};

use crate::pdf::ImageAssetCache;

use super::block::{
    layout_document, layout_document_positioned, shift_box_x, shift_box_y, shift_box_y_in_place,
    FragmentationHints, LaidOutBox, LaidOutContent, LaidOutTableRow, PositionedBox, PositionedKind,
    UnitFragment,
};
use super::box_tree::TableSection;
use super::box_tree::{build_box_tree, resolve_images};
use super::geometry::{EdgeSizes, FragmentPosition, Layout, Rect};
use super::inline::LineBox;
use super::page::PageSettings;

mod flex;
mod grid;
mod overflow;
mod streaming;
mod table;

use flex::{group_flex_items_into_bands, place_flex_band, FlexBand};
use grid::{grid_run_fit_bottom, place_grid, single_row_overflows};
use overflow::row_fit_bottom;
pub(crate) use streaming::PositionedLeftovers;
pub use streaming::StreamingPaginator;
use table::{place_table, table_row_bottom, table_row_top};

#[derive(Debug, Clone, Default)]
pub struct Page {
    pub boxes: Vec<LaidOutBox>,
}

/// The state managing "the unflushed page buffer plus the decision of what may be flushed" during pagination.
///
/// The decoration fragments (background and borders) that [`place_split`] inserts for a
/// container are written after every one of its children has been placed, reaching back into
/// pages that were already `push`ed and look settled (see the module docs). So the simple
/// rule "once a new page starts, the previous one is settled" does not hold. The document
/// root itself also goes through `place_split`, so with no countermeasure "no page is
/// settled until the whole document is processed" (which is effectively batch processing
/// again).
///
/// Instead, every `place_split` currently in progress (that is, on the call stack) pushes
/// "the first absolute page index it touched" onto the `active_min_page` stack, and only
/// pages before that minimum are safely flushed ([`Self::try_flush`]). No container started
/// after a given page ever writes back to it (`place_split` never touches a page before the
/// range it spanned), which is what makes this rule safe.
///
/// The persistent part of [`PaginationState`]. Holding no `on_flush` callback (with its
/// lifetime), it can be a field of [`StreamingPaginator`] and survive across several
/// `push_item` calls.
#[derive(Default)]
struct PaginationBuffer {
    /// The buffer of pages not yet flushed (that is, pages we cannot yet guarantee will not
    /// be written to again). The absolute index of `buffer[0]` is `flushed`.
    buffer: Vec<Page>,
    /// How many pages have been flushed so far (that is, the absolute index of the next page
    /// to flush).
    flushed: usize,
    /// The stack of first-touched absolute page indices for the `place_split` calls currently
    /// active (pushed and popped by `enter_split`/`exit_split`).
    active_min_page: Vec<usize>,
    /// The absolute index of the page the normal flow is currently placing on. Usually the
    /// last buffered page, but a float crossing a page boundary leaves pages after it, which
    /// the flow then reuses when it reaches them (see [`PaginationState::advance_page`]).
    active: usize,
    /// For each buffered page (parallel to `buffer`), how the flow last moved onto it.
    flow_entry: Vec<FlowEntry>,
    /// Whether the flow reached the current page through an unforced break (overflow, or a
    /// break moved by `break-*: avoid`) rather than a `break-before`/`break-after: always`
    /// or the start of the document. Until something is placed on the page, a top margin
    /// meeting its top edge is truncated (see [`truncated_top_margin`]).
    unforced_page_start: bool,
    /// Whether the first page holds content that is not in `buffer`: that above a table row
    /// whose cells are paginated on their own (see [`current_page_is_occupied`]).
    starts_below_content: bool,
    /// The floats a page break moved down (see [`FloatEnd`]), except those that ended on a page
    /// already flushed.
    float_ends: Vec<FloatEnd>,
    /// How many [`FloatEnd`]s have been recorded so far.
    float_end_count: usize,
}

/// How the flow moved onto a page.
#[derive(Debug, Clone, Copy, Default)]
struct FlowEntry {
    /// How many boxes the page already held. A page created fresh holds none; a page a float
    /// filled first holds the float's boxes, which a container entering it must not count as
    /// its own.
    boxes: usize,
    /// Whether the flow moved down past a float on this page (see
    /// [`PaginationState::move_below_float`]). The page is in use above the flow then, though
    /// the flow itself may have placed nothing there.
    below_float: bool,
}

/// Where a float ended that a page break moved down, because it was split or did not fit.
///
/// The layout knows nothing of page breaks, so what it put below the float is only below it on
/// the page when it goes no higher than this (see [`PaginationState::below_floats`]).
#[derive(Debug, Clone, Copy)]
struct FloatEnd {
    /// Its number, counting from the start of the document.
    serial: usize,
    /// The left and right edges of its border box.
    left: f32,
    right: f32,
    /// The absolute Y of the bottom of its margin box, as laid out.
    bottom: f32,
    /// The page (absolute index) and the in-page Y at which it ended.
    end: (usize, f32),
}

impl FloatEnd {
    /// Whether part of `area` is straight above or below the float.
    fn shares_width_with(&self, area: &Rect) -> bool {
        self.left < area.x + area.width && area.x < self.right
    }

    /// Whether the float ended below where `position`, a page and the in-page Y on it, is.
    fn ends_below(&self, (page_index, y): (usize, f32)) -> bool {
        self.end > (page_index, y + OVERFLOW_EPSILON)
    }
}

impl PaginationBuffer {
    fn new() -> Self {
        Self {
            buffer: vec![Page::default()],
            flushed: 0,
            active_min_page: Vec::new(),
            active: 0,
            flow_entry: vec![FlowEntry::default()],
            unforced_page_start: false,
            starts_below_content: false,
            float_ends: Vec::new(),
            float_end_count: 0,
        }
    }
}

/// [`PaginationBuffer`] (the persistent part) plus a per-call replaceable `on_flush`
/// callback: what `place_box` and friends actually operate on.
///
/// The decoration fragments (background and borders) that [`place_split`] inserts for a
/// container are written after every one of its children has been placed, reaching back into
/// pages that were already `push`ed and look settled (see the module docs). So the simple
/// rule "once a new page starts, the previous one is settled" does not hold. The document
/// root itself also goes through `place_split`, so with no countermeasure "no page is
/// settled until the whole document is processed" (which is effectively batch processing
/// again).
///
/// Instead, every `place_split` currently in progress (that is, on the call stack) pushes
/// "the first absolute page index it touched" onto the `active_min_page` stack, and only
/// pages before that minimum are safely flushed ([`Self::try_flush`]). No container started
/// after a given page ever writes back to it (`place_split` never touches a page before the
/// range it spanned), which is what makes this rule safe.
struct PaginationState<'a> {
    inner: &'a mut PaginationBuffer,
    on_flush: &'a mut dyn FnMut(Page),
}

impl<'a> PaginationState<'a> {
    fn new(inner: &'a mut PaginationBuffer, on_flush: &'a mut dyn FnMut(Page)) -> Self {
        Self { inner, on_flush }
    }

    /// The current page count, in absolute indices (0-based and running through the whole
    /// document).
    fn len(&self) -> usize {
        self.inner.flushed + self.inner.buffer.len()
    }

    /// The absolute index of the page the normal flow is placing on.
    fn current_index(&self) -> usize {
        self.inner.active
    }

    fn active_mut(&mut self) -> &mut Page {
        let active = self.inner.active;
        self.get_mut(active)
    }

    fn active(&self) -> &Page {
        self.get(self.inner.active)
    }

    /// A reference to the page at absolute index `absolute`. The caller guarantees it has
    /// not been flushed yet (that is, it is still in the buffer)
    /// (only the range protected by `active_min_page` is ever accessed).
    fn get(&self, absolute: usize) -> &Page {
        &self.inner.buffer[absolute - self.inner.flushed]
    }

    fn get_mut(&mut self, absolute: usize) -> &mut Page {
        &mut self.inner.buffer[absolute - self.inner.flushed]
    }

    /// Move the flow on to the next page: one a float already started if there is one,
    /// otherwise a new page.
    fn advance_page(&mut self) {
        self.inner.active += 1;
        if self.inner.active < self.len() {
            let entry = FlowEntry {
                boxes: self.active().boxes.len(),
                below_float: false,
            };
            *self.flow_entry_mut(self.inner.active) = entry;
        } else {
            self.inner.buffer.push(Page::default());
            self.inner.flow_entry.push(FlowEntry::default());
        }
    }

    /// How the flow moved onto page `absolute`.
    fn flow_entry(&self, absolute: usize) -> FlowEntry {
        self.inner.flow_entry[absolute - self.inner.flushed]
    }

    fn flow_entry_mut(&mut self, absolute: usize) -> &mut FlowEntry {
        &mut self.inner.flow_entry[absolute - self.inner.flushed]
    }

    /// A box was inserted at `index` on page `absolute`. Whatever sat at or after `index` moved
    /// up by one, so if that included the flow's own first box, the flow's entry moves too:
    /// an enclosing container sizes its fragment from the boxes after it, and must keep
    /// leaving out the floats before it.
    fn shift_flow_entry(&mut self, absolute: usize, index: usize) {
        let entry = self.flow_entry_mut(absolute);
        if index < entry.boxes {
            entry.boxes += 1;
        }
    }

    /// Take the boxes off every page after the current one: those of floats placed earlier.
    /// What is put there from now on belongs to the box about to be placed. Returns them by
    /// page, for [`Self::enclose_unit`] to put back.
    fn set_aside_later_pages(&mut self) -> Vec<Vec<LaidOutBox>> {
        let next = self.inner.active + 1 - self.inner.flushed;
        self.inner.buffer[next..]
            .iter_mut()
            .map(|page| std::mem::take(&mut page.boxes))
            .collect()
    }

    /// Move everything `container` placed, from the box at `start_index` on page `first_page`
    /// on, into one fragment per page: the one in `fragments` for that page, or one without
    /// the box itself where there is none. `set_aside` goes back below them.
    fn enclose_unit(
        &mut self,
        container: &SplitContainer,
        first_page: usize,
        start_index: usize,
        set_aside: Vec<Vec<LaidOutBox>>,
        mut fragments: HashMap<usize, LaidOutBox>,
    ) {
        let last_page = (first_page..self.len())
            .rev()
            .find(|&page| !self.get(page).boxes.is_empty());
        let mut set_aside = set_aside.into_iter();
        for page in first_page..self.len() {
            let boxes = &mut self.get_mut(page).boxes;
            let content = if page == first_page {
                boxes.split_off(start_index)
            } else {
                std::mem::replace(boxes, set_aside.next().unwrap_or_default())
            };
            let index = boxes.len();
            if !content.is_empty() {
                let mut fragment = match fragments.remove(&page) {
                    Some(fragment) => LaidOutBox {
                        content: LaidOutContent::Blocks(content),
                        ..fragment
                    },
                    None => content_only_fragment(container.node, &container.layout, content),
                };
                if Some(page) != last_page {
                    fragment.fragmentation.set_content_overflows(true);
                }
                boxes.push(fragment);
            }
            if page != first_page {
                self.flow_entry_mut(page).boxes = index;
            }
        }
    }

    /// Place a float, whose pages run independently of the flow beside it: the flow comes
    /// back to the page it was on afterwards, and that page is kept from being flushed while
    /// the float moves on past it. Returns the page the float ended on.
    fn place_float(&mut self, place: impl FnOnce(&mut Self)) -> usize {
        let origin = self.current_index();
        let below_float = self.flow_entry(origin).below_float;
        let unforced_page_start = self.inner.unforced_page_start;
        self.enter_split();
        place(self);
        let end_page = std::mem::replace(&mut self.inner.active, origin);
        self.flow_entry_mut(origin).below_float = below_float;
        self.inner.unforced_page_start = unforced_page_start;
        self.exit_split();
        end_page
    }

    /// Record where a float ended, if a page break moved it down: `end` is the page and the
    /// in-page Y of the bottom of its margin box, and `expected` that Y on the current page had
    /// there been no break. The float was laid out at `border_box`, with the bottom of its
    /// margin box at `bottom`.
    fn record_float_end(
        &mut self,
        border_box: &Rect,
        bottom: f32,
        expected: f32,
        end: (usize, f32),
    ) {
        let float = FloatEnd {
            serial: self.inner.float_end_count,
            left: border_box.x,
            right: border_box.x + border_box.width,
            bottom,
            end,
        };
        if !float.ends_below((self.current_index(), expected)) {
            return;
        }
        let flushed = self.inner.flushed;
        self.inner.float_ends.retain(|f| f.end.0 >= flushed);
        self.inner.float_ends.push(float);
        self.inner.float_end_count += 1;
    }

    /// Where to move something laid out at `area`, about to be placed at `position` (a page and
    /// the in-page Y), so that it stays below the floats it was laid out below. Returns the page
    /// and the new amount to subtract from an absolute Y there, or `None` when it is below them
    /// already.
    fn below_floats(&self, area: &Rect, position: (usize, f32)) -> Option<(usize, f32)> {
        self.lowest_float_end(area.y, position, |f| f.shares_width_with(area))
    }

    /// [`Self::below_floats`] for `y`, the bottom of the content of a box, and the floats inside
    /// that box: those recorded since there were `first` of them.
    fn below_own_floats(
        &self,
        first: usize,
        y: f32,
        position: (usize, f32),
    ) -> Option<(usize, f32)> {
        if self.inner.float_end_count == first {
            return None;
        }
        self.lowest_float_end(y, position, |f| f.serial >= first)
    }

    /// The page and the new amount to subtract for `y`, below the lowest end of the floats that
    /// `applies` selects among those laid out above it. The distance the layout left between
    /// them and `y` is kept. `None` when `position` is below them all.
    fn lowest_float_end(
        &self,
        y: f32,
        position: (usize, f32),
        applies: impl Fn(&FloatEnd) -> bool,
    ) -> Option<(usize, f32)> {
        let mut floats = self
            .inner
            .float_ends
            .iter()
            .filter(|f| f.bottom <= y + OVERFLOW_EPSILON && applies(f));
        let mut lowest = *floats.next()?;
        for f in floats {
            lowest.bottom = lowest.bottom.max(f.bottom);
            if f.end > lowest.end {
                lowest.end = f.end;
            }
        }
        let (page_index, end_y) = lowest.end;
        lowest
            .ends_below(position)
            .then_some((page_index, lowest.bottom - end_y))
    }

    /// Whether `b`, placed whole on the current page with `shift` subtracted from its absolute
    /// Ys, would run into a float: it was laid out partly beside the float and partly below it,
    /// and the float has moved down.
    fn runs_into_float(&self, b: &LaidOutBox, shift: f32) -> bool {
        if self.inner.float_ends.is_empty() {
            return false;
        }
        let border_box = b.layout.border_box();
        let bottom = visible_bottom(b);
        self.inner.float_ends.iter().any(|f| {
            f.bottom < bottom - OVERFLOW_EPSILON
                && f.shares_width_with(&border_box)
                && f.ends_below((self.current_index(), f.bottom - shift))
        })
    }

    /// Move the flow on to page `page_index`, where it goes on below a float. The pages up to
    /// that one are in use too, by the float.
    fn move_below_float(&mut self, page_index: usize) {
        self.flow_entry_mut(self.inner.active).below_float = true;
        while self.inner.active < page_index {
            new_page(self, &mut 0.0);
            self.flow_entry_mut(self.inner.active).below_float = true;
        }
    }

    /// On entering [`place_split`], record the current page as "the first page this container
    /// touched".
    fn enter_split(&mut self) {
        let idx = self.current_index();
        self.inner.active_min_page.push(idx);
    }

    /// On leaving [`place_split`], remove the corresponding record and pass any flushable
    /// pages to `on_flush`.
    fn exit_split(&mut self) {
        self.inner.active_min_page.pop();
        self.try_flush();
    }

    /// With no active `place_split`, pass every page but the most recent to `on_flush`,
    /// oldest first; with one, pass every page before the minimum of "the first page each
    /// currently active container touched".
    fn try_flush(&mut self) {
        let safe_until = self
            .inner
            .active_min_page
            .iter()
            .copied()
            .min()
            .unwrap_or_else(|| self.current_index());
        while self.inner.flushed < safe_until {
            let page = self.inner.buffer.remove(0);
            self.inner.flow_entry.remove(0);
            (self.on_flush)(page);
            self.inner.flushed += 1;
        }
    }
}

/// Split `root` (normally the return value of [`super::layout_document`]) into pages of
/// height `page_content_height` (the batch version). Internally a thin wrapper that has
/// [`paginate_streaming`] pile every page into a `Vec`.
pub fn paginate(root: &mut LaidOutBox, page_content_height: f32) -> Vec<Page> {
    let mut result = Vec::new();
    paginate_streaming(root, page_content_height, &mut |page| result.push(page));
    result
}

/// The streaming version of [`paginate`]. `on_page` is called as each page is settled.
///
/// See the documentation of [`PaginationState`] for what "settled" means. The intended use
/// is for the caller to free the DOM subtree corresponding to that page inside `on_page`,
/// via [`crate::html::Dom::release_subtree`].
pub fn paginate_streaming(
    root: &mut LaidOutBox,
    page_content_height: f32,
    on_page: &mut dyn FnMut(Page),
) {
    let mut paginator = StreamingPaginator::new(page_content_height);
    for page in paginator.push_item(root) {
        on_page(page);
    }
    for page in paginator.finish() {
        on_page(page);
    }
}

/// Do everything from box tree construction through layout to pagination in one go, from the DOM plus the computed styles.
pub fn paginate_document(
    dom: &Dom,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    settings: &PageSettings,
) -> Vec<Page> {
    let tree = build_box_tree(dom, styles);
    let (laid_out, positioned) = layout_document_positioned(
        &tree,
        styles,
        fonts,
        (settings.content_width(), settings.content_height()),
    );
    // The box tree is finished with once layout is done. Pagination holds both the layout
    // result and the pages, so letting go of it here keeps the peak from spiking.
    drop(tree);
    let mut laid_out = laid_out;
    let mut pages = paginate(&mut laid_out, settings.content_height());
    apply_positioned_overlays(&mut pages, &positioned);
    pages
}

/// Add the absolutely positioned boxes ([`PositionedBox`]) to the pages they belong to as an
/// overlay. They are appended to `page.boxes`, so they are drawn above (in front of) the normal flow.
pub(crate) fn apply_positioned_overlays(pages: &mut [Page], positioned: &[PositionedBox]) {
    for pb in positioned {
        match pb.kind {
            // `fixed` goes in the content area of every page, at its layout coordinates.
            PositionedKind::Fixed => {
                for page in pages.iter_mut() {
                    page.boxes.push(pb.laid.clone());
                }
            }
            // An `absolute` with no positioned ancestor goes on the first page.
            PositionedKind::AbsoluteInitial => {
                if let Some(first) = pages.first_mut() {
                    first.boxes.push(pb.laid.clone());
                }
            }
            // An `absolute` with a positioned ancestor goes on the page where the ancestor
            // appeared, offset by the difference between the ancestor's padding box position on the page and at layout time.
            PositionedKind::AbsoluteAncestor {
                node,
                padding_box_origin,
            } => {
                if let Some((idx, (px, py))) = find_ancestor_padding_box_origin(pages.iter(), node)
                {
                    let dx = px - padding_box_origin.0;
                    let dy = py - padding_box_origin.1;
                    // `shift_box_y`'s delta is an amount to subtract, so moving down means `-dy`.
                    let shifted = shift_box_x(&shift_box_y(&pb.laid, -dy), dx);
                    pages[idx].boxes.push(shifted);
                }
            }
        }
    }
}

/// Find the page where `node` first appears, and the within-page coordinates of the top left of its padding box.
fn find_ancestor_padding_box_origin<'a>(
    pages: impl Iterator<Item = &'a Page>,
    node: NodeId,
) -> Option<(usize, (f32, f32))> {
    for (i, page) in pages.enumerate() {
        for b in &page.boxes {
            if let Some(origin) = find_node_padding_origin(b, node) {
                return Some((i, origin));
            }
        }
    }
    None
}

fn find_node_padding_origin(b: &LaidOutBox, node: NodeId) -> Option<(f32, f32)> {
    if b.node == Some(node) {
        return Some((
            b.layout.content.x - b.layout.padding.left,
            b.layout.content.y - b.layout.padding.top,
        ));
    }
    match &b.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => children
            .iter()
            .find_map(|c| find_node_padding_origin(c, node)),
        LaidOutContent::Grid(grid) => grid
            .rows
            .iter()
            .flat_map(|row| &row.items)
            .find_map(|item| find_node_padding_origin(item, node)),
        LaidOutContent::Table(table) => table
            .caption
            .as_deref()
            .and_then(|c| find_node_padding_origin(c, node))
            .or_else(|| {
                table
                    .rows
                    .iter()
                    .flat_map(|r| &r.cells)
                    .find_map(|c| find_node_padding_origin(c, node))
            }),
        LaidOutContent::Inline(lines) => lines
            .iter()
            .flat_map(|l| &l.atomics)
            .find_map(|a| find_node_padding_origin(&a.content, node)),
        LaidOutContent::Image(_) => None,
    }
}

/// For `Mode::Batch`: settle every page, then overlay the absolute positioning and return.
/// Duplicating `fixed` onto every page and resolving an `absolute`'s ancestor page both
/// require every page to be present, so no streaming release is performed
pub fn paginate_document_with_absolutes(
    dom: &mut Dom,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    settings: &PageSettings,
    image_cache: &ImageAssetCache,
) -> Vec<Page> {
    let mut tree = build_box_tree(dom, styles);
    resolve_images(&mut tree, dom, styles, image_cache);
    let (laid_out, positioned) = layout_document_positioned(
        &tree,
        styles,
        fonts,
        (settings.content_width(), settings.content_height()),
    );
    let mut laid_out = laid_out;
    let mut pages = paginate(&mut laid_out, settings.content_height());
    apply_positioned_overlays(&mut pages, &positioned);
    pages
}

/// The streaming version of [`paginate_document`]. As each page is settled, the DOM subtrees
/// that fitted entirely on it (and will not be split further) are freed with
/// [`Dom::release_subtree`] before `on_page` is called.
///
/// In the current pipeline (`compute_styles`, `build_box_tree` and `layout_document` all
/// read the whole DOM at once), style computation and layout are both already complete at
/// this point, and no page's processing reads `dom` again after this.
/// The "never cross the range a sibling or descendant selector can see" constraint is
/// therefore always satisfied here (no later, unparsed elements exist).
#[allow(clippy::too_many_arguments)]
pub fn paginate_document_streaming(
    dom: &mut Dom,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    settings: &PageSettings,
    image_cache: &ImageAssetCache,
    on_page: &mut dyn FnMut(Page),
) {
    let mut tree = build_box_tree(dom, styles);
    resolve_images(&mut tree, dom, styles, image_cache);
    let mut laid_out = layout_document(&tree, styles, fonts, settings.content_width());
    paginate_streaming(&mut laid_out, settings.content_height(), &mut |page| {
        release_completed_subtrees(dom, &page);
        on_page(page);
    });
}

/// Free the DOM subtrees corresponding to the boxes in `page` that will not be split further
/// (`FragmentPosition::Whole` or `Last`), via
/// [`Dom::release_subtree`].
fn release_completed_subtrees(dom: &mut Dom, page: &Page) {
    for root in collect_completed_subtree_roots(page) {
        dom.release_subtree(root);
    }
}

/// Collect the root nodes of the DOM subtrees corresponding to the boxes in `page` that will
/// not be split further (`FragmentPosition::Whole` or `Last`).
///
/// The same "nodes no later page will reference" decision is needed not only by
/// [`release_completed_subtrees`] (freeing the DOM) but also when `Engine` removes entries
/// it no longer needs from the `ComputedStyle` map, so the logic for walking `page` is
/// factored out on its own.
pub(crate) fn collect_completed_subtree_roots(page: &Page) -> Vec<NodeId> {
    let mut roots = Vec::new();
    for b in &page.boxes {
        collect_completed_subtree_roots_in_box(b, &mut roots);
    }
    roots
}

fn collect_completed_subtree_roots_in_box(b: &LaidOutBox, roots: &mut Vec<NodeId>) {
    // A `::before`/`::after` is no DOM subtree. Its style goes with its element's.
    if let Some(node) = b.node.filter(|node| node.pseudo_element_of().is_none()) {
        if matches!(
            b.layout.fragment,
            FragmentPosition::Whole | FragmentPosition::Last
        ) && !b.fragmentation.content_overflows()
        {
            // The caller walks everything under this node recursively, so no recursion into the children is needed.
            roots.push(node);
            return;
        }
    }
    // A container that is not yet complete (whose decoration fragment is `First`/`Middle`)
    // cannot itself count as complete, but boxes where children were really placed (children
    // placed directly on that page, as distinct from the decoration fragments `place_split`
    // generates) may be complete independently, so we recurse.
    match &b.content {
        LaidOutContent::Blocks(children) => {
            for child in children {
                collect_completed_subtree_roots_in_box(child, roots);
            }
        }
        // A flex container is atomic when it fits (treated the same way as
        // `display: table`). One taller than a page is split by `place_split`,
        // and its items are then placed directly on the page (a fragment is never
        // still a `Flex`), so seeing a `Flex` here always means the whole thing is
        // complete. A grid is split by row, but `place_grid` expresses the
        // completion of each fragment through `FragmentPosition`, so, as with a
        // table, there is no recursion here.
        LaidOutContent::Inline(_)
        | LaidOutContent::Table(_)
        | LaidOutContent::Flex(_)
        | LaidOutContent::Grid(_)
        | LaidOutContent::Image(_) => {}
    }
}

fn place_box(
    b: &mut LaidOutBox,
    page_height: f32,
    state: &mut PaginationState<'_>,
    cursor: &mut f32,
) {
    let height = unbroken_height(b);
    let has_forced_break_inside = subtree_requires_child_walk(b);
    let orphans = b.fragmentation.orphans as usize;
    let widows = b.fragmentation.widows as usize;
    let break_inside_avoid = b.fragmentation.break_inside == BreakInside::Avoid;

    // A box beside a float that ended lower than the layout expected is walked too, so that what
    // is below the float in it can move down.
    let walks_past_float = !break_inside_avoid
        && match &b.content {
            LaidOutContent::Blocks(children) => !children.is_empty(),
            LaidOutContent::Inline(lines) => lines.len() > 1,
            _ => false,
        }
        && state.runs_into_float(b, margin_box_top(b) - *cursor);

    if *cursor + height <= page_height && !has_forced_break_inside && !walks_past_float {
        place_leaf(b, state, cursor);
        return;
    }

    // `break-inside: avoid`: if it is small enough to fit a whole (empty) page and contains no
    // forced break, move it whole to the top of the next page rather than splitting it.
    // Something too large for one page is exempt and is split as usual on a best-effort
    // basis (an exception to avoid an infinite loop or an impossible output).
    // If the current page has no real content on it (including the case where only an
    // ancestor's margin has advanced `cursor`), moving it is pointless, so it is placed on
    // the current page.
    if break_inside_avoid
        && current_page_has_content(state)
        && height <= page_height
        && !has_forced_break_inside
    {
        new_page(state, cursor);
        place_leaf(b, state, cursor);
        return;
    }

    // While the children are handed out by `&mut`, the container's own scalar information is kept aside.
    let mut container = SplitContainer::take_from(b);
    match &mut b.content {
        LaidOutContent::Blocks(children) if !children.is_empty() => {
            place_split(
                &mut container,
                children,
                page_height,
                state,
                cursor,
                |_i, child: &LaidOutBox| {
                    (
                        child.fragmentation.break_before == BreakBetween::Always,
                        child.fragmentation.break_after == BreakBetween::Always,
                    )
                },
                |children: &[LaidOutBox], i| keep_with_next_bottom(children, i, page_height),
                |child: &LaidOutBox| child.is_float,
                |child: &LaidOutBox| child.layout.border_box(),
                |child: &LaidOutBox| {
                    let top = margin_box_top(child);
                    (top, top + child.layout.margin_box_height())
                },
                |child: &LaidOutBox| child.layout.margin.bottom,
                |child, ph, ps, c| {
                    place_box(child, ph, ps, c);
                },
            );
            return;
        }
        // A table splits per row. Without this, a row that does not fit the page is lost
        // undrawn.
        LaidOutContent::Table(table) if !table.rows.is_empty() => {
            place_table(&container, table, page_height, state, cursor);
            return;
        }
        // A grid splits per row band. One with a single band is indivisible, except for what
        // overflows the band.
        LaidOutContent::Grid(grid)
            if grid.rows.len() > 1
                || (height > page_height && single_row_overflows(grid, page_height)) =>
        {
            place_grid(&container, grid, page_height, state, cursor);
            return;
        }
        LaidOutContent::Inline(lines) if lines.len() > 1 => {
            // To satisfy `orphans`/`widows`, compute the forced break positions per line in
            // advance (simulating the natural splitting caused by overflow). Unless the top
            // margin, border and padding `place_split` adds (`container_top_extra`) are
            // reflected in the simulation's initial cursor too, the break points diverge from
            // the real placement.
            let initial_cursor = *cursor + container.top_extra()
                - truncated_top_margin(state, *cursor, container.layout.margin.top);
            let forced_breaks = compute_orphans_widows_breaks(
                lines,
                orphans,
                widows,
                page_height,
                state,
                initial_cursor,
            );
            place_split(
                &mut container,
                lines,
                page_height,
                state,
                cursor,
                // A line box has no `break-after` (the next place is always the line
                // immediately after, and there is no cross-container sibling relationship).
                move |i, _line| (forced_breaks[i], false),
                // `orphans`/`widows` already decide where lines may part.
                |_lines: &[LineBox], _i| None,
                // A line has no concept of a float.
                |_line: &LineBox| false,
                |line: &LineBox| line.rect,
                |line: &LineBox| (line.rect.y, line.rect.y + line.rect.height),
                |_line: &LineBox| 0.0,
                |line, ph, ps, c| {
                    place_line(line, ph, ps, c);
                },
            );
            return;
        }
        // A flex container is atomic as a rule: if it does not fit in what is
        // left of the page it is moved to the next page whole. A container taller
        // than a page, though, does not fit there either, and the overflow is
        // never painted and simply disappears (#18). In that case only, it is
        // split through the same path as a block, in units of bands: groups of
        // items that do not overlap vertically.
        LaidOutContent::Flex(children) if !children.is_empty() && height > page_height => {
            let mut bands = group_flex_items_into_bands(std::mem::take(children));
            place_split(
                &mut container,
                &mut bands,
                page_height,
                state,
                cursor,
                // Forced breaks are deliberately not given a meaning for bands.
                // A container that fits is atomic and never looks at the `break-*`
                // of its items, so honouring them only when it is split would make
                // the behaviour hard to predict.
                |_i, _band: &FlexBand| (false, false),
                |_bands: &[FlexBand], _i| None,
                |_band: &FlexBand| false,
                // No float is beside only part of a flex container, which moves whole.
                |_band: &FlexBand| Rect::default(),
                |band: &FlexBand| (band.top, band.bottom),
                |_band: &FlexBand| 0.0,
                |band, ph, ps, c| {
                    place_flex_band(band, ph, ps, c);
                },
            );
            return;
        }
        _ => {}
    }

    // We did not take a splitting path, so the marker taken away is given back and it is placed as an indivisible unit.
    b.marker = container.marker.take();
    // An indivisible unit. If any of the page has been used, move it to the top of the next
    // page (on a blank page it is placed where it is).
    if *cursor > 0.0 {
        new_page(state, cursor);
    }
    place_leaf(b, state, cursor);
}

/// The absolute Y of the bottom of `b`'s border box.
fn border_box_bottom(b: &LaidOutBox) -> f32 {
    margin_box_top(b) + b.layout.margin_box_height() - b.layout.margin.bottom
}

/// How far (px) content has to reach below a box to count as overflowing it, so that the
/// rounding in adding up the heights of the content does not.
const OVERFLOW_EPSILON: f32 = 0.01;

/// The absolute Y of the bottom of what `b` puts on the page: its border box, or the content
/// that overflows it (a fixed `height` shorter than the content, a float) where that reaches
/// lower. What a box with `overflow: hidden` clips does not count, nor does a bottom margin,
/// which is truncated at a page break.
///
/// The rows of a table and of a grid are looked into as well: what overflows a cell or an item
/// goes on to the next pages by itself (see [`overflow`]).
fn visible_bottom(b: &LaidOutBox) -> f32 {
    let bottom = border_box_bottom(b);
    if b.fragmentation.clips {
        return bottom;
    }
    let content_bottom = match &b.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            children.iter().map(visible_bottom).reduce(f32::max)
        }
        LaidOutContent::Inline(lines) => lines
            .iter()
            .map(|line| line.rect.y + line.rect.height)
            .reduce(f32::max),
        LaidOutContent::Grid(grid) => grid
            .rows
            .iter()
            .flat_map(|row| row.items.iter().map(visible_bottom).chain([row.bottom]))
            .reduce(f32::max),
        LaidOutContent::Table(table) => table
            .rows
            .iter()
            .flat_map(|row| &row.cells)
            .map(visible_bottom)
            .reduce(f32::max),
        LaidOutContent::Image(_) => None,
    };
    match content_bottom {
        Some(content_bottom) if content_bottom > bottom + OVERFLOW_EPSILON => content_bottom,
        _ => bottom,
    }
}

/// The height `b` needs to be placed on a page without a break, from the top of its margin box
/// to [`visible_bottom`].
fn unbroken_height(b: &LaidOutBox) -> f32 {
    visible_bottom(b) - margin_box_top(b)
}

/// Whether the page must not break between two adjacent in-flow siblings.
fn avoids_break_between(before: &LaidOutBox, after: &LaidOutBox) -> bool {
    hints_avoid_break_between(&before.fragmentation, &after.fragmentation)
}

/// Whether the page must not break between two adjacent boxes or table rows with these hints:
/// `break-after: avoid` on the upper one or `break-before: avoid` on the lower one.
fn hints_avoid_break_between(before: &FragmentationHints, after: &FragmentationHints) -> bool {
    before.break_after == BreakBetween::Avoid || after.break_before == BreakBetween::Avoid
}

/// Whether the page must not break between two adjacent table rows.
fn rows_avoid_break_between(before: &LaidOutTableRow, after: &LaidOutTableRow) -> bool {
    hints_avoid_break_between(&before.fragmentation, &after.fragmentation)
}

/// The absolute Y of the bottom of a table's first piece: its head rows with the first body
/// row, and the rows after it the page should not break before (see
/// [`rows_avoid_break_between`]). A table with no body row counts its first row. `None` for a
/// table with no rows. Content that overflows a row counts as [`row_fit_bottom`] says.
fn table_first_piece_bottom(rows: &[LaidOutTableRow], page_height: f32) -> Option<f32> {
    let first = rows
        .iter()
        .position(|row| row.section != TableSection::Head)
        .unwrap_or(0);
    let mut last = first;
    while last + 1 < rows.len() && rows_avoid_break_between(&rows[last], &rows[last + 1]) {
        last += 1;
    }
    let piece = rows.get(..=last)?;
    let top = table_row_top(&piece[0]);
    Some(
        piece
            .iter()
            .map(|row| row_fit_bottom(row.cells.iter(), top, table_row_bottom(row), page_height))
            .fold(f32::MIN, f32::max),
    )
}

/// For a block child that must not be parted from the next in-flow sibling, the absolute Y of
/// the bottom of what has to share its page: the child whole and the start of that sibling
/// (see [`first_piece_bottom`]), continuing through any sibling that in turn avoids a break
/// after it. `None` when the page may break after the child.
fn keep_with_next_bottom(children: &[LaidOutBox], i: usize, page_height: f32) -> Option<f32> {
    let next = (i + 1..children.len()).find(|&j| !children[j].is_float)?;
    if !avoids_break_between(&children[i], &children[next]) {
        return None;
    }
    Some(
        keep_with_next_bottom(children, next, page_height)
            .unwrap_or_else(|| first_piece_bottom(&children[next], page_height)),
    )
}

/// The absolute Y of the bottom of the first piece of `b` the page cannot break inside: the
/// first line (or `orphans` lines), table row or grid row, or the first child's own first
/// piece (with the siblings it avoids a break with). A box that is not split (an image, a flex
/// container, one with `break-inside: avoid` that fits a page) counts whole.
fn first_piece_bottom(b: &LaidOutBox, page_height: f32) -> f32 {
    let bottom = visible_bottom(b);
    if b.fragmentation.break_inside == BreakInside::Avoid && unbroken_height(b) <= page_height {
        return bottom;
    }
    match &b.content {
        LaidOutContent::Blocks(children) => match children.iter().position(|c| !c.is_float) {
            Some(first) => keep_with_next_bottom(children, first, page_height)
                .unwrap_or_else(|| first_piece_bottom(&children[first], page_height)),
            None => bottom,
        },
        LaidOutContent::Table(table) => {
            table_first_piece_bottom(&table.rows, page_height).unwrap_or(bottom)
        }
        LaidOutContent::Grid(grid)
            if grid.rows.len() > 1 || single_row_overflows(grid, page_height) =>
        {
            grid_run_fit_bottom(&grid.rows, 0, page_height)
        }
        // Lines too few for `orphans` and `widows` are moved whole, like a single line.
        LaidOutContent::Inline(lines)
            if lines.len() > 1
                && lines.len()
                    >= usize::from(b.fragmentation.orphans)
                        + usize::from(b.fragmentation.widows) =>
        {
            let line = &lines[(b.fragmentation.orphans as usize).max(1) - 1];
            line.rect.y + line.rect.height
        }
        LaidOutContent::Grid(_)
        | LaidOutContent::Inline(_)
        | LaidOutContent::Flex(_)
        | LaidOutContent::Image(_) => bottom,
    }
}

/// The absolute Y of the top of `b`'s margin box (its `content.y` minus the margin, border
/// and padding). Shared by `place_leaf`/`extent_of` and `place_split`'s float branch.
fn margin_box_top(b: &LaidOutBox) -> f32 {
    b.layout.content.y - b.layout.padding.top - b.layout.border.top - b.layout.margin.top
}

/// Whether any box inside `b`'s subtree (block descendants only; inline lines and table
/// internals are excluded) has `break-before`/`break-after: always`.
///
/// When this is `true`, the fast path of "place it as a single leaf" cannot be used even
/// where `b` itself fits the height left on the page (it would miss the forced break's
/// position). A table's internal rows and inline lines are not split here, so only `Blocks`
/// is recursed into.
fn subtree_requires_child_walk(b: &LaidOutBox) -> bool {
    match &b.content {
        LaidOutContent::Blocks(children) => children.iter().any(|child| {
            child.fragmentation.break_before == BreakBetween::Always
                || child.fragmentation.break_after == BreakBetween::Always
                || subtree_requires_child_walk(child)
        }),
        // A flex container is atomic when it fits, and even when it is split for
        // being taller than a page the `break-*` of its items is not consulted.
        // Splitting a grid by row is `place_grid`'s job. Neither recurses here.
        LaidOutContent::Inline(_)
        | LaidOutContent::Table(_)
        | LaidOutContent::Flex(_)
        | LaidOutContent::Grid(_)
        | LaidOutContent::Image(_) => false,
    }
}

/// When splitting multi-line inline content line by line, compute in advance whether a
/// forced break should be inserted before each line so that `orphans`/`widows` are
/// satisfied. In the return value `v`, `v[i] == true` means "break the page before
/// `lines[i]`" (passed straight to `place_split`'s `break_hints`).
///
/// It simulates the natural break points caused by overflow across all of `lines` (the same
/// decision `place_line` really makes: `cursor > 0.0 && cursor + line.height > page_height`)
/// and checks at each of them whether `orphans` (the lines left on this page) and `widows`
/// (the lines moved to the next) are sufficient:
/// - If both are satisfied, that natural break point is taken as-is (no extra marker is
///   needed, `place_line` itself breaking on the same decision)
/// - If `orphans` falls short, no more lines can physically be fitted onto this page, so all
///   the lines that were to go on it are moved to the next page (a forced break at the top
///   of this page)
/// - If `orphans` is sufficient but `widows` is not, the break point is brought forward to
///   `lines.len() - widows` (securing `widows` by sending lines not yet placed to the next page)
///
/// - If `orphans` still cannot be satisfied after bringing it forward, everything is moved
///   to the next page as in the `orphans`-shortfall case
/// - If the conditions cannot be met again at the break point immediately after such a whole
///   move (a run of lines so tall that one alone takes most of a page, say), the natural
///   break point is accepted on a best-effort basis to avoid an infinite loop (giving up on `orphans`/`widows`)
///
/// A paragraph too short to have `orphans + widows` lines cannot satisfy both at any break
/// point, so it ends up moved whole to the next page (if the current page has real content).
///
/// Lines that [`place_split`] moves below a float are followed there. Where that takes them to
/// another page, neither `orphans` nor `widows` applies.
fn compute_orphans_widows_breaks(
    lines: &[LineBox],
    orphans: usize,
    widows: usize,
    page_height: f32,
    state: &PaginationState<'_>,
    initial_cursor: f32,
) -> Vec<bool> {
    let n = lines.len();
    let mut force_break_before = vec![false; n];

    let mut page = state.current_index();
    let mut cursor = initial_cursor;
    let mut page_start = 0usize;
    let mut i = 0usize;

    while i < n {
        let line = &lines[i].rect;
        let height = line.height;
        if let Some((float_page, shift)) = state.below_floats(line, (page, cursor)) {
            if float_page > page {
                page = float_page;
                page_start = i;
            }
            cursor = line.y - shift;
        }
        if !(cursor > 0.0 && cursor + height > page_height) {
            cursor += height;
            i += 1;
            continue;
        }

        let fit_count = i - page_start;
        let remaining = n - i;
        let orphans_ok = fit_count >= orphans;
        let widows_ok = remaining >= widows;

        if orphans_ok && widows_ok {
            // Take the natural break point as-is (no marker needed).
            page_start = i;
            page += 1;
            cursor = 0.0;
            continue;
        }

        if force_break_before[page_start] {
            // To avoid an infinite loop, natural break points are accepted best-effort from here on.
            page_start = i;
            page += 1;
            cursor = 0.0;
            continue;
        }

        if !orphans_ok {
            force_break_before[page_start] = true;
            page += 1;
            cursor = 0.0;
            i = page_start;
            continue;
        }

        // orphans_ok == true, widows_ok == false: try bringing the break point forward to
        // secure widows. If orphans still cannot be satisfied afterwards, move everything to
        // the next page as in the orphans-shortfall case.
        let candidate = n.saturating_sub(widows);
        if candidate >= page_start + orphans && candidate < i {
            force_break_before[candidate] = true;
            page_start = candidate;
            page += 1;
            cursor = 0.0;
            i = candidate;
        } else {
            force_break_before[page_start] = true;
            page += 1;
            cursor = 0.0;
            i = page_start;
        }
    }

    force_break_before
}

/// `b` does not fit on one page (or contains a forced break), so it is split and placed per
/// child (`items`, placed one at a time by `place_one`). After splitting, decoration
/// fragments are inserted to reproduce `b`'s own background and borders over each page's real
/// content extent.
///
/// `items` is either `LaidOutBox` (block children) or [`LineBox`] (inline lines).
/// `break_hints` is a callback returning, for each element (and its index),
/// `(is a forced break needed before it, is one needed after it)` (lines have no concept of
/// `break-before`/`break-after`, so the caller passes a callback indexing into an array
/// precomputed from `orphans`/`widows`).
///
/// `keep_with_next` returns, for an item that must not be parted from the next in-flow one
/// (`break-after: avoid` on it or `break-before: avoid` on the next), the absolute Y of the
/// bottom of what has to share its page (see [`keep_with_next_bottom`]); `None` otherwise.
/// When the item fits on the current page but that does not, the page is broken before the
/// item instead, as long as the two fit on a page together.
///
/// `is_float`/`item_margin_box_top` are callbacks for identifying out-of-flow elements
/// (`float`) among `items` (the `LineBox` side passes dummy implementations always returning
/// `false`/`0.0`; a line has no concept of a float). A float item does not change the shared
/// `cursor`; instead `place_one` is recursed into with a temporary cursor seeded from
/// `shift_reference` (the absolute-Y to within-page-Y conversion offset)
/// (`place_leaf`/`place_line`/`new_page` are left completely unchanged for this branch).
#[allow(clippy::too_many_arguments)]
/// Just the information needed to generate the decoration fragments, extracted from the container being split.
///
/// Because the children (`items`) are handed out by `&mut` while other fields of the same
/// box are still being read, the scalars are copied out first so the borrows do not conflict.
struct SplitContainer {
    node: Option<NodeId>,
    layout: Layout,
    has_visible_decoration: bool,
    /// The marker moves to the first fragment. `place_split` takes it and uses it.
    marker: Option<Box<LineBox>>,
    /// An `<a href>` box is a link area on every page it reaches, so each one gets a fragment.
    link: Option<Rc<str>>,
    /// The box has a `bookmark-level`, so its first fragment is kept to mark where it starts.
    bookmarked: bool,
    /// Whether content reaches below the box, whose decoration then ends before the content.
    content_overflows: bool,
    /// See [`FragmentationHints::clips`].
    clips: bool,
    /// See [`FragmentationHints::drawn_as_unit()`].
    drawn_as_unit: bool,
}

impl SplitContainer {
    /// Extract the scalar information from `b` (taking ownership of the marker).
    fn take_from(b: &mut LaidOutBox) -> Self {
        Self {
            node: b.node,
            layout: b.layout,
            has_visible_decoration: b.has_visible_decoration,
            marker: b.marker.take(),
            link: b.link.take(),
            bookmarked: b.fragmentation.bookmarked,
            content_overflows: visible_bottom(b) > border_box_bottom(b),
            clips: b.fragmentation.clips,
            drawn_as_unit: b.fragmentation.drawn_as_unit(),
        }
    }

    /// See [`enclose_content`].
    fn enclose_content(&self, content: Vec<LaidOutBox>) -> Vec<LaidOutBox> {
        enclose_content(self.drawn_as_unit, self.node, &self.layout, content)
    }

    /// The sum of the container's own top margin, border and padding.
    fn top_extra(&self) -> f32 {
        self.layout.margin.top + self.layout.border.top + self.layout.padding.top
    }
}

/// `content`, placed on a page the box (`node`, `layout`) itself does not reach, as it goes on
/// that page: enclosed in a fragment where the box's `opacity` or `transform` applies to it
/// (`drawn_as_unit`).
fn enclose_content(
    drawn_as_unit: bool,
    node: Option<NodeId>,
    layout: &Layout,
    content: Vec<LaidOutBox>,
) -> Vec<LaidOutBox> {
    if drawn_as_unit && !content.is_empty() {
        vec![content_only_fragment(node, layout, content)]
    } else {
        content
    }
}

/// The fragment of a box on a page only its content reaches (see [`UnitFragment::ContentOnly`]).
fn content_only_fragment(
    node: Option<NodeId>,
    layout: &Layout,
    content: Vec<LaidOutBox>,
) -> LaidOutBox {
    let (top, bottom) = extent_of(&content);
    LaidOutBox {
        node,
        layout: fragment_layout(layout, top, bottom, false, false),
        fragmentation: FragmentationHints::for_unit_fragment(UnitFragment::ContentOnly),
        has_visible_decoration: false,
        is_float: false,
        content: LaidOutContent::Blocks(content),
        marker: None,
        link: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn place_split<T>(
    container: &mut SplitContainer,
    items: &mut [T],
    page_height: f32,
    state: &mut PaginationState<'_>,
    cursor: &mut f32,
    break_hints: impl Fn(usize, &T) -> (bool, bool),
    keep_with_next: impl Fn(&[T], usize) -> Option<f32>,
    is_float: impl Fn(&T) -> bool,
    item_border_box: impl Fn(&T) -> Rect,
    item_extent: impl Fn(&T) -> (f32, f32),
    trailing_margin: impl Fn(&T) -> f32,
    place_one: impl Fn(&mut T, f32, &mut PaginationState<'_>, &mut f32),
) {
    // When not even the container's own top margin, border and padding fit in what is left
    // of the page, it starts on the next one rather than leaving its top border there alone.
    if *cursor + container.top_extra() >= page_height && current_page_has_content(state) {
        new_page(state, cursor);
    }
    let top_extra =
        container.top_extra() - truncated_top_margin(state, *cursor, container.layout.margin.top);

    // Reserve room for the container's own top margin, border and padding
    // before the first fragment (no adjustment is made for the extreme case
    // where that room alone exceeds what is left of the page).
    *cursor += top_extra;

    // How much to subtract from an absolute y (the coordinates layout produced)
    // to get an in-page one (`*cursor`). The first in-flow child of a container
    // starts at the container's own content top (`b.layout.content.y`), which is
    // therefore the initial value. It is derived again from where each item
    // actually landed, so that it follows along when a page break resets
    // `*cursor`.
    let mut shift_reference = container.layout.content.y - *cursor;

    // A `b` that paints neither a background nor a border needs no decoration
    // fragment at all. Then there is nothing to track in `segments` and no
    // reason to hold pages back in `PaginationState` (`enter_split` and
    // `exit_split` are not called). Undecorated containers (`<html>`, `<body>`
    // and most wrapper `<div>`s) take this fast path, which is what makes
    // streaming flush often.
    let needs_decoration = container.has_visible_decoration;
    // An outside marker (`list-style-position: outside`) is painted on the first
    // fragment, so a fragment is still needed even without decoration. Skipping
    // it would drop the marker of an `li` split across pages.
    let needs_fragments = needs_decoration
        || container.marker.is_some()
        || container.link.is_some()
        || container.bookmarked
        // The fragments carry the box's `opacity` and `transform` to its content.
        || container.drawn_as_unit;
    if needs_fragments {
        // Record the absolute index of the first page this container touches.
        state.enter_split();
    }
    let set_aside = if container.drawn_as_unit {
        state.set_aside_later_pages()
    } else {
        Vec::new()
    };

    struct Segment {
        page_index: usize,
        /// The first box on the page that is this container's own content. What a float filled
        /// the page with before the flow reached it comes first and is left out, so that the
        /// fragment's extent covers only the flow.
        start_index: usize,
        /// Where the decoration fragment is inserted. The background and borders paint under
        /// everything the container holds, floats included, so on a page the flow reached
        /// after a float had started it, this is before that float (index 0), not at
        /// `start_index`.
        insert_index: usize,
    }

    let first_float_end = state.inner.float_end_count;
    let mut current_page = state.current_index();
    let first_page = current_page;
    let first_index = state.get(first_page).boxes.len();
    let mut segments: Vec<Segment> = if needs_fragments {
        vec![Segment {
            page_index: current_page,
            start_index: state.get(current_page).boxes.len(),
            insert_index: state.get(current_page).boxes.len(),
        }]
    } else {
        Vec::new()
    };

    // Shared handling of a forced break (`break-before`/`break-after: always`):
    // start a new page and add the matching segment. `current_page` is updated
    // right here as well, so that a natural break from overflow is not counted
    // twice.
    let force_new_page = |state: &mut PaginationState<'_>,
                          cursor: &mut f32,
                          current_page: &mut usize,
                          segments: &mut Vec<Segment>,
                          forced: bool| {
        if forced {
            force_page(state, cursor);
        } else {
            new_page(state, cursor);
        }
        *current_page = state.current_index();
        if needs_fragments {
            segments.push(Segment {
                page_index: *current_page,
                start_index: state.flow_entry(*current_page).boxes,
                insert_index: 0,
            });
        }
    };

    // The flow may have moved on to a new page. Only a float placed earlier can have filled that
    // page before the flow reached it, and that is not part of this fragment.
    let follow_flow =
        |state: &PaginationState<'_>, current_page: &mut usize, segments: &mut Vec<Segment>| {
            let now_page = state.current_index();
            if needs_fragments {
                segments.extend((*current_page + 1..=now_page).map(|p| Segment {
                    page_index: p,
                    start_index: state.flow_entry(p).boxes,
                    insert_index: 0,
                }));
            }
            *current_page = now_page;
        };

    // Where the box itself ends when its content overflows it: `height` below `y` on the page
    // `page_index`, going on at the top of the next page where that one is too short. It is
    // measured from the last in-flow item that starts inside the box, since the items before
    // it may have moved it down.
    struct BoxEnd {
        page_index: usize,
        y: f32,
        height: f32,
    }
    let content_bottom = container.layout.content.y + container.layout.content.height;
    let mut box_end = BoxEnd {
        page_index: current_page,
        y: *cursor,
        height: container.layout.content.height,
    };
    let mut has_in_flow_item = false;

    let item_count = items.len();
    // Right after a forced break, `shift_reference` still belongs to the
    // previous page. The next item goes to the top of the new one, so it is
    // derived again before use.
    let mut forced_page_start = false;
    for i in 0..item_count {
        let keep_bottom = keep_with_next(items, i);
        let item = &mut items[i];
        let (breaks_before, breaks_after) = break_hints(i, item);
        // If nothing has actually been placed on the current page (including the
        // case where `cursor` has only moved by an ancestor's margin), breaking
        // would only produce an empty page, so do nothing.
        if breaks_before && current_page_has_content(state) {
            force_new_page(state, cursor, &mut current_page, &mut segments, true);
            forced_page_start = true;
        }

        // A float is placed with `shift_reference` too, so this comes before the split.
        if forced_page_start {
            shift_reference = item_extent(item).0 - *cursor;
            forced_page_start = false;
        }

        if is_float(item) {
            // A float takes no part in the flow, so it leaves the shared
            // `cursor` alone. Seeding a temporary cursor from `shift_reference`
            // makes the `shift = margin_box_top - *cursor` inside `place_one`
            // (that is, `place_box`) the same translation as the surrounding
            // flow, which puts the float at the right in-page position.
            //
            // Its pages run independently of the flow too: a float crossing a
            // page boundary must not carry the flow beside it onto the next page.
            let border_box = item_border_box(item);
            let (top, bottom) = item_extent(item);
            let position = (current_page, border_box.y - shift_reference);
            let below = state.below_floats(&border_box, position);
            let mut local_cursor = top - below.map_or(shift_reference, |(_, shift)| shift);
            let end_page = state.place_float(|state| {
                if let Some((page_index, _)) = below {
                    state.move_below_float(page_index);
                }
                place_one(item, page_height, state, &mut local_cursor);
            });
            let expected = bottom - shift_reference;
            state.record_float_end(&border_box, bottom, expected, (end_page, local_cursor));
        } else {
            // What was laid out below a float stays below it, wherever a page break moved its
            // end.
            let border_box = item_border_box(item);
            let position = (current_page, border_box.y - shift_reference);
            if let Some((page_index, shift)) = state.below_floats(&border_box, position) {
                state.move_below_float(page_index);
                follow_flow(state, &mut current_page, &mut segments);
                shift_reference = shift;
            }

            // Map the absolute coordinates layout produced straight into the
            // page. Stacking margin box heights instead would count margin boxes
            // that overlap through margin collapsing twice, reopening the very
            // space the collapse removed: a top margin hoisted out of a first
            // child is added once per ancestor level, and two collapsed sibling
            // margins are both added.
            // `break-after: avoid` (or `break-before: avoid` on the next item): the item fits
            // here, but the start of what follows it does not, so the two would be parted.
            // Move the item to the next page with it, unless the page holds nothing yet (the
            // break would gain nothing) or the two do not fit on a page together either.
            if let Some(keep_bottom) = keep_bottom {
                let (top, bottom) = item_extent(item);
                if bottom - trailing_margin(item) - shift_reference <= page_height
                    && keep_bottom - shift_reference > page_height
                    && keep_bottom - top <= page_height
                    && current_page_has_content(state)
                {
                    force_new_page(state, cursor, &mut current_page, &mut segments, false);
                    shift_reference = top - *cursor;
                }
            }
            // Nothing above the top of the page is painted, so stop at 0.
            *cursor = (item_extent(item).0 - shift_reference).max(0.0);
            let start_y = *cursor;
            // Only read when the pages are held back for the fragments (`enter_split`).
            let boxes_before = state.active().boxes.len();
            place_one(item, page_height, state, cursor);
            let item_top = item_extent(item).0;
            if needs_fragments
                && container.content_overflows
                && (!has_in_flow_item || item_top < content_bottom)
            {
                // An item that left nothing on the page it was to start on moved to the next.
                let moved = state.current_index() != current_page
                    && state.get(current_page).boxes.len() == boxes_before;
                box_end = BoxEnd {
                    page_index: current_page + usize::from(moved),
                    y: if moved { 0.0 } else { start_y },
                    height: (content_bottom - item_top).max(0.0),
                };
            }
            has_in_flow_item = true;
            // `place_one` may have broken the page, so derive the factor again
            // from the result: the in-page coordinate of the item's bottom.
            shift_reference = item_extent(item).1 - *cursor;

            follow_flow(state, &mut current_page, &mut segments);
        }

        // Break only when there is something left to place, so that no empty
        // page is created after the last item.
        if breaks_after && i + 1 < item_count {
            force_new_page(state, cursor, &mut current_page, &mut segments, true);
            forced_page_start = true;
        }
    }

    // The floats the box is tall enough to enclose end inside it, on the page they went on to.
    let position = (
        current_page,
        (content_bottom - shift_reference).max(*cursor),
    );
    if let Some((page_index, shift)) =
        state.below_own_floats(first_float_end, content_bottom, position)
    {
        state.move_below_float(page_index);
        follow_flow(state, &mut current_page, &mut segments);
        shift_reference = shift;
        *cursor = content_bottom - shift;
    }

    // Hand the caller (the following sibling) the container's own bottom
    // (margin box) in page coordinates. Merely adding `padding-bottom` and the
    // rest would count a `margin-bottom` collapsed with the last child twice, or
    // drop an explicit `height` larger than the content. The cursor is never
    // pulled back above the bottom of the last item placed, so that overflowing
    // content does not end up under a sibling.
    let container_bottom = container.layout.content.y
        + container.layout.content.height
        + container.layout.padding.bottom
        + container.layout.border.bottom
        + container.layout.margin.bottom;
    *cursor = (container_bottom - shift_reference).max(*cursor);

    if !needs_fragments {
        return;
    }

    // Where the flow left the container: the in-page bottom of its content box on the page
    // it ended on. An explicit `height` taller than the children is reserved below them.
    let end_page = current_page;
    let end_content_bottom = *cursor
        - container.layout.margin.bottom
        - container.layout.border.bottom
        - container.layout.padding.bottom;

    // Keep only the segments that actually received content (the first child
    // may have forced a break at the top of a page, for one, leaving the page
    // before it empty), or that the box passes on its way below a float.
    let passes_float =
        |s: &Segment| s.page_index != first_page && state.flow_entry(s.page_index).below_float;
    let mut valid: Vec<&Segment> = segments
        .iter()
        .filter(|s| state.get(s.page_index).boxes.len() > s.start_index || passes_float(s))
        .collect();

    // The background and borders of a box its content overflows end where the box does, not
    // where the content does.
    let mut box_bottom = None;
    if container.content_overflows {
        let last_page = valid.last().map_or(0, |s| s.page_index);
        while box_end.page_index < last_page
            && box_end.y + box_end.height > page_height + OVERFLOW_EPSILON
        {
            box_end.height -= (page_height - box_end.y).max(0.0);
            box_end.y = 0.0;
            box_end.page_index += 1;
        }
        let inside = valid
            .iter()
            .take_while(|s| s.page_index <= box_end.page_index)
            .count();
        valid.truncate(inside.max(1));
        box_bottom = Some((box_end.page_index, box_end.y + box_end.height));
    }

    let fragments: Vec<(usize, usize, LaidOutBox)> = valid
        .iter()
        .enumerate()
        .filter_map(|(i, seg)| {
            let is_first = i == 0;
            let is_last = i == valid.len() - 1;
            // An undecorated container only needs the first fragment, the one
            // carrying the marker; the rest would be empty boxes painting
            // nothing. A link needs them all, for its area on each page, and so does a box
            // whose fragments hold its content.
            if !needs_decoration
                && container.link.is_none()
                && !container.drawn_as_unit
                && !is_first
            {
                return None;
            }
            let end_index = state.get(seg.page_index).boxes.len();
            let (mut top, mut bottom) =
                extent_of(&state.get(seg.page_index).boxes[seg.start_index..end_index]);
            if passes_float(seg) {
                top = 0.0;
                bottom = bottom.max(0.0);
            }
            // The children alone leave out blank space the box still owns: a fragment that
            // continues on the next page runs to the page break, and the last one covers the
            // rest of its declared height.
            if !is_last {
                bottom = bottom.max(page_height);
            } else if let Some((_, box_bottom)) =
                box_bottom.filter(|&(page_index, _)| page_index == seg.page_index)
            {
                bottom = box_bottom;
            } else if seg.page_index == end_page {
                bottom = bottom.max(end_content_bottom);
            }
            let layout = fragment_layout(&container.layout, top, bottom, is_first, is_last);
            // The marker stays on `b`'s first fragment only, so that a box split
            // across pages does not paint it again on every later fragment. Its
            // coordinates are still the absolute ones from layout, so move them
            // into the fragment's in-page space, keeping the offset from the
            // container's content top.
            let marker = if is_first {
                container.marker.take().map(|mut marker| {
                    marker.rect.y -= container.layout.content.y - layout.content.y;
                    marker
                })
            } else {
                None
            };
            // A decoration-only fragment is never split again, so the fragmentation hints mean
            // nothing here (left at their default).
            let mut fragmentation = if container.drawn_as_unit {
                FragmentationHints::for_unit_fragment(UnitFragment::Box)
            } else {
                FragmentationHints::default()
            };
            fragmentation.clips = container.clips;
            fragmentation.set_content_overflows(container.content_overflows);
            let decoration = LaidOutBox {
                node: container.node,
                layout,
                fragmentation,
                // The box itself holds no children (`Blocks(Vec::new())`, until
                // `enclose_unit` gives a unit its content) and is never handed to
                // `place_split` again. A fragment made only to carry a marker paints
                // neither background nor border.
                has_visible_decoration: needs_decoration,
                // A decoration fragment is not itself a float: even when `b` is
                // one, the fragment travels with the rest of `place_split`'s loop
                // as part of the normal flow, so this has to stay `false`.
                is_float: false,
                content: LaidOutContent::Blocks(Vec::new()),
                marker,
                link: container.link.clone(),
            };
            Some((seg.page_index, seg.insert_index, decoration))
        })
        .collect();

    if container.drawn_as_unit {
        let fragments = fragments
            .into_iter()
            .map(|(page_index, _, fragment)| (page_index, fragment))
            .collect();
        state.enclose_unit(container, first_page, first_index, set_aside, fragments);
    } else {
        for (page_index, insert_index, decoration) in fragments {
            state
                .get_mut(page_index)
                .boxes
                .insert(insert_index, decoration);
            state.shift_flow_entry(page_index, insert_index);
        }
    }

    // Every decoration fragment of this container is in place, so drop the
    // record. If that made more pages flushable, they go to `on_flush` here.
    state.exit_split();
}

/// Find the vertical union extent, in within-page coordinates, of the descendants really
/// placed in `boxes` (the smallest top and largest bottom of their margin boxes). The content
/// inside a [`UnitFragment`] counts as well, since it can overflow the fragment.
fn extent_of(boxes: &[LaidOutBox]) -> (f32, f32) {
    let mut top = f32::INFINITY;
    let mut bottom = f32::NEG_INFINITY;
    for b in boxes {
        let box_top = margin_box_top(b);
        let box_bottom = box_top + b.layout.margin_box_height();
        top = top.min(box_top);
        bottom = bottom.max(box_bottom);
        if let (Some(_), false, LaidOutContent::Blocks(content)) = (
            b.fragmentation.unit_fragment(),
            b.fragmentation.clips,
            &b.content,
        ) {
            let (content_top, content_bottom) = extent_of(content);
            top = top.min(content_top);
            bottom = bottom.max(content_bottom);
        }
    }
    (top, bottom)
}

/// Assemble the [`Layout`] for drawing one fragment's worth of decoration (background and
/// borders) for the container `original`. `content_y`/`content_bottom` are that fragment's
/// content area extent (with `is_first`, the top is already settled at `content_y`; with
/// `is_last`, the bottom does not yet include `padding-bottom`/`border-bottom`).
///
/// `fragment` (into [`FragmentPosition`]) records the fragment's position, derived from
/// `is_first`/`is_last`. `border-radius` is taken straight from the computed style
/// (`Layout` holds only thicknesses), so the renderer ([`crate::pdf::document`]) uses this
/// information to decide "do not round the corners on a continuing fragment".
fn fragment_layout(
    original: &Layout,
    content_y: f32,
    content_bottom: f32,
    is_first: bool,
    is_last: bool,
) -> Layout {
    let top_border = if is_first { original.border.top } else { 0.0 };
    let bottom_border = if is_last { original.border.bottom } else { 0.0 };
    let top_padding = if is_first { original.padding.top } else { 0.0 };
    let bottom_padding = if is_last {
        original.padding.bottom
    } else {
        0.0
    };
    let fragment = match (is_first, is_last) {
        (true, true) => FragmentPosition::Whole,
        (true, false) => FragmentPosition::First,
        (false, true) => FragmentPosition::Last,
        (false, false) => FragmentPosition::Middle,
    };

    Layout {
        content: Rect {
            x: original.content.x,
            y: content_y,
            width: original.content.width,
            height: (content_bottom - content_y).max(0.0),
        },
        padding: EdgeSizes {
            top: top_padding,
            right: original.padding.right,
            bottom: bottom_padding,
            left: original.padding.left,
        },
        border: EdgeSizes {
            top: top_border,
            right: original.border.right,
            bottom: bottom_border,
            left: original.border.left,
        },
        margin: EdgeSizes::default(),
        fragment,
    }
}

fn place_line(line: &LineBox, page_height: f32, state: &mut PaginationState<'_>, cursor: &mut f32) {
    if *cursor > 0.0 && *cursor + line.rect.height > page_height {
        new_page(state, cursor);
    }

    let shift = line.rect.y - *cursor;
    let mut translated = line.clone();
    translated.rect.y -= shift;
    // The `display: inline-block` boxes in a line move with the line (moving only the line's
    // rect would strand the boxes at their original positions). `shift_box_y`'s `delta` is an
    // amount to subtract (`rect.y -= delta`), so the same movement as the line's
    // `rect.y -= shift` is achieved by passing `shift` through unchanged.
    for atomic in translated.atomics.iter_mut() {
        atomic.content = shift_box_y(&atomic.content, shift);
    }

    let fragment = LaidOutBox {
        node: None,
        layout: Layout {
            content: translated.rect,
            ..Layout::default()
        },
        // A synthesised wrapper box holding a single line, so it carries no fragmentation
        // hints (orphans/widows are decided per line by the caller, `place_split`).
        fragmentation: FragmentationHints::default(),
        has_visible_decoration: false,
        // A line box has no concept of a float.
        is_float: false,
        content: LaidOutContent::Inline(vec![translated]),
        // A single-line synthesised wrapper is never a list-item itself, so this is always
        // `None` (the original container's `marker` is carried by the decoration fragment above).
        marker: None,
        // Likewise, the container's link area is its decoration fragment's.
        link: None,
    };
    *cursor += line.rect.height;
    state.active_mut().boxes.push(fragment);
}

/// Whether [`place_box`] can split `b` instead of moving it whole to the next page.
fn can_be_split(b: &LaidOutBox, page_height: f32) -> bool {
    match &b.content {
        LaidOutContent::Blocks(children) => !children.is_empty(),
        LaidOutContent::Table(table) => !table.rows.is_empty(),
        LaidOutContent::Grid(grid) => {
            grid.rows.len() > 1
                || (unbroken_height(b) > page_height && single_row_overflows(grid, page_height))
        }
        LaidOutContent::Inline(lines) => lines.len() > 1,
        LaidOutContent::Flex(children) => !children.is_empty() && unbroken_height(b) > page_height,
        LaidOutContent::Image(_) => false,
    }
}

/// Move a box that will not be split further onto the page as-is.
///
/// The contents (`content`/`marker`) are taken by ownership. Cloning here would mean the
/// layout result and the pages existing at once, doubling the peak memory on a large
/// document. After the take, `b` becomes an empty `Blocks` and the caller never reads its
/// contents again (every path returns immediately afterwards).
fn place_leaf(b: &mut LaidOutBox, state: &mut PaginationState<'_>, cursor: &mut f32) {
    let truncated = truncated_top_margin(state, *cursor, b.layout.margin.top);
    let shift = margin_box_top(b) + truncated - *cursor;
    let height = b.layout.margin_box_height() - truncated;

    let mut translated = LaidOutBox {
        node: b.node,
        layout: b.layout,
        fragmentation: b.fragmentation,
        has_visible_decoration: b.has_visible_decoration,
        is_float: false,
        content: std::mem::replace(&mut b.content, LaidOutContent::Blocks(Vec::new())),
        marker: b.marker.take(),
        link: b.link.take(),
    };
    shift_box_y_in_place(&mut translated, shift);

    *cursor += height;
    state.active_mut().boxes.push(translated);
}

/// Start a new page at an unforced break: one taken because content did not fit, or moved by
/// `break-*: avoid`. A forced break goes through [`force_page`] instead.
fn new_page(state: &mut PaginationState<'_>, cursor: &mut f32) {
    state.inner.unforced_page_start = true;
    state.advance_page();
    // When the call stack holds only containers with no decoration (which never call
    // `enter_split`/`exit_split`), no flush ever happens via `exit_split`, so the flush check
    // also runs here whenever a new page starts. That gives the finest streaming granularity:
    // in a structure with no decoration, a page is flushed the moment it is settled.

    state.try_flush();
    *cursor = 0.0;
}

/// Start a new page at a forced break (`break-before`/`break-after: always`). The margin after
/// it is kept, as CSS Fragmentation 3 section 5.2 says and Chrome does.
fn force_page(state: &mut PaginationState<'_>, cursor: &mut f32) {
    new_page(state, cursor);
    state.inner.unforced_page_start = false;
}

/// How much of a top margin `margin_top`, about to be placed at `cursor`, is truncated: all of
/// it when it would sit at the top of a page the flow reached through an unforced break with
/// nothing placed on it yet, since margins adjoining an unforced break are truncated (CSS
/// Fragmentation 3 section 5.2), and none otherwise. A margin at the top of the first page,
/// or after a forced break, is kept.
fn truncated_top_margin(state: &PaginationState<'_>, cursor: f32, margin_top: f32) -> f32 {
    if state.inner.unforced_page_start
        && cursor <= 0.0
        && margin_top > 0.0
        && !current_page_has_content(state)
    {
        margin_top
    } else {
        0.0
    }
}

/// Whether even one box has actually been placed on the current page. `cursor` may already
/// have advanced by an ancestor's margin, border or padding (so `cursor > 0.0` is possible
/// with nothing drawn yet), so this, rather than `cursor`, is what decides "is a forced break
/// really a meaningful move (that is, does it avoid discarding the current page while empty)".
///
/// What a float put on the page before the flow reached it does not count, unless the flow goes
/// on below it.
fn current_page_has_content(state: &PaginationState<'_>) -> bool {
    let entry = state.flow_entry(state.current_index());
    entry.below_float || state.active().boxes.len() > entry.boxes
}

/// [`current_page_has_content`], also counting what is above a table cell paginated on its own:
/// a break there leaves no page empty, though nothing has been placed in the cell yet.
fn current_page_is_occupied(state: &PaginationState<'_>) -> bool {
    current_page_has_content(state)
        || (state.inner.starts_below_content && state.current_index() == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts::Font;
    use crate::html::{self, Dom, NodeData};
    use crate::layout::block::layout_document_from;
    use crate::layout::box_tree::build_box_for_element;
    use crate::style::{compute_styles, parse_stylesheet, user_agent_stylesheet, Stylesheet};

    const TEST_FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

    fn test_fonts() -> FontCollection {
        FontCollection::new(vec![
            Font::load(TEST_FONT_PATH).expect("should load bundled test font")
        ])
    }

    fn find_all(dom: &Dom, id: NodeId, tag: &str, out: &mut Vec<NodeId>) {
        if let NodeData::Element { name, .. } = &dom.node(id).data {
            if &*name.local == tag {
                out.push(id);
            }
        }
        for child in dom.children(id) {
            find_all(dom, child, tag, out);
        }
    }

    fn box_contains_node(b: &LaidOutBox, target: NodeId) -> bool {
        if b.node == Some(target) {
            return true;
        }
        if let LaidOutContent::Blocks(children) = &b.content {
            return children
                .iter()
                .any(|child| box_contains_node(child, target));
        }
        false
    }

    /// Recursively check that the boxes on a page stay within the page height (allowing a
    /// small tolerance).
    fn assert_within_page(b: &LaidOutBox, page_height: f32) {
        let top = margin_box_top(b);
        assert!(top >= -0.01, "box top {top} should not be negative");
        assert!(
            top + b.layout.margin_box_height() <= page_height + 0.01,
            "box bottom should not exceed page height {page_height}"
        );
        if let LaidOutContent::Blocks(children) = &b.content {
            for child in children {
                assert_within_page(child, page_height);
            }
        }
    }

    #[test]
    fn page_settings_computes_content_area() {
        let settings = PageSettings::default();
        assert_eq!(
            settings.content_width(),
            settings.size.width - settings.margin.left - settings.margin.right
        );
        assert_eq!(
            settings.content_height(),
            settings.size.height - settings.margin.top - settings.margin.bottom
        );
    }

    #[test]
    fn short_document_fits_on_a_single_page_and_keeps_structure() {
        let dom = html::parse(br#"<p>hello</p>"#);
        let ua = user_agent_stylesheet();
        let author = Stylesheet::default();
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert_eq!(pages.len(), 1);

        // No split occurs, so the original structure including the anonymous root (node: None) should be intact.
        let mut htmls = Vec::new();
        find_all(&dom, dom.document(), "html", &mut htmls);
        assert_eq!(pages[0].boxes.len(), 1);
        assert_eq!(pages[0].boxes[0].node, None);
        assert!(box_contains_node(&pages[0].boxes[0], htmls[0]));
        // An unsplit box is `Whole` (border-radius may apply to every corner).
        assert_eq!(pages[0].boxes[0].layout.fragment, FragmentPosition::Whole);
    }

    #[test]
    fn tall_content_distributes_across_multiple_pages_without_losing_items() {
        let mut html_src = String::from("<div>");
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".item { height: 100px; margin: 0; }");
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert!(
            pages.len() > 1,
            "20 items of 100px should overflow a single page"
        );

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        assert_eq!(ps.len(), 20);
        for &p_id in &ps {
            let found_on_some_page = pages
                .iter()
                .any(|page| page.boxes.iter().any(|b| box_contains_node(b, p_id)));
            assert!(
                found_on_some_page,
                "p {p_id:?} should be placed on some page"
            );
        }

        for page in &pages {
            for b in &page.boxes {
                assert_within_page(b, settings.content_height());
            }
        }
    }

    #[test]
    fn float_taller_than_a_page_splits_across_pages_without_losing_items() {
        let mut html_src = String::from(r#"<div><div class="f">"#);
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div></div>");
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            "body { margin: 0; } \
             .f { float: left; width: 100px; } \
             .item { height: 100px; margin: 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert!(
            pages.len() > 1,
            "a float containing 20 items of 100px should overflow a single page \
             (a float is allowed to cross a page boundary)"
        );

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        assert_eq!(ps.len(), 20);
        for &p_id in &ps {
            let found_on_some_page = pages
                .iter()
                .any(|page| page.boxes.iter().any(|b| box_contains_node(b, p_id)));
            assert!(
                found_on_some_page,
                "p {p_id:?} inside the float should be placed on some page"
            );
        }

        for page in &pages {
            for b in &page.boxes {
                assert_within_page(b, settings.content_height());
            }
        }
    }

    #[test]
    fn float_is_translated_to_page_relative_coordinates_consistently_with_siblings() {
        let dom = html::parse(br#"<div><div class="a">a</div><div class="f">F</div></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            "body { margin: 0; } \
             .a { height: 50px; margin: 0; } \
             .f { float: left; width: 30px; height: 20px; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert_eq!(pages.len(), 1);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);

        fn find_box(b: &LaidOutBox, target: NodeId) -> Option<&LaidOutBox> {
            if b.node == Some(target) {
                return Some(b);
            }
            if let LaidOutContent::Blocks(children) = &b.content {
                for child in children {
                    if let Some(found) = find_box(child, target) {
                        return Some(found);
                    }
                }
            }
            None
        }

        let float_box = pages[0]
            .boxes
            .iter()
            .find_map(|b| find_box(b, divs[2]))
            .expect("float box not found on the page");

        // On the block.rs side a float is placed at the `cursor_y`=50 the previous sibling `a`
        // (height:50px) advanced the normal flow to (that is, right after `a`), a float starting
        // from the cursor_y where it was found in DOM order. No page break has happened, so
        // this absolute Y should carry over as the within-page Y
        // (if shift_reference works, the float's position does not shift).
        assert_eq!(float_box.layout.content.y, 50.0);
    }

    #[test]
    fn long_paragraph_splits_across_pages_by_line() {
        let words: Vec<String> = (0..1000).map(|i| format!("word{i}")).collect();
        let html_src = format!("<p>{}</p>", words.join(" "));
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = Stylesheet::default();
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert!(
            pages.len() > 1,
            "1000 words should wrap into more lines than fit on one page"
        );

        let total_lines: usize = pages
            .iter()
            .flat_map(|page| &page.boxes)
            .filter_map(|b| match &b.content {
                LaidOutContent::Inline(lines) => Some(lines.len()),
                _ => None,
            })
            .sum();
        assert!(
            total_lines > 20,
            "1000 words should wrap into many lines total, got {total_lines}"
        );
        assert!(
            pages[0].boxes.len() > 1,
            "first page should hold multiple line fragments, got {}",
            pages[0].boxes.len()
        );
    }

    /// Find, among `page.boxes`, one whose node is `target` and whose content is
    /// `LaidOutContent::Blocks(vec![])` (that is, a decoration-only fragment).
    fn find_decoration_fragment(page: &Page, target: NodeId) -> Option<&LaidOutBox> {
        page.boxes.iter().find(|b| {
            b.node == Some(target)
                && matches!(&b.content, LaidOutContent::Blocks(c) if c.is_empty())
        })
    }

    #[test]
    fn split_container_gets_a_decoration_fragment_on_every_page_it_spans() {
        let mut html_src = String::from(r#"<div class="wrapper">"#);
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".wrapper { border: 2px solid black; padding: 5px; margin: 0; } \
             .item { height: 100px; margin: 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert!(
            pages.len() >= 3,
            "expected the wrapper to span at least 3 pages, got {}",
            pages.len()
        );

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let wrapper = divs[0];

        // Every page should carry a decoration fragment for the wrapper
        // (checking that the background and borders survive across pages).
        let decorations: Vec<&LaidOutBox> = pages
            .iter()
            .map(|page| {
                find_decoration_fragment(page, wrapper)
                    .expect("every page the wrapper spans should carry a decoration fragment")
            })
            .collect();

        // Only the first fragment has the top border and padding.
        assert_eq!(decorations[0].layout.border.top, 2.0);
        assert_eq!(decorations[0].layout.padding.top, 5.0);
        assert_eq!(decorations[0].layout.fragment, FragmentPosition::First);
        // Only the last fragment has the bottom border and padding.
        let last = decorations.last().unwrap();
        assert_eq!(last.layout.border.bottom, 2.0);
        assert_eq!(last.layout.padding.bottom, 5.0);
        assert_eq!(last.layout.fragment, FragmentPosition::Last);
        // A middle fragment is `Middle` (used to suppress border-radius rounding).
        for decoration in &decorations[1..decorations.len() - 1] {
            assert_eq!(decoration.layout.fragment, FragmentPosition::Middle);
        }

        // The left and right borders and padding apply to every fragment.
        for decoration in &decorations {
            assert_eq!(decoration.layout.border.left, 2.0);
            assert_eq!(decoration.layout.padding.left, 5.0);
            assert!(decoration.layout.content.height > 0.0);
        }

        // A middle fragment (neither first nor last) has no top or bottom border or padding.
        for decoration in &decorations[1..decorations.len() - 1] {
            assert_eq!(decoration.layout.border.top, 0.0);
            assert_eq!(decoration.layout.border.bottom, 0.0);
            assert_eq!(decoration.layout.padding.top, 0.0);
            assert_eq!(decoration.layout.padding.bottom, 0.0);
        }

        // Every one of the <p>s inside should still be found (a regression check that adding
        // decoration fragments has no side effect on the existing child placement logic).
        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        for &p_id in &ps {
            let found = pages
                .iter()
                .any(|page| page.boxes.iter().any(|b| box_contains_node(b, p_id)));
            assert!(found, "p {p_id:?} should still be placed on some page");
        }
    }

    #[test]
    fn split_container_without_visible_decoration_gets_no_decoration_fragment() {
        // A container with neither a background colour nor borders generates no decoration fragment at all
        let mut html_src = String::from("<div>");
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".item { height: 100px; margin: 0; }");
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert!(
            pages.len() > 1,
            "expected the wrapper to span multiple pages"
        );

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let wrapper = divs[0];

        for page in &pages {
            assert!(
                find_decoration_fragment(page, wrapper).is_none(),
                "a wrapper without background/border should not get a decoration fragment"
            );
        }
    }

    /// Whether the page holds a box whose node is `target` and that carries real content
    /// (rather than being a decoration-only fragment).
    fn page_contains_content(page: &Page, target: NodeId) -> bool {
        page.boxes.iter().any(|b| box_contains_node(b, target))
    }

    #[test]
    fn break_before_always_forces_a_new_page_even_though_both_fit_on_one_page() {
        let dom = html::parse(br#"<div><p class="a">A</p><p class="b">B</p></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".a { height: 50px; margin: 0; } \
             .b { height: 50px; margin: 0; break-before: always; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert_eq!(
            pages.len(),
            2,
            "break-before: always should force a new page even though both \
             paragraphs easily fit on a single page"
        );

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        let (a, b) = (ps[0], ps[1]);

        assert!(page_contains_content(&pages[0], a));
        assert!(!page_contains_content(&pages[0], b));
        assert!(page_contains_content(&pages[1], b));
        assert!(!page_contains_content(&pages[1], a));
    }

    #[test]
    fn break_before_always_on_the_first_element_does_not_create_a_blank_leading_page() {
        let dom = html::parse(br#"<p class="a">A</p>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".a { height: 50px; margin: 0; break-before: always; }");
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert_eq!(
            pages.len(),
            1,
            "break-before: always on the very first element of the document \
             should not produce a blank leading page"
        );
    }

    #[test]
    fn break_after_always_forces_a_new_page_before_the_next_sibling() {
        let dom = html::parse(br#"<div><p class="a">A</p><p class="b">B</p></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".a { height: 50px; margin: 0; break-after: always; } \
             .b { height: 50px; margin: 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert_eq!(pages.len(), 2);

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        let (a, b) = (ps[0], ps[1]);

        assert!(page_contains_content(&pages[0], a));
        assert!(page_contains_content(&pages[1], b));
        assert!(!page_contains_content(&pages[0], b));
    }

    #[test]
    fn break_after_always_on_the_last_element_does_not_create_a_trailing_blank_page() {
        let dom = html::parse(br#"<p class="a">A</p>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".a { height: 50px; margin: 0; break-after: always; }");
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert_eq!(
            pages.len(),
            1,
            "break-after: always on the very last element should not produce \
             a trailing blank page"
        );
    }

    #[test]
    fn nested_break_before_is_honored_even_when_the_whole_subtree_fits_on_one_page() {
        // The wrapper div's contents add up to very little (against the default page height)
        // and could take the "place it as a single leaf" fast path. Even so, the b inside has
        // `break-before: always` and it must not be missed.
        let dom = html::parse(br#"<div><p class="a">A</p><p class="b">B</p></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".a { height: 10px; margin: 0; } \
             .b { height: 10px; margin: 0; break-before: always; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert_eq!(pages.len(), 2);

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        assert!(page_contains_content(&pages[0], ps[0]));
        assert!(page_contains_content(&pages[1], ps[1]));
    }

    #[test]
    fn break_inside_avoid_moves_the_whole_block_to_the_next_page_instead_of_splitting() {
        let settings = PageSettings::default();
        // Use filler to make the height left on the page smaller than the wrapper's total
        // height (400px), while the wrapper alone still fits a blank page whole.
        let filler_height = settings.content_height() - 200.0;
        let html_src = r#"<div class="filler"></div>
               <div class="wrapper">
                   <p class="a">A</p><p class="b">B</p><p class="c">C</p><p class="d">D</p>
               </div>"#;
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(&format!(
            ".filler {{ height: {filler_height}px; margin: 0; }} \
             .wrapper {{ break-inside: avoid; margin: 0; }} \
             .a, .b, .c, .d {{ height: 100px; margin: 0; }}"
        ));
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert_eq!(
            pages.len(),
            2,
            "the wrapper should move to a fresh second page instead of splitting"
        );

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        for &p in &ps {
            assert!(
                page_contains_content(&pages[1], p),
                "all paragraphs of the avoid-split wrapper should land on page 2"
            );
            assert!(!page_contains_content(&pages[0], p));
        }
    }

    /// Paginates `body` under `css` on the default page, after a filler that leaves `room` px
    /// of the first page free.
    fn paginate_after_filler(room: f32, body: &str, css: &str) -> (Dom, Vec<Page>) {
        let settings = PageSettings::default();
        let filler_height = settings.content_height() - room;
        let dom = html::parse(format!(r#"<div class="filler"></div>{body}"#).as_bytes());
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(&format!(
            ".filler {{ height: {filler_height}px; margin: 0; }} \
             h2, p, table {{ margin: 0; }} h2 {{ height: 40px; }} p {{ height: 100px; }} {css}"
        ));
        let styles = compute_styles(&dom, &ua, &author);
        let pages = paginate_document(&dom, &styles, &test_fonts(), &settings);
        (dom, pages)
    }

    /// The index of the page each `tag` element is placed on.
    fn pages_of(dom: &Dom, pages: &[Page], tag: &str) -> Vec<usize> {
        let mut nodes = Vec::new();
        find_all(dom, dom.document(), tag, &mut nodes);
        nodes
            .iter()
            .map(|&node| {
                pages
                    .iter()
                    .position(|page| page_contains_content(page, node))
                    .expect("every element is placed on a page")
            })
            .collect()
    }

    #[test]
    fn break_after_avoid_moves_a_heading_the_next_block_does_not_fit_under() {
        let (dom, pages) = paginate_after_filler(
            60.0,
            "<section><h2>Heading</h2><p>Body</p></section>",
            "h2 { break-after: avoid; }",
        );
        assert_eq!(pages_of(&dom, &pages, "h2"), vec![1]);
        assert_eq!(pages_of(&dom, &pages, "p"), vec![1]);
    }

    #[test]
    fn a_heading_without_break_after_avoid_stays_at_the_foot_of_the_page() {
        let (dom, pages) =
            paginate_after_filler(60.0, "<section><h2>Heading</h2><p>Body</p></section>", "");
        assert_eq!(pages_of(&dom, &pages, "h2"), vec![0]);
        assert_eq!(pages_of(&dom, &pages, "p"), vec![1]);
    }

    #[test]
    fn break_after_avoid_keeps_a_heading_in_place_when_the_next_block_fits_under_it() {
        let (dom, pages) = paginate_after_filler(
            200.0,
            "<section><h2>Heading</h2><p>Body</p><p>More</p></section>",
            "h2 { break-after: avoid; }",
        );
        assert_eq!(pages_of(&dom, &pages, "h2"), vec![0]);
        assert_eq!(pages_of(&dom, &pages, "p"), vec![0, 1]);
    }

    #[test]
    fn break_before_avoid_on_the_next_block_moves_the_heading_too() {
        let (dom, pages) = paginate_after_filler(
            60.0,
            "<section><h2>Heading</h2><p>Body</p></section>",
            "p { break-before: avoid; }",
        );
        assert_eq!(pages_of(&dom, &pages, "h2"), vec![1]);
    }

    #[test]
    fn break_after_avoid_moves_stacked_headings_together() {
        // A list heading, then a nested item heading, then the item's body: there is room
        // for both headings but not the body, so both move with it.
        let (dom, pages) = paginate_after_filler(
            100.0,
            "<section><h2>List</h2><div><div><h2>Item</h2><p>Body</p></div></div></section>",
            "h2 { break-after: avoid; } div { margin: 0; }",
        );
        assert_eq!(pages_of(&dom, &pages, "h2"), vec![1, 1]);
        assert_eq!(pages_of(&dom, &pages, "p"), vec![1]);
    }

    #[test]
    fn break_after_avoid_keeps_a_heading_with_the_first_row_of_a_table() {
        let mut rows = String::new();
        for i in 0..20 {
            rows.push_str(&format!("<tr><td>row {i}</td></tr>"));
        }
        let (dom, pages) = paginate_after_filler(
            60.0,
            &format!("<section><h2>Heading</h2><table>{rows}</table></section>"),
            "h2 { break-after: avoid; } td { height: 30px; padding: 0; }",
        );
        assert_eq!(pages_of(&dom, &pages, "h2"), vec![1]);
        // The table starts on the page the heading moved to (its first row is there).
        assert_eq!(pages_of(&dom, &pages, "table"), vec![1]);
    }

    #[test]
    fn break_after_avoid_gives_up_when_the_heading_and_the_next_block_do_not_fit_a_page() {
        let settings = PageSettings::default();
        let tall = settings.content_height();
        let (dom, pages) = paginate_after_filler(
            60.0,
            "<section><h2>Heading</h2><p>Body</p></section>",
            &format!("h2 {{ break-after: avoid; }} p {{ height: {tall}px; }}"),
        );
        assert_eq!(pages_of(&dom, &pages, "h2"), vec![0]);
    }

    #[test]
    fn break_inside_avoid_still_splits_when_the_element_is_taller_than_a_full_page() {
        // avoid means "do not split if possible", so something too large for one page has to
        // be split as usual on a best-effort basis.
        let settings = PageSettings::default();
        let mut html_src = String::from(r#"<div class="wrapper">"#);
        for i in 0..30 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".wrapper { break-inside: avoid; margin: 0; } \
             .item { height: 100px; margin: 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert!(
            pages.len() > 2,
            "a wrapper taller than a full page must still be split across pages \
             despite break-inside: avoid, got {} pages",
            pages.len()
        );
    }

    /// Measure how a paragraph of `word_count` words breaks into lines at an explicit `width`
    /// (px): the line count, and that the line heights are uniform. The orphans/widows tests
    /// work back from that uniform line height to the `filler` height, to aim at a specific
    /// natural break point within the page. The tests themselves give the paragraph under test
    /// the same `width: {width}px; margin: 0;`, so the value measured here carries over
    /// (the paragraph's `width` being explicit, the containing width itself does not affect
    /// the wrapping).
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

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        let lines = find_inline_lines(&laid, ps[0]).expect("expected inline content");
        let height = lines[0].rect.height;
        assert!(
            lines.iter().all(|l| (l.rect.height - height).abs() < 0.01),
            "this test relies on every wrapped line having the same height"
        );
        (lines.len(), height)
    }

    fn find_inline_lines(b: &LaidOutBox, target: NodeId) -> Option<&Vec<LineBox>> {
        if b.node == Some(target) {
            if let LaidOutContent::Inline(lines) = &b.content {
                return Some(lines);
            }
        }
        match &b.content {
            LaidOutContent::Blocks(children) => {
                children.iter().find_map(|c| find_inline_lines(c, target))
            }
            _ => None,
        }
    }

    /// A line fragment after pagination (the anonymous wrapper `place_line` creates) does not
    /// carry the original paragraph's NodeId, so the lines on a page are simply totalled
    /// rather than filtered by node (the DOM in this test has no element with inline content
    /// other than the paragraph under test, so the total matches its line count).
    fn count_inline_lines(b: &LaidOutBox) -> usize {
        match &b.content {
            LaidOutContent::Inline(lines) => lines.len(),
            LaidOutContent::Blocks(children) => children.iter().map(count_inline_lines).sum(),
            LaidOutContent::Table(_)
            | LaidOutContent::Flex(_)
            | LaidOutContent::Grid(_)
            | LaidOutContent::Image(_) => 0,
        }
    }

    fn lines_on_page(page: &Page) -> usize {
        page.boxes.iter().map(count_inline_lines).sum()
    }

    #[test]
    fn orphans_defers_the_whole_paragraph_when_too_few_lines_would_fit() {
        let word_count = 60;
        let width = 200.0;
        let (n, line_height) = measure_paragraph_lines(word_count, width);
        assert!(n >= 4, "expected several wrapped lines, got {n}");

        let settings = PageSettings::default();
        let orphans = 3usize;
        let widows = 1usize;
        // Use filler to leave exactly one line plus half a line of page height
        // (so naturally only one line fits, which cannot satisfy orphans=3).
        let target_fit = 1usize;
        let desired_remaining = (target_fit as f32 + 0.5) * line_height;
        let filler_height = settings.content_height() - 8.0 - desired_remaining;

        let words: Vec<String> = (0..word_count).map(|i| format!("word{i}")).collect();
        let full_html = format!(
            r#"<div class="filler"></div><p class="target">{}</p>"#,
            words.join(" ")
        );
        let dom = html::parse(full_html.as_bytes());
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(&format!(
            ".filler {{ height: {filler_height}px; margin: 0; }} \
             .target {{ width: {width}px; margin: 0; orphans: {orphans}; widows: {widows}; }}"
        ));
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert_eq!(
            pages.len(),
            2,
            "the paragraph should move entirely to a second page"
        );

        assert_eq!(
            lines_on_page(&pages[0]),
            0,
            "orphans: {orphans} should prevent leaving only {target_fit} line(s) behind"
        );
        assert_eq!(lines_on_page(&pages[1]), n);
    }

    #[test]
    fn widows_pulls_lines_forward_to_avoid_stranding_too_few_on_the_next_page() {
        let word_count = 60;
        let width = 200.0;
        let (n, line_height) = measure_paragraph_lines(word_count, width);
        assert!(n >= 8, "expected several wrapped lines, got {n}");

        let settings = PageSettings::default();
        let orphans = 1usize;
        let widows = 3usize;
        // At the natural break point (n - 1) lines fit on this page and only one is left for
        // the next (which cannot satisfy widows=3).
        let target_fit = n - 1;
        let desired_remaining = (target_fit as f32 + 0.5) * line_height;
        let filler_height = settings.content_height() - 8.0 - desired_remaining;

        let words: Vec<String> = (0..word_count).map(|i| format!("word{i}")).collect();
        let full_html = format!(
            r#"<div class="filler"></div><p class="target">{}</p>"#,
            words.join(" ")
        );
        let dom = html::parse(full_html.as_bytes());
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(&format!(
            ".filler {{ height: {filler_height}px; margin: 0; }} \
             .target {{ width: {width}px; margin: 0; orphans: {orphans}; widows: {widows}; }}"
        ));
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert_eq!(pages.len(), 2);

        let on_page_2 = lines_on_page(&pages[1]);
        assert!(
            on_page_2 >= widows,
            "widows: {widows} should keep at least that many lines together on page 2, got {on_page_2}"
        );
        assert_eq!(lines_on_page(&pages[0]) + on_page_2, n);
    }

    #[test]
    fn paragraph_shorter_than_orphans_plus_widows_is_never_split() {
        let word_count = 3;
        // Make the width extremely narrow so each word is its own line (giving three lines).
        let width = 10.0;
        let (n, line_height) = measure_paragraph_lines(word_count, width);
        assert_eq!(n, 3, "expected each word to wrap onto its own line");

        let settings = PageSettings::default();
        // orphans+widows (4) > n (3), so no break point can satisfy both.
        let orphans = 2usize;
        let widows = 2usize;
        let target_fit = 2usize;
        let desired_remaining = (target_fit as f32 + 0.5) * line_height;
        let filler_height = settings.content_height() - 8.0 - desired_remaining;

        let words: Vec<String> = (0..word_count).map(|i| format!("word{i}")).collect();
        let full_html = format!(
            r#"<div class="filler"></div><p class="target">{}</p>"#,
            words.join(" ")
        );
        let dom = html::parse(full_html.as_bytes());
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(&format!(
            ".filler {{ height: {filler_height}px; margin: 0; }} \
             .target {{ width: {width}px; margin: 0; orphans: {orphans}; widows: {widows}; }}"
        ));
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert_eq!(pages.len(), 2);

        assert_eq!(
            lines_on_page(&pages[0]),
            0,
            "a paragraph shorter than orphans + widows should never be split"
        );
        assert_eq!(lines_on_page(&pages[1]), n);
    }

    /// A test helper that calls [`PaginationState`] and [`place_box`] directly and reports how
    /// many pages are left in the buffer before `finish()` is called.
    fn unflushed_buffer_len_after_place_box(laid_out: &LaidOutBox, page_height: f32) -> usize {
        let mut buffer = PaginationBuffer::new();
        let mut on_page = |_page: Page| {};
        let mut state = PaginationState::new(&mut buffer, &mut on_page);
        let mut cursor = 0.0f32;
        place_box(&mut laid_out.clone(), page_height, &mut state, &mut cursor);
        buffer.buffer.len()
    }

    #[test]
    fn streaming_flushes_undecorated_content_incrementally_not_all_at_finish() {
        // A structure of nothing but containers with no decoration (background colour or borders).
        let mut html_src = String::from("<div>");
        for i in 0..60 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".item { height: 100px; margin: 0; }");
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let tree = build_box_tree(&dom, &styles);
        let mut laid_out = layout_document(&tree, &styles, &fonts, settings.content_width());
        let page_height = settings.content_height();

        let total_pages = paginate(&mut laid_out, page_height).len();
        assert!(
            total_pages >= 5,
            "expected several pages, got {total_pages}"
        );

        // A container with no decoration never calls `place_split`'s enter_split/exit_split,
        // so `PaginationState::try_flush` fires on the spot at every `new_page` and the
        // previous page is flushed immediately (see the module docs and
        // `has_visible_decoration`). So even once the top-level `place_box` call is complete
        // (with `finish()` not yet called), the buffer should hold only "the last page, still
        // being written". An implementation that flushed every page at the end would give
        // `total_pages` here.

        assert_eq!(
            unflushed_buffer_len_after_place_box(&laid_out, page_height),
            1,
            "pages should already be flushed incrementally before finish() is even called"
        );
    }

    #[test]
    fn streaming_still_flushes_down_to_one_page_when_a_decorated_wrapper_spans_many_pages() {
        // Even where a wrapper with a background and borders crosses pages, once the top-level
        // `place_box` call is complete that wrapper's `place_split` must have run through to
        // its own exit_split (`place_split` finishes its work, then calls `exit_split` and
        // returns). So decoration or not, the invariant holds that only the last page remains
        // in the buffer once `place_box` is complete.

        let mut html_src = String::from(r#"<div class="wrapper">"#);
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".wrapper { border: 2px solid black; padding: 5px; margin: 0; } \
             .item { height: 100px; margin: 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let tree = build_box_tree(&dom, &styles);
        let mut laid_out = layout_document(&tree, &styles, &fonts, settings.content_width());
        let page_height = settings.content_height();

        let total_pages = paginate(&mut laid_out, page_height).len();
        assert!(
            total_pages >= 3,
            "expected the wrapper to span multiple pages, got {total_pages}"
        );

        assert_eq!(
            unflushed_buffer_len_after_place_box(&laid_out, page_height),
            1,
            "even a decorated wrapper should be fully resolved (and its earlier pages \
             flushed) by the time the top-level place_box call returns"
        );
    }

    #[test]
    fn paginate_streaming_matches_the_batched_version_for_a_decorated_spanning_wrapper() {
        // A correctness check on whether `PaginationState`'s flush decision (see the module
        // docs) is safe: in the most delicate case involving decoration fragments being
        // (`split_container_gets_a_decoration_fragment_on_every_page_it_spans`
        // written back), confirm that the streaming and batch versions return exactly the same
        // result. Flushing too early would either panic (the page a decoration fragment goes
        // on having already been flushed) or lose the insertion altogether.
        let mut html_src = String::from(r#"<div class="wrapper">"#);
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".wrapper { border: 2px solid black; padding: 5px; margin: 0; } \
             .item { height: 100px; margin: 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let tree = build_box_tree(&dom, &styles);
        let mut laid_out = layout_document(&tree, &styles, &fonts, settings.content_width());
        let page_height = settings.content_height();

        let batched = paginate(&mut laid_out, page_height);
        let mut streamed = Vec::new();
        paginate_streaming(&mut laid_out, page_height, &mut |page| streamed.push(page));

        assert_eq!(batched.len(), streamed.len());
        assert!(batched.len() >= 3);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let wrapper = divs[0];

        for (b_page, s_page) in batched.iter().zip(streamed.iter()) {
            assert_eq!(b_page.boxes.len(), s_page.boxes.len());

            let b_dec = find_decoration_fragment(b_page, wrapper);
            let s_dec = find_decoration_fragment(s_page, wrapper);
            assert_eq!(
                b_dec.map(|d| d.layout.fragment),
                s_dec.map(|d| d.layout.fragment)
            );
            assert_eq!(
                b_dec.map(|d| d.layout.border.top),
                s_dec.map(|d| d.layout.border.top)
            );
            assert_eq!(
                b_dec.map(|d| d.layout.border.bottom),
                s_dec.map(|d| d.layout.border.bottom)
            );
            assert_eq!(
                b_dec.map(|d| d.layout.padding.top),
                s_dec.map(|d| d.layout.padding.top)
            );
        }
    }

    #[test]
    fn paginate_document_streaming_releases_paragraphs_as_their_page_flushes() {
        // Twenty independent <p> elements with no decoration. Check that each time a page is
        // flushed, the <p> elements placed on it (and their text descendants) have been freed.

        let mut html_src = String::from("<div>");
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let mut dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".item { height: 100px; margin: 0; }");
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        assert_eq!(ps.len(), 20);

        let mut flushed_pages = 0usize;
        paginate_document_streaming(
            &mut dom,
            &styles,
            &fonts,
            &settings,
            &ImageAssetCache::new(std::path::PathBuf::from("."), false),
            &mut |_page| {
                flushed_pages += 1;
            },
        );
        assert!(flushed_pages > 1, "expected multiple pages");

        // After every page is processed, all twenty <p> elements should be freed
        // (the undecorated wrapper div too, on the last page's flush).
        for &p in &ps {
            assert!(
                dom.is_released(p),
                "paragraph {p:?} should be released once its page has flushed"
            );
        }
    }

    #[test]
    fn paginate_document_streaming_eventually_releases_a_spanning_wrapper() {
        // Even where a wrapper with a background and borders spans several pages, once
        // everything has run through `paginate_document_streaming` (the public API) the
        // wrapper's own node should be freed too (it is freed once its decoration fragment
        // becomes `Last` on the final page). Directly checking the intermediate state, that
        // "it is not freed before the last page", is done in the test
        // `wrapper_node_is_not_released_before_its_last_fragment_flushes`
        // below.
        let mut html_src = String::from(r#"<div class="wrapper">"#);
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let mut dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".wrapper { border: 2px solid black; padding: 5px; margin: 0; } \
             .item { height: 100px; margin: 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let wrapper = divs[0];

        let mut flushed_pages = 0usize;
        paginate_document_streaming(
            &mut dom,
            &styles,
            &fonts,
            &settings,
            &ImageAssetCache::new(std::path::PathBuf::from("."), false),
            &mut |_page| {
                flushed_pages += 1;
            },
        );
        assert!(
            flushed_pages >= 3,
            "expected the wrapper to span at least 3 pages, got {flushed_pages}"
        );

        assert!(
            dom.is_released(wrapper),
            "the wrapper should be released once its final page has flushed"
        );
    }

    #[test]
    fn wrapper_node_is_not_released_before_its_last_fragment_flushes() {
        // Observe directly from inside the `on_page` callback that the wrapper node is not yet
        // freed at the point the first page is flushed.
        let mut html_src = String::from(r#"<div class="wrapper">"#);
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let mut dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".wrapper { border: 2px solid black; padding: 5px; margin: 0; } \
             .item { height: 100px; margin: 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let wrapper = divs[0];

        let tree = build_box_tree(&dom, &styles);
        let mut laid_out = layout_document(&tree, &styles, &fonts, settings.content_width());
        let page_height = settings.content_height();
        let total_pages = paginate(&mut laid_out, page_height).len();
        assert!(total_pages >= 3);

        let mut flushed_pages = 0usize;
        let mut observed_mid_release = Vec::new();
        paginate_streaming(&mut laid_out, page_height, &mut |page| {
            flushed_pages += 1;
            release_completed_subtrees(&mut dom, &page);
            if flushed_pages < total_pages {
                observed_mid_release.push(dom.is_released(wrapper));
            }
        });

        assert!(
            observed_mid_release.iter().all(|&released| !released),
            "the wrapper must stay alive until its last fragment flushes, observed: \
             {observed_mid_release:?}"
        );
        assert!(dom.is_released(wrapper));
    }

    #[test]
    fn paragraphs_on_a_later_page_are_not_released_before_their_own_page_flushes() {
        // Check there is no premature freeing (a bug wrongly freeing a node that has not
        // appeared yet) by precomputing with the batch version which page each <p> really
        // lands on, and confirming at every `on_page` that it is not yet freed before that page.

        let mut html_src = String::from("<div>");
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let mut dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".item { height: 100px; margin: 0; }");
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        assert_eq!(ps.len(), 20);

        let tree = build_box_tree(&dom, &styles);
        let mut laid_out = layout_document(&tree, &styles, &fonts, settings.content_width());
        let page_height = settings.content_height();

        let batched = paginate(&mut laid_out, page_height);
        assert!(batched.len() > 1, "expected multiple pages");
        let page_of: HashMap<NodeId, usize> = ps
            .iter()
            .map(|&p| {
                let idx = batched
                    .iter()
                    .position(|page| page.boxes.iter().any(|b| box_contains_node(b, p)))
                    .expect("every paragraph should land on some page");
                (p, idx)
            })
            .collect();

        let mut current_page_index = 0usize;
        paginate_streaming(&mut laid_out, page_height, &mut |page| {
            release_completed_subtrees(&mut dom, &page);
            for (&p, &expected_page) in &page_of {
                if expected_page > current_page_index {
                    assert!(
                        !dom.is_released(p),
                        "paragraph destined for page {expected_page} must not be released \
                         while only page {current_page_index} has flushed"
                    );
                }
            }
            current_page_index += 1;
        });
    }

    #[test]
    fn streaming_paginator_multiple_push_item_calls_match_a_single_combined_tree() {
        // Check that "processing all twenty <p>s as one tree at once" and "push_item one at a
        // time" end up with the same page count and contents (the groundwork for those two
        // paths agreeing under top-level-element streaming input).

        let author = parse_stylesheet(".item { height: 100px; margin: 0; }");
        let ua = user_agent_stylesheet();
        let fonts = test_fonts();
        let settings = PageSettings::default();

        // Batch version: lay all twenty <p>s out inside a single div.
        let mut combined_html = String::from("<div>");
        for i in 0..20 {
            combined_html.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        combined_html.push_str("</div>");
        let combined_dom = html::parse(combined_html.as_bytes());
        let combined_styles = compute_styles(&combined_dom, &ua, &author);
        let combined_tree = build_box_tree(&combined_dom, &combined_styles);
        let mut combined_laid_out = layout_document(
            &combined_tree,
            &combined_styles,
            &fonts,
            settings.content_width(),
        );
        let batched_pages = paginate(&mut combined_laid_out, settings.content_height());
        assert!(batched_pages.len() > 1, "expected multiple pages");

        // push_item version: from the same `combined_dom`/`combined_styles`, cut out each <p>
        // element's LayoutBox individually with `build_box_for_element` and push_item each in
        // turn. Calling `html::parse` twenty times would supply an independent <html>/<body>
        // each time, accumulating twenty lots of the UA stylesheet's `body { margin: 8px; }`
        // and testing something other than the push_item logic, so the elements are cut from
        // the same DOM.
        let mut ps = Vec::new();
        find_all(&combined_dom, combined_dom.document(), "p", &mut ps);
        assert_eq!(ps.len(), 20);

        let mut streamed_pages: Vec<Page> = Vec::new();
        let mut paginator = StreamingPaginator::new(settings.content_height());
        let mut start_y = 0.0f32;
        for &p_node in &ps {
            let item_box = build_box_for_element(&combined_dom, &combined_styles, p_node)
                .expect("p element should produce a LayoutBox");
            let item_laid_out = layout_document_from(
                &item_box,
                &combined_styles,
                &fonts,
                settings.content_width(),
                0.0,
                start_y,
            );
            start_y += item_laid_out.layout.margin_box_height();
            streamed_pages.extend(paginator.push_item(&mut item_laid_out.clone()));
        }
        streamed_pages.extend(paginator.finish());

        assert_eq!(
            batched_pages.len(),
            streamed_pages.len(),
            "pushing items one at a time should yield the same page count as a single combined tree"
        );
        for (batched, streamed) in batched_pages.iter().zip(streamed_pages.iter()) {
            assert_eq!(batched.boxes.len(), streamed.boxes.len());
        }
    }

    /// Paginate the same element sequence both with the batch version ([`paginate`]) and with
    /// [`StreamingPaginator`]'s `push_item`, and return each page count.
    ///
    /// Only one DOM is built and shared by both, because parsing each element with
    /// `html::parse` would accumulate one supplied `<body>`'s UA margin per element
    fn page_counts_both_ways(author_css: &str, items_html: &str) -> (usize, usize) {
        let author = parse_stylesheet(author_css);
        let ua = user_agent_stylesheet();
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let dom = html::parse(format!("<div>{items_html}</div>").as_bytes());
        let styles = compute_styles(&dom, &ua, &author);

        let tree = build_box_tree(&dom, &styles);
        let mut laid_out = layout_document(&tree, &styles, &fonts, settings.content_width());
        let batched = paginate(&mut laid_out, settings.content_height()).len();

        let mut items = Vec::new();
        find_all(&dom, dom.document(), "p", &mut items);

        let mut paginator = StreamingPaginator::new(settings.content_height());
        let mut streamed = 0;
        let mut start_y = 0.0f32;
        for &node in &items {
            let item_box = build_box_for_element(&dom, &styles, node)
                .expect("p element should produce a LayoutBox");
            let mut item_laid_out = layout_document_from(
                &item_box,
                &styles,
                &fonts,
                settings.content_width(),
                0.0,
                start_y,
            );
            start_y += item_laid_out.layout.margin_box_height();
            streamed += paginator.push_item(&mut item_laid_out).len();
        }
        streamed += paginator.finish().len();

        (batched, streamed)
    }

    #[test]
    fn streaming_paginator_honors_break_after_between_items() {
        // `place_box` only looks at forced breaks within a child list, so a `break-after`
        // between top-level elements (that is, across `push_item` calls) would be ignored
        // unless the paginator handled it.
        let (batched, streamed) = page_counts_both_ways(
            ".brk { height: 50px; margin: 0; break-after: always; }",
            r#"<p class="brk">A</p><p class="brk">B</p><p class="brk">C</p>"#,
        );

        assert_eq!(
            batched, 3,
            "break-after: always on each of three short items should give three pages"
        );
        assert_eq!(
            streamed, batched,
            "pushing the same items one at a time must honor break-after too"
        );
    }

    #[test]
    fn streaming_paginator_honors_break_before_between_items() {
        let (batched, streamed) = page_counts_both_ways(
            ".a { height: 50px; margin: 0; } \
             .brk { height: 50px; margin: 0; break-before: always; }",
            r#"<p class="a">A</p><p class="brk">B</p><p class="brk">C</p>"#,
        );

        assert_eq!(batched, 3);
        assert_eq!(
            streamed, batched,
            "pushing the same items one at a time must honor break-before too"
        );
    }

    #[test]
    fn streaming_paginator_does_not_create_blank_pages_at_the_document_edges() {
        // A leading `break-before` and a trailing `break-after` have nothing to move to, so
        // no empty page should be created (the same handling as the batch version).
        let (batched, streamed) = page_counts_both_ways(
            ".first { height: 50px; margin: 0; break-before: always; } \
             .last { height: 50px; margin: 0; break-after: always; }",
            r#"<p class="first">A</p><p class="last">B</p>"#,
        );

        assert_eq!(
            batched, 1,
            "a break-before on the first item and a break-after on the last one \
             should not create blank pages"
        );
        assert_eq!(streamed, batched);
    }

    // ===== Splitting a table across pages row by row =====

    /// Paginate `html_src` and return the table row count per page.
    fn table_rows_per_page(html_src: &str) -> Vec<usize> {
        let dom = html::parse(html_src.as_bytes());
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &Stylesheet::default());
        let fonts = test_fonts();
        let settings = PageSettings::default();
        let pages = paginate_document(&dom, &styles, &fonts, &settings);

        fn count(b: &LaidOutBox) -> usize {
            match &b.content {
                LaidOutContent::Table(table) => table.rows.len(),
                LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                    children.iter().map(count).sum()
                }
                _ => 0,
            }
        }
        pages
            .iter()
            .map(|page| page.boxes.iter().map(count).sum())
            .collect()
    }

    fn rows_html(n: usize) -> String {
        let rows: String = (0..n).map(|i| format!("<tr><td>{i}</td></tr>")).collect();
        format!("<table>{rows}</table>")
    }

    #[test]
    fn a_table_is_split_row_by_row_instead_of_being_treated_as_atomic() {
        let counts = table_rows_per_page(&rows_html(120));
        assert!(counts.len() >= 2, "got {counts:?}");
        assert_eq!(counts.iter().sum::<usize>(), 120, "got {counts:?}");
        assert!(counts.iter().all(|&c| c > 0), "got {counts:?}");
    }

    #[test]
    fn table_fragments_are_marked_first_middle_last() {
        let dom = html::parse(rows_html(200).as_bytes());
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &Stylesheet::default());
        let fonts = test_fonts();
        let pages = paginate_document(&dom, &styles, &fonts, &PageSettings::default());

        fn positions(b: &LaidOutBox, out: &mut Vec<FragmentPosition>) {
            match &b.content {
                LaidOutContent::Table(_) => out.push(b.layout.fragment),
                LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                    for c in children {
                        positions(c, out);
                    }
                }
                _ => {}
            }
        }
        let mut found = Vec::new();
        for page in &pages {
            for b in &page.boxes {
                positions(b, &mut found);
            }
        }
        assert!(
            found.len() >= 3,
            "expected several fragments, got {found:?}"
        );
        assert_eq!(found.first(), Some(&FragmentPosition::First));
        assert_eq!(found.last(), Some(&FragmentPosition::Last));
        assert!(found[1..found.len() - 1]
            .iter()
            .all(|p| *p == FragmentPosition::Middle));
    }

    #[test]
    fn rows_keep_their_order_and_spacing_after_being_split() {
        let dom = html::parse(rows_html(120).as_bytes());
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &Stylesheet::default());
        let fonts = test_fonts();
        let settings = PageSettings::default();
        let pages = paginate_document(&dom, &styles, &fonts, &settings);

        fn rows_of(b: &LaidOutBox, out: &mut Vec<f32>) {
            match &b.content {
                LaidOutContent::Table(table) => {
                    for row in &table.rows {
                        out.push(row.cells[0].layout.content.y);
                    }
                }
                LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                    for c in children {
                        rows_of(c, out);
                    }
                }
                _ => {}
            }
        }
        for page in &pages {
            let mut ys = Vec::new();
            for b in &page.boxes {
                rows_of(b, &mut ys);
            }
            // Within each page the rows run top to bottom and stay within the page height.
            assert!(ys.windows(2).all(|w| w[1] > w[0]), "got {ys:?}");
            assert!(
                ys.iter().all(|y| *y >= 0.0 && *y <= settings.size.height),
                "a row was placed outside the page: {ys:?}"
            );
        }
    }

    #[test]
    fn thead_rows_are_repeated_on_every_page_but_body_rows_are_not() {
        let rows: String = (0..120)
            .map(|i| format!("<tr><td>b{i}</td></tr>"))
            .collect();
        let html_src =
            format!("<table><thead><tr><td>H</td></tr></thead><tbody>{rows}</tbody></table>");
        let dom = html::parse(html_src.as_bytes());
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &Stylesheet::default());
        let fonts = test_fonts();
        let pages = paginate_document(&dom, &styles, &fonts, &PageSettings::default());

        fn sections(b: &LaidOutBox, out: &mut Vec<TableSection>) {
            match &b.content {
                LaidOutContent::Table(table) => {
                    out.extend(table.rows.iter().map(|r| r.section));
                }
                LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                    for c in children {
                        sections(c, out);
                    }
                }
                _ => {}
            }
        }

        let mut head_total = 0;
        let mut body_total = 0;
        for page in &pages {
            let mut found = Vec::new();
            for b in &page.boxes {
                sections(b, &mut found);
            }
            assert_eq!(
                found.first(),
                Some(&TableSection::Head),
                "each page must start with the repeated header: {found:?}"
            );
            head_total += found.iter().filter(|s| **s == TableSection::Head).count();
            body_total += found.iter().filter(|s| **s == TableSection::Body).count();
        }
        assert_eq!(head_total, pages.len(), "one header row per page");
        assert_eq!(body_total, 120, "body rows must not be duplicated");
    }

    /// The sections of the table rows on each page, in order.
    fn table_sections_per_page(pages: &[Page]) -> Vec<Vec<TableSection>> {
        laid_out_rows_per_page(pages)
            .iter()
            .map(|rows| rows.iter().map(|r| r.section).collect())
            .collect()
    }

    /// The table rows on each page, in order.
    fn laid_out_rows_per_page(pages: &[Page]) -> Vec<Vec<LaidOutTableRow>> {
        fn collect(b: &LaidOutBox, out: &mut Vec<LaidOutTableRow>) {
            match &b.content {
                LaidOutContent::Table(table) => out.extend(table.rows.iter().cloned()),
                LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                    for c in children {
                        collect(c, out);
                    }
                }
                _ => {}
            }
        }
        pages
            .iter()
            .map(|page| {
                let mut found = Vec::new();
                for b in &page.boxes {
                    collect(b, &mut found);
                }
                found
            })
            .collect()
    }

    fn paginate_html(html_src: &str, css: &str) -> Vec<Page> {
        let dom = html::parse(html_src.as_bytes());
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(css));
        paginate_document(&dom, &styles, &test_fonts(), &PageSettings::default())
    }

    #[test]
    fn a_head_is_not_left_alone_at_the_bottom_of_a_page() {
        // Room for the 10px head but not for the head and the 60px first body row: the whole
        // table starts on the next page instead of leaving its head alone.
        let filler = PageSettings::default().content_height() - 48.0;
        let cell =
            |h: u32| format!(r#"<td style="padding:0"><div style="height:{h}px"></div></td>"#);
        let rows: String = (0..5).map(|_| format!("<tr>{}</tr>", cell(60))).collect();
        let pages = paginate_html(
            &format!(
                r#"<div style="height:{filler}px"></div><table><thead><tr>{}</tr></thead><tbody>{rows}</tbody></table>"#,
                cell(10)
            ),
            "",
        );
        let sections = table_sections_per_page(&pages);
        assert!(
            sections[0].is_empty(),
            "the head must move with the table: {sections:?}"
        );
        assert_eq!(sections[1].first(), Some(&TableSection::Head));
        assert_eq!(sections[1].get(1), Some(&TableSection::Body));
    }

    /// A table with a 10px head and 30 body rows of 50px below `before`, whose first row has a
    /// cell spanning them all. `caption` is the height of its caption.
    fn table_with_a_spanning_cell(before: &str, caption: f32) -> Vec<Page> {
        let cell = |h: u32| format!(r#"<td><div style="height:{h}px"></div></td>"#);
        let rows: String = (0..30)
            .map(|i| match i {
                0 => format!(r#"<tr><td rowspan="30"></td>{}</tr>"#, cell(50)),
                _ => format!("<tr>{}</tr>", cell(50)),
            })
            .collect();
        paginate_html(
            &format!(
                r#"{before}<table><caption><div style="height:{caption}px"></div></caption>
                <thead><tr>{}</tr></thead><tbody>{rows}</tbody></table>"#,
                cell(10)
            ),
            "table { border-spacing: 0; } td { padding: 0; }",
        )
    }

    #[test]
    fn a_head_is_not_left_alone_above_a_rowspan_group_taller_than_a_page() {
        // The group (1500px) fits on no page, so breaking before it would only leave the head
        // alone (#223). With a filler the table starts on the second page, without one it
        // starts on the first.
        for (before, first) in [(r#"<div style="height:600px"></div>"#, 1), ("", 0)] {
            let sections = table_sections_per_page(&table_with_a_spanning_cell(before, 0.0));
            assert!(sections[..first].iter().all(Vec::is_empty), "{sections:?}");
            for page in &sections[first..] {
                assert_eq!(page[0], TableSection::Head, "{sections:?}");
                assert_eq!(page.get(1), Some(&TableSection::Body), "{sections:?}");
            }
            let body_rows = sections
                .iter()
                .flatten()
                .filter(|section| **section == TableSection::Body)
                .count();
            assert_eq!(body_rows, 30, "every row is placed once");
        }
    }

    #[test]
    fn a_first_body_row_that_fits_below_the_head_of_the_next_page_still_moves_there() {
        // The caption leaves room for the head but not for the 50px cell beside the one spanning
        // all the rows, which would be cut at the bottom of the page.
        let caption = PageSettings::default().content_height() - 30.0;
        let sections = table_sections_per_page(&table_with_a_spanning_cell("", caption));
        assert_eq!(sections[0], [TableSection::Head]);
        assert_eq!(sections[1][..2], [TableSection::Head, TableSection::Body]);
    }

    /// 40 rows of 30px, one of them (`styled`) with a style; `css` styles the whole table.
    fn rows_with_one_styled(styled: Option<(usize, &str)>, css: &str) -> Vec<Page> {
        let rows: String = (0..40)
            .map(|i| {
                let style = match styled {
                    Some((at, css)) if at == i => format!(r#" style="{css}""#),
                    _ => String::new(),
                };
                format!(
                    r#"<tr{style}><td style="padding:0"><div style="height:30px"></div></td></tr>"#
                )
            })
            .collect();
        paginate_html(&format!("<table><tbody>{rows}</tbody></table>"), css)
    }

    #[test]
    fn rows_the_page_should_not_break_between_move_to_the_next_page_together() {
        let body_rows_on_first_page = |styled: Option<(usize, &str)>| {
            table_sections_per_page(&rows_with_one_styled(styled, ""))[0].len()
        };
        let fitting = body_rows_on_first_page(None);
        assert!(fitting > 2 && fitting < 40, "{fitting}");
        // The last row that fits avoids a break after it, or the first one that does not fit
        // avoids a break before it: both move to the next page together.
        assert_eq!(
            body_rows_on_first_page(Some((fitting - 1, "break-after:avoid"))),
            fitting - 1
        );
        assert_eq!(
            body_rows_on_first_page(Some((fitting, "break-before:avoid"))),
            fitting - 1
        );
        // A break-after: avoid anywhere else does not move anything.
        assert_eq!(
            body_rows_on_first_page(Some((1, "break-after:avoid"))),
            fitting
        );
    }

    #[test]
    fn a_break_moved_by_break_after_avoid_splits_the_collapsed_border_between_the_right_rows() {
        let css = "table { border-collapse: collapse; } td { border: 4px solid black; } \
                   tr { border-top: 8px solid black; }";
        let fitting = laid_out_rows_per_page(&rows_with_one_styled(None, css))[0].len();
        assert!(fitting > 2 && fitting < 40, "{fitting}");
        let pages = rows_with_one_styled(Some((fitting - 1, "break-after:avoid")), css);
        let rows = laid_out_rows_per_page(&pages);
        assert_eq!(
            rows[0].len(),
            fitting - 1,
            "the row avoiding the break moves"
        );

        // The last row that stays and the first one carried meet across the break.
        let last_kept = rows[0].last().unwrap();
        let first_moved = rows[1].first().unwrap();
        let below = last_kept
            .break_below
            .as_ref()
            .expect("a break below the last kept row");
        let above = first_moved
            .break_above
            .as_ref()
            .expect("a break above the first moved row");
        assert_eq!(below.row.node, first_moved.node);
        assert_eq!(above.row.node, last_kept.node);
        assert_eq!(below.row.boundary_above, first_moved.boundary_above);
        assert!((below.share + above.share - 1.0).abs() < 1e-6);
        // Only the first and the last row of a fragment carry a break.
        assert!(rows[0][..fitting - 2]
            .iter()
            .all(|r| r.break_below.is_none()));
        assert!(rows[1][1..].iter().all(|r| r.break_above.is_none()));
        // Every row is placed once, in order, within the page.
        let total: usize = rows.iter().map(Vec::len).sum();
        assert_eq!(total, 40);
        let height = PageSettings::default().content_height();
        for page in &pages {
            for b in &page.boxes {
                assert_within_page(b, height);
            }
        }
    }

    #[test]
    fn a_header_taller_than_the_page_is_not_repeated() {
        // With the headings alone filling the page not a single row could advance, so they are not repeated.
        let rows: String = (0..40).map(|i| format!("<tr><td>b{i}</td></tr>")).collect();
        let head: String = (0..80).map(|i| format!("<tr><td>h{i}</td></tr>")).collect();
        let html_src = format!("<table><thead>{head}</thead><tbody>{rows}</tbody></table>");
        let dom = html::parse(html_src.as_bytes());
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &Stylesheet::default());
        let fonts = test_fonts();
        let pages = paginate_document(&dom, &styles, &fonts, &PageSettings::default());

        fn head_count(b: &LaidOutBox) -> usize {
            match &b.content {
                LaidOutContent::Table(table) => table
                    .rows
                    .iter()
                    .filter(|r| r.section == TableSection::Head)
                    .count(),
                LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                    children.iter().map(head_count).sum()
                }
                _ => 0,
            }
        }
        let total: usize = pages
            .iter()
            .map(|p| p.boxes.iter().map(head_count).sum::<usize>())
            .sum();
        assert_eq!(total, 80, "the oversized header must not be duplicated");
    }

    /// Paginate `body` onto 400x200 pages with no page margin and return, page by page, the
    /// layout of the grid or table fragment found there (pages without one are skipped).
    fn row_container_fragments(body: &str, css: &str) -> Vec<Layout> {
        fn find(b: &LaidOutBox) -> Option<Layout> {
            match &b.content {
                LaidOutContent::Grid(_) | LaidOutContent::Table(_) => Some(b.layout),
                LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                    children.iter().find_map(find)
                }
                _ => None,
            }
        }
        let settings = PageSettings {
            size: crate::layout::PageSize {
                width: 400.0,
                height: 200.0,
            },
            margin: EdgeSizes::default(),
        };
        let dom = html::parse(body.as_bytes());
        let author = parse_stylesheet(&format!("html, body {{ margin: 0; }} {css}"));
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &author);
        let pages = paginate_document(&dom, &styles, &test_fonts(), &settings);
        pages
            .iter()
            .filter_map(|page| page.boxes.iter().find_map(find))
            .collect()
    }

    /// Like a block container, a grid or table split across pages slices its decoration
    /// (`box-decoration-break: slice`): the border and padding at a break are dropped, and
    /// the first fragment's border box starts where the container does.
    fn assert_sliced(fragments: &[Layout]) {
        assert_eq!(fragments.len(), 3, "the container should break twice");
        assert_eq!(fragments[0].fragment, FragmentPosition::First);
        assert_eq!(fragments[1].fragment, FragmentPosition::Middle);
        assert_eq!(fragments[2].fragment, FragmentPosition::Last);
        assert_eq!(fragments[0].border_box().y, 0.0);
        assert_eq!(fragments[0].border.top, 4.0);
        assert_eq!(fragments[0].padding.top, 3.0);
        for fragment in &fragments[1..] {
            assert_eq!(fragment.border_box().y, 0.0);
            assert_eq!(fragment.border.top, 0.0);
            assert_eq!(fragment.padding.top, 0.0);
        }
        for fragment in &fragments[..2] {
            assert_eq!(fragment.border.bottom, 0.0);
            assert_eq!(fragment.padding.bottom, 0.0);
        }
        assert_eq!(fragments[2].border.bottom, 4.0);
        assert_eq!(fragments[2].padding.bottom, 3.0);
    }

    #[test]
    fn a_grid_split_across_pages_slices_its_border() {
        let rows = r#"<div class="row"></div>"#.repeat(8);
        let fragments = row_container_fragments(
            &format!(r#"<div class="grid">{rows}</div>"#),
            ".grid { display: grid; border: 4px solid black; padding: 3px 0; } \
             .row { height: 50px; }",
        );
        assert_sliced(&fragments);
    }

    #[test]
    fn a_table_split_across_pages_slices_its_border() {
        let rows = "<tr><td></td></tr>".repeat(8);
        let fragments = row_container_fragments(
            &format!("<table>{rows}</table>"),
            "table { border: 4px solid black; padding: 3px 0; border-spacing: 0; } \
             td { height: 50px; padding: 0; }",
        );
        assert_sliced(&fragments);
    }

    /// A grid or table whose first row does not fit below what precedes it starts on the next
    /// page. Its first fragment is still the one carrying the top border and padding, so they
    /// are reserved again there: the border box starts at the top of the page, and the first
    /// row below them.
    fn assert_first_fragment_moved_whole(fragments: &[Layout]) {
        assert_eq!(fragments[0].fragment, FragmentPosition::First);
        assert_eq!(
            fragments[0].border_box().y,
            0.0,
            "the top border is off the page"
        );
        assert_eq!(fragments[0].content.y, 7.0);
    }

    #[test]
    fn a_grid_moved_to_the_next_page_keeps_its_top_border_on_the_page() {
        let rows = r#"<div class="row"></div>"#.repeat(8);
        let fragments = row_container_fragments(
            &format!(r#"<div style="height:170px"></div><div class="grid">{rows}</div>"#),
            ".grid { display: grid; border: 4px solid black; padding: 3px 0; } \
             .row { height: 50px; }",
        );
        assert_first_fragment_moved_whole(&fragments);
    }

    #[test]
    fn a_table_moved_to_the_next_page_keeps_its_top_border_on_the_page() {
        let rows = "<tr><td></td></tr>".repeat(8);
        let fragments = row_container_fragments(
            &format!(r#"<div style="height:170px"></div><table>{rows}</table>"#),
            "table { border: 4px solid black; padding: 3px 0; border-spacing: 0; } \
             td { height: 50px; padding: 0; }",
        );
        assert_first_fragment_moved_whole(&fragments);
    }
}
