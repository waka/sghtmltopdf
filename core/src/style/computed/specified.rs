//! The cascade of one element: the declaration that wins for each property, before inheritance
//! and the resolution of lengths and colours.

use std::rc::Rc;

use crate::style::css_wide::CssWideKeyword;
use crate::style::custom_properties::{resolve_unparsed, CustomProperties};
use crate::style::properties::PropertyDeclaration;
use crate::style::values::{
    AlignContent, AlignItems, AlignSelf, Appearance, AspectRatio, BackgroundAttachment,
    BackgroundRepeat, BookmarkLabelPart, BookmarkState, BorderCollapse, BorderStyle, BoxSizing,
    BreakBetween, BreakInside, CaptionSide, CheckMark, Clear, Color, Display, EmphasisPosition,
    EmphasisStyle, EmptyCells, FlexDirection, FlexWrap, Float, FontStyle, FontWeight, GridArea,
    GridAutoFlow, GridLine, Hyphens, JustifyContent, ListStylePosition, ListStyleType, ObjectFit,
    Overflow, OverflowWrap, Position, QuotePair, SpecifiedBackgroundPosition,
    SpecifiedBackgroundSize, SpecifiedBoxShadow, SpecifiedCornerRadius, SpecifiedFlexBasis,
    SpecifiedLength, SpecifiedLengthPercentage, SpecifiedLengthPercentageOrAuto,
    SpecifiedLineHeight, SpecifiedMaxSize, SpecifiedSpacing, SpecifiedTextShadow,
    SpecifiedTrackList, SpecifiedTrackSize, SpecifiedTransformFunction, SpecifiedVerticalAlign,
    TableLayout, TextAlign, TextDecorationLine, TextOverflow, TextTransform, Visibility,
    WhiteSpace, WordBreak, ZIndex,
};

/// The declared value of each property, or `None` where nothing is declared (or the winning
/// declaration resets the property), so the inherited or the initial value applies.
#[derive(Default)]
pub(super) struct SpecifiedValues {
    pub(super) display: Option<Display>,
    pub(super) width: Option<SpecifiedLengthPercentageOrAuto>,
    pub(super) height: Option<SpecifiedLengthPercentageOrAuto>,
    pub(super) margin_top: Option<SpecifiedLengthPercentageOrAuto>,
    pub(super) margin_right: Option<SpecifiedLengthPercentageOrAuto>,
    pub(super) margin_bottom: Option<SpecifiedLengthPercentageOrAuto>,
    pub(super) margin_left: Option<SpecifiedLengthPercentageOrAuto>,
    pub(super) padding_top: Option<SpecifiedLengthPercentage>,
    pub(super) padding_right: Option<SpecifiedLengthPercentage>,
    pub(super) padding_bottom: Option<SpecifiedLengthPercentage>,
    pub(super) padding_left: Option<SpecifiedLengthPercentage>,
    pub(super) border_top_width: Option<SpecifiedLength>,
    pub(super) border_right_width: Option<SpecifiedLength>,
    pub(super) border_bottom_width: Option<SpecifiedLength>,
    pub(super) border_left_width: Option<SpecifiedLength>,
    pub(super) border_top_color: Option<Color>,
    pub(super) border_right_color: Option<Color>,
    pub(super) border_bottom_color: Option<Color>,
    pub(super) border_left_color: Option<Color>,
    pub(super) border_top_style: Option<BorderStyle>,
    pub(super) border_right_style: Option<BorderStyle>,
    pub(super) border_bottom_style: Option<BorderStyle>,
    pub(super) border_left_style: Option<BorderStyle>,
    pub(super) border_top_left_radius: Option<SpecifiedCornerRadius>,
    pub(super) border_top_right_radius: Option<SpecifiedCornerRadius>,
    pub(super) border_bottom_right_radius: Option<SpecifiedCornerRadius>,
    pub(super) border_bottom_left_radius: Option<SpecifiedCornerRadius>,
    pub(super) font_size: Option<SpecifiedLength>,
    pub(super) font_family: Option<Vec<String>>,
    pub(super) font_weight: Option<FontWeight>,
    pub(super) font_style: Option<FontStyle>,
    pub(super) color: Option<Color>,
    pub(super) background_color: Option<Color>,
    pub(super) background_image: Option<String>,
    pub(super) background_position: Option<SpecifiedBackgroundPosition>,
    pub(super) background_size: Option<SpecifiedBackgroundSize>,
    pub(super) background_repeat: Option<BackgroundRepeat>,
    pub(super) background_attachment: Option<BackgroundAttachment>,
    pub(super) text_decoration_line: Option<TextDecorationLine>,
    pub(super) break_before: Option<BreakBetween>,
    pub(super) break_after: Option<BreakBetween>,
    pub(super) break_inside: Option<BreakInside>,
    pub(super) orphans: Option<u32>,
    pub(super) widows: Option<u32>,
    pub(super) bookmark_level: Option<Option<u32>>,
    pub(super) bookmark_label: Option<Option<Vec<BookmarkLabelPart>>>,
    pub(super) bookmark_state: Option<BookmarkState>,
    pub(super) float: Option<Float>,
    pub(super) clear: Option<Clear>,
    pub(super) position: Option<Position>,
    pub(super) top: Option<SpecifiedLengthPercentageOrAuto>,
    pub(super) right: Option<SpecifiedLengthPercentageOrAuto>,
    pub(super) bottom: Option<SpecifiedLengthPercentageOrAuto>,
    pub(super) left: Option<SpecifiedLengthPercentageOrAuto>,
    pub(super) text_align: Option<TextAlign>,
    pub(super) line_height: Option<SpecifiedLineHeight>,
    pub(super) text_indent: Option<SpecifiedLengthPercentage>,
    pub(super) white_space: Option<WhiteSpace>,
    pub(super) letter_spacing: Option<SpecifiedSpacing>,
    pub(super) word_spacing: Option<SpecifiedSpacing>,
    pub(super) text_transform: Option<TextTransform>,
    pub(super) text_shadow: Option<Vec<SpecifiedTextShadow>>,
    pub(super) text_overflow: Option<TextOverflow>,
    pub(super) word_break: Option<WordBreak>,
    pub(super) overflow_wrap: Option<OverflowWrap>,
    pub(super) hyphens: Option<Hyphens>,
    pub(super) text_emphasis_style: Option<EmphasisStyle>,
    pub(super) text_emphasis_color: Option<Color>,
    pub(super) text_emphasis_position: Option<EmphasisPosition>,
    pub(super) grid_template_columns: Option<SpecifiedTrackList>,
    pub(super) grid_template_rows: Option<SpecifiedTrackList>,
    pub(super) grid_auto_columns: Option<Vec<SpecifiedTrackSize>>,
    pub(super) grid_auto_rows: Option<Vec<SpecifiedTrackSize>>,
    pub(super) grid_auto_flow: Option<GridAutoFlow>,
    pub(super) grid_template_areas: Option<Vec<GridArea>>,
    pub(super) grid_row_start: Option<GridLine>,
    pub(super) grid_row_end: Option<GridLine>,
    pub(super) grid_column_start: Option<GridLine>,
    pub(super) grid_column_end: Option<GridLine>,
    pub(super) justify_items: Option<AlignItems>,
    pub(super) justify_self: Option<AlignSelf>,
    pub(super) border_collapse: Option<BorderCollapse>,
    pub(super) border_spacing: Option<(SpecifiedLength, SpecifiedLength)>,
    pub(super) caption_side: Option<CaptionSide>,
    pub(super) table_layout: Option<TableLayout>,
    pub(super) empty_cells: Option<EmptyCells>,
    pub(super) vertical_align: Option<SpecifiedVerticalAlign>,
    pub(super) list_style_type: Option<ListStyleType>,
    pub(super) list_style_position: Option<ListStylePosition>,
    pub(super) list_style_image: Option<Option<String>>,
    pub(super) overflow: Option<Overflow>,
    pub(super) box_sizing: Option<BoxSizing>,
    pub(super) appearance: Option<Appearance>,
    pub(super) check_mark: Option<CheckMark>,
    pub(super) z_index: Option<ZIndex>,
    pub(super) visibility: Option<Visibility>,
    pub(super) outline_width: Option<SpecifiedLength>,
    pub(super) outline_style: Option<BorderStyle>,
    pub(super) outline_color: Option<Color>,
    pub(super) counter_reset: Option<Vec<(String, i32)>>,
    pub(super) min_width: Option<SpecifiedLengthPercentage>,
    pub(super) min_height: Option<SpecifiedLengthPercentage>,
    pub(super) max_width: Option<SpecifiedMaxSize>,
    pub(super) max_height: Option<SpecifiedMaxSize>,
    pub(super) aspect_ratio: Option<AspectRatio>,
    pub(super) counter_increment: Option<Vec<(String, i32)>>,
    pub(super) quotes: Option<Option<Vec<QuotePair>>>,
    pub(super) object_fit: Option<ObjectFit>,
    pub(super) object_position: Option<SpecifiedBackgroundPosition>,
    pub(super) box_shadow: Option<Vec<SpecifiedBoxShadow>>,
    pub(super) flex_direction: Option<FlexDirection>,
    pub(super) flex_wrap: Option<FlexWrap>,
    pub(super) justify_content: Option<JustifyContent>,
    pub(super) align_items: Option<AlignItems>,
    pub(super) align_content: Option<AlignContent>,
    pub(super) align_self: Option<AlignSelf>,
    pub(super) flex_grow: Option<f32>,
    pub(super) flex_shrink: Option<f32>,
    pub(super) flex_basis: Option<SpecifiedFlexBasis>,
    pub(super) row_gap: Option<SpecifiedLengthPercentage>,
    pub(super) column_gap: Option<SpecifiedLengthPercentage>,
    pub(super) transform: Option<Vec<SpecifiedTransformFunction>>,
    pub(super) transform_origin: Option<SpecifiedBackgroundPosition>,
    pub(super) opacity: Option<f32>,
}

/// The longhands whose winning declaration is a CSS-wide keyword, by placeholder.
pub(super) type CssWideLonghands = Vec<(PropertyDeclaration, CssWideKeyword)>;

/// Apply `declarations`, given in cascade order (ascending priority), so the last one of each
/// property wins. `var()` is substituted with `custom_properties`.
pub(super) fn cascade<'a>(
    declarations: impl Iterator<Item = &'a PropertyDeclaration>,
    custom_properties: &CustomProperties,
) -> (SpecifiedValues, CssWideLonghands) {
    let mut values = SpecifiedValues::default();
    let mut css_wide: CssWideLonghands = Vec::new();
    let mut expanded: Vec<PropertyDeclaration>;
    let mut keyword_longhands: Rc<[PropertyDeclaration]>;
    for source in declarations {
        // `reset`: the declaration was invalid at computed-value time, so the properties it
        // names behave as `unset` (the inherited value or the initial value).
        let mut reset = false;
        // A CSS-wide keyword is applied as a reset too, and what the keyword adds to `unset`
        // is settled after the loop.
        let mut keyword = None;
        let list: &[PropertyDeclaration] = match source {
            PropertyDeclaration::Custom(_) => &[],
            PropertyDeclaration::Unparsed(unparsed) => {
                (expanded, reset) = resolve_unparsed(unparsed, custom_properties);
                if let [PropertyDeclaration::CssWide(wide)] = &expanded[..] {
                    keyword = Some(wide.keyword);
                    reset = true;
                    keyword_longhands = wide.longhands.clone();
                    &keyword_longhands
                } else {
                    &expanded
                }
            }
            PropertyDeclaration::CssWide(wide) => {
                keyword = Some(wide.keyword);
                reset = true;
                &wide.longhands
            }
            other => std::slice::from_ref(other),
        };
        for decl in list {
            if keyword.is_some() || !css_wide.is_empty() {
                // This declaration wins over whatever was recorded for the same longhand.
                let property = std::mem::discriminant(decl);
                css_wide.retain(|(recorded, _)| std::mem::discriminant(recorded) != property);
                if let Some(keyword) = keyword {
                    css_wide.push((decl.clone(), keyword));
                }
            }
            values.set(decl, reset);
        }
    }
    (values, css_wide)
}

impl SpecifiedValues {
    /// Record the declared value of `decl`'s property, or drop the one recorded so far when the
    /// declaration is being applied as a reset.
    fn set(&mut self, decl: &PropertyDeclaration, reset: bool) {
        match decl {
            PropertyDeclaration::Display(v) => self.display = sel(reset, *v),
            PropertyDeclaration::Width(v) => self.width = sel(reset, *v),
            PropertyDeclaration::Height(v) => self.height = sel(reset, *v),
            PropertyDeclaration::MinWidth(v) => self.min_width = sel(reset, *v),
            PropertyDeclaration::MinHeight(v) => self.min_height = sel(reset, *v),
            PropertyDeclaration::MaxWidth(v) => self.max_width = sel(reset, *v),
            PropertyDeclaration::MaxHeight(v) => self.max_height = sel(reset, *v),
            PropertyDeclaration::AspectRatio(v) => self.aspect_ratio = sel(reset, *v),
            PropertyDeclaration::MarginTop(v) => self.margin_top = sel(reset, *v),
            PropertyDeclaration::MarginRight(v) => self.margin_right = sel(reset, *v),
            PropertyDeclaration::MarginBottom(v) => self.margin_bottom = sel(reset, *v),
            PropertyDeclaration::MarginLeft(v) => self.margin_left = sel(reset, *v),
            PropertyDeclaration::PaddingTop(v) => self.padding_top = sel(reset, *v),
            PropertyDeclaration::PaddingRight(v) => self.padding_right = sel(reset, *v),
            PropertyDeclaration::PaddingBottom(v) => self.padding_bottom = sel(reset, *v),
            PropertyDeclaration::PaddingLeft(v) => self.padding_left = sel(reset, *v),
            PropertyDeclaration::BorderTopWidth(v) => self.border_top_width = sel(reset, *v),
            PropertyDeclaration::BorderRightWidth(v) => self.border_right_width = sel(reset, *v),
            PropertyDeclaration::BorderBottomWidth(v) => self.border_bottom_width = sel(reset, *v),
            PropertyDeclaration::BorderLeftWidth(v) => self.border_left_width = sel(reset, *v),
            PropertyDeclaration::BorderTopColor(v) => self.border_top_color = sel(reset, *v),
            PropertyDeclaration::BorderRightColor(v) => self.border_right_color = sel(reset, *v),
            PropertyDeclaration::BorderBottomColor(v) => self.border_bottom_color = sel(reset, *v),
            PropertyDeclaration::BorderLeftColor(v) => self.border_left_color = sel(reset, *v),
            PropertyDeclaration::BorderTopStyle(v) => self.border_top_style = sel(reset, *v),
            PropertyDeclaration::BorderRightStyle(v) => self.border_right_style = sel(reset, *v),
            PropertyDeclaration::BorderBottomStyle(v) => self.border_bottom_style = sel(reset, *v),
            PropertyDeclaration::BorderLeftStyle(v) => self.border_left_style = sel(reset, *v),
            PropertyDeclaration::BorderTopLeftRadius(v) => {
                self.border_top_left_radius = sel(reset, *v)
            }
            PropertyDeclaration::BorderTopRightRadius(v) => {
                self.border_top_right_radius = sel(reset, *v)
            }
            PropertyDeclaration::BorderBottomRightRadius(v) => {
                self.border_bottom_right_radius = sel(reset, *v)
            }
            PropertyDeclaration::BorderBottomLeftRadius(v) => {
                self.border_bottom_left_radius = sel(reset, *v)
            }
            PropertyDeclaration::FontSize(v) => self.font_size = sel(reset, *v),
            PropertyDeclaration::FontFamily(v) => self.font_family = sel(reset, v.clone()),
            PropertyDeclaration::FontWeight(v) => self.font_weight = sel(reset, *v),
            PropertyDeclaration::FontStyle(v) => self.font_style = sel(reset, *v),
            PropertyDeclaration::Color(v) => self.color = sel(reset, *v),
            PropertyDeclaration::BackgroundColor(v) => self.background_color = sel(reset, *v),
            PropertyDeclaration::BackgroundImage(v) => {
                self.background_image = if reset { None } else { v.clone() }
            }
            PropertyDeclaration::BackgroundPosition(v) => self.background_position = sel(reset, *v),
            PropertyDeclaration::BackgroundSize(v) => self.background_size = sel(reset, *v),
            PropertyDeclaration::BackgroundRepeat(v) => self.background_repeat = sel(reset, *v),
            PropertyDeclaration::BackgroundAttachment(v) => {
                self.background_attachment = sel(reset, *v)
            }
            PropertyDeclaration::TextDecorationLine(v) => {
                self.text_decoration_line = sel(reset, *v)
            }
            // `content` is for `::before`/`::after` only and has no effect on an ordinary
            // element (`matching_pseudo_content` does the pseudo-element matching separately).
            PropertyDeclaration::Content(_) => {}
            PropertyDeclaration::BreakBefore(v) => self.break_before = sel(reset, *v),
            PropertyDeclaration::BreakAfter(v) => self.break_after = sel(reset, *v),
            PropertyDeclaration::BreakInside(v) => self.break_inside = sel(reset, *v),
            PropertyDeclaration::Orphans(v) => self.orphans = sel(reset, *v),
            PropertyDeclaration::Widows(v) => self.widows = sel(reset, *v),
            PropertyDeclaration::BookmarkLevel(v) => self.bookmark_level = sel(reset, *v),
            PropertyDeclaration::BookmarkLabel(v) => {
                self.bookmark_label = sel(reset, Some(v.clone()))
            }
            PropertyDeclaration::BookmarkState(v) => self.bookmark_state = sel(reset, *v),
            PropertyDeclaration::Float(v) => self.float = sel(reset, *v),
            PropertyDeclaration::Clear(v) => self.clear = sel(reset, *v),
            PropertyDeclaration::Position(v) => self.position = sel(reset, *v),
            PropertyDeclaration::Top(v) => self.top = sel(reset, *v),
            PropertyDeclaration::Right(v) => self.right = sel(reset, *v),
            PropertyDeclaration::Bottom(v) => self.bottom = sel(reset, *v),
            PropertyDeclaration::Left(v) => self.left = sel(reset, *v),
            PropertyDeclaration::TextAlign(v) => self.text_align = sel(reset, *v),
            PropertyDeclaration::LineHeight(v) => self.line_height = sel(reset, *v),
            PropertyDeclaration::TextIndent(v) => self.text_indent = sel(reset, *v),
            PropertyDeclaration::WhiteSpace(v) => self.white_space = sel(reset, *v),
            PropertyDeclaration::LetterSpacing(v) => self.letter_spacing = sel(reset, *v),
            PropertyDeclaration::WordSpacing(v) => self.word_spacing = sel(reset, *v),
            PropertyDeclaration::TextTransform(v) => self.text_transform = sel(reset, *v),
            PropertyDeclaration::TextShadow(v) => self.text_shadow = sel(reset, v.clone()),
            PropertyDeclaration::TextOverflow(v) => self.text_overflow = sel(reset, *v),
            PropertyDeclaration::WordBreak(v) => self.word_break = sel(reset, *v),
            PropertyDeclaration::OverflowWrap(v) => self.overflow_wrap = sel(reset, *v),
            PropertyDeclaration::Hyphens(v) => self.hyphens = sel(reset, *v),
            PropertyDeclaration::TextEmphasisStyle(v) => {
                self.text_emphasis_style = sel(reset, v.clone())
            }
            PropertyDeclaration::TextEmphasisColor(v) => self.text_emphasis_color = sel(reset, *v),
            PropertyDeclaration::TextEmphasisPosition(v) => {
                self.text_emphasis_position = sel(reset, *v)
            }
            PropertyDeclaration::GridTemplateColumns(v) => {
                self.grid_template_columns = sel(reset, v.clone())
            }
            PropertyDeclaration::GridTemplateRows(v) => {
                self.grid_template_rows = sel(reset, v.clone())
            }
            PropertyDeclaration::GridAutoColumns(v) => {
                self.grid_auto_columns = sel(reset, v.clone())
            }
            PropertyDeclaration::GridAutoRows(v) => self.grid_auto_rows = sel(reset, v.clone()),
            PropertyDeclaration::GridAutoFlow(v) => self.grid_auto_flow = sel(reset, *v),
            PropertyDeclaration::GridTemplateAreas(v) => {
                self.grid_template_areas = sel(reset, v.clone())
            }
            PropertyDeclaration::GridRowStart(v) => self.grid_row_start = sel(reset, v.clone()),
            PropertyDeclaration::GridRowEnd(v) => self.grid_row_end = sel(reset, v.clone()),
            PropertyDeclaration::GridColumnStart(v) => {
                self.grid_column_start = sel(reset, v.clone())
            }
            PropertyDeclaration::GridColumnEnd(v) => self.grid_column_end = sel(reset, v.clone()),
            PropertyDeclaration::JustifyItems(v) => self.justify_items = sel(reset, *v),
            PropertyDeclaration::JustifySelf(v) => self.justify_self = sel(reset, *v),
            PropertyDeclaration::BorderCollapse(v) => self.border_collapse = sel(reset, *v),
            PropertyDeclaration::BorderSpacing(h, v) => self.border_spacing = sel(reset, (*h, *v)),
            PropertyDeclaration::CaptionSide(v) => self.caption_side = sel(reset, *v),
            PropertyDeclaration::TableLayout(v) => self.table_layout = sel(reset, *v),
            PropertyDeclaration::EmptyCells(v) => self.empty_cells = sel(reset, *v),
            PropertyDeclaration::VerticalAlign(v) => self.vertical_align = sel(reset, *v),
            PropertyDeclaration::ListStyleType(v) => self.list_style_type = sel(reset, *v),
            PropertyDeclaration::ListStylePosition(v) => self.list_style_position = sel(reset, *v),
            PropertyDeclaration::ListStyleImage(v) => self.list_style_image = sel(reset, v.clone()),
            PropertyDeclaration::Overflow(v) => self.overflow = sel(reset, *v),
            PropertyDeclaration::BoxSizing(v) => self.box_sizing = sel(reset, *v),
            PropertyDeclaration::Appearance(v) => self.appearance = sel(reset, *v),
            PropertyDeclaration::CheckMark(v) => self.check_mark = sel(reset, *v),
            PropertyDeclaration::ZIndex(v) => self.z_index = sel(reset, *v),
            PropertyDeclaration::Visibility(v) => self.visibility = sel(reset, *v),
            PropertyDeclaration::OutlineWidth(v) => self.outline_width = sel(reset, *v),
            PropertyDeclaration::OutlineStyle(v) => self.outline_style = sel(reset, *v),
            PropertyDeclaration::OutlineColor(v) => self.outline_color = sel(reset, *v),
            PropertyDeclaration::CounterReset(v) => self.counter_reset = sel(reset, v.clone()),
            PropertyDeclaration::CounterIncrement(v) => {
                self.counter_increment = sel(reset, v.clone())
            }
            PropertyDeclaration::Quotes(v) => self.quotes = sel(reset, v.clone()),
            PropertyDeclaration::ObjectFit(v) => self.object_fit = sel(reset, *v),
            PropertyDeclaration::ObjectPosition(v) => self.object_position = sel(reset, *v),
            PropertyDeclaration::BoxShadow(v) => self.box_shadow = sel(reset, v.clone()),
            PropertyDeclaration::FlexDirection(v) => self.flex_direction = sel(reset, *v),
            PropertyDeclaration::FlexWrap(v) => self.flex_wrap = sel(reset, *v),
            PropertyDeclaration::JustifyContent(v) => self.justify_content = sel(reset, *v),
            PropertyDeclaration::AlignItems(v) => self.align_items = sel(reset, *v),
            PropertyDeclaration::AlignContent(v) => self.align_content = sel(reset, *v),
            PropertyDeclaration::AlignSelf(v) => self.align_self = sel(reset, *v),
            PropertyDeclaration::FlexGrow(v) => self.flex_grow = sel(reset, *v),
            PropertyDeclaration::FlexShrink(v) => self.flex_shrink = sel(reset, *v),
            PropertyDeclaration::FlexBasis(v) => self.flex_basis = sel(reset, *v),
            PropertyDeclaration::RowGap(v) => self.row_gap = sel(reset, *v),
            PropertyDeclaration::ColumnGap(v) => self.column_gap = sel(reset, *v),
            PropertyDeclaration::Transform(v) => self.transform = sel(reset, v.clone()),
            PropertyDeclaration::TransformOrigin(v) => self.transform_origin = sel(reset, *v),
            PropertyDeclaration::Opacity(v) => self.opacity = sel(reset, *v),
            PropertyDeclaration::Custom(_)
            | PropertyDeclaration::Unparsed(_)
            | PropertyDeclaration::CssWide(_) => {}
        }
    }
}

/// `Some(value)`, or `None` when the declaration is being applied as a reset.
fn sel<T>(reset: bool, value: T) -> Option<T> {
    if reset {
        None
    } else {
        Some(value)
    }
}
