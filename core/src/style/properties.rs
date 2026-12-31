//! Parsing of `Declaration: value;`, and the property declaration types.

use cssparser::{match_ignore_ascii_case, CowRcStr, ParseError, Parser, Token};

use super::values::{
    AlignContent, AlignItems, AlignSelf, Appearance, AspectRatio, BackgroundAttachment,
    BackgroundRepeat, BookmarkLabelPart, BookmarkState, BorderCollapse, BorderStyle, BoxSizing,
    BreakBetween, BreakInside, CaptionSide, CheckMark, Clear, Color, ContentPart, Display,
    EmphasisPosition, EmphasisStyle, EmptyCells, FlexDirection, FlexWrap, Float, FontStyle,
    FontWeight, GridArea, GridAutoFlow, GridLine, Hyphens, JustifyContent, ListStylePosition,
    ListStyleType, ObjectFit, Overflow, OverflowWrap, Position, QuotePair,
    SpecifiedBackgroundPosition, SpecifiedBackgroundSize, SpecifiedBoxShadow,
    SpecifiedCornerRadius, SpecifiedFlexBasis, SpecifiedLength, SpecifiedLengthPercentage,
    SpecifiedLengthPercentageOrAuto, SpecifiedLineHeight, SpecifiedMaxSize, SpecifiedSpacing,
    SpecifiedTextShadow, SpecifiedTrackList, SpecifiedTrackSize, SpecifiedTransformFunction,
    SpecifiedVerticalAlign, TableLayout, TextAlign, TextDecorationLine, TextOverflow,
    TextTransform, Visibility, WhiteSpace, WordBreak, ZIndex,
};

mod backgrounds;
mod borders;
mod color;
mod content;
mod flex;
mod grid;
mod length;
mod tables;
mod text;
mod transform;

use backgrounds::{
    parse_background_attachment, parse_background_image, parse_background_position,
    parse_background_repeat, parse_background_shorthand, parse_background_size,
};
use borders::{
    mirror_border_side, parse_border_bottom_shorthand, parse_border_color_shorthand,
    parse_border_left_shorthand, parse_border_radius_shorthand, parse_border_right_shorthand,
    parse_border_shorthand, parse_border_style_keyword, parse_border_style_shorthand,
    parse_border_top_shorthand, parse_border_width_shorthand, parse_box_shadow,
    parse_corner_radius, parse_outline_shorthand, Side,
};
use color::parse_color;
use content::{
    parse_bookmark_label, parse_bookmark_level, parse_bookmark_state, parse_content,
    parse_counter_list, parse_list_style_image, parse_list_style_position,
    parse_list_style_shorthand, parse_list_style_type, parse_quotes,
};
use flex::{
    parse_align_content, parse_align_items, parse_align_self, parse_flex_basis,
    parse_flex_direction, parse_flex_shorthand, parse_flex_wrap, parse_gap_shorthand,
    parse_justify_content,
};
use grid::{
    parse_auto_track_list, parse_grid_area_shorthand, parse_grid_auto_flow,
    parse_grid_column_shorthand, parse_grid_line, parse_grid_row_shorthand,
    parse_grid_template_areas, parse_track_list,
};
pub(crate) use length::parse_length;
use length::{
    parse_aspect_ratio, parse_length_percentage, parse_length_percentage_or_auto, parse_max_size,
    parse_non_negative_length_percentage,
};
use tables::{
    parse_border_collapse, parse_border_spacing, parse_caption_side, parse_empty_cells,
    parse_table_layout,
};
pub(crate) use text::{parse_family_name, parse_font_style, parse_font_weight};
use text::{
    parse_font_family, parse_hyphens, parse_line_height, parse_overflow_wrap, parse_spacing,
    parse_text_align, parse_text_decoration_line, parse_text_emphasis_position,
    parse_text_emphasis_shorthand, parse_text_emphasis_style, parse_text_overflow,
    parse_text_shadow, parse_text_transform, parse_vertical_align, parse_white_space,
    parse_word_break,
};
use transform::parse_transform;

#[derive(Debug, Clone, PartialEq)]
pub enum PropertyDeclaration {
    Display(Display),
    Width(SpecifiedLengthPercentageOrAuto),
    Height(SpecifiedLengthPercentageOrAuto),
    /// `min-width`/`min-height`. Initial value `0`.
    /// `auto`/`min-content`/`max-content`/`fit-content` are not supported.
    MinWidth(SpecifiedLengthPercentage),
    MinHeight(SpecifiedLengthPercentage),
    /// `max-width`/`max-height`. Initial value `none` (no upper bound).
    MaxWidth(SpecifiedMaxSize),
    MaxHeight(SpecifiedMaxSize),
    /// `aspect-ratio: auto || <ratio>`.
    AspectRatio(AspectRatio),
    MarginTop(SpecifiedLengthPercentageOrAuto),
    MarginRight(SpecifiedLengthPercentageOrAuto),
    MarginBottom(SpecifiedLengthPercentageOrAuto),
    MarginLeft(SpecifiedLengthPercentageOrAuto),
    PaddingTop(SpecifiedLengthPercentage),
    PaddingRight(SpecifiedLengthPercentage),
    PaddingBottom(SpecifiedLengthPercentage),
    PaddingLeft(SpecifiedLengthPercentage),
    BorderTopWidth(SpecifiedLength),
    BorderRightWidth(SpecifiedLength),
    BorderBottomWidth(SpecifiedLength),
    BorderLeftWidth(SpecifiedLength),
    BorderTopColor(Color),
    BorderRightColor(Color),
    BorderBottomColor(Color),
    BorderLeftColor(Color),
    BorderTopStyle(BorderStyle),
    BorderRightStyle(BorderStyle),
    BorderBottomStyle(BorderStyle),
    BorderLeftStyle(BorderStyle),
    BorderTopLeftRadius(SpecifiedCornerRadius),
    BorderTopRightRadius(SpecifiedCornerRadius),
    BorderBottomRightRadius(SpecifiedCornerRadius),
    BorderBottomLeftRadius(SpecifiedCornerRadius),
    FontSize(SpecifiedLength),
    FontFamily(Vec<String>),
    FontWeight(FontWeight),
    FontStyle(FontStyle),
    Color(Color),
    BackgroundColor(Color),
    /// `url(...)` (the raw value; resolving it is left to the caller, the same policy as
    /// `FontFaceSource::Url`). `None` means `none` (no background image).
    BackgroundImage(Option<String>),
    BackgroundPosition(SpecifiedBackgroundPosition),
    BackgroundSize(SpecifiedBackgroundSize),
    BackgroundRepeat(BackgroundRepeat),
    /// `fixed` is drawn the same as `scroll`.
    BackgroundAttachment(BackgroundAttachment),
    TextDecorationLine(TextDecorationLine),
    /// `content` for `::before`/`::after`/`::first-letter`. `None` means
    /// `none`/`normal` (no generated box). Concatenation of string literals, `attr`,
    /// `counter`/`counters` and quote keywords is supported.
    Content(Option<Vec<ContentPart>>),
    BreakBefore(BreakBetween),
    BreakAfter(BreakBetween),
    BreakInside(BreakInside),
    Orphans(u32),
    Widows(u32),
    /// `bookmark-level`. `None` means `none` (no outline entry).
    BookmarkLevel(Option<u32>),
    /// `bookmark-label`.
    BookmarkLabel(Vec<BookmarkLabelPart>),
    BookmarkState(BookmarkState),
    Float(Float),
    Clear(Clear),
    /// `static`/`relative`/`absolute`/`fixed`.
    Position(Position),
    Top(SpecifiedLengthPercentageOrAuto),
    Right(SpecifiedLengthPercentageOrAuto),
    Bottom(SpecifiedLengthPercentageOrAuto),
    Left(SpecifiedLengthPercentageOrAuto),
    TextAlign(TextAlign),
    LineHeight(SpecifiedLineHeight),
    TextIndent(SpecifiedLengthPercentage),
    WhiteSpace(WhiteSpace),
    LetterSpacing(SpecifiedSpacing),
    WordSpacing(SpecifiedSpacing),
    TextTransform(TextTransform),
    BorderCollapse(BorderCollapse),
    /// `border-spacing` (horizontal, vertical). A single value applies to both (as the spec says).
    BorderSpacing(SpecifiedLength, SpecifiedLength),
    CaptionSide(CaptionSide),
    TableLayout(TableLayout),
    EmptyCells(EmptyCells),
    VerticalAlign(SpecifiedVerticalAlign),
    ListStyleType(ListStyleType),
    ListStylePosition(ListStylePosition),
    /// `url(...)` (the raw value; resolving it is left to the caller). `None` means `none`.
    /// In practice it always falls back to the `list-style-type` text marker, and an image
    /// marker itself is never drawn.
    ListStyleImage(Option<String>),
    /// `hidden`/`scroll`/`auto` all get the same clipping.
    Overflow(Overflow),
    /// `padding-box` (non-standard) is not supported.
    BoxSizing(BoxSizing),
    Appearance(Appearance),
    /// Not a CSS property: only a presentational hint sets it.
    CheckMark(CheckMark),
    /// It has no effect on a `position: static` element (as the spec says).
    ZIndex(ZIndex),
    /// `collapse` is treated as `hidden`.
    Visibility(Visibility),
    OutlineWidth(SpecifiedLength),
    /// `outline-style`. `auto` (the UA-dependent default focus ring) is not supported; only
    /// the same value set as `border-style` plus `none` is accepted.
    OutlineStyle(BorderStyle),
    OutlineColor(Color),
    /// `counter-reset: name [value]` (several may be listed). An empty Vec means `none`.
    CounterReset(Vec<(String, i32)>),
    /// `counter-increment: name [value]` (several may be listed; the value defaults to 1).
    CounterIncrement(Vec<(String, i32)>),
    /// `quotes`. `None` means `none` (always generating an empty string).
    Quotes(Option<Vec<QuotePair>>),
    /// `object-fit`. Meaningful only on `<img>`.
    ObjectFit(ObjectFit),
    /// `object-position`. The value grammar is the same as `background-position`, so
    /// `SpecifiedBackgroundPosition` is reused.
    ObjectPosition(SpecifiedBackgroundPosition),
    /// `box-shadow`. Comma-separated multiples.
    BoxShadow(Vec<SpecifiedBoxShadow>),
    /// `flex-direction`. Flex containers only.
    FlexDirection(FlexDirection),
    FlexWrap(FlexWrap),
    JustifyContent(JustifyContent),
    AlignItems(AlignItems),
    AlignContent(AlignContent),
    /// `align-self`. Flex items only.
    AlignSelf(AlignSelf),
    /// `flex-grow`. A negative value is invalid (rejected at parse time).
    FlexGrow(f32),
    /// `flex-shrink`. A negative value is invalid (rejected at parse time).
    FlexShrink(f32),
    FlexBasis(SpecifiedFlexBasis),
    RowGap(SpecifiedLengthPercentage),
    ColumnGap(SpecifiedLengthPercentage),
    /// `transform`. An empty Vec means `none`.
    Transform(Vec<SpecifiedTransformFunction>),
    /// `transform-origin`. The value grammar is the same as `background-position`, so
    /// `SpecifiedBackgroundPosition` is reused (the initial value is `50% 50%`, set
    /// separately from `background-position`'s `0% 0%`).
    TransformOrigin(SpecifiedBackgroundPosition),
    /// `opacity`. Already clamped to 0-1.
    Opacity(f32),
    /// `text-shadow`. An empty Vec means `none`.
    TextShadow(Vec<SpecifiedTextShadow>),
    /// `text-overflow`. A `<string>` value is not supported.
    TextOverflow(TextOverflow),
    /// `word-break`.
    WordBreak(WordBreak),
    /// `overflow-wrap` (also known as `word-wrap`). `anywhere` is treated as `break-word`.
    OverflowWrap(OverflowWrap),
    /// `hyphens`. `auto` behaves the same as `manual`.
    Hyphens(Hyphens),
    /// `text-emphasis-style`.
    TextEmphasisStyle(EmphasisStyle),
    TextEmphasisColor(Color),
    TextEmphasisPosition(EmphasisPosition),
    /// `grid-template-columns`/`grid-template-rows`.
    /// An empty `TrackList` means `none`.
    GridTemplateColumns(SpecifiedTrackList),
    GridTemplateRows(SpecifiedTrackList),
    /// `grid-auto-columns`/`grid-auto-rows`. An empty Vec means the initial value `auto`.
    GridAutoColumns(Vec<SpecifiedTrackSize>),
    GridAutoRows(Vec<SpecifiedTrackSize>),
    GridAutoFlow(GridAutoFlow),
    /// `grid-template-areas`. An empty Vec means `none`.
    GridTemplateAreas(Vec<GridArea>),
    /// Placement such as `grid-row-start`.
    GridRowStart(GridLine),
    GridRowEnd(GridLine),
    GridColumnStart(GridLine),
    GridColumnEnd(GridLine),
    /// `justify-items`/`justify-self` (Grid only). The value set is shared with
    /// `align-items`/`align-self`.
    JustifyItems(AlignItems),
    JustifySelf(AlignSelf),
    /// A custom property declaration (`--foo: ...`). Handled by the custom property cascade
    /// ([`super::custom_properties`]); it never reaches the typed computed style.
    Custom(super::custom_properties::CustomDeclaration),
    /// An ordinary property whose value contains `var()`, parsed at computed-value time
    /// once the element's custom properties are known.
    Unparsed(super::custom_properties::UnparsedDeclaration),
    /// An ordinary property set to `inherit`, `initial` or `unset`.
    CssWide(super::css_wide::CssWideDeclaration),
}

/// Parse a value given a property name. Shorthands (`margin`/`padding`/`border`) are
/// expanded into the corresponding longhand declarations.
pub fn parse_declaration<'i>(
    name: &CowRcStr<'i>,
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;

    match_ignore_ascii_case! { name,
        "display" => Ok(vec![D::Display(parse_display(input)?)]),
        "width" => Ok(vec![D::Width(parse_length_percentage_or_auto(input)?)]),
        "height" => Ok(vec![D::Height(parse_length_percentage_or_auto(input)?)]),
        "min-width" => Ok(vec![D::MinWidth(parse_length_percentage(input)?)]),
        "min-height" => Ok(vec![D::MinHeight(parse_length_percentage(input)?)]),
        "max-width" => Ok(vec![D::MaxWidth(parse_max_size(input)?)]),
        "max-height" => Ok(vec![D::MaxHeight(parse_max_size(input)?)]),
        "aspect-ratio" => Ok(vec![D::AspectRatio(parse_aspect_ratio(input)?)]),
        "margin" => parse_margin_shorthand(input),
        "margin-top" => Ok(vec![D::MarginTop(parse_length_percentage_or_auto(input)?)]),
        "margin-right" => Ok(vec![D::MarginRight(parse_length_percentage_or_auto(input)?)]),
        "margin-bottom" => Ok(vec![D::MarginBottom(parse_length_percentage_or_auto(input)?)]),
        "margin-left" => Ok(vec![D::MarginLeft(parse_length_percentage_or_auto(input)?)]),
        "padding" => parse_padding_shorthand(input),
        "padding-top" => Ok(vec![D::PaddingTop(parse_non_negative_length_percentage(input)?)]),
        "padding-right" => Ok(vec![D::PaddingRight(parse_non_negative_length_percentage(input)?)]),
        "padding-bottom" => Ok(vec![D::PaddingBottom(parse_non_negative_length_percentage(input)?)]),
        "padding-left" => Ok(vec![D::PaddingLeft(parse_non_negative_length_percentage(input)?)]),
        "border" => parse_border_shorthand(input),
        "border-width" => parse_border_width_shorthand(input),
        "border-color" => parse_border_color_shorthand(input),
        "border-style" => parse_border_style_shorthand(input),
        "border-top" => parse_border_top_shorthand(input),
        "border-right" => parse_border_right_shorthand(input),
        "border-bottom" => parse_border_bottom_shorthand(input),
        "border-left" => parse_border_left_shorthand(input),
        "border-top-width" => Ok(vec![D::BorderTopWidth(parse_length(input)?)]),
        "border-right-width" => Ok(vec![D::BorderRightWidth(parse_length(input)?)]),
        "border-bottom-width" => Ok(vec![D::BorderBottomWidth(parse_length(input)?)]),
        "border-left-width" => Ok(vec![D::BorderLeftWidth(parse_length(input)?)]),
        "border-top-color" => Ok(vec![D::BorderTopColor(parse_color(input)?)]),
        "border-right-color" => Ok(vec![D::BorderRightColor(parse_color(input)?)]),
        "border-bottom-color" => Ok(vec![D::BorderBottomColor(parse_color(input)?)]),
        "border-left-color" => Ok(vec![D::BorderLeftColor(parse_color(input)?)]),
        "border-top-style" => Ok(vec![D::BorderTopStyle(parse_border_style_keyword(input)?)]),
        "border-right-style" => Ok(vec![D::BorderRightStyle(parse_border_style_keyword(input)?)]),
        "border-bottom-style" => {
            Ok(vec![D::BorderBottomStyle(parse_border_style_keyword(input)?)])
        },
        "border-left-style" => Ok(vec![D::BorderLeftStyle(parse_border_style_keyword(input)?)]),
        "border-radius" => parse_border_radius_shorthand(input),
        "border-top-left-radius" => Ok(vec![D::BorderTopLeftRadius(parse_corner_radius(input)?)]),
        "border-top-right-radius" => Ok(vec![D::BorderTopRightRadius(parse_corner_radius(input)?)]),
        "border-bottom-right-radius" => {
            Ok(vec![D::BorderBottomRightRadius(parse_corner_radius(input)?)])
        },
        "border-bottom-left-radius" => {
            Ok(vec![D::BorderBottomLeftRadius(parse_corner_radius(input)?)])
        },
        "font-size" => Ok(vec![D::FontSize(parse_length(input)?)]),
        "font-family" => Ok(vec![D::FontFamily(parse_font_family(input)?)]),
        "font-weight" => Ok(vec![D::FontWeight(parse_font_weight(input)?)]),
        "font-style" => Ok(vec![D::FontStyle(parse_font_style(input)?)]),
        "color" => Ok(vec![D::Color(parse_color(input)?)]),
        "background-color" => Ok(vec![D::BackgroundColor(parse_color(input)?)]),
        "background-image" => Ok(vec![D::BackgroundImage(parse_background_image(input)?)]),
        "background-position" => {
            Ok(vec![D::BackgroundPosition(parse_background_position(input)?)])
        },
        "background-size" => Ok(vec![D::BackgroundSize(parse_background_size(input)?)]),
        "background-repeat" => Ok(vec![D::BackgroundRepeat(parse_background_repeat(input)?)]),
        "background-attachment" => {
            Ok(vec![D::BackgroundAttachment(parse_background_attachment(input)?)])
        },
        "background" => parse_background_shorthand(input),
        "text-decoration" | "text-decoration-line" => {
            Ok(vec![D::TextDecorationLine(parse_text_decoration_line(input)?)])
        },
        "content" => Ok(vec![D::Content(parse_content(input)?)]),
        // `page-break-*` are the previous generation of property names (accepted as aliases
        // for `break-*`, to lower the cost of migrating from wkhtmltopdf/wicked_pdf).
        "break-before" | "page-break-before" => {
            Ok(vec![D::BreakBefore(parse_break_between(input)?)])
        },
        "break-after" | "page-break-after" => {
            Ok(vec![D::BreakAfter(parse_break_between(input)?)])
        },
        "break-inside" | "page-break-inside" => {
            Ok(vec![D::BreakInside(parse_break_inside(input)?)])
        },
        "orphans" => Ok(vec![D::Orphans(parse_positive_integer(input)?)]),
        "widows" => Ok(vec![D::Widows(parse_positive_integer(input)?)]),
        "bookmark-level" => Ok(vec![D::BookmarkLevel(parse_bookmark_level(input)?)]),
        "bookmark-label" => Ok(vec![D::BookmarkLabel(parse_bookmark_label(input)?)]),
        "bookmark-state" => Ok(vec![D::BookmarkState(parse_bookmark_state(input)?)]),
        "float" => Ok(vec![D::Float(parse_float(input)?)]),
        "clear" => Ok(vec![D::Clear(parse_clear(input)?)]),
        "position" => Ok(vec![D::Position(parse_position(input)?)]),
        "top" => Ok(vec![D::Top(parse_length_percentage_or_auto(input)?)]),
        "right" => Ok(vec![D::Right(parse_length_percentage_or_auto(input)?)]),
        "bottom" => Ok(vec![D::Bottom(parse_length_percentage_or_auto(input)?)]),
        "left" => Ok(vec![D::Left(parse_length_percentage_or_auto(input)?)]),
        "text-align" => Ok(vec![D::TextAlign(parse_text_align(input)?)]),
        "line-height" => Ok(vec![D::LineHeight(parse_line_height(input)?)]),
        "text-indent" => Ok(vec![D::TextIndent(parse_length_percentage(input)?)]),
        "white-space" => Ok(vec![D::WhiteSpace(parse_white_space(input)?)]),
        "letter-spacing" => Ok(vec![D::LetterSpacing(parse_spacing(input)?)]),
        "word-spacing" => Ok(vec![D::WordSpacing(parse_spacing(input)?)]),
        "text-transform" => Ok(vec![D::TextTransform(parse_text_transform(input)?)]),
        "border-collapse" => Ok(vec![D::BorderCollapse(parse_border_collapse(input)?)]),
        "border-spacing" => {
            let (h, v) = parse_border_spacing(input)?;
            Ok(vec![D::BorderSpacing(h, v)])
        },
        "caption-side" => Ok(vec![D::CaptionSide(parse_caption_side(input)?)]),
        "table-layout" => Ok(vec![D::TableLayout(parse_table_layout(input)?)]),
        "empty-cells" => Ok(vec![D::EmptyCells(parse_empty_cells(input)?)]),
        "vertical-align" => Ok(vec![D::VerticalAlign(parse_vertical_align(input)?)]),
        "list-style-type" => Ok(vec![D::ListStyleType(parse_list_style_type(input)?)]),
        "list-style-position" => {
            Ok(vec![D::ListStylePosition(parse_list_style_position(input)?)])
        },
        "list-style-image" => Ok(vec![D::ListStyleImage(parse_list_style_image(input)?)]),
        "list-style" => parse_list_style_shorthand(input),
        "overflow" => Ok(vec![D::Overflow(parse_overflow(input)?)]),
        "box-sizing" => Ok(vec![D::BoxSizing(parse_box_sizing(input)?)]),
        "appearance" | "-webkit-appearance" => {
            Ok(vec![D::Appearance(parse_appearance(input)?)])
        },
        "z-index" => Ok(vec![D::ZIndex(parse_z_index(input)?)]),
        "visibility" => Ok(vec![D::Visibility(parse_visibility(input)?)]),
        "outline-width" => Ok(vec![D::OutlineWidth(parse_length(input)?)]),
        "outline-style" => Ok(vec![D::OutlineStyle(parse_border_style_keyword(input)?)]),
        "outline-color" => Ok(vec![D::OutlineColor(parse_color(input)?)]),
        "outline" => parse_outline_shorthand(input),
        "counter-reset" => Ok(vec![D::CounterReset(parse_counter_list(input, 0)?)]),
        "counter-increment" => Ok(vec![D::CounterIncrement(parse_counter_list(input, 1)?)]),
        "quotes" => Ok(vec![D::Quotes(parse_quotes(input)?)]),
        "object-fit" => Ok(vec![D::ObjectFit(parse_object_fit(input)?)]),
        "object-position" => Ok(vec![D::ObjectPosition(parse_background_position(input)?)]),
        "box-shadow" => Ok(vec![D::BoxShadow(parse_box_shadow(input)?)]),
        "flex-direction" => Ok(vec![D::FlexDirection(parse_flex_direction(input)?)]),
        "flex-wrap" => Ok(vec![D::FlexWrap(parse_flex_wrap(input)?)]),
        "justify-content" => Ok(vec![D::JustifyContent(parse_justify_content(input)?)]),
        "align-items" => Ok(vec![D::AlignItems(parse_align_items(input)?)]),
        "align-content" => Ok(vec![D::AlignContent(parse_align_content(input)?)]),
        "align-self" => Ok(vec![D::AlignSelf(parse_align_self(input)?)]),
        "flex-grow" => Ok(vec![D::FlexGrow(parse_non_negative_number(input)?)]),
        "flex-shrink" => Ok(vec![D::FlexShrink(parse_non_negative_number(input)?)]),
        "flex-basis" => Ok(vec![D::FlexBasis(parse_flex_basis(input)?)]),
        "flex" => parse_flex_shorthand(input),
        "row-gap" => Ok(vec![D::RowGap(parse_length_percentage(input)?)]),
        "column-gap" => Ok(vec![D::ColumnGap(parse_length_percentage(input)?)]),
        "gap" => parse_gap_shorthand(input),
        "transform" => Ok(vec![D::Transform(parse_transform(input)?)]),
        "transform-origin" => Ok(vec![D::TransformOrigin(parse_background_position(input)?)]),
        "opacity" => Ok(vec![D::Opacity(parse_opacity(input)?)]),
        "text-shadow" => Ok(vec![D::TextShadow(parse_text_shadow(input)?)]),
        "text-overflow" => Ok(vec![D::TextOverflow(parse_text_overflow(input)?)]),
        "word-break" => Ok(vec![D::WordBreak(parse_word_break(input)?)]),
        // `word-wrap` is the legacy name for `overflow-wrap` (handled like `page-break-*`).
        "overflow-wrap" | "word-wrap" => {
            Ok(vec![D::OverflowWrap(parse_overflow_wrap(input)?)])
        },
        "hyphens" => Ok(vec![D::Hyphens(parse_hyphens(input)?)]),
        "text-emphasis-style" => {
            Ok(vec![D::TextEmphasisStyle(parse_text_emphasis_style(input)?)])
        },
        "text-emphasis-color" => Ok(vec![D::TextEmphasisColor(parse_color(input)?)]),
        "text-emphasis-position" => {
            Ok(vec![D::TextEmphasisPosition(parse_text_emphasis_position(input)?)])
        },
        "text-emphasis" => parse_text_emphasis_shorthand(input),
        "grid-template-columns" => {
            Ok(vec![D::GridTemplateColumns(parse_track_list(input)?)])
        },
        "grid-template-rows" => Ok(vec![D::GridTemplateRows(parse_track_list(input)?)]),
        "grid-auto-columns" => Ok(vec![D::GridAutoColumns(parse_auto_track_list(input)?)]),
        "grid-auto-rows" => Ok(vec![D::GridAutoRows(parse_auto_track_list(input)?)]),
        "grid-auto-flow" => Ok(vec![D::GridAutoFlow(parse_grid_auto_flow(input)?)]),
        "grid-template-areas" => {
            Ok(vec![D::GridTemplateAreas(parse_grid_template_areas(input)?)])
        },
        "grid-row-start" => Ok(vec![D::GridRowStart(parse_grid_line(input)?)]),
        "grid-row-end" => Ok(vec![D::GridRowEnd(parse_grid_line(input)?)]),
        "grid-column-start" => Ok(vec![D::GridColumnStart(parse_grid_line(input)?)]),
        "grid-column-end" => Ok(vec![D::GridColumnEnd(parse_grid_line(input)?)]),
        "grid-row" => parse_grid_row_shorthand(input),
        "grid-column" => parse_grid_column_shorthand(input),
        "grid-area" => parse_grid_area_shorthand(input),
        "justify-items" => Ok(vec![D::JustifyItems(parse_align_items(input)?)]),
        "justify-self" => Ok(vec![D::JustifySelf(parse_align_self(input)?)]),
        // Logical properties. The only writing mode supported is `horizontal-tb` plus LTR,
        // so they are expanded through a fixed mapping to the physical properties
        // (`inline-start` = left, `inline-end` = right, `block-start` = top,
        // `block-end` = bottom). `writing-mode`/`direction` are not supported, so it never changes.
        "margin-inline-start" => Ok(vec![D::MarginLeft(parse_length_percentage_or_auto(input)?)]),
        "margin-inline-end" => Ok(vec![D::MarginRight(parse_length_percentage_or_auto(input)?)]),
        "margin-block-start" => Ok(vec![D::MarginTop(parse_length_percentage_or_auto(input)?)]),
        "margin-block-end" => Ok(vec![D::MarginBottom(parse_length_percentage_or_auto(input)?)]),
        "margin-inline" => {
            parse_start_end(input, parse_length_percentage_or_auto, D::MarginLeft, D::MarginRight)
        },
        "margin-block" => {
            parse_start_end(input, parse_length_percentage_or_auto, D::MarginTop, D::MarginBottom)
        },
        "padding-inline-start" => Ok(vec![D::PaddingLeft(parse_non_negative_length_percentage(input)?)]),
        "padding-inline-end" => Ok(vec![D::PaddingRight(parse_non_negative_length_percentage(input)?)]),
        "padding-block-start" => Ok(vec![D::PaddingTop(parse_non_negative_length_percentage(input)?)]),
        "padding-block-end" => Ok(vec![D::PaddingBottom(parse_non_negative_length_percentage(input)?)]),
        "padding-inline" => {
            parse_start_end(
                input,
                parse_non_negative_length_percentage,
                D::PaddingLeft,
                D::PaddingRight,
            )
        },
        "padding-block" => {
            parse_start_end(
                input,
                parse_non_negative_length_percentage,
                D::PaddingTop,
                D::PaddingBottom,
            )
        },
        "inset" => parse_inset_shorthand(input),
        "inset-inline-start" => Ok(vec![D::Left(parse_length_percentage_or_auto(input)?)]),
        "inset-inline-end" => Ok(vec![D::Right(parse_length_percentage_or_auto(input)?)]),
        "inset-block-start" => Ok(vec![D::Top(parse_length_percentage_or_auto(input)?)]),
        "inset-block-end" => Ok(vec![D::Bottom(parse_length_percentage_or_auto(input)?)]),
        "inset-inline" => {
            parse_start_end(input, parse_length_percentage_or_auto, D::Left, D::Right)
        },
        "inset-block" => {
            parse_start_end(input, parse_length_percentage_or_auto, D::Top, D::Bottom)
        },
        "border-inline-start" => parse_border_left_shorthand(input),
        "border-inline-end" => parse_border_right_shorthand(input),
        "border-block-start" => parse_border_top_shorthand(input),
        "border-block-end" => parse_border_bottom_shorthand(input),
        "border-inline" => {
            let mut decls = parse_border_left_shorthand(input)?;
            decls.extend(mirror_border_side(&decls, Side::Right));
            Ok(decls)
        },
        "border-block" => {
            let mut decls = parse_border_top_shorthand(input)?;
            decls.extend(mirror_border_side(&decls, Side::Bottom));
            Ok(decls)
        },
        "border-inline-start-width" => Ok(vec![D::BorderLeftWidth(parse_length(input)?)]),
        "border-inline-end-width" => Ok(vec![D::BorderRightWidth(parse_length(input)?)]),
        "border-block-start-width" => Ok(vec![D::BorderTopWidth(parse_length(input)?)]),
        "border-block-end-width" => Ok(vec![D::BorderBottomWidth(parse_length(input)?)]),
        "border-inline-width" => {
            parse_start_end(input, parse_length, D::BorderLeftWidth, D::BorderRightWidth)
        },
        "border-block-width" => {
            parse_start_end(input, parse_length, D::BorderTopWidth, D::BorderBottomWidth)
        },
        "border-inline-start-style" => {
            Ok(vec![D::BorderLeftStyle(parse_border_style_keyword(input)?)])
        },
        "border-inline-end-style" => {
            Ok(vec![D::BorderRightStyle(parse_border_style_keyword(input)?)])
        },
        "border-block-start-style" => {
            Ok(vec![D::BorderTopStyle(parse_border_style_keyword(input)?)])
        },
        "border-block-end-style" => {
            Ok(vec![D::BorderBottomStyle(parse_border_style_keyword(input)?)])
        },
        "border-inline-style" => {
            parse_start_end(input, parse_border_style_keyword, D::BorderLeftStyle, D::BorderRightStyle)
        },
        "border-block-style" => {
            parse_start_end(input, parse_border_style_keyword, D::BorderTopStyle, D::BorderBottomStyle)
        },
        "border-inline-start-color" => Ok(vec![D::BorderLeftColor(parse_color(input)?)]),
        "border-inline-end-color" => Ok(vec![D::BorderRightColor(parse_color(input)?)]),
        "border-block-start-color" => Ok(vec![D::BorderTopColor(parse_color(input)?)]),
        "border-block-end-color" => Ok(vec![D::BorderBottomColor(parse_color(input)?)]),
        "border-inline-color" => {
            parse_start_end(input, parse_color, D::BorderLeftColor, D::BorderRightColor)
        },
        "border-block-color" => {
            parse_start_end(input, parse_color, D::BorderTopColor, D::BorderBottomColor)
        },
        // The logical corner radii. The first names the block direction and the second the
        // inline direction (`border-start-end-radius` is the inline end of the top edge: top right).
        "border-start-start-radius" => {
            Ok(vec![D::BorderTopLeftRadius(parse_corner_radius(input)?)])
        },
        "border-start-end-radius" => {
            Ok(vec![D::BorderTopRightRadius(parse_corner_radius(input)?)])
        },
        "border-end-start-radius" => {
            Ok(vec![D::BorderBottomLeftRadius(parse_corner_radius(input)?)])
        },
        "border-end-end-radius" => {
            Ok(vec![D::BorderBottomRightRadius(parse_corner_radius(input)?)])
        },
        _ => Err(input.new_custom_error(())),
    }
}

fn parse_margin_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (top, right, bottom, left) = parse_four_sides(input, parse_length_percentage_or_auto)?;
    Ok(vec![
        D::MarginTop(top),
        D::MarginRight(right),
        D::MarginBottom(bottom),
        D::MarginLeft(left),
    ])
}

fn parse_padding_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (top, right, bottom, left) = parse_four_sides(input, parse_non_negative_length_percentage)?;
    Ok(vec![
        D::PaddingTop(top),
        D::PaddingRight(right),
        D::PaddingBottom(bottom),
        D::PaddingLeft(left),
    ])
}

/// The `inset` shorthand. The same 1-to-4-value expansion rule as `margin` (top/right/bottom/left).
fn parse_inset_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (top, right, bottom, left) = parse_four_sides(input, parse_length_percentage_or_auto)?;
    Ok(vec![
        D::Top(top),
        D::Right(right),
        D::Bottom(bottom),
        D::Left(left),
    ])
}

/// The two-edge shorthands such as `margin-inline`/`padding-block`/`inset-inline`/
/// `border-block-width`. One value applies to both edges; two values are in `start end`
/// order (as the CSS Logical Properties spec requires). It takes the constructors of the
/// physical longhands corresponding to `start`/`end` and expands through them.
fn parse_start_end<'i, T: Copy>(
    input: &mut Parser<'i, '_>,
    mut parse_one: impl FnMut(&mut Parser<'i, '_>) -> Result<T, ParseError<'i, ()>>,
    start: fn(T) -> PropertyDeclaration,
    end: fn(T) -> PropertyDeclaration,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    let first = parse_one(input)?;
    let second = input.try_parse(&mut parse_one).unwrap_or(first);
    Ok(vec![start(first), end(second)])
}

/// The CSS 1-to-4-value shorthand expansion rule (top/right/bottom/left).
fn parse_four_sides<'i, T: Copy>(
    input: &mut Parser<'i, '_>,
    mut parse_one: impl FnMut(&mut Parser<'i, '_>) -> Result<T, ParseError<'i, ()>>,
) -> Result<(T, T, T, T), ParseError<'i, ()>> {
    let top = parse_one(input)?;
    let Ok(right) = input.try_parse(&mut parse_one) else {
        return Ok((top, top, top, top));
    };
    let Ok(bottom) = input.try_parse(&mut parse_one) else {
        return Ok((top, right, top, right));
    };
    let Ok(left) = input.try_parse(&mut parse_one) else {
        return Ok((top, right, bottom, right));
    };
    Ok((top, right, bottom, left))
}

/// `overflow`. `hidden`/`scroll`/`auto` all get the same clipping.
fn parse_overflow<'i>(input: &mut Parser<'i, '_>) -> Result<Overflow, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "visible" => Overflow::Visible,
        "hidden" => Overflow::Hidden,
        "scroll" => Overflow::Scroll,
        "auto" => Overflow::Auto,
        _ => return Err(input.new_custom_error(())),
    })
}

/// `box-sizing`. `padding-box` (non-standard) is not supported.
fn parse_box_sizing<'i>(input: &mut Parser<'i, '_>) -> Result<BoxSizing, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "content-box" => BoxSizing::ContentBox,
        "border-box" => BoxSizing::BorderBox,
        _ => return Err(input.new_custom_error(())),
    })
}

/// `appearance` and its legacy alias `-webkit-appearance`. CSS Basic User Interface 4 makes
/// every keyword other than `none` behave as `auto`.
fn parse_appearance<'i>(input: &mut Parser<'i, '_>) -> Result<Appearance, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "none" => Appearance::None,
        "auto" | "textfield" | "menulist-button" | "searchfield" | "textarea" | "checkbox"
        | "radio" | "menulist" | "listbox" | "meter" | "progress-bar" | "button" => {
            Appearance::Auto
        },
        _ => return Err(input.new_custom_error(())),
    })
}

/// `z-index`. `auto | <integer>`.
fn parse_z_index<'i>(input: &mut Parser<'i, '_>) -> Result<ZIndex, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("auto"))
        .is_ok()
    {
        return Ok(ZIndex::Auto);
    }
    Ok(ZIndex::Value(input.expect_integer()?))
}

/// `visibility`. `collapse` is treated as `hidden`.
fn parse_visibility<'i>(input: &mut Parser<'i, '_>) -> Result<Visibility, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "visible" => Visibility::Visible,
        "hidden" => Visibility::Hidden,
        "collapse" => Visibility::Collapse,
        _ => return Err(input.new_custom_error(())),
    })
}

fn parse_display<'i>(input: &mut Parser<'i, '_>) -> Result<Display, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "block" => Display::Block,
        "inline" => Display::Inline,
        "inline-block" => Display::InlineBlock,
        "table" => Display::Table,
        "table-row" => Display::TableRow,
        "table-cell" => Display::TableCell,
        "table-caption" => Display::TableCaption,
        "list-item" => Display::ListItem,
        "flex" => Display::Flex,
        "inline-flex" => Display::InlineFlex,
        // `inline-grid` is not supported.
        "grid" => Display::Grid,
        "none" => Display::None,
        _ => return Err(input.new_custom_error(())),
    })
}

fn parse_float<'i>(input: &mut Parser<'i, '_>) -> Result<Float, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "none" => Float::None,
        "left" => Float::Left,
        "right" => Float::Right,
        _ => return Err(input.new_custom_error(())),
    })
}

fn parse_clear<'i>(input: &mut Parser<'i, '_>) -> Result<Clear, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "none" => Clear::None,
        "left" => Clear::Left,
        "right" => Clear::Right,
        "both" => Clear::Both,
        _ => return Err(input.new_custom_error(())),
    })
}

/// `position`. `absolute`/`fixed` are made a parse error as known unsupported keywords
/// (the same pattern as groove/ridge in `border-style`: the declaration is ignored without
/// affecting any other).
fn parse_position<'i>(input: &mut Parser<'i, '_>) -> Result<Position, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "static" => Position::Static,
        "relative" => Position::Relative,
        "absolute" => Position::Absolute,
        "fixed" => Position::Fixed,
        _ => return Err(input.new_custom_error(())),
    })
}

/// Values of `break-before`/`break-after` (and the `page-break-before`/`-after` aliases).
/// `left`/`right`/`recto`/`verso` (spread control) are unsupported, a single page size being assumed.
fn parse_break_between<'i>(input: &mut Parser<'i, '_>) -> Result<BreakBetween, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "auto" => BreakBetween::Auto,
        "avoid" | "avoid-page" | "avoid-column" => BreakBetween::Avoid,
        "always" | "page" => BreakBetween::Always,
        _ => return Err(input.new_custom_error(())),
    })
}

/// Values of `break-inside` (and the `page-break-inside` alias).
fn parse_break_inside<'i>(input: &mut Parser<'i, '_>) -> Result<BreakInside, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "auto" => BreakInside::Auto,
        "avoid" | "avoid-page" | "avoid-column" => BreakInside::Avoid,
        _ => return Err(input.new_custom_error(())),
    })
}

/// Values of `orphans`/`widows`. Anything below 1 is invalid (the spec also allows only integers of 1 or more).
fn parse_positive_integer<'i>(input: &mut Parser<'i, '_>) -> Result<u32, ParseError<'i, ()>> {
    let value = input.expect_integer()?;
    if value < 1 {
        return Err(input.new_custom_error(()));
    }
    Ok(value as u32)
}

/// `object-fit`.
fn parse_object_fit<'i>(input: &mut Parser<'i, '_>) -> Result<ObjectFit, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "fill" => ObjectFit::Fill,
        "contain" => ObjectFit::Contain,
        "cover" => ObjectFit::Cover,
        "none" => ObjectFit::None,
        "scale-down" => ObjectFit::ScaleDown,
        _ => return Err(input.new_custom_error(())),
    })
}

/// `flex-grow`/`flex-shrink`. A negative value is invalid per the spec (rejected at parse
/// time, riding on the existing behaviour of ignoring the whole declaration).
fn parse_non_negative_number<'i>(input: &mut Parser<'i, '_>) -> Result<f32, ParseError<'i, ()>> {
    let value = input.expect_number()?;
    if value < 0.0 {
        return Err(input.new_custom_error(()));
    }
    Ok(value)
}

/// `opacity: <number> | <percentage>`. Clamped to 0-1.
fn parse_opacity<'i>(input: &mut Parser<'i, '_>) -> Result<f32, ParseError<'i, ()>> {
    let token = input.next()?.clone();
    let value = match token {
        Token::Number { value, .. } => value,
        Token::Percentage { unit_value, .. } => unit_value,
        _ => return Err(input.new_custom_error(())),
    };
    Ok(value.clamp(0.0, 1.0))
}
