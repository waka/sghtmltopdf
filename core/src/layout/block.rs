//! The Block Formatting Context: width calculation against the containing block, plus the
//! vertical stacking of block elements (a simplified CSS2.1 sections 10.3.3 and 9.4.1).
use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;

use crate::fonts::FontCollection;
use crate::html::NodeId;
use crate::pdf::PreparedImage;
use crate::style::{
    BorderCollapse, BorderStyle, BoxSizing, BreakBetween, BreakInside, CaptionSide, Clear,
    ComputedStyle, Display, Float, Length, LengthPercentage, LengthPercentageOrAuto, MaxSize,
    Overflow, Position, TableLayout, WhiteSpace,
};

use super::box_tree::{
    BoxContent, ImageBoxContent, InlineSpan, LayoutBox, RelativeInset, TableSection,
};
use super::flex::layout_flex;
use super::float_ctx::FloatContext;
use super::geometry::{EdgeSizes, FragmentPosition, Layout, Rect};
use super::grid::{layout_grid, LaidOutGrid};
use super::inline::{
    apply_text_overflow, clear_word_width_cache, finish_line, layout_inline_content, shape_run,
    LineBox,
};
use super::table::{fills_containing_block, layout_table};
use super::white_space;

/// The fixed gap (px) between a marker (`list-style-position: outside`) and the content edge.
const LIST_MARKER_GAP: f32 = 8.0;

#[derive(Debug, Clone)]
pub struct LaidOutBox {
    pub node: Option<NodeId>,
    pub layout: Layout,
    /// This box's computed `break-before`/`break-after`/`break-inside`/`orphans`/`widows`
    /// (used only for pagination decisions; an anonymous box takes the `ComputedStyle`
    /// initial values, that is `auto`/`auto`/`auto`/2/2).
    pub fragmentation: FragmentationHints,
    /// Whether this box actually draws a background colour or borders.
    /// `paginate.rs` uses it to decide whether a container split across pages needs a
    /// decoration fragment generating (to reproduce the background and borders; see the
    /// module docs).
    pub has_visible_decoration: bool,
    /// Whether the element has `float: left/right`. `paginate.rs` uses it to decide whether
    /// to treat the box specially as out of flow.
    pub is_float: bool,
    pub content: LaidOutContent,
    /// The marker (bullet or number) for `display: list-item`.
    /// It is represented as a `LineBox` holding one already-shaped `TextRun`, so
    /// `pdf::text::render_line` is reused unchanged to draw it.
    /// When pagination splits this box across pages, it is kept only on the first fragment (`paginate.rs`).
    pub marker: Option<Box<LineBox>>,
    /// The href when this is an `<a href>` element's own box (see [`super::box_tree::LayoutBox::link`]).
    /// Its border box, on every page it is split across, becomes the link area.
    pub link: Option<Rc<str>>,
}

/// The CSS Fragmentation computed values carried by a [`LaidOutBox`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FragmentationHints {
    pub break_before: BreakBetween,
    pub break_after: BreakBetween,
    pub break_inside: BreakInside,
    /// `orphans` and `widows` are capped at `u16::MAX` lines. Every box and table row carries
    /// these hints, so their size shows in the peak memory of a long document.
    pub orphans: u16,
    pub widows: u16,
    /// Whether the element has a `bookmark-level`. Pagination then keeps a fragment of the
    /// box on the page it starts on, even when the box has nothing to paint, so the outline
    /// can find where it is.
    pub bookmarked: bool,
    /// Whether the box clips its content (`overflow` other than `visible`). What overflows it
    /// is never seen, so pagination does not count it.
    pub clips: bool,
    /// What pagination has to know and to tell about a split box, packed in one byte.
    split: SplitFlags,
}

// Every box carries the hints, and with two bytes more a [`LaidOutBox`] grows by eight.
const _: () = assert!(size_of::<FragmentationHints>() <= 10);

/// The flags behind the accessors of [`FragmentationHints`].
#[derive(Debug, Clone, Copy, PartialEq)]
struct SplitFlags(u8);

impl SplitFlags {
    const CONTENT_OVERFLOWS: u8 = 1;
    const DRAWN_AS_UNIT: u8 = 1 << 1;
    const UNIT_BOX: u8 = 1 << 2;
    const UNIT_CONTENT_ONLY: u8 = 1 << 3;

    fn has(self, flag: u8) -> bool {
        self.0 & flag != 0
    }

    fn set(&mut self, flag: u8, on: bool) {
        if on {
            self.0 |= flag;
        } else {
            self.0 &= !flag;
        }
    }
}

impl FragmentationHints {
    /// Set by pagination on a decoration fragment of a box whose content overflows it: the
    /// content may go on after the last fragment, so that fragment does not mean that nothing
    /// under the box's node is needed any more.
    pub fn content_overflows(&self) -> bool {
        self.split.has(SplitFlags::CONTENT_OVERFLOWS)
    }

    pub(super) fn set_content_overflows(&mut self, on: bool) {
        self.split.set(SplitFlags::CONTENT_OVERFLOWS, on);
    }

    /// Whether the element's `opacity` or `transform` applies to its content too. A box split
    /// across pages then keeps what it holds on each page inside its fragment there.
    pub(super) fn drawn_as_unit(&self) -> bool {
        self.split.has(SplitFlags::DRAWN_AS_UNIT)
    }

    pub(super) fn set_drawn_as_unit(&mut self, on: bool) {
        self.split.set(SplitFlags::DRAWN_AS_UNIT, on);
    }

    /// Set by pagination on a fragment that holds its content because of
    /// [`Self::drawn_as_unit`].
    pub fn unit_fragment(&self) -> Option<UnitFragment> {
        if self.split.has(SplitFlags::UNIT_BOX) {
            Some(UnitFragment::Box)
        } else if self.split.has(SplitFlags::UNIT_CONTENT_ONLY) {
            Some(UnitFragment::ContentOnly)
        } else {
            None
        }
    }

    /// The hints of a fragment that is `unit`. A fragment is not split again, so the others are
    /// left at their default.
    pub(super) fn for_unit_fragment(unit: UnitFragment) -> Self {
        let mut hints = Self::default();
        let flag = match unit {
            UnitFragment::Box => SplitFlags::UNIT_BOX,
            UnitFragment::ContentOnly => SplitFlags::UNIT_CONTENT_ONLY,
        };
        hints.split.set(flag, true);
        hints
    }
}

/// What a fragment of a split box with `opacity` or `transform` stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitFragment {
    /// The part of the box on the page, with its content there.
    Box,
    /// Content on a page the box itself does not reach (what overflows it, or its float). The
    /// box paints no background, border or outline there.
    ContentOnly,
}

impl From<&ComputedStyle> for FragmentationHints {
    fn from(style: &ComputedStyle) -> Self {
        let mut split = SplitFlags(0);
        split.set(
            SplitFlags::DRAWN_AS_UNIT,
            style.opacity < 1.0 || !style.transform.is_empty(),
        );
        Self {
            break_before: style.break_before,
            break_after: style.break_after,
            break_inside: style.break_inside,
            orphans: style.orphans.try_into().unwrap_or(u16::MAX),
            widows: style.widows.try_into().unwrap_or(u16::MAX),
            bookmarked: style.bookmark_level.is_some(),
            clips: style.overflow.clips(),
            split,
        }
    }
}

impl Default for FragmentationHints {
    fn default() -> Self {
        Self::from(&ComputedStyle::default())
    }
}

#[derive(Debug, Clone)]
pub enum LaidOutContent {
    Blocks(Vec<LaidOutBox>),
    Inline(Vec<LineBox>),
    Table(LaidOutTable),
    /// `display: flex`
    Flex(Vec<LaidOutBox>),
    /// `display: grid`. It holds the row bands, which are the unit of pagination.
    Grid(LaidOutGrid),
    /// An `<img>`. `None` if the fetch or decode failed (treated as an empty replaced element, drawing nothing).
    Image(Option<Rc<PreparedImage>>),
}

/// A whole laid-out table (an optional caption plus the sequence of rows).
#[derive(Debug, Clone)]
pub struct LaidOutTable {
    /// The `Box` is needed to break the `LaidOutBox` -> `LaidOutContent::Table` ->
    /// `LaidOutTable` recursion by indirection.
    pub caption: Option<Box<LaidOutBox>>,
    pub caption_side: CaptionSide,
    pub rows: Vec<LaidOutTableRow>,
    /// The space the layout keeps below the last row (see [`CollapsedBoundary::gap`]).
    pub trailing_gap: f32,
}

/// A page break between two rows of a table, as seen from one of its fragments.
#[derive(Debug, Clone)]
pub struct TableBreak {
    /// The row across the break (its cells left out), whose collapsed borders meet those of
    /// this fragment's row there.
    pub row: Box<LaidOutTableRow>,
    /// The part of the collapsed border at the break that this fragment draws (see
    /// [`CollapsedBoundary::split_gaps`]).
    pub share: f32,
}

/// The widths of the collapsed borders meeting at one boundary between table rows (or at the
/// top or bottom of the table), kept per side so that a page break can split them. All are 0
/// in the separate model.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CollapsedBoundary {
    /// The widest bottom edge of the row above and, where its row group ends there, the group.
    pub upper: f32,
    /// The widest bottom border of the cells ending there.
    pub upper_cells: f32,
    /// The widest top edge of the row below and, where its row group starts there, the group.
    pub lower: f32,
    /// The widest top border of the cells starting there.
    pub lower_cells: f32,
}

impl CollapsedBoundary {
    /// The space the layout keeps between the rows. A browser gives a collapsed border its
    /// width between the rows, but the cells' own borders already take theirs inside the
    /// cells, so only what the row and group borders need beyond those is kept.
    pub fn gap(&self) -> f32 {
        (self.upper.max(self.lower) - self.upper_cells.max(self.lower_cells)).max(0.0)
    }

    /// The space kept at the end of the fragment above and at the start of the fragment below
    /// when a page break falls here and the fragment above draws `share_above` of the border.
    /// Chrome splits it in half, or, when the half above does not fit on its page, draws all
    /// of it below.
    pub fn split_gaps(&self, share_above: f32) -> (f32, f32) {
        let width = self.upper.max(self.lower);
        (
            (width * share_above - self.upper_cells).max(0.0),
            (width * (1.0 - share_above) - self.lower_cells).max(0.0),
        )
    }

    /// The boundary with this one's upper side and `below`'s lower side, for rows that meet
    /// only in a fragment (a repeated `<thead>` and the first row below it).
    pub fn joined_with(&self, below: &CollapsedBoundary) -> CollapsedBoundary {
        CollapsedBoundary {
            upper: self.upper,
            upper_cells: self.upper_cells,
            lower: below.lower,
            lower_cells: below.lower_cells,
        }
    }
}

/// One laid-out table row.
#[derive(Debug, Clone)]
pub struct LaidOutTableRow {
    /// The original `display: table-row` element. `None` for an anonymous row (one created
    /// by the CSS anonymous box generation rules).
    pub node: Option<NodeId>,
    pub cells: Vec<LaidOutBox>,
    /// The absolute Y of the row's own top and bottom. Only a row without cells of its own (an
    /// empty `<tr height>` used as a spacer, or one whose columns a `rowspan` from above takes)
    /// needs them: any other row's extent comes from its cells, which may span rows below.
    pub top: f32,
    pub bottom: f32,
    /// The section this row belongs to. `paginate` uses it to repeat the `<thead>` rows at
    /// the top of every page.
    pub section: TableSection,
    /// The row group element (`<thead>`/`<tbody>`/`<tfoot>`) the row sits in. `None` for a
    /// row placed directly in the table.
    pub group: Option<NodeId>,
    /// The row's `break-before`/`break-after` and the rest, as on a block: `paginate` keeps
    /// rows the page should not break between on the same page.
    pub fragmentation: FragmentationHints,
    /// Whether the row is the first or the last of its row group in the whole table (not just
    /// in a fragment of it): a group's collapsed border is drawn only where the group really
    /// starts or ends, never at a page break inside it.
    pub first_in_group: bool,
    pub last_in_group: bool,
    /// The boundary above the row. The layout keeps [`CollapsedBoundary::gap`] there, and
    /// `paginate` keeps the same, or splits it at a page break.
    pub boundary_above: CollapsedBoundary,
    /// On the first or the last row of a fragment of a table split across pages, the page
    /// break above or below it. Kept on the rows rather than on [`LaidOutTable`], whose size
    /// every [`LaidOutBox`] pays for through [`LaidOutContent`].
    pub break_above: Option<TableBreak>,
    pub break_below: Option<TableBreak>,
}

/// One absolutely positioned box.
/// `laid` is already laid out against its containing block (in absolute coordinates), and
/// the pagination layer overlays it onto the page it belongs to.
#[derive(Debug, Clone)]
pub struct PositionedBox {
    pub laid: LaidOutBox,
    pub kind: PositionedKind,
}

/// Which kind of destination an absolutely positioned box has.
#[derive(Debug, Clone, Copy)]
pub enum PositionedKind {
    /// `position: fixed`. Repeated in the content area of every page, at the coordinates it
    /// was laid out at.
    Fixed,
    /// `position: absolute` with no positioned ancestor. Placed in the first page's content
    /// area, at the coordinates it was laid out at.
    AbsoluteInitial,
    /// `position: absolute` with a positioned ancestor. Placed on the page where the
    /// ancestor (`node`) first appears, offset by the difference between the ancestor's
    /// padding box position on the page and `padding_box_origin` (its top left at layout time).
    AbsoluteAncestor {
        node: NodeId,
        padding_box_origin: (f32, f32),
    },
}

/// The absolute positioning context carried around during layout.
/// Passed to descendants by `&mut`, like `float_ctx`.
pub(super) struct PosCtx<'a> {
    /// The current containing block for `absolute` (the nearest positioned ancestor's
    /// padding box, or the first page's content area if there is none).
    abs_cb: AbsCB,
    /// The containing block for `fixed`: the `(width, height)` of the page's content area.
    page_size: (f32, f32),
    /// The height of the containing block of the box about to be laid out, when it is
    /// definite (CSS 2.1 section 10.5). A percentage `height`/`min-height`/`max-height`
    /// resolves against it; `None` makes a percentage behave as `auto` (`0` for
    /// `min-height`, `none` for `max-height`).
    cb_height: Option<f32>,
    /// The absolutely positioned boxes collected.
    out: &'a mut Vec<PositionedBox>,
}

/// The containing block for `absolute`.
#[derive(Debug, Clone, Copy)]
enum AbsCB {
    /// The initial containing block (no positioned ancestor): the first page's content area.
    /// Its origin is `(0, 0)`.
    InitialPage,
    /// A positioned ancestor's padding box (in absolute coordinates).
    /// `height` is the padding box height when the ancestor's `height` is definite. It is
    /// only used to resolve percentage heights of the absolute box (`rect.height` stays 0).
    Ancestor {
        node: NodeId,
        rect: Rect,
        height: Option<f32>,
    },
}

impl<'a> PosCtx<'a> {
    /// The definite height of the current containing block, if any (see the field).
    pub(super) fn cb_height(&self) -> Option<f32> {
        self.cb_height
    }

    pub(super) fn new(out: &'a mut Vec<PositionedBox>, page_size: (f32, f32)) -> Self {
        Self {
            abs_cb: AbsCB::InitialPage,
            page_size,
            // The root's percentage heights stay `auto`. The initial containing block (the
            // page area) has a definite height in the spec, but a box with a definite
            // height is not fragmented across pages here, so `html, body { height: 100% }`
            // would cut the document off after the first page.
            cb_height: None,
            out,
        }
    }
}

/// The absolute-positioning-aware version of [`layout_document`]. Returns the normal-flow
/// `LaidOutBox` plus the list of absolutely positioned boxes ([`PositionedBox`]).
/// `page_size` is `(content_width, content_height)`, used as the containing block for `fixed`.
pub fn layout_document_positioned(
    root: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    page_size: (f32, f32),
) -> (LaidOutBox, Vec<PositionedBox>) {
    let mut absolutes = Vec::new();
    let mut pos = PosCtx::new(&mut absolutes, page_size);
    let laid =
        layout_document_from_positioned(root, styles, fonts, page_size.0, 0.0, 0.0, &mut pos);
    (laid, absolutes)
}

/// Lay the whole box tree out with the page width as the initial containing block.
pub fn layout_document(
    root: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    page_width: f32,
) -> LaidOutBox {
    layout_document_from(root, styles, fonts, page_width, 0.0, 0.0)
}

/// A variant of [`layout_document`] that starts laying out at `(start_x, start_y)` rather
/// than at the origin `(0.0, 0.0)`.
pub fn layout_document_from(
    root: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    start_x: f32,
    start_y: f32,
) -> LaidOutBox {
    // The backward-compatible entry point that collects no absolute positioning (for existing callers and tests).
    let mut absolutes = Vec::new();
    let mut pos = PosCtx::new(&mut absolutes, (containing_width, 0.0));
    layout_document_from_positioned(
        root,
        styles,
        fonts,
        containing_width,
        start_x,
        start_y,
        &mut pos,
    )
}

/// The absolute-positioning-aware version of [`layout_document_from`], for laying out one
/// top-level element on its own (`Mode::Streaming`). Returns the normal-flow `LaidOutBox` plus
/// the absolutely positioned boxes found inside it. `page_size` is `(content_width,
/// content_height)` of the page, the containing block for `fixed` and for an `absolute` with no
/// positioned ancestor, as in [`layout_document_positioned`].
pub(crate) fn layout_document_from_with_absolutes(
    root: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    start_x: f32,
    start_y: f32,
    page_size: (f32, f32),
) -> (LaidOutBox, Vec<PositionedBox>) {
    let mut absolutes = Vec::new();
    let mut pos = PosCtx::new(&mut absolutes, page_size);
    let laid = layout_document_from_positioned(
        root,
        styles,
        fonts,
        containing_width,
        start_x,
        start_y,
        &mut pos,
    );
    (laid, absolutes)
}

/// Lay out a top-level element that is itself `position: absolute`/`fixed` (`Mode::Streaming`).
/// In batch it is a child of `<body>` that the block loop takes out of the flow, so it is laid
/// out the same way here: against the page area, occupying no space. Returns it and the
/// positioned boxes inside it, in the order batch collects them.
pub(crate) fn layout_out_of_flow_root(
    root: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    page_size: (f32, f32),
) -> Vec<PositionedBox> {
    let mut absolutes = Vec::new();
    let mut pos = PosCtx::new(&mut absolutes, page_size);
    let style = box_style(root, styles);
    layout_out_of_flow_child(root, &style, styles, fonts, &mut pos);
    absolutes
}

/// The absolute-positioning-aware version of [`layout_document_from`].
/// Absolutely positioned boxes are collected into `pos`.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_document_from_positioned(
    root: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    start_x: f32,
    start_y: f32,
    pos: &mut PosCtx,
) -> LaidOutBox {
    // One `FloatContext` is shared across an entire call to
    // `layout_document`/`layout_document_from`.
    let mut float_ctx = FloatContext::new();
    layout_box(
        root,
        styles,
        fonts,
        containing_width,
        &mut float_ctx,
        start_x,
        start_y,
        pos,
    )
}

/// Used for a `<caption>` (which goes through the normal width resolution; specific to
/// caption placement in `table.rs`) and for recursive calls within block.rs.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_box(
    b: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    float_ctx: &mut FloatContext,
    x: f32,
    y: f32,
    pos: &mut PosCtx,
) -> LaidOutBox {
    layout_box_impl(
        b,
        styles,
        fonts,
        containing_width,
        None,
        None,
        false,
        None,
        float_ctx,
        x,
        y,
        pos,
    )
    .0
}

/// Used when the content-box width is to be given directly, without going through the
/// normal `width` resolution (auto and margin calculation), as for a table cell
/// (specific to [`super::table`]).
///
/// Every box laid out this way (a table cell, an `inline-block`, an absolutely positioned
/// box, and a flex or grid item while it is measured) establishes its own formatting
/// context, so its children's margins do not collapse through it.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_box_with_forced_width(
    b: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    forced_content_width: f32,
    float_ctx: &mut FloatContext,
    x: f32,
    y: f32,
    pos: &mut PosCtx,
) -> LaidOutBox {
    layout_box_impl(
        b,
        styles,
        fonts,
        containing_width,
        Some(forced_content_width),
        None,
        true,
        None,
        float_ctx,
        x,
        y,
        pos,
    )
    .0
}

/// The height-forcing extension of `layout_box_with_forced_width`: it forces both width and
/// height (specific to [`super::flex`]). Used in the final layout pass that produces the
/// real `LaidOutBox` at the width and height taffy settled for each flex item. Where
/// `align-items: stretch` (the default) had taffy stretch an item to the container's height,
/// this forcing makes the background colour and borders cover the stretched height too.
#[allow(clippy::too_many_arguments)]
pub(super) fn layout_box_with_forced_size(
    b: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    forced_content_width: f32,
    forced_content_height: f32,
    float_ctx: &mut FloatContext,
    x: f32,
    y: f32,
    pos: &mut PosCtx,
) -> LaidOutBox {
    layout_box_impl(
        b,
        styles,
        fonts,
        containing_width,
        Some(forced_content_width),
        Some(forced_content_height),
        true,
        None,
        float_ctx,
        x,
        y,
        pos,
    )
    .0
}

/// A wrapper specific to the measuring pass, whose result is thrown away. Used on the path
/// where a flex container lays the same item out repeatedly to return an intrinsic size to taffy.
///
/// Any `absolute`/`fixed` found while measuring is discarded. The final layout pass walks
/// the same descendants and collects them into the real `PosCtx`, so collecting here would
/// register the same box several times over.
#[allow(clippy::too_many_arguments)]
pub(super) fn measure_box_with_forced_width(
    b: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    forced_content_width: f32,
    float_ctx: &mut FloatContext,
    x: f32,
    y: f32,
) -> LaidOutBox {
    let mut sink = Vec::new();
    let mut pos = PosCtx::new(&mut sink, (0.0, 0.0));
    layout_box_with_forced_width(
        b,
        styles,
        fonts,
        containing_width,
        forced_content_width,
        float_ctx,
        x,
        y,
        &mut pos,
    )
}

/// Resolve `b`'s content width, margins, padding and borders (including auto-sizing for a
/// replaced element). Shared logic called both from the body of `layout_box_impl` and from
/// the advance width calculation for float placement (`layout_float_child`).
fn layout_out_of_flow_child(
    child: &LayoutBox,
    child_style: &ComputedStyle,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    pos: &mut PosCtx,
) {
    let (cb_rect, kind) = if child_style.position == Position::Fixed {
        (
            Rect {
                x: 0.0,
                y: 0.0,
                width: pos.page_size.0,
                height: pos.page_size.1,
            },
            PositionedKind::Fixed,
        )
    } else {
        match pos.abs_cb {
            AbsCB::InitialPage => (
                Rect {
                    x: 0.0,
                    y: 0.0,
                    width: pos.page_size.0,
                    height: pos.page_size.1,
                },
                PositionedKind::AbsoluteInitial,
            ),
            AbsCB::Ancestor { node, rect, .. } => (
                rect,
                PositionedKind::AbsoluteAncestor {
                    node,
                    padding_box_origin: (rect.x, rect.y),
                },
            ),
        }
    };

    let padding = resolve_padding(child_style, cb_rect.width);
    let border = resolve_border(child_style);
    let margin_left = resolve_lpa_or_zero(child_style.margin_left, cb_rect.width);
    let margin_right = resolve_lpa_or_zero(child_style.margin_right, cb_rect.width);
    let non_content_width =
        margin_left + border.left + padding.left + padding.right + border.right + margin_right;

    let has_left = !matches!(child_style.left, LengthPercentageOrAuto::Auto);
    let has_right = !matches!(child_style.right, LengthPercentageOrAuto::Auto);
    let left = resolve_lpa_or_zero(child_style.left, cb_rect.width);
    let right = resolve_lpa_or_zero(child_style.right, cb_rect.width);

    // Resolving the content width. `min-width`/`max-width` take effect as a clamp on the
    // used width found here.
    let content_width = match child_style.width {
        LengthPercentageOrAuto::LengthPercentage(lp) => {
            let w = resolve_lp(lp, cb_rect.width);
            if child_style.box_sizing == BoxSizing::BorderBox {
                (w - padding.left - padding.right - border.left - border.right).max(0.0)
            } else {
                w
            }
        }
        LengthPercentageOrAuto::Auto if has_left && has_right => {
            (cb_rect.width - left - right - non_content_width).max(0.0)
        }
        LengthPercentageOrAuto::Auto => {
            let avail = (cb_rect.width - non_content_width).max(0.0);
            // `width: auto` on an absolutely positioned box is shrink-to-fit too, so with a
            // settled height the width follows from `aspect-ratio`.
            aspect_ratio_width(child_style, &padding, &border).unwrap_or_else(|| {
                shrink_to_fit_content_width(child, styles, fonts, child_style, avail)
            })
        }
    };
    let content_width = clamp_used_width(
        child_style,
        cb_rect.width,
        padding.left + padding.right,
        border.left + border.right,
        content_width,
    );

    let margin_box_width = non_content_width + content_width;
    // The x of the top left of the margin box.
    let margin_box_x = if has_left {
        cb_rect.x + left
    } else if has_right {
        cb_rect.x + cb_rect.width - margin_box_width - right
    } else {
        cb_rect.x
    };
    let has_top = !matches!(child_style.top, LengthPercentageOrAuto::Auto);
    let has_bottom = !matches!(child_style.bottom, LengthPercentageOrAuto::Auto);
    let top = resolve_lpa_or_zero(child_style.top, cb_rect.height);
    let bottom = resolve_lpa_or_zero(child_style.bottom, cb_rect.height);
    // Lay out at `top` first (or the top of the cb if there is none).
    let margin_box_y = cb_rect.y + if has_top { top } else { 0.0 };

    // A percentage height resolves against the padding box of the containing block
    // (CSS 2.1 section 10.5), when that height is definite. `fixed` uses the page area.
    let saved_cb_height = pos.cb_height;
    pos.cb_height = if child_style.position == Position::Fixed {
        (pos.page_size.1 > 0.0).then_some(pos.page_size.1)
    } else {
        match pos.abs_cb {
            AbsCB::InitialPage => (pos.page_size.1 > 0.0).then_some(pos.page_size.1),
            AbsCB::Ancestor { height, .. } => height,
        }
    };
    let mut float_ctx = FloatContext::new();
    let mut laid = layout_box_with_forced_width(
        child,
        styles,
        fonts,
        cb_rect.width,
        content_width,
        &mut float_ctx,
        margin_box_x,
        margin_box_y,
        pos,
    );
    pos.cb_height = saved_cb_height;

    // A `bottom` setting (with no `top`) is repositioned to align to the bottom once the
    // laid-out height is known.
    if !has_top && has_bottom && cb_rect.height > 0.0 {
        let mbh = laid.layout.margin_box_height();
        let target_y = cb_rect.y + cb_rect.height - mbh - bottom;
        shift_box_y_in_place(&mut laid, margin_box_y - target_y);
    }
    pos.out.push(PositionedBox { laid, kind });
}

/// The shrink-to-fit (content-based) content width. Shared by the atomic box of
/// `display: inline-block` and by `width: auto` on a float. We have no CSS2.1 preferred
/// minimum width, so it is simplified to `min(preferred, available)` (content exceeding the
/// available width wraps), but never below the min-content width: CSS2.1 section 10.3.5 gives
/// `min(max(preferred minimum, available), preferred)`. For `white-space: nowrap` the
/// min-content width is the whole line, so the box overflows what contains it instead of
/// being narrower than its own text.
pub(super) fn shrink_to_fit_content_width(
    b: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    style: &ComputedStyle,
    available_width: f32,
) -> f32 {
    let _ = style;
    let natural = super::table::measure_natural_content_width(b, styles, fonts);
    if natural <= available_width {
        // The content fits, so min-content (never above natural) cannot change the result.
        return natural.max(0.0);
    }
    // The word caches behind the min-content measure are only valid for one font
    // collection, so they are cleared around the pass, as the table code does.
    clear_word_width_cache();
    let min_content = super::table::measure_min_content_width(b, styles, fonts);
    clear_word_width_cache();
    available_width.max(min_content.min(natural)).max(0.0)
}

fn resolve_box_geometry(
    b: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    forced_content_width: Option<f32>,
    cb_height: Option<f32>,
) -> (ComputedStyle, EdgeSizes, EdgeSizes, EdgeSizes, f32) {
    let mut style = box_style(b, styles).into_owned();
    resolve_percentage_heights(&mut style, cb_height);
    if let BoxContent::Image(image_content) = &b.content {
        apply_replaced_element_auto_size(&mut style, image_content, containing_width);
    }

    let padding = resolve_padding(&style, containing_width);
    let border = resolve_border(&style);
    let (content_width, margin_left, margin_right) = match forced_content_width {
        Some(w) => (
            w,
            resolve_lpa_or_zero(style.margin_left, containing_width),
            resolve_lpa_or_zero(style.margin_right, containing_width),
        ),
        // When a float has an explicit `width`, `resolve_width_and_horizontal_margins` is not
        // used: passing its "over-constrained" rule straight through (which recomputes
        // margin-right to fill the remaining width when width, margin-left and margin-right
        // are all non-auto, including the default 0 for an omitted `margin`; CSS2.1 section
        // 10.3.3's rule for normal flow) would let the huge recomputed margin-right leak into
        // `margin_box_width`, which is the advance width used for float placement.
        // Floats have no such recomputation rule (CSS2.1 section 10.3.5: an auto margin is
        // simply 0), so it is bypassed here.
        None if style.float != Float::None
            && !matches!(style.width, LengthPercentageOrAuto::Auto) =>
        {
            let width = resolve_lpa_or_zero(style.width, containing_width);
            // The conversion for `box-sizing: border-box`. The same adjustment as the
            // normal-flow `resolve_width_and_horizontal_margins` is applied here too.
            let width = if style.box_sizing == BoxSizing::BorderBox {
                (width - padding.left - padding.right - border.left - border.right).max(0.0)
            } else {
                width
            };
            (
                clamp_used_width(
                    &style,
                    containing_width,
                    padding.left + padding.right,
                    border.left + border.right,
                    width,
                ),
                resolve_lpa_or_zero(style.margin_left, containing_width),
                resolve_lpa_or_zero(style.margin_right, containing_width),
            )
        }
        // On a float, `width: auto` shrinks to the content (shrink-to-fit, CSS2.1 section
        // 10.3.5). It must not fall through to the normal-flow
        // `resolve_width_and_horizontal_margins`, which fills the containing width.
        // An auto margin is 0 on a float.
        None if style.float != Float::None => {
            let available = (containing_width
                - resolve_lpa_or_zero(style.margin_left, containing_width)
                - resolve_lpa_or_zero(style.margin_right, containing_width)
                - padding.left
                - padding.right
                - border.left
                - border.right)
                .max(0.0);
            // With a settled height, the width follows from `aspect-ratio`.
            let width = aspect_ratio_width(&style, &padding, &border).unwrap_or_else(|| {
                shrink_to_fit_content_width(b, styles, fonts, &style, available)
            });
            (
                clamp_used_width(
                    &style,
                    containing_width,
                    padding.left + padding.right,
                    border.left + border.right,
                    width,
                ),
                resolve_lpa_or_zero(style.margin_left, containing_width),
                resolve_lpa_or_zero(style.margin_right, containing_width),
            )
        }
        // A `width: auto` table does not fill the containing block: it is as wide as its
        // columns need, up to the containing block (CSS2.1 17.5.2.2, "use max(MAX, CAPMIN)"
        // when that is less). The result is then handled as an explicitly given width, so an
        // auto margin takes the free space (`margin-left: auto` right-aligns the table,
        // `margin: 0 auto` centres it). `table-layout: fixed` is left alone: it needs a
        // `width` to be fixed (17.5.2.1), and without one keeps filling the containing block.
        None if matches!(&b.content, BoxContent::Table(table) if !fills_containing_block(table))
            && style.table_layout != TableLayout::Fixed
            && matches!(style.width, LengthPercentageOrAuto::Auto) =>
        {
            let padding_lr = padding.left + padding.right;
            let border_lr = border.left + border.right;
            let available = (containing_width
                - resolve_lpa_or_zero(style.margin_left, containing_width)
                - resolve_lpa_or_zero(style.margin_right, containing_width)
                - padding_lr
                - border_lr)
                .max(0.0);
            let width = shrink_to_fit_content_width(b, styles, fonts, &style, available);
            let width = clamp_used_width(&style, containing_width, padding_lr, border_lr, width);
            solve_horizontal(&style, containing_width, padding_lr, border_lr, Some(width))
        }
        None => resolve_width_and_horizontal_margins(
            &style,
            containing_width,
            padding.left + padding.right,
            border.left + border.right,
        ),
    };
    let margin = EdgeSizes {
        top: resolve_lpa_or_zero(style.margin_top, containing_width),
        right: margin_right,
        bottom: resolve_lpa_or_zero(style.margin_bottom, containing_width),
        left: margin_left,
    };

    (style, padding, border, margin, content_width)
}

#[allow(clippy::too_many_arguments)]
fn layout_box_impl(
    b: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    forced_content_width: Option<f32>,
    forced_content_height: Option<f32>,
    own_formatting_context: bool,
    top_margins: Option<TopMargins>,
    float_ctx: &mut FloatContext,
    x: f32,
    y: f32,
    pos: &mut PosCtx,
) -> (LaidOutBox, AdjoiningMargins) {
    let (style, padding, border, mut margin, mut content_width) = resolve_box_geometry(
        b,
        styles,
        fonts,
        containing_width,
        forced_content_width,
        pos.cb_height,
    );

    // The margins that collapse with the box's own are settled before its content is laid out,
    // so that everything in it, floats included, is placed from its final position.
    let own_formatting_context = own_formatting_context || establishes_formatting_context(&style);
    let top_margins = top_margins.unwrap_or_else(|| {
        MarginSearch::new(styles, float_ctx, y).top_margins(
            b,
            &style,
            containing_width,
            own_formatting_context,
            AdjoiningMargins::default(),
            pos.cb_height,
        )
    });
    margin.top = top_margins.margins.collapsed();
    // The margins that the next box's top margins join.
    let mut bottom_margins = if top_margins.through.is_some() {
        AdjoiningMargins::default()
    } else {
        AdjoiningMargins::new(margin.bottom)
    };

    let content_x = x + margin.left + border.left + padding.left;
    let content_y = y + margin.top + border.top + padding.top;

    // The visual offset of `position: relative`. The contents are laid out first
    // at unoffset coordinates, and the whole box (decoration, lines, child boxes
    // and marker) is translated at the end with `shift_box_*_in_place` (#29:
    // moving only the decoration leaves the contents behind). The `cursor_y` of
    // the following siblings is computed from `margin_box_height`, which does not
    // depend on the coordinates, so the shift does not affect the flow.
    let (offset_x, offset_y) = match RelativeInset::of(&style) {
        Some(inset) => resolve_relative_offset(&inset, content_width),
        None => (0.0, 0.0),
    };

    // A positioned element (relative/absolute/fixed) becomes the containing
    // block of an `absolute` descendant through its own padding box. The height
    // is not used, to avoid a circular dependency (placing against the bottom is
    // not supported). A relative offset moves the padding box too (CSS 2.1
    // §9.4.3), so it is folded in here.
    let saved_cb = pos.abs_cb;
    let saved_cb_height = pos.cb_height;
    // The height of this box's content box when it is definite (an explicit `height`, or a
    // percentage resolved against a definite containing block): what the percentage heights of
    // its children resolve against. The block-level content kinds below that do not take part
    // in this (table, flex and grid) reset it to `None` for their items.
    let own_definite_height = resolve_definite_content_height(&style, &padding, &border);
    if style.position != Position::Static {
        if let Some(node) = b.node {
            pos.abs_cb = AbsCB::Ancestor {
                node,
                rect: Rect {
                    x: content_x - padding.left + offset_x,
                    y: content_y - padding.top + offset_y,
                    width: padding.left + content_width + padding.right,
                    height: 0.0,
                },
                height: own_definite_height.map(|h| h + padding.top + padding.bottom),
            };
        }
    }

    pos.cb_height = match &b.content {
        // An anonymous block box (no element of its own) has no height of its own to offer,
        // so its children see the height of the box it was generated in.
        BoxContent::Blocks(_) | BoxContent::Inline(_) if b.node.is_none() => saved_cb_height,
        BoxContent::Blocks(_) | BoxContent::Inline(_) => own_definite_height,
        _ => None,
    };
    let (content, content_height) = match &b.content {
        BoxContent::Blocks(children) => {
            let mut flow = BlockFlow::new(content_y, AdjoiningMargins::default());
            let mut first_children = top_margins.first_children.into_iter();
            let mut max_float_bottom = content_y;
            let mut laid_children: Vec<LaidOutBox> = Vec::with_capacity(children.len());
            for child in children {
                let child_style = box_style(child, styles);

                // `position: absolute`/`fixed` is out of flow (occupying no space).
                // It is placed against its containing block and collected into `pos.out`.
                if child_style.position.is_out_of_flow() {
                    layout_out_of_flow_child(child, &child_style, styles, fonts, pos);
                    continue;
                }

                if child_style.float != Float::None {
                    // A float does not take part in the flow (CSS2.1 9.5): it is not subject
                    // to margin collapsing and does not advance `flow`. `float_ctx` is
                    // shared with children and grandchildren, so later normal-flow and inline
                    // content in this BFC can see it for flow-around.
                    let child_laid = layout_float_child(
                        child,
                        &child_style,
                        styles,
                        fonts,
                        content_width,
                        float_ctx,
                        content_x,
                        float_ctx.clearance(child_style.clear, flow.y),
                        pos,
                    );
                    let float_top = child_laid.layout.content.y
                        - child_laid.layout.padding.top
                        - child_laid.layout.border.top
                        - child_laid.layout.margin.top;
                    max_float_bottom =
                        max_float_bottom.max(float_top + child_laid.layout.margin_box_height());
                    laid_children.push(child_laid);
                    continue;
                }

                let first_child = first_children.next().map(|first| {
                    let child_y = y + (margin.top - first.margins.collapsed());
                    (first, child_y)
                });
                laid_children.push(layout_in_flow_child(
                    child,
                    &child_style,
                    first_child,
                    styles,
                    fonts,
                    content_width,
                    float_ctx,
                    content_x,
                    &mut flow,
                    pos,
                ));
            }
            // If a direct float child extends below the normal flow, extend the auto height
            // by that much (a shallow implementation of CSS2.1 10.6.7 that does not propagate
            // to grandchildren; a known simplification).
            let grows_to_float = max_float_bottom > flow.border_edge();
            // With nothing below the last child, its bottom margin is not part of the height:
            // it collapses with the box's own (CSS2.1 section 8.3.1).
            let collapses_with_last_child = !own_formatting_context
                && matches!(style.height, LengthPercentageOrAuto::Auto)
                && padding.bottom == 0.0
                && border.bottom == 0.0
                && !flow.below_clearance
                && !grows_to_float;
            let mut auto_height = flow.y.max(max_float_bottom) - content_y;
            if collapses_with_last_child {
                auto_height -= flow.margins.collapsed();
            }
            let auto_height = auto_height.max(0.0);
            let height = resolve_used_height(&style, &padding, &border, content_width, auto_height);
            // A `min-height` or `max-height` that takes effect ends the box elsewhere, away from
            // the last child's margin.
            if collapses_with_last_child && height == auto_height {
                bottom_margins = bottom_margins.join(flow.margins);
            }
            (LaidOutContent::Blocks(laid_children), height)
        }
        BoxContent::Inline(spans) => {
            let mut lines = layout_inline_content(
                spans,
                styles,
                fonts,
                content_width,
                content_x,
                content_y,
                Some(&*float_ctx),
                // An anonymous box has no style of its own (`style` holds the initial values).
                b.node.is_some().then_some(&style),
                pos,
            );
            // An inline-level `display: inline-block` box is moved to its final coordinates at
            // this point, once the line's position is settled.
            place_atomic_inlines(&mut lines);
            // `text-overflow: ellipsis` is applied as post-processing after line layout.
            apply_text_overflow(&mut lines, &style, content_width, fonts);
            let lines_height: f32 = lines.iter().map(|line| line.rect.height).sum();
            let height =
                resolve_used_height(&style, &padding, &border, content_width, lines_height);
            (LaidOutContent::Inline(lines), height)
        }
        BoxContent::Table(table) => {
            // A `display: table` cell establishes a new Block Formatting Context
            // (CSS2.1 9.4.1), so it is kept independent of the outer `float_ctx`.
            // `border-spacing` is mutually exclusive with `border-collapse: collapse`, so
            // under collapse it is squashed to 0 here before being passed on.
            let (h_spacing, v_spacing) = if style.border_collapse == BorderCollapse::Collapse {
                (0.0, 0.0)
            } else {
                (
                    style.border_spacing_horizontal.0,
                    style.border_spacing_vertical.0,
                )
            };
            let (laid_table, table_height, table_width) = layout_table(
                table,
                styles,
                fonts,
                content_width,
                style.table_layout,
                h_spacing,
                v_spacing,
                style.border_collapse == BorderCollapse::Collapse,
                content_x,
                content_y,
                pos,
            );
            let height =
                resolve_used_height(&style, &padding, &border, content_width, table_height);
            // A table whose columns cannot fit (a `white-space: nowrap` cell wider than the
            // table's width) grows past it, so its own background and border cover them all.
            content_width = content_width.max(table_width);
            (LaidOutContent::Table(laid_table), height)
        }
        BoxContent::Grid(grid) => {
            // A grid container also establishes a new formatting context, like flex and
            // table.
            let (laid_grid, grid_height) = layout_grid(
                grid,
                styles,
                fonts,
                &style,
                content_width,
                content_x,
                content_y,
                pos,
            );
            let height = resolve_used_height(&style, &padding, &border, content_width, grid_height);
            (LaidOutContent::Grid(laid_grid), height)
        }
        BoxContent::Flex(flex) => {
            // Like `display: table`, a flex container establishes a new formatting context
            // (`float` has no effect on a flex item, per the CSS spec), so it is kept
            // independent of the outer `float_ctx`.
            let (items, flex_height) = layout_flex(
                flex,
                styles,
                fonts,
                &style,
                content_width,
                content_x,
                content_y,
                pos,
            );
            let height = resolve_used_height(&style, &padding, &border, content_width, flex_height);
            (LaidOutContent::Flex(items), height)
        }
        BoxContent::Image(image_content) => {
            // When `apply_replaced_element_auto_size` has run, the case where both widths
            // were auto has already been replaced with concrete Lengths, so `resolve_height`
            // returns `Some` (a height of zero being a sensible default when no intrinsic
            // size is available, that is when the fetch or decode failed).
            // The `min-height`/`max-height` clamps apply as for any other content kind, but
            // the aspect ratio is not preserved.
            let height = resolve_used_height(&style, &padding, &border, content_width, 0.0);
            (LaidOutContent::Image(image_content.image.clone()), height)
        }
    };
    // The descendants are laid out, so the containing block is restored.
    pos.abs_cb = saved_cb;
    pos.cb_height = saved_cb_height;
    // Reflect the height taffy settled directly in the final layout pass
    // (specific to `layout_box_with_forced_size`).
    let content_height = forced_content_height.unwrap_or(content_height);
    margin.bottom = bottom_margins.collapsed();

    let marker = b.marker.as_deref().and_then(|text| {
        layout_list_marker(text, &style, fonts, content_x, content_y).map(Box::new)
    });

    let mut laid = LaidOutBox {
        node: b.node,
        layout: Layout {
            content: Rect {
                x: content_x,
                y: content_y,
                width: content_width,
                height: content_height,
            },
            padding,
            border,
            margin,
            fragment: FragmentPosition::Whole,
        },
        fragmentation: FragmentationHints::from(&style),
        has_visible_decoration: has_visible_decoration(&style, &border),
        is_float: style.float != Float::None,
        content,
        marker,
        link: b.link.clone(),
    };
    if offset_x != 0.0 {
        shift_box_x_in_place(&mut laid, offset_x);
    }
    if offset_y != 0.0 {
        // The delta of `shift_box_y_in_place` is the amount to subtract, so
        // moving down means `-dy`.
        shift_box_y_in_place(&mut laid, -offset_y);
    }
    (laid, bottom_margins)
}

/// Lay out `child`, an in-flow child of a block, below what `flow` holds, and move `flow` past
/// it. `first_child` is given for a child whose top margins collapse with its parent's: those
/// margins, and the y they leave for the child's margin box.
#[allow(clippy::too_many_arguments)]
fn layout_in_flow_child(
    child: &LayoutBox,
    child_style: &ComputedStyle,
    first_child: Option<(TopMargins, f32)>,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    float_ctx: &mut FloatContext,
    x: f32,
    flow: &mut BlockFlow,
    pos: &mut PosCtx,
) -> LaidOutBox {
    let in_parents_margin = first_child.is_some();
    let (top_margins, mut y) = first_child.unwrap_or_else(|| {
        let top_margins = MarginSearch::new(styles, float_ctx, flow.border_edge()).top_margins(
            child,
            child_style,
            containing_width,
            establishes_formatting_context(child_style),
            flow.margins,
            pos.cb_height,
        );
        let collapsed = flow.margins.join(top_margins.margins).collapsed();
        let overlap = flow.margins.collapsed() + top_margins.margins.collapsed() - collapsed;
        (top_margins, flow.y - overlap)
    });
    let margin_top = top_margins.margins.collapsed();
    let through = top_margins.through;
    // `clear` moves the border edge, not the margin edge, below the floats, and only where the
    // margins do not already do so (CSS2.1 section 9.5.2).
    let cleared = float_ctx.clearance(child_style.clear, y + margin_top);
    let has_clearance = !in_parents_margin && cleared > y + margin_top;
    if has_clearance {
        y = cleared - margin_top;
    }

    let (laid, bottom_margins) = layout_box_impl(
        child,
        styles,
        fonts,
        containing_width,
        None,
        None,
        false,
        Some(top_margins),
        float_ctx,
        x,
        y,
        pos,
    );
    match through {
        None => *flow = BlockFlow::new(y + laid.layout.margin_box_height(), bottom_margins),
        // The next box joins the margins of this empty one, which start above its edge.
        Some(margins) if has_clearance => {
            *flow = BlockFlow::new(y + margins.collapsed(), margins);
            flow.below_clearance = true;
        }
        Some(margins) if !in_parents_margin => {
            let margins = flow.margins.join(margins);
            *flow = BlockFlow {
                y: flow.y + margins.collapsed() - flow.margins.collapsed(),
                margins,
                ..*flow
            };
        }
        Some(_) => {}
    }
    laid
}

/// [`layout_in_flow_child`] for a top-level element laid out on its own (`Mode::Streaming`).
/// `flow` is that of `<body>`. The rest is as in [`layout_document_from_with_absolutes`].
pub(crate) fn layout_in_flow_root(
    root: &LayoutBox,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    start_x: f32,
    flow: &mut BlockFlow,
    page_size: (f32, f32),
) -> (LaidOutBox, Vec<PositionedBox>) {
    let mut absolutes = Vec::new();
    let mut pos = PosCtx::new(&mut absolutes, page_size);
    let laid = layout_in_flow_child(
        root,
        &box_style(root, styles),
        None,
        styles,
        fonts,
        containing_width,
        &mut FloatContext::new(),
        start_x,
        flow,
        &mut pos,
    );
    (laid, absolutes)
}

/// Lay out the marker of a `display: list-item` (with `list-style-position: outside`, or
/// having fallen back from `inside` because of block children). The marker is simply placed
/// independently outside the content box, in the left gutter, so the same logic handles
/// `b`'s content whether it is `BoxContent::Inline` or `Blocks`.
///
/// The implementation reuses exactly the same shaping as an ordinary text run (`shape_run`)
/// and returns the result as a `LineBox` with a single `runs` entry. That lets the drawing
/// side (`pdf::text::render_line`) be reused entirely unchanged.
fn layout_list_marker(
    text: &str,
    style: &ComputedStyle,
    fonts: &FontCollection,
    content_x: f32,
    content_y: f32,
) -> Option<LineBox> {
    let first_char = text.chars().next()?;
    let font_index = fonts.select_for_char(
        &style.font_family,
        style.font_weight,
        style.font_style,
        first_char,
    )?;
    let run = shape_run(text, font_index, fonts, style);
    let width = run.width;
    let height = run.line_height;
    Some(finish_line(
        vec![run],
        Vec::new(),
        width,
        content_x - LIST_MARKER_GAP - width,
        content_y,
        height,
        fonts,
    ))
}

/// Place a float child. The width resolution happens twice, here in `resolve_box_geometry`
/// and again in the real layout, because `float_ctx.place` needs the margin box width before
/// it can decide the placement coordinates (and getting an accurate width requires resolving
/// auto-size for a replaced element such as `<img>`, so the precomputation cannot be skipped).
#[allow(clippy::too_many_arguments)]
fn layout_float_child(
    child: &LayoutBox,
    child_style: &ComputedStyle,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    containing_width: f32,
    float_ctx: &mut FloatContext,
    containing_left: f32,
    preferred_top: f32,
    pos: &mut PosCtx,
) -> LaidOutBox {
    let (_, padding, border, margin, child_content_width) =
        resolve_box_geometry(child, styles, fonts, containing_width, None, pos.cb_height);
    let margin_box_width = margin.left
        + border.left
        + padding.left
        + child_content_width
        + padding.right
        + border.right
        + margin.right;

    let (float_x, float_y) = float_ctx.place(
        child_style.float,
        preferred_top,
        containing_left,
        containing_left + containing_width,
        margin_box_width,
    );

    let child_laid = layout_box(
        child,
        styles,
        fonts,
        containing_width,
        float_ctx,
        float_x,
        float_y,
        pos,
    );
    float_ctx.register(
        child_style.float,
        float_x,
        float_y,
        margin_box_width,
        child_laid.layout.margin_box_height(),
    );
    child_laid
}

/// Resolves the visual offset `(dx, dy)` from the top/right/bottom/left of a
/// `position: relative` element. As in the CSS spec, `top` wins over `bottom`
/// and `left` over `right`. A percentage `top`/`bottom` is relative to the
/// height of the containing block, but that height is not settled yet (to avoid
/// a circular dependency), so it is treated as 0: a known simplification.
pub(super) fn resolve_relative_offset(inset: &RelativeInset, containing_width: f32) -> (f32, f32) {
    let resolve =
        |primary: LengthPercentageOrAuto, secondary: LengthPercentageOrAuto, basis: f32| {
            match primary {
                LengthPercentageOrAuto::LengthPercentage(lp) => resolve_lp(lp, basis),
                LengthPercentageOrAuto::Auto => match secondary {
                    LengthPercentageOrAuto::LengthPercentage(lp) => -resolve_lp(lp, basis),
                    LengthPercentageOrAuto::Auto => 0.0,
                },
            }
        };
    let dx = resolve(inset.left, inset.right, containing_width);
    let dy = resolve(inset.top, inset.bottom, 0.0);
    (dx, dy)
}

/// Whether the combination of `style` and `border` (the computed thicknesses) actually draws
/// anything. `true` when there is a background colour, or when any of the four edges has a
/// positive thickness and a `border-style` other than `none` (the same condition under which
/// `pdf::decoration::render_box_decoration` really draws).
pub(crate) fn has_visible_decoration(style: &ComputedStyle, border: &EdgeSizes) -> bool {
    if style.background_color.alpha > 0.0 {
        return true;
    }
    // An element with only a `background-image` (no background colour or borders) cannot be
    // reached by `collect_image_uses`/`render_box` and is never drawn unless `place_split`
    // includes it among the boxes it generates a decoration fragment for (a `LaidOutBox` with a `node`).
    if style.background_image.is_some() {
        return true;
    }
    [
        (border.top, style.border_top_style),
        (border.right, style.border_right_style),
        (border.bottom, style.border_bottom_style),
        (border.left, style.border_left_style),
    ]
    .into_iter()
    .any(|(width, border_style)| width > 0.0 && border_style != BorderStyle::None)
}

/// A box's computed style.
///
/// A real element's style is borrowed from `styles` as-is. A `ComputedStyle` is over 1KB and
/// holds a `font_family: Vec<String>`, so cloning it piles up heap allocations on every
/// layout (it is called three times per cell in a table).
/// Only a caller that wants to modify it clones, via `into_owned`.
pub(super) fn box_style<'a>(
    b: &LayoutBox,
    styles: &'a HashMap<NodeId, Rc<ComputedStyle>>,
) -> Cow<'a, ComputedStyle> {
    match b.node {
        Some(node) => Cow::Borrowed(&styles[&node]),
        // An anonymous box (CSS2.1 9.2.1.1): a block with no margins, padding or borders.
        None => Cow::Owned(ComputedStyle {
            display: Display::Block,
            ..ComputedStyle::default()
        }),
    }
}

pub(super) fn resolve_lp(lp: LengthPercentage, basis: f32) -> f32 {
    match lp {
        LengthPercentage::Length(px) => px,
        LengthPercentage::Percentage(fraction) => fraction * basis,
        LengthPercentage::Calc { px, percent } => px + percent * basis,
    }
}

pub(crate) fn resolve_lpa_or_zero(lpa: LengthPercentageOrAuto, basis: f32) -> f32 {
    match lpa {
        LengthPercentageOrAuto::Auto => 0.0,
        LengthPercentageOrAuto::LengthPercentage(lp) => resolve_lp(lp, basis),
    }
}

/// A `width`, `min-width` or `max-width` value as a content-box width: under
/// `box-sizing: border-box` it includes the horizontal padding and border (`pb_x`), taken off here.
pub(super) fn to_content_box_width(style: &ComputedStyle, pb_x: f32, width: f32) -> f32 {
    if style.box_sizing == BoxSizing::BorderBox {
        (width - pb_x).max(0.0)
    } else {
        width
    }
}

/// Clamping the used width by `min-width`/`max-width`.
///
/// They are applied `max` then `min`, so `min-width` wins when `min-width > max-width`
/// (the same result as the procedure in CSS2.1 section 10.4). Under `box-sizing: border-box`
/// the `min-*`/`max-*` values are border-box based too, so as with `width` the padding and
/// border are subtracted to bring them to content-box before comparing.
pub(crate) fn clamp_used_width(
    style: &ComputedStyle,
    containing_width: f32,
    padding_lr: f32,
    border_lr: f32,
    width: f32,
) -> f32 {
    let to_content_box = |v: f32| to_content_box_width(style, padding_lr + border_lr, v);

    let mut used = width;
    if let MaxSize::LengthPercentage(lp) = style.max_width {
        used = used.min(to_content_box(resolve_lp(lp, containing_width)));
    }
    used.max(to_content_box(resolve_lp(
        style.min_width,
        containing_width,
    )))
    .max(0.0)
}

fn has_percent(lp: LengthPercentage) -> bool {
    match lp {
        LengthPercentage::Length(_) => false,
        LengthPercentage::Percentage(_) => true,
        LengthPercentage::Calc { percent, .. } => percent != 0.0,
    }
}

/// Resolve the percentage `height`/`min-height`/`max-height` of `style` against the height of
/// its containing block (CSS 2.1 section 10.5), so the rest of the height logic only sees
/// lengths. `cb_height` is `None` when that height is not specified explicitly (depends on the
/// content): then a percentage `height` computes to `auto`, `min-height` to `0` and
/// `max-height` to `none`. A `calc()` mixing a length and a percentage follows the same rule.
pub(super) fn resolve_percentage_heights(style: &mut ComputedStyle, cb_height: Option<f32>) {
    let resolve = |lp: LengthPercentage| -> Option<LengthPercentage> {
        if !has_percent(lp) {
            return Some(lp);
        }
        cb_height.map(|h| LengthPercentage::Length(resolve_lp(lp, h)))
    };
    if let LengthPercentageOrAuto::LengthPercentage(lp) = style.height {
        style.height = match resolve(lp) {
            Some(lp) => LengthPercentageOrAuto::LengthPercentage(lp),
            None => LengthPercentageOrAuto::Auto,
        };
    }
    style.min_height = resolve(style.min_height).unwrap_or(LengthPercentage::Length(0.0));
    if let MaxSize::LengthPercentage(lp) = style.max_height {
        style.max_height = match resolve(lp) {
            Some(lp) => MaxSize::LengthPercentage(lp),
            None => MaxSize::None,
        };
    }
}

/// The content height of a box when its `height` is specified explicitly (percentages having
/// been resolved by [`resolve_percentage_heights`]), clamped by `min-height`/`max-height`.
/// `None` when the height depends on the content.
fn resolve_definite_content_height(
    style: &ComputedStyle,
    padding: &EdgeSizes,
    border: &EdgeSizes,
) -> Option<f32> {
    let padding_tb = padding.top + padding.bottom;
    let border_tb = border.top + border.bottom;
    let height = resolve_height(style, padding_tb, border_tb)?;
    Some(clamp_used_height(style, padding_tb, border_tb, height))
}

/// Clamping the used height by `min-height`/`max-height`. A percentage that
/// [`resolve_percentage_heights`] could not resolve has already become `0`/`none`, so only
/// lengths are left here.
pub(crate) fn clamp_used_height(
    style: &ComputedStyle,
    padding_tb: f32,
    border_tb: f32,
    height: f32,
) -> f32 {
    let to_content_box = |v: f32| {
        if style.box_sizing == BoxSizing::BorderBox {
            (v - padding_tb - border_tb).max(0.0)
        } else {
            v
        }
    };

    let mut used = height;
    if let MaxSize::LengthPercentage(lp) = style.max_height {
        if let Some(px) = definite_height_px(lp) {
            used = used.min(to_content_box(px));
        }
    }
    if let Some(px) = definite_height_px(style.min_height) {
        used = used.max(to_content_box(px));
    }
    used.max(0.0)
}

/// The absolute length (px) usable in the vertical direction. A percentage, or a `calc` with a
/// percentage component, returns `None` (is ignored): the containing block height is indefinite.
fn definite_height_px(lp: LengthPercentage) -> Option<f32> {
    match lp {
        LengthPercentage::Length(px) => Some(px),
        LengthPercentage::Percentage(_) => None,
        LengthPercentage::Calc { px, percent: 0.0 } => Some(px),
        LengthPercentage::Calc { .. } => None,
    }
}

pub(crate) fn resolve_padding(style: &ComputedStyle, basis: f32) -> EdgeSizes {
    EdgeSizes {
        top: resolve_lp(style.padding_top, basis),
        right: resolve_lp(style.padding_right, basis),
        bottom: resolve_lp(style.padding_bottom, basis),
        left: resolve_lp(style.padding_left, basis),
    }
}

/// An edge with `border-style: none` has a used value of `0` regardless of its `border-width`
/// (CSS2.1 8.5.3). That rounding has to be reflected in layout (width calculation) too.
pub(crate) fn resolve_border(style: &ComputedStyle) -> EdgeSizes {
    let width_or_zero = |width: Length, border_style: BorderStyle| {
        if border_style == BorderStyle::None {
            0.0
        } else {
            width.0
        }
    };
    EdgeSizes {
        top: width_or_zero(style.border_top_width, style.border_top_style),
        right: width_or_zero(style.border_right_width, style.border_right_style),
        bottom: width_or_zero(style.border_bottom_width, style.border_bottom_style),
        left: width_or_zero(style.border_left_width, style.border_left_style),
    }
}

/// The used height: the value chosen in the order "explicit `height`, then derived from
/// `aspect-ratio`, then `auto_height` (the height derived from the content)", clamped by
/// `min-height`/`max-height`. A table cell is never shorter than `auto_height`: its `height`
/// is a minimum (CSS 2.1 section 17.5.3).
pub(crate) fn resolve_used_height(
    style: &ComputedStyle,
    padding: &EdgeSizes,
    border: &EdgeSizes,
    content_width: f32,
    auto_height: f32,
) -> f32 {
    let padding_tb = padding.top + padding.bottom;
    let border_tb = border.top + border.bottom;
    let height = resolve_height(style, padding_tb, border_tb)
        .or_else(|| aspect_ratio_height(style, padding, border, content_width))
        .unwrap_or(auto_height);
    let used = clamp_used_height(style, padding_tb, border_tb, height);
    if style.display == Display::TableCell {
        used.max(auto_height)
    } else {
        used
    }
}

/// The content height derived from `aspect-ratio`. `None` if there is no ratio. The box the
/// ratio applies to follows `box-sizing`.
fn aspect_ratio_height(
    style: &ComputedStyle,
    padding: &EdgeSizes,
    border: &EdgeSizes,
    content_width: f32,
) -> Option<f32> {
    let ratio = style.aspect_ratio.ratio?;
    if style.box_sizing == BoxSizing::BorderBox {
        let border_box_width =
            content_width + padding.left + padding.right + border.left + border.right;
        Some(
            (border_box_width / ratio - padding.top - padding.bottom - border.top - border.bottom)
                .max(0.0),
        )
    } else {
        Some(content_width / ratio)
    }
}

/// The content width derived from `aspect-ratio`. Used where the height is settled and
/// `width: auto` is in a shrink-to-fit context (a float, `inline-block`, absolute positioning
/// or `<img>`). It is not called for `width: auto` on a normal-flow block, where stretch wins.
pub(crate) fn aspect_ratio_width(
    style: &ComputedStyle,
    padding: &EdgeSizes,
    border: &EdgeSizes,
) -> Option<f32> {
    let content_height = resolve_height(
        style,
        padding.top + padding.bottom,
        border.top + border.bottom,
    )?;
    aspect_ratio_width_for_height(style, padding, border, content_height)
}

/// The content width `aspect-ratio` gives for `content_height`. `None` without a ratio.
fn aspect_ratio_width_for_height(
    style: &ComputedStyle,
    padding: &EdgeSizes,
    border: &EdgeSizes,
    content_height: f32,
) -> Option<f32> {
    let ratio = style.aspect_ratio.ratio?;
    if style.box_sizing == BoxSizing::BorderBox {
        let border_box_height =
            content_height + padding.top + padding.bottom + border.top + border.bottom;
        Some(
            (border_box_height * ratio - padding.left - padding.right - border.left - border.right)
                .max(0.0),
        )
    } else {
        Some(content_height * ratio)
    }
}

/// Return the `height` if it is given explicitly. `auto`, and a percentage (the containing
/// block's height being indefinite), give `None`, and the caller uses the content height
/// instead. Under `box-sizing: border-box` the value is the border-box height, so
/// `padding_tb`/`border_tb` are subtracted to bring it to content-box.
fn resolve_height(style: &ComputedStyle, padding_tb: f32, border_tb: f32) -> Option<f32> {
    let LengthPercentageOrAuto::LengthPercentage(lp) = style.height else {
        return None;
    };
    let px = definite_height_px(lp)?;
    Some(if style.box_sizing == BoxSizing::BorderBox {
        (px - padding_tb - border_tb).max(0.0)
    } else {
        px
    })
}

/// Only where both `width` and `height` of a replaced element (`<img>`) are `auto`, apply a
/// simplified version of CSS2.2 sections 10.3.2 and 10.6.2 (resolution from a replaced
/// element's intrinsic size): use the intrinsic size (on a successful decode), clamped with
/// its ratio kept.
///
/// Where CSS gives exactly one of `width`/`height` explicitly, the other is derived from the
/// used ratio (the `aspect-ratio` setting, or the intrinsic ratio when there is none).
/// "A settled width with `height: auto`" is derived downstream by [`resolve_used_height`],
/// so nothing happens here.
pub(super) fn apply_replaced_element_auto_size(
    style: &mut ComputedStyle,
    image: &ImageBoxContent,
    containing_width: f32,
) {
    // Bake the intrinsic ratio into the computed style. The general logic downstream then
    // only has to say "use `style.aspect_ratio.ratio` if it is there".
    if style.aspect_ratio.auto {
        if let Some(ratio) = intrinsic_ratio(image) {
            style.aspect_ratio.ratio = Some(ratio);
        }
    }

    let width_is_auto = matches!(style.width, LengthPercentageOrAuto::Auto);
    let height_is_auto = matches!(style.height, LengthPercentageOrAuto::Auto);

    let padding = resolve_padding(style, containing_width);
    let border = resolve_border(style);

    if !width_is_auto {
        return;
    }
    if !height_is_auto {
        // A settled height with `width: auto`. `width: auto` on a replaced element is
        // shrink-to-fit (not an ordinary block's stretch), so the width follows from the ratio
        // and the clamped height.
        let padding_tb = padding.top + padding.bottom;
        let border_tb = border.top + border.bottom;
        let width = resolve_height(style, padding_tb, border_tb)
            .map(|height| clamp_used_height(style, padding_tb, border_tb, height))
            .and_then(|height| aspect_ratio_width_for_height(style, &padding, &border, height));
        if let Some(width) = width {
            style.width = LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Length(width));
        }
        return;
    }

    // Both `auto`: the intrinsic size (0x0 if the image failed).
    let (width, height) = image
        .image
        .as_ref()
        .map_or((0.0, 0.0), |prepared| (prepared.width, prepared.height));

    // An `aspect-ratio` given without `auto` (`aspect-ratio: 16 / 9`, say) wins over the
    // intrinsic ratio. The width stays intrinsic and only the height is redecided by the ratio.
    let height = if style.aspect_ratio.auto {
        height
    } else {
        aspect_ratio_height(style, &padding, &border, width).unwrap_or(height)
    };

    // Clamp both axes together so the ratio is kept.
    let (width, height) =
        constrain_replaced_size(style, containing_width, &padding, &border, width, height);
    // `width`/`height` are read as border-box lengths under `box-sizing: border-box`, but a
    // size taken from the image is the content box.
    let (width, height) = if style.box_sizing == BoxSizing::BorderBox {
        (
            width + padding.left + padding.right + border.left + border.right,
            height + padding.top + padding.bottom + border.top + border.bottom,
        )
    } else {
        (width, height)
    };

    style.width = LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Length(width));
    style.height = LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Length(height));
}

/// The content-box `(width, height)` a replaced element with `width` and `height` both
/// `auto` settles on, for callers that size it before laying it out (a flex or grid item
/// measured by taffy). `None` when either of them is set.
pub(super) fn replaced_auto_content_size(
    style: &ComputedStyle,
    image: &ImageBoxContent,
    containing_width: f32,
) -> Option<(f32, f32)> {
    if !matches!(style.width, LengthPercentageOrAuto::Auto)
        || !matches!(style.height, LengthPercentageOrAuto::Auto)
    {
        return None;
    }
    let mut style = style.clone();
    apply_replaced_element_auto_size(&mut style, image, containing_width);
    let width = resolve_lpa_or_zero(style.width, containing_width);
    let height = resolve_lpa_or_zero(style.height, containing_width);
    if style.box_sizing == BoxSizing::BorderBox {
        let padding = resolve_padding(&style, containing_width);
        let border = resolve_border(&style);
        Some((
            (width - padding.left - padding.right - border.left - border.right).max(0.0),
            (height - padding.top - padding.bottom - border.top - border.bottom).max(0.0),
        ))
    } else {
        Some((width, height))
    }
}

/// Resolve `min-width`/`max-width`/`min-height`/`max-height` of a replaced element whose
/// `width` and `height` are both `auto`, keeping the aspect ratio where the constraints allow
/// (the table in CSS2.2 section 10.4). Returns the content-box `(width, height)`.
///
/// The limits are brought to content-box under `box-sizing: border-box` in the same way as
/// [`clamp_used_width`]/[`clamp_used_height`], and a percentage `min-height`/`max-height` is
/// ignored for the same reason (the containing block's height is indefinite).
fn constrain_replaced_size(
    style: &ComputedStyle,
    containing_width: f32,
    padding: &EdgeSizes,
    border: &EdgeSizes,
    width: f32,
    height: f32,
) -> (f32, f32) {
    if width <= 0.0 || height <= 0.0 {
        return (width, height);
    }

    let padding_lr = padding.left + padding.right;
    let border_lr = border.left + border.right;
    let padding_tb = padding.top + padding.bottom;
    let border_tb = border.top + border.bottom;
    let border_box = style.box_sizing == BoxSizing::BorderBox;
    let to_content_w = |v: f32| {
        if border_box {
            (v - padding_lr - border_lr).max(0.0)
        } else {
            v
        }
    };
    let to_content_h = |v: f32| {
        if border_box {
            (v - padding_tb - border_tb).max(0.0)
        } else {
            v
        }
    };

    let min_w = to_content_w(resolve_lp(style.min_width, containing_width));
    let max_w = match style.max_width {
        MaxSize::LengthPercentage(lp) => to_content_w(resolve_lp(lp, containing_width)),
        MaxSize::None => f32::INFINITY,
    }
    .max(min_w);
    let min_h = definite_height_px(style.min_height)
        .map(to_content_h)
        .unwrap_or(0.0);
    let max_h = match style.max_height {
        MaxSize::LengthPercentage(lp) => definite_height_px(lp).map(to_content_h),
        MaxSize::None => None,
    }
    .unwrap_or(f32::INFINITY)
    .max(min_h);

    let (w, h) = (width, height);
    match (w > max_w, w < min_w, h > max_h, h < min_h) {
        (true, _, true, _) if max_w / w <= max_h / h => (max_w, (max_w * h / w).max(min_h)),
        (true, _, true, _) => ((max_h * w / h).max(min_w), max_h),
        (_, true, _, true) if min_w / w <= min_h / h => ((min_h * w / h).min(max_w), min_h),
        (_, true, _, true) => (min_w, (min_w * h / w).min(max_h)),
        (_, true, true, _) => (min_w, max_h),
        (true, _, _, true) => (max_w, min_h),
        (true, _, _, _) => (max_w, (max_w * h / w).max(min_h)),
        (_, true, _, _) => (min_w, (min_w * h / w).min(max_h)),
        (_, _, true, _) => ((max_h * w / h).max(min_w), max_h),
        (_, _, _, true) => ((min_h * w / h).min(max_w), min_h),
        _ => (w, h),
    }
}

/// The image's intrinsic aspect ratio (`width / height`). `None` when it has not been
/// decoded, or when the height is 0.
fn intrinsic_ratio(image: &ImageBoxContent) -> Option<f32> {
    let prepared = image.image.as_ref()?;
    (prepared.height > 0.0).then(|| prepared.width / prepared.height)
}

/// Whether a box with `style` establishes a new block formatting context by its own style
/// (CSS2.1 section 9.4.1). Flex and grid items do too, but that follows from their parent,
/// so their callers say so through `layout_box_impl`'s `own_formatting_context`. The root
/// element is left out: its margins are 0 by default, and it is laid out as an ordinary block.
fn establishes_formatting_context(style: &ComputedStyle) -> bool {
    style.float != Float::None
        || style.position.is_out_of_flow()
        || style.overflow != Overflow::Visible
        || matches!(
            style.display,
            Display::InlineBlock | Display::TableCell | Display::TableCaption
        )
}

/// Vertical margins with nothing between them, which collapse into one (CSS2.1 section 8.3.1):
/// the largest positive one plus the most negative one. The two are kept apart, because more
/// margins can still join.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct AdjoiningMargins {
    positive: f32,
    negative: f32,
}

impl AdjoiningMargins {
    pub(crate) fn new(margin: f32) -> Self {
        Self {
            positive: margin.max(0.0),
            negative: margin.min(0.0),
        }
    }

    fn join(self, other: Self) -> Self {
        Self {
            positive: self.positive.max(other.positive),
            negative: self.negative.min(other.negative),
        }
    }

    fn collapsed(self) -> f32 {
        self.positive + self.negative
    }
}

/// Where the next in-flow child of a block goes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BlockFlow {
    /// The bottom margin edge of the last child, or the top of the content before the first.
    y: f32,
    /// The margins above `y`, which the next child's top margins join.
    margins: AdjoiningMargins,
    /// Whether `margins` are those of an empty box that `clear` moved below a float. They do
    /// not collapse with the bottom margin of the block they are in.
    below_clearance: bool,
}

impl BlockFlow {
    pub(crate) fn new(y: f32, margins: AdjoiningMargins) -> Self {
        Self {
            y,
            margins,
            below_clearance: false,
        }
    }

    /// The highest y for a float that comes next.
    pub(crate) fn y(&self) -> f32 {
        self.y
    }

    /// Leave `height` empty.
    pub(crate) fn advance(&mut self, height: f32) {
        self.y += height;
    }

    /// The bottom border edge of the last child.
    fn border_edge(&self) -> f32 {
        self.y - self.margins.collapsed()
    }
}

/// The margins that meet at the top of a box.
#[derive(Debug, Default)]
struct TopMargins {
    /// The box's own top margin and those of the first children it collapses with, which
    /// together put its top border edge in place.
    margins: AdjoiningMargins,
    /// Those first in-flow children, in order. Only the last one can have any content.
    first_children: Vec<TopMargins>,
    /// For an empty box with no height, where the margins above and below it meet: `margins`
    /// and its bottom margin.
    through: Option<AdjoiningMargins>,
}

/// Finds the margins that meet at the top of a box before it is laid out.
struct MarginSearch<'a> {
    styles: &'a HashMap<NodeId, Rc<ComputedStyle>>,
    /// The floats already placed.
    float_ctx: &'a FloatContext,
    /// The bottom border edge of the last box above.
    y: f32,
    /// The sides with a float among the boxes searched so far. It goes to the top of a box
    /// that is still to be placed, so a box with `clear` after it always has to move.
    left_float: bool,
    right_float: bool,
}

impl<'a> MarginSearch<'a> {
    fn new(
        styles: &'a HashMap<NodeId, Rc<ComputedStyle>>,
        float_ctx: &'a FloatContext,
        y: f32,
    ) -> Self {
        Self {
            styles,
            float_ctx,
            y,
            left_float: false,
            right_float: false,
        }
    }

    /// The margins at the top of `b`. `above` are the ones between `self.y` and the box.
    fn top_margins(
        &mut self,
        b: &LayoutBox,
        style: &ComputedStyle,
        containing_width: f32,
        own_formatting_context: bool,
        above: AdjoiningMargins,
        cb_height: Option<f32>,
    ) -> TopMargins {
        let mut top = TopMargins {
            margins: AdjoiningMargins::new(resolve_lpa_or_zero(style.margin_top, containing_width)),
            ..TopMargins::default()
        };
        // A box that establishes a formatting context keeps its children's margins inside it,
        // and its own top and bottom margins do not collapse together either.
        if own_formatting_context {
            return top;
        }
        let padding = resolve_padding(style, containing_width);
        let border = resolve_border(style);
        let is_empty = match &b.content {
            BoxContent::Blocks(_) if padding.top > 0.0 || border.top > 0.0 => return top,
            BoxContent::Blocks(children) => {
                let style = with_resolved_heights(style, cb_height);
                let (content_width, _, _) = resolve_width_and_horizontal_margins(
                    &style,
                    containing_width,
                    padding.left + padding.right,
                    border.left + border.right,
                );
                let cb_height = match b.node {
                    None => cb_height,
                    Some(_) => resolve_definite_content_height(&style, &padding, &border),
                };
                self.join_first_children(&mut top, children, content_width, above, cb_height)
            }
            BoxContent::Inline(spans) => {
                padding.top == 0.0 && border.top == 0.0 && !has_line(self.styles, spans)
            }
            BoxContent::Table(_)
            | BoxContent::Image(_)
            | BoxContent::Flex(_)
            | BoxContent::Grid(_) => false,
        };
        if is_empty && padding.bottom == 0.0 && border.bottom == 0.0 {
            let style = with_resolved_heights(style, cb_height);
            // Any width does: a height that follows from it is not 0.
            if resolve_used_height(&style, &padding, &border, 1.0, 0.0) == 0.0 {
                let bottom = resolve_lpa_or_zero(style.margin_bottom, containing_width);
                top.through = Some(top.margins.join(AdjoiningMargins::new(bottom)));
            }
        }
        top
    }

    /// Join the margins of the first in-flow children to `top`, the margins of their parent.
    /// Returns whether the parent holds nothing.
    fn join_first_children(
        &mut self,
        top: &mut TopMargins,
        children: &[LayoutBox],
        content_width: f32,
        above: AdjoiningMargins,
        cb_height: Option<f32>,
    ) -> bool {
        let mut is_empty = true;
        for child in children {
            let style = box_style(child, self.styles);
            if style.position.is_out_of_flow() {
                continue;
            }
            match style.float {
                Float::None => {}
                side => {
                    self.left_float |= side == Float::Left;
                    self.right_float |= side == Float::Right;
                    // The parent grows to contain the float.
                    is_empty = false;
                    continue;
                }
            }
            let has_float_to_clear = match style.clear {
                Clear::None => false,
                Clear::Left => self.left_float,
                Clear::Right => self.right_float,
                Clear::Both => self.left_float || self.right_float,
            };
            if has_float_to_clear {
                return false;
            }
            let child_top = self.top_margins(
                child,
                &style,
                content_width,
                establishes_formatting_context(&style),
                above.join(top.margins),
                cb_height,
            );
            let margins = top.margins.join(child_top.margins);
            let border_top = self.y + above.join(margins).collapsed();
            if self.float_ctx.clearance(style.clear, border_top) > border_top {
                return false;
            }
            let through = child_top.through;
            top.margins = top.margins.join(through.unwrap_or(child_top.margins));
            top.first_children.push(child_top);
            if through.is_none() {
                return false;
            }
        }
        is_empty
    }
}

/// `style` with the percentages of its heights resolved ([`resolve_percentage_heights`]).
fn with_resolved_heights(style: &ComputedStyle, cb_height: Option<f32>) -> Cow<'_, ComputedStyle> {
    let has_percentage = matches!(style.height, LengthPercentageOrAuto::LengthPercentage(lp) if has_percent(lp))
        || has_percent(style.min_height)
        || matches!(style.max_height, MaxSize::LengthPercentage(lp) if has_percent(lp));
    if !has_percentage {
        return Cow::Borrowed(style);
    }
    let mut style = style.clone();
    resolve_percentage_heights(&mut style, cb_height);
    Cow::Owned(style)
}

/// Whether the text `spans` make at least one line.
fn has_line(styles: &HashMap<NodeId, Rc<ComputedStyle>>, spans: &[InlineSpan]) -> bool {
    spans.iter().any(|span| {
        let is_preserved = || {
            !span.text.is_empty()
                && styles.get(&span.node).map(|s| s.white_space) == Some(WhiteSpace::Pre)
        };
        span.is_forced_break
            || span.atomic.is_some()
            || !white_space::is_collapsible_only(&span.text)
            || is_preserved()
    })
}

/// A simplified version of CSS2.1 section 10.3.3 (block-level, non-replaced elements).
/// `margin-left + border-left + padding-left + width + padding-right + border-right + margin-right
/// = the containing block's width`, fill in whichever items are `auto`.
pub(crate) fn resolve_width_and_horizontal_margins(
    style: &ComputedStyle,
    containing_width: f32,
    padding_lr: f32,
    border_lr: f32,
) -> (f32, f32, f32) {
    let (width, margin_left, margin_right) =
        solve_horizontal(style, containing_width, padding_lr, border_lr, None);

    // Clamp by `min-width`/`max-width`, and if the value changed, re-solve the horizontal
    // equation treating that width as though it had been given explicitly (CSS2.1 section
    // 10.4). Without that, a setting such as `width: auto; max-width: 600px; margin: 0 auto`
    // would keep the margin autos that the auto-width branch had squashed to 0, and never centre.

    let clamped = clamp_used_width(style, containing_width, padding_lr, border_lr, width);
    if clamped == width {
        return (width, margin_left, margin_right);
    }
    solve_horizontal(
        style,
        containing_width,
        padding_lr,
        border_lr,
        Some(clamped),
    )
}

/// Solve CSS2.1 section 10.3.3's horizontal equation (margin-left + border + padding +
/// width + margin-right = the containing width). Passing `Some` for `used_width` treats that
/// value (content-box based and already converted) as an explicitly given `width`
/// (for re-solving after the min/max width clamp).
fn solve_horizontal(
    style: &ComputedStyle,
    containing_width: f32,
    padding_lr: f32,
    border_lr: f32,
    used_width: Option<f32>,
) -> (f32, f32, f32) {
    let margin_left_is_auto = matches!(style.margin_left, LengthPercentageOrAuto::Auto);
    let margin_right_is_auto = matches!(style.margin_right, LengthPercentageOrAuto::Auto);

    let specified_width = match used_width {
        Some(w) => Some(w),
        None if matches!(style.width, LengthPercentageOrAuto::Auto) => None,
        None => {
            // Under `box-sizing: border-box` the value is the border-box width, so padding
            // and border are subtracted to bring it to content-box before it is handed to the
            // existing equation.
            let width = resolve_lpa_or_zero(style.width, containing_width);
            Some(if style.box_sizing == BoxSizing::BorderBox {
                (width - padding_lr - border_lr).max(0.0)
            } else {
                width
            })
        }
    };

    let Some(width) = specified_width else {
        let margin_left = resolve_lpa_or_zero(style.margin_left, containing_width);
        let margin_right = resolve_lpa_or_zero(style.margin_right, containing_width);
        let width =
            (containing_width - margin_left - border_lr - padding_lr - margin_right).max(0.0);
        return (width, margin_left, margin_right);
    };

    let remaining = (containing_width - border_lr - padding_lr - width).max(0.0);

    match (margin_left_is_auto, margin_right_is_auto) {
        (true, true) => {
            let half = remaining / 2.0;
            (width, half, half)
        }
        (true, false) => {
            let margin_right = resolve_lpa_or_zero(style.margin_right, containing_width);
            (width, (remaining - margin_right).max(0.0), margin_right)
        }
        (false, true) => {
            let margin_left = resolve_lpa_or_zero(style.margin_left, containing_width);
            (width, margin_left, (remaining - margin_left).max(0.0))
        }
        (false, false) => {
            // Over-constrained (CSS2.1 section 10.3.3): where width, margin-left and
            // margin-right are all given explicitly, the margin-right value is ignored and
            // its used value is recomputed so that the equation (margin-left + border/padding
            // + width + margin-right = the containing width) holds exactly (it may come out
            // negative). Under `direction: rtl` margin-left should be recomputed instead, but
            // rtl itself is unsupported, so ltr is always assumed.
            let margin_left = resolve_lpa_or_zero(style.margin_left, containing_width);
            let margin_right = containing_width - border_lr - padding_lr - width - margin_left;
            (width, margin_left, margin_right)
        }
    }
}

/// Return a copy of `b`'s whole subtree with its Y coordinates translated by `delta`.
/// `paginate.rs` uses it to convert from continuous whole-page coordinates to within-page
/// coordinates (subtracting `delta`). `table.rs` also uses it to place a caption for
/// `caption-side: bottom` (passing a negative `delta` to move it downwards).
/// Move each line's atomic inline boxes (`display: inline-block`) to match the line's
/// settled position (`line.rect` and the baseline).
///
/// `layout::inline` lays their contents out before the line's vertical position is known
/// (at the origin 0,0), so they are all translated here. Vertically they are placed so that
/// the bottom of the margin box sits on the baseline.
fn place_atomic_inlines(lines: &mut [LineBox]) {
    for line in lines.iter_mut() {
        let baseline_y = line.rect.y + line.baseline;
        for atomic in line.atomics.iter_mut() {
            // The target position of the top left of the margin box.
            let target_x = line.rect.x + atomic.x_offset;
            let target_y = baseline_y - atomic.baseline_shift - atomic.margin_box_height
                + atomic.baseline_from_bottom;
            // The current top left of the margin box (laid out at the origin 0, so it follows
            // from the content coordinates minus margin/border/padding).
            let layout = atomic.content.layout;
            let current_x =
                layout.content.x - layout.padding.left - layout.border.left + -layout.margin.left;
            let current_y =
                layout.content.y - layout.padding.top - layout.border.top - layout.margin.top;
            // Note that `shift_box_y`'s `delta` is an amount to subtract (`shift_rect_y` does
            // `y -= delta`), whereas `shift_box_x`'s is an amount to add.
            shift_box_y_in_place(&mut atomic.content, current_y - target_y);
            shift_box_x_in_place(&mut atomic.content, target_x - current_x);
        }
    }
}

/// The x-direction counterpart of [`shift_box_y`] (used for horizontal placement of atomic inline boxes).
pub(super) fn shift_box_x(b: &LaidOutBox, delta: f32) -> LaidOutBox {
    let mut shifted = b.clone();
    shift_box_x_in_place(&mut shifted, delta);
    shifted
}

/// The in-place version of [`shift_box_x`] (for the same reason as [`shift_box_y_in_place`]).
pub(super) fn shift_box_x_in_place(b: &mut LaidOutBox, delta: f32) {
    b.layout.content.x += delta;
    if let Some(marker) = &mut b.marker {
        marker.rect.x += delta;
    }

    match &mut b.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            for child in children.iter_mut() {
                shift_box_x_in_place(child, delta);
            }
        }
        LaidOutContent::Grid(grid) => {
            for row in grid.rows.iter_mut() {
                for item in row.items.iter_mut() {
                    shift_box_x_in_place(item, delta);
                }
            }
        }
        LaidOutContent::Inline(lines) => {
            for line in lines.iter_mut() {
                line.rect.x += delta;
                for atomic in line.atomics.iter_mut() {
                    shift_box_x_in_place(&mut atomic.content, delta);
                }
            }
        }
        LaidOutContent::Table(table) => {
            if let Some(caption) = &mut table.caption {
                shift_box_x_in_place(caption, delta);
            }
            for row in table.rows.iter_mut() {
                for cell in row.cells.iter_mut() {
                    shift_box_x_in_place(cell, delta);
                }
            }
        }
        LaidOutContent::Image(_) => {}
    }
}

pub(super) fn shift_box_y(b: &LaidOutBox, delta: f32) -> LaidOutBox {
    let mut shifted = b.clone();
    shift_box_y_in_place(&mut shifted, delta);
    shifted
}

/// The in-place version of [`shift_box_y`].
///
/// Cloning the subtree at every level of the recursion would rebuild the same data once per
/// level, inflating both the time and the peak memory for nothing. The move can be done on a
/// borrow, so the caller clones once, only when it has to.
pub(crate) fn shift_box_y_in_place(b: &mut LaidOutBox, delta: f32) {
    shift_rect_y(&mut b.layout.content, delta);
    if let Some(marker) = &mut b.marker {
        shift_rect_y(&mut marker.rect, delta);
    }

    match &mut b.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            for child in children.iter_mut() {
                shift_box_y_in_place(child, delta);
            }
        }
        LaidOutContent::Grid(grid) => {
            for row in grid.rows.iter_mut() {
                // A row band's top and bottom live in the same coordinate space
                // as the items in it, so they move the way `shift_rect_y` does:
                // by subtracting `delta`.
                row.top -= delta;
                row.bottom -= delta;
                for item in row.items.iter_mut() {
                    shift_box_y_in_place(item, delta);
                }
            }
        }
        LaidOutContent::Inline(lines) => {
            for line in lines.iter_mut() {
                shift_rect_y(&mut line.rect, delta);
                // The atomic boxes in a line move with the line.
                for atomic in line.atomics.iter_mut() {
                    shift_box_y_in_place(&mut atomic.content, delta);
                }
            }
        }
        LaidOutContent::Table(table) => {
            if let Some(caption) = &mut table.caption {
                shift_box_y_in_place(caption, delta);
            }
            for row in table.rows.iter_mut() {
                row.top -= delta;
                row.bottom -= delta;
                for cell in row.cells.iter_mut() {
                    shift_box_y_in_place(cell, delta);
                }
            }
        }
        // Translating `b.layout.content` (at the top of this function) is enough. An image
        // has no child that carries a Rect of its own, unlike the lines of an `Inline`.
        LaidOutContent::Image(_) => {}
    }
}

fn shift_rect_y(rect: &mut Rect, delta: f32) {
    rect.y -= delta;
}

/// Shift only `b`'s contents (its child boxes, lines, or table rows and cells) vertically,
/// leaving `b`'s own position (`b.layout`) unchanged. It is deliberately distinct from
/// `shift_box_y`, which translates everything including the box itself: in the table cell
/// `vertical-align` implementation, the cell's own height and position are already settled by
/// the row height equalisation and must not change, while the content inside does need moving.
pub(super) fn shift_content_vertical(b: &LaidOutBox, delta: f32) -> LaidOutBox {
    let mut b = b.clone();

    match &mut b.content {
        LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
            for child in children.iter_mut() {
                *child = shift_box_y(child, delta);
            }
        }
        LaidOutContent::Grid(grid) => {
            for row in grid.rows.iter_mut() {
                row.top -= delta;
                row.bottom -= delta;
                for item in row.items.iter_mut() {
                    *item = shift_box_y(item, delta);
                }
            }
        }
        LaidOutContent::Inline(lines) => {
            for line in lines.iter_mut() {
                shift_rect_y(&mut line.rect, delta);
                // The atomic boxes in a line move with the line.
                for atomic in line.atomics.iter_mut() {
                    atomic.content = shift_box_y(&atomic.content, delta);
                }
            }
        }
        LaidOutContent::Table(table) => {
            if let Some(caption) = &mut table.caption {
                **caption = shift_box_y(caption, delta);
            }
            for row in table.rows.iter_mut() {
                row.top -= delta;
                row.bottom -= delta;
                for cell in row.cells.iter_mut() {
                    *cell = shift_box_y(cell, delta);
                }
            }
        }
        // An `Image` has no child carrying a Rect of its own, unlike the lines of an
        // `Inline`, so there is nothing to move (the `vertical-align` of an image nested in a
        // cell is left to moving the cell's whole content as one block).
        LaidOutContent::Image(_) => {}
    }

    b
}

#[cfg(test)]
mod tests {
    use super::super::box_tree::build_box_tree;
    use super::*;
    use crate::fonts::Font;
    use crate::html::{self, Dom, NodeData};
    use crate::pdf::{ImagePlane, PlaneColorSpace};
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

    fn find_box(b: &LayoutBox, target: NodeId) -> Option<&LayoutBox> {
        if b.node == Some(target) {
            return Some(b);
        }
        if let BoxContent::Blocks(children) = &b.content {
            for child in children {
                if let Some(found) = find_box(child, target) {
                    return Some(found);
                }
            }
        }
        None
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
    fn display_none_excludes_element_and_subtree() {
        let dom = html::parse(
            br#"<div><p class="hidden">hidden</p><p class="visible">visible</p></div>"#,
        );
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".hidden { display: none; }");
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        let (hidden_p, visible_p) = (ps[0], ps[1]);

        assert!(find_box(&tree, hidden_p).is_none());
        assert!(find_box(&tree, visible_p).is_some());
    }

    #[test]
    fn mixed_block_and_inline_children_get_anonymous_block_wrapping() {
        let dom = html::parse(br#"<div class="outer">before <p>P</p> after</div>"#);
        let ua = user_agent_stylesheet();
        let author = Stylesheet::default();
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);

        let div_box = find_box(&tree, divs[0]).expect("div box not found");
        let BoxContent::Blocks(children) = &div_box.content else {
            panic!("expected block container")
        };
        assert_eq!(children.len(), 3, "before-text / <p> / after-text");
        let joined_text = |content: &BoxContent| match content {
            BoxContent::Inline(spans) => spans.iter().map(|s| s.text.as_str()).collect::<String>(),
            BoxContent::Blocks(_)
            | BoxContent::Table(_)
            | BoxContent::Flex(_)
            | BoxContent::Grid(_)
            | BoxContent::Image(_) => {
                panic!("expected inline content")
            }
        };
        assert_eq!(joined_text(&children[0].content).trim(), "before");
        assert_eq!(children[1].node, Some(ps[0]));
        assert_eq!(joined_text(&children[2].content).trim(), "after");
    }

    #[test]
    fn auto_width_fills_containing_block_minus_margins() {
        let dom = html::parse(br#"<div class="box"></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".box { margin: 10px; }");
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let div_box = find_laid_out(&laid, divs[0]).expect("div box not found");

        // html: no margin, padding or border -> content_width=800
        // body: the UA default margin of 8px -> content_width=784
        // div: margin:10px → content_width=764
        assert_eq!(div_box.layout.margin.left, 10.0);
        assert_eq!(div_box.layout.content.width, 764.0);
        assert_eq!(div_box.layout.content.x, 18.0);
    }

    #[test]
    fn auto_margins_center_element_with_explicit_width() {
        let dom = html::parse(br#"<div class="centered"></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".centered { width: 400px; margin: 0 auto; }");
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let div_box = find_laid_out(&laid, divs[0]).expect("div box not found");

        assert_eq!(div_box.layout.content.width, 400.0);
        assert_eq!(div_box.layout.margin.left, div_box.layout.margin.right);
        assert_eq!(div_box.layout.margin.left, 192.0);
    }

    #[test]
    fn over_constrained_box_recalculates_margin_right_to_fit_the_containing_block() {
        // Where width, margin-left and margin-right are all given explicitly and do not add
        // up to the containing width (over-constrained), CSS2.1 section 10.3.3 ignores the
        // given margin-right and recomputes it so the equation holds.
        let dom = html::parse(br#"<div class="box"></div>"#);
        let ua = user_agent_stylesheet();
        // containing width = 784 (html: 800, body margin: 8px each side).
        // width:300 + margin-left:50 + the given margin-right:50 = 400, so margin-right should
        // be recomputed to 434 to reach 784.
        let author = parse_stylesheet(".box { width: 300px; margin: 0 50px 0 50px; }");
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let div_box = find_laid_out(&laid, divs[0]).expect("div box not found");

        assert_eq!(div_box.layout.content.width, 300.0);
        assert_eq!(div_box.layout.margin.left, 50.0);
        assert_eq!(
            div_box.layout.margin.right, 434.0,
            "over-constrained margin-right should be recalculated, not the specified 50px"
        );
    }

    #[test]
    fn over_constrained_recalculation_can_produce_a_negative_margin_right() {
        let dom = html::parse(br#"<div class="box"></div>"#);
        let ua = user_agent_stylesheet();
        // containing width = 784. The width alone fills it, so margin-left pushes it over and
        // the recomputed margin-right should come out negative, differing even in sign from
        // the given value (99px).
        let author = parse_stylesheet(".box { width: 784px; margin: 0 99px 0 30px; }");
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let div_box = find_laid_out(&laid, divs[0]).expect("div box not found");

        assert_eq!(div_box.layout.margin.right, -30.0);
    }

    #[test]
    fn block_siblings_stack_vertically_by_content_height() {
        let dom = html::parse(br#"<div><p class="a">A</p><p class="b">B</p></div>"#);
        let ua = user_agent_stylesheet();
        let author =
            parse_stylesheet(".a { height: 50px; margin: 0; } .b { height: 30px; margin: 0; }");
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        let a = find_laid_out(&laid, ps[0]).expect("p.a not found");
        let b = find_laid_out(&laid, ps[1]).expect("p.b not found");

        assert_eq!(
            b.layout.content.y,
            a.layout.content.y + a.layout.content.height
        );
    }

    #[test]
    fn equal_adjacent_margins_collapse_to_a_single_gap_instead_of_summing() {
        let dom = html::parse(br#"<div><p class="a">A</p><p class="b">B</p></div>"#);
        let ua = user_agent_stylesheet();
        // Both have 16px top and bottom margins. Collapsed, the gap between the border boxes
        // should be 16px, not 32px (their sum).
        let author = parse_stylesheet(
            ".a { height: 20px; margin: 16px 0; } .b { height: 20px; margin: 16px 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        let a = find_laid_out(&laid, ps[0]).expect("p.a not found");
        let b = find_laid_out(&laid, ps[1]).expect("p.b not found");

        let gap =
            b.layout.border_box().y - (a.layout.border_box().y + a.layout.border_box().height);
        assert_eq!(
            gap, 16.0,
            "equal adjacent margins should collapse to their shared value"
        );
    }

    #[test]
    fn left_float_is_removed_from_normal_flow_and_placed_at_containing_left() {
        let dom = html::parse(
            br#"<div class="outer"><div class="f">F</div><div class="after">after</div></div>"#,
        );
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            "body { margin: 0; } \
             .f { float: left; width: 100px; height: 50px; } \
             .after { height: 20px; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let float_box = find_laid_out(&laid, divs[1]).expect("float box not found");
        let after_box = find_laid_out(&laid, divs[2]).expect("after box not found");

        assert!(float_box.is_float);
        assert_eq!(float_box.layout.content.x, 0.0);
        assert_eq!(float_box.layout.content.y, 0.0);
        // A float does not take part in the flow, so the block that follows ignores the
        // float's height (50px) and is placed straight from the top of the containing block.
        assert_eq!(after_box.layout.content.y, 0.0);
    }

    #[test]
    fn right_float_is_placed_against_the_containing_right_edge() {
        let dom = html::parse(br#"<div class="outer"><div class="f">F</div></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            "body { margin: 0; } .f { float: right; width: 100px; height: 50px; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let float_box = find_laid_out(&laid, divs[1]).expect("float box not found");

        assert_eq!(float_box.layout.content.x, 700.0);
        assert_eq!(float_box.layout.content.y, 0.0);
    }

    #[test]
    fn second_left_float_packs_next_to_the_first_instead_of_stacking() {
        let dom = html::parse(
            br#"<div class="outer"><div class="a">A</div><div class="b">B</div></div>"#,
        );
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            "body { margin: 0; } \
             .a { float: left; width: 100px; height: 50px; } \
             .b { float: left; width: 100px; height: 30px; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let a_box = find_laid_out(&laid, divs[1]).expect("a not found");
        let b_box = find_laid_out(&laid, divs[2]).expect("b not found");

        assert_eq!(a_box.layout.content.x, 0.0);
        assert_eq!(b_box.layout.content.x, 100.0);
        assert_eq!(b_box.layout.content.y, 0.0);
    }

    #[test]
    fn floats_with_non_round_percentages_summing_to_100_sit_side_by_side() {
        // Bootstrap 3's `.col-xs-8`/`.col-xs-4`. Even when f32 rounding makes the two widths
        // overshoot the containing width slightly, the second float stays on the same row (#64).
        let dom = html::parse(
            br#"<div class="outer"><div class="a">A</div><div class="b">B</div></div>"#,
        );
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            "body { margin: 0; } \
             .a { float: left; width: 66.66667%; height: 50px; } \
             .b { float: left; width: 33.33333%; height: 30px; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        for containing_width in [595.0, 612.0, 700.0, 793.7, 800.0, 1000.0] {
            let laid = layout_document(&tree, &styles, &fonts, containing_width);
            let a_box = find_laid_out(&laid, divs[1]).expect("a not found");
            let b_box = find_laid_out(&laid, divs[2]).expect("b not found");

            assert_eq!(
                b_box.layout.content.y, 0.0,
                "b stacked below a at containing width {containing_width}"
            );
            assert_eq!(b_box.layout.content.x, a_box.layout.content.width);
        }
    }

    #[test]
    fn clear_pushes_the_element_below_the_float() {
        let dom = html::parse(
            br#"<div class="outer"><div class="f">F</div><div class="c">after</div></div>"#,
        );
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            "body { margin: 0; } \
             .f { float: left; width: 100px; height: 50px; } \
             .c { clear: left; height: 20px; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let cleared_box = find_laid_out(&laid, divs[2]).expect("cleared box not found");

        assert_eq!(cleared_box.layout.content.y, 50.0);
    }

    #[test]
    fn float_does_not_participate_in_adjacent_margin_collapsing() {
        let dom = html::parse(
            br#"<div class="outer">
                <div class="a">a</div><div class="f">F</div><div class="b">b</div>
                </div>"#,
        );
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            "body { margin: 0; } \
             .a { height: 10px; margin: 0 0 20px 0; } \
             .f { float: left; width: 30px; height: 5px; } \
             .b { height: 10px; margin: 30px 0 0 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let a_box = find_laid_out(&laid, divs[1]).expect("a not found");
        let b_box = find_laid_out(&laid, divs[3]).expect("b not found");

        assert_eq!(a_box.layout.content.y, 0.0);
        // Even with a float between a and b, margin collapsing with the previous non-float
        // child (a) still applies: max(20, 30) = 30. Including the float in the collapsing
        // would skew this value (a float has no margin and would count as 0).
        assert_eq!(b_box.layout.content.y, 40.0);
    }

    #[test]
    fn container_auto_height_expands_to_include_a_taller_float_child() {
        let dom = html::parse(br#"<div class="outer"><div class="f">F</div></div>"#);
        let ua = user_agent_stylesheet();
        let author =
            parse_stylesheet("body { margin: 0; } .f { float: left; width: 50px; height: 200px; }");
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let outer_box = find_laid_out(&laid, divs[0]).expect("outer not found");

        assert_eq!(outer_box.layout.content.height, 200.0);
    }

    #[test]
    fn position_relative_offsets_visual_position_without_affecting_siblings() {
        let dom = html::parse(
            br#"<div class="outer">
                <div class="a">a</div><div class="rel">b</div><div class="c">c</div>
                </div>"#,
        );
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            "body { margin: 0; } \
             .a { height: 10px; } \
             .rel { position: relative; top: 5px; left: 7px; height: 20px; } \
             .c { height: 10px; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let rel_box = find_laid_out(&laid, divs[2]).expect("rel not found");
        let c_box = find_laid_out(&laid, divs[3]).expect("c not found");

        // The normal position is x=0, y=10 (below a), plus the top:5px/left:7px offset.
        assert_eq!(rel_box.layout.content.x, 7.0);
        assert_eq!(rel_box.layout.content.y, 15.0);
        // c is placed against the rel element's real (pre-offset) bottom edge (10+20=30) and
        // is unaffected by the visual offset.
        assert_eq!(c_box.layout.content.y, 30.0);
    }

    #[test]
    fn unequal_adjacent_margins_collapse_to_the_larger_one() {
        let dom = html::parse(br#"<div><p class="a">A</p><p class="b">B</p></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".a { height: 20px; margin: 0 0 10px 0; } .b { height: 20px; margin: 24px 0 0 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        let a = find_laid_out(&laid, ps[0]).expect("p.a not found");
        let b = find_laid_out(&laid, ps[1]).expect("p.b not found");

        let gap =
            b.layout.border_box().y - (a.layout.border_box().y + a.layout.border_box().height);
        assert_eq!(
            gap, 24.0,
            "collapsed gap should be the larger of the two margins"
        );
    }

    #[test]
    fn a_negative_margin_reduces_the_collapsed_gap() {
        let dom = html::parse(br#"<div><p class="a">A</p><p class="b">B</p></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".a { height: 20px; margin: 0 0 10px 0; } .b { height: 20px; margin: -4px 0 0 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        let a = find_laid_out(&laid, ps[0]).expect("p.a not found");
        let b = find_laid_out(&laid, ps[1]).expect("p.b not found");

        let gap =
            b.layout.border_box().y - (a.layout.border_box().y + a.layout.border_box().height);
        assert_eq!(
            gap, 6.0,
            "positive + negative margins should sum (10 + (-4) = 6)"
        );
    }

    #[test]
    fn parent_and_first_child_top_margins_collapse_through_the_parent() {
        // With no border-top or padding-top on the parent, the first child's margin-top
        // escapes the parent and collapses with the parent's margin-top.
        let dom = html::parse(br#"<div class="outer"><p class="inner">x</p></div>"#);
        let ua = user_agent_stylesheet();
        let author =
            parse_stylesheet(".outer { margin: 0; } .inner { height: 20px; margin: 12px 0; }");
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let outer = find_laid_out(&laid, divs[0]).expect("outer not found");
        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        let inner = find_laid_out(&laid, ps[0]).expect("inner not found");

        // After collapsing, the parent's effective margin-top is collapse(0, 12) = 12.
        assert_eq!(outer.layout.margin.top, 12.0);
        // The top of the child's border coincides with the top of the parent's content (no gap between them).
        assert_eq!(inner.layout.content.y, outer.layout.content.y);
        // The parent's height covers the child's content (the child's margin has moved outside, so it is not included).
        assert_eq!(outer.layout.content.height, 20.0);
    }

    #[test]
    fn a_top_border_on_the_parent_prevents_the_collapse() {
        // With a border-top on the parent there is no collapsing, and the child's margin-top stays inside the parent.
        let dom = html::parse(br#"<div class="outer"><p class="inner">x</p></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".outer { margin: 0; border-top: 5px solid black; }              .inner { height: 20px; margin: 12px 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let outer = find_laid_out(&laid, divs[0]).expect("outer not found");
        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);
        let inner = find_laid_out(&laid, ps[0]).expect("inner not found");

        assert_eq!(outer.layout.margin.top, 0.0, "no collapse through a border");
        // The child sits margin-top below the top of the parent's content.
        assert_eq!(inner.layout.content.y, outer.layout.content.y + 12.0);
    }

    #[test]
    fn an_empty_block_collapses_its_own_top_and_bottom_margins() {
        // The top and bottom margins of an empty block (height 0, no border or padding)
        // collapse into one and do not apply twice.
        let dom = html::parse(br#"<div class="empty"></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".empty { margin: 30px 0; }");
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let empty = find_laid_out(&laid, divs[0]).expect("empty not found");
        // The margin box height is 30 (the single collapsed value), not 60 (=30+30).
        assert_eq!(empty.layout.margin_box_height(), 30.0);
    }

    #[test]
    fn auto_height_block_sizes_to_children_content() {
        let dom = html::parse(br#"<div class="outer"><p class="inner">x</p></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".inner { height: 40px; margin: 0; }");
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let outer = find_laid_out(&laid, divs[0]).expect("outer div not found");

        assert_eq!(outer.layout.content.height, 40.0);
    }

    #[test]
    fn wrapped_inline_content_drives_auto_height() {
        // With enough width it is one line; when narrow it wraps onto several.
        let dom = html::parse(br#"<p class="a">hello world</p>"#);
        let ua = user_agent_stylesheet();
        let author = Stylesheet::default();
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();

        let mut ps = Vec::new();
        find_all(&dom, dom.document(), "p", &mut ps);

        let wide = layout_document(&tree, &styles, &fonts, 800.0);
        let p_wide = find_laid_out(&wide, ps[0]).expect("p not found");
        let LaidOutContent::Inline(lines_wide) = &p_wide.content else {
            panic!("expected inline content")
        };
        assert_eq!(lines_wide.len(), 1);

        let narrow = layout_document(&tree, &styles, &fonts, 60.0);
        let p_narrow = find_laid_out(&narrow, ps[0]).expect("p not found");
        let LaidOutContent::Inline(lines_narrow) = &p_narrow.content else {
            panic!("expected inline content")
        };
        assert_eq!(lines_narrow.len(), 2);

        assert!(p_narrow.layout.content.height > p_wide.layout.content.height);
    }

    #[test]
    fn padding_and_border_offset_content_box() {
        let dom = html::parse(br#"<div class="box"></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".box { width: 100px; margin: 0; padding: 5px; border: 2px solid black; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let div_box = find_laid_out(&laid, divs[0]).expect("div box not found");

        assert_eq!(div_box.layout.content.width, 100.0);
        assert_eq!(div_box.layout.padding.left, 5.0);
        assert_eq!(div_box.layout.border.left, 2.0);

        let border_box = div_box.layout.border_box();
        assert_eq!(border_box.width, 2.0 + 5.0 + 100.0 + 5.0 + 2.0);
    }

    #[test]
    fn box_sizing_border_box_makes_the_specified_width_include_padding_and_border() {
        let dom = html::parse(br#"<div class="box"></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".box { box-sizing: border-box; width: 100px; height: 60px; margin: 0; \
             padding: 5px; border: 2px solid black; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let div_box = find_laid_out(&laid, divs[0]).expect("div box not found");

        // Under border-box the given 100px/60px are the outer dimensions including padding
        // and border, so the content box is smaller by that much (100 - 2*5 - 2*2 = 86).
        assert_eq!(div_box.layout.content.width, 100.0 - 2.0 * 5.0 - 2.0 * 2.0);
        assert_eq!(div_box.layout.content.height, 60.0 - 2.0 * 5.0 - 2.0 * 2.0);

        let border_box = div_box.layout.border_box();
        assert_eq!(border_box.width, 100.0);
        assert_eq!(border_box.height, 60.0);
    }

    #[test]
    fn box_sizing_border_box_clamps_to_zero_when_padding_and_border_exceed_the_specified_width() {
        let dom = html::parse(br#"<div class="box"></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".box { box-sizing: border-box; width: 5px; margin: 0; \
             padding: 10px; border: 10px solid black; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let div_box = find_laid_out(&laid, divs[0]).expect("div box not found");

        assert_eq!(div_box.layout.content.width, 0.0);
    }

    #[test]
    fn border_style_none_zeroes_out_the_used_border_width_in_layout() {
        // CSS2.1 8.5.3: an edge whose border-style is none has a used value of 0 regardless
        // of its border-width (it is not merely undrawn; it does not affect the width
        // calculation in layout either).
        let dom = html::parse(br#"<div class="box"></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".box { width: 100px; margin: 0; border-width: 5px; border-style: none; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let div_box = find_laid_out(&laid, divs[0]).expect("div box not found");

        assert_eq!(div_box.layout.border.left, 0.0);
        let border_box = div_box.layout.border_box();
        assert_eq!(border_box.width, 100.0);
    }

    #[test]
    fn fragmentation_hints_reflect_the_elements_computed_style() {
        let dom = html::parse(br#"<div class="box"></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            ".box { break-before: always; break-inside: avoid; orphans: 3; widows: 4; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let div_box = find_laid_out(&laid, divs[0]).expect("div box not found");

        assert_eq!(
            div_box.fragmentation.break_before,
            super::BreakBetween::Always
        );
        assert_eq!(div_box.fragmentation.break_after, super::BreakBetween::Auto);
        assert_eq!(
            div_box.fragmentation.break_inside,
            super::BreakInside::Avoid
        );
        assert_eq!(div_box.fragmentation.orphans, 3);
        assert_eq!(div_box.fragmentation.widows, 4);
    }

    #[test]
    fn anonymous_boxes_get_default_fragmentation_hints() {
        // An anonymous box (from wrapping mixed content, say) has no corresponding DOM
        // element, so its fragmentation hints should always be the initial values (auto/auto/auto/2/2).
        let dom = html::parse(br#"<div class="outer">before <p>P</p> after</div>"#);
        let ua = user_agent_stylesheet();
        let author = Stylesheet::default();
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut divs = Vec::new();
        find_all(&dom, dom.document(), "div", &mut divs);
        let div_box = find_laid_out(&laid, divs[0]).expect("div box not found");
        let LaidOutContent::Blocks(children) = &div_box.content else {
            panic!("expected block container")
        };
        let anonymous = children
            .iter()
            .find(|c| c.node.is_none())
            .expect("expected an anonymous block wrapping the loose text");

        assert_eq!(anonymous.fragmentation, FragmentationHints::default());
    }

    fn image_prepared(width: f32, height: f32) -> Rc<PreparedImage> {
        Rc::new(PreparedImage {
            width,
            height,
            content: crate::pdf::PreparedContent::Raster {
                color: ImagePlane {
                    data: Vec::new(),
                    filter: pdf_writer::Filter::FlateDecode,
                    color_space: PlaneColorSpace::Rgb,
                    bits_per_component: 8,
                },
                alpha: None,
            },
        })
    }

    fn image_box(content: ImageBoxContent) -> LayoutBox {
        LayoutBox::anonymous(BoxContent::Image(content))
    }

    #[test]
    fn image_with_no_attrs_uses_intrinsic_size_when_decoded() {
        let tree = image_box(ImageBoxContent {
            image: Some(image_prepared(200.0, 100.0)),
        });
        let laid = layout_document(&tree, &HashMap::new(), &test_fonts(), 800.0);

        assert_eq!(laid.layout.content.width, 200.0);
        assert_eq!(laid.layout.content.height, 100.0);
    }

    #[test]
    fn failed_image_with_no_attrs_collapses_to_zero_size() {
        let tree = image_box(ImageBoxContent { image: None });
        let laid = layout_document(&tree, &HashMap::new(), &test_fonts(), 800.0);

        assert_eq!(laid.layout.content.width, 0.0);
        assert_eq!(laid.layout.content.height, 0.0);
    }

    #[test]
    fn image_does_not_stretch_to_fill_the_containing_block_like_a_block_div_would() {
        // An ordinary block element with width:auto fills the containing block, but a
        // replaced element does not (it uses its intrinsic size as-is).
        let tree = image_box(ImageBoxContent {
            image: Some(image_prepared(50.0, 50.0)),
        });
        let laid = layout_document(&tree, &HashMap::new(), &test_fonts(), 800.0);

        assert_eq!(laid.layout.content.width, 50.0);
    }

    #[test]
    fn outside_marker_is_positioned_left_of_the_content_edge_with_a_fixed_gap() {
        let dom = html::parse(br#"<ul><li>text</li></ul>"#);
        let ua = user_agent_stylesheet();
        let styles = compute_styles(&dom, &ua, &Stylesheet::default());
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let mut lis = Vec::new();
        find_all(&dom, dom.document(), "li", &mut lis);
        let li = find_laid_out(&laid, lis[0]).expect("li not found");

        let marker = li.marker.as_ref().expect("li should have a marker");
        assert_eq!(marker.runs.len(), 1);
        assert!(marker.rect.width > 0.0);
        assert_eq!(
            marker.rect.x,
            li.layout.content.x - LIST_MARKER_GAP - marker.rect.width
        );
        assert_eq!(
            marker.rect.y, li.layout.content.y,
            "marker should align with the top of the li's own content"
        );
    }

    #[test]
    fn list_style_type_none_produces_no_marker_in_the_laid_out_box() {
        let dom = html::parse(br#"<ul><li style="list-style-type: none;">text</li></ul>"#);
        let ua = user_agent_stylesheet();
        let styles = compute_styles(&dom, &ua, &Stylesheet::default());
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let li = find(&dom, dom.document(), "li").expect("li not found");
        let li_laid = find_laid_out(&laid, li).expect("li not found");
        assert!(li_laid.marker.is_none());
    }

    fn find(dom: &Dom, id: NodeId, tag: &str) -> Option<NodeId> {
        if let NodeData::Element { name, .. } = &dom.node(id).data {
            if &*name.local == tag {
                return Some(id);
            }
        }
        dom.children(id).find_map(|child| find(dom, child, tag))
    }

    /// A `position: relative` offset moves the contents (lines, child blocks,
    /// marker) as well as the decoration (background, border)
    /// (waka/sghtmltopdf#29).
    #[test]
    fn position_relative_moves_inline_content_and_block_children_with_the_box() {
        let dom = html::parse(
            br#"<div class="rel"><p>child</p></div><ul><li class="rel">item</li></ul>"#,
        );
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            "body, p, ul { margin: 0; padding: 0; } \
             .rel { position: relative; top: 5px; left: 7px; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let laid = layout_document(&tree, &styles, &fonts, 800.0);

        let div = find(&dom, dom.document(), "div").expect("div not found");
        let p = find(&dom, dom.document(), "p").expect("p not found");
        let div_box = find_laid_out(&laid, div).expect("div not laid out");
        let p_box = find_laid_out(&laid, p).expect("p not laid out");
        assert_eq!(
            (div_box.layout.content.x, div_box.layout.content.y),
            (7.0, 5.0)
        );
        // A child block moves with its parent.
        assert_eq!((p_box.layout.content.x, p_box.layout.content.y), (7.0, 5.0));
        // And its line box is in the same place.
        let LaidOutContent::Inline(lines) = &p_box.content else {
            panic!("p should hold inline content");
        };
        assert_eq!((lines[0].rect.x, lines[0].rect.y), (7.0, 5.0));

        // The list marker moves with the contents too, staying to the left of
        // the content box.
        let li = find(&dom, dom.document(), "li").expect("li not found");
        let li_box = find_laid_out(&laid, li).expect("li not laid out");
        let marker = li_box.marker.as_ref().expect("li should have a marker");
        let LaidOutContent::Inline(lines) = &li_box.content else {
            panic!("li should hold inline content");
        };
        assert_eq!(lines[0].rect.x, li_box.layout.content.x);
        assert!(marker.rect.x < li_box.layout.content.x);
        assert_eq!(marker.rect.y, lines[0].rect.y);
    }

    /// An absolutely positioned element with a relatively positioned ancestor
    /// takes the offset padding box as its containing block.
    #[test]
    fn position_relative_offset_shifts_the_containing_block_of_absolute_children() {
        let dom = html::parse(br#"<div class="rel"><div class="abs">x</div></div>"#);
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            "body { margin: 0; } \
             .rel { position: relative; top: 5px; left: 7px; height: 50px; } \
             .abs { position: absolute; top: 0; left: 0; }",
        );
        let styles = compute_styles(&dom, &ua, &author);
        let tree = build_box_tree(&dom, &styles);
        let fonts = test_fonts();
        let (_, positioned) = layout_document_positioned(&tree, &styles, &fonts, (800.0, 600.0));
        assert_eq!(positioned.len(), 1);
        let abs = &positioned[0].laid;
        assert_eq!((abs.layout.content.x, abs.layout.content.y), (7.0, 5.0));
    }

    /// `position: relative` on an inline element (`<span>`) shifts only its own
    /// runs (the `<span>` case of waka/sghtmltopdf#29).
    #[test]
    fn position_relative_on_an_inline_element_shifts_only_its_runs() {
        let html_src = br#"<div>A <span class="s">TEXT</span> B</div>"#;
        let ua = user_agent_stylesheet();
        let fonts = test_fonts();
        let runs_of = |css: &str| -> Vec<(String, f32, f32)> {
            let dom = html::parse(html_src);
            let styles = compute_styles(&dom, &ua, &parse_stylesheet(css));
            let tree = build_box_tree(&dom, &styles);
            let laid = layout_document(&tree, &styles, &fonts, 800.0);
            let div = find(&dom, dom.document(), "div").expect("div not found");
            let div_box = find_laid_out(&laid, div).expect("div not laid out");
            let LaidOutContent::Inline(lines) = &div_box.content else {
                panic!("div should hold inline content");
            };
            lines[0]
                .runs
                .iter()
                .map(|r| (r.text.clone(), r.x_offset, r.baseline_shift))
                .collect()
        };
        let plain = runs_of("body { margin: 0; }");
        let shifted =
            runs_of("body { margin: 0; } .s { position: relative; left: 120px; top: 3px; }");
        assert_eq!(plain.len(), shifted.len());
        for (before, after) in plain.iter().zip(&shifted) {
            assert_eq!(before.0, after.0);
            if before.0 == "TEXT" {
                assert_eq!(
                    after.1,
                    before.1 + 120.0,
                    "span run should move right by 120px"
                );
                // A positive `baseline_shift` means up, so `top: 3px` is -3.
                assert_eq!(after.2, before.2 - 3.0, "span run should move down by 3px");
            } else {
                assert_eq!(
                    (after.1, after.2),
                    (before.1, before.2),
                    "{:?} should not move",
                    before.0
                );
            }
        }
    }
}
