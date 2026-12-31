//! The computed value of each property, from the declared ones: inheritance, the initial values,
//! and the resolution of lengths and `currentcolor`.

use crate::style::css_wide::{copy_computed, is_inherited, CssWideKeyword};
use crate::style::custom_properties::CustomProperties;
use crate::style::properties::PropertyDeclaration;
use crate::style::values::{
    Color, CornerRadius, Display, GridLine, Length, LengthPercentage, LengthPercentageOrAuto,
    MaxSize, SpecifiedBoxShadow, SpecifiedCornerRadius, SpecifiedLength, SpecifiedLengthPercentage,
    SpecifiedLengthPercentageOrAuto, SpecifiedLineHeight, SpecifiedMaxSize, SpecifiedTextShadow,
    SpecifiedTrackSize, TextAlign, TrackSize,
};

use super::specified::{CssWideLonghands, SpecifiedValues};
use super::{
    blockify, resolve_color, ComputedBoxShadow, ComputedStyle, ComputedTextShadow, LineHeight,
    RgbaColor,
};

/// The computed style of an element whose declared values are `values`. The generated content
/// and the `::first-letter` style are left empty.
pub(super) fn resolve(
    mut values: SpecifiedValues,
    css_wide: &CssWideLonghands,
    parent: Option<&ComputedStyle>,
    root_font_size: f32,
    custom_properties: CustomProperties,
) -> ComputedStyle {
    let initial = ComputedStyle::default();
    let patched_parent = parent_with_initials(&mut values, css_wide, parent, &initial);
    let original_parent = parent;
    let parent = patched_parent.as_ref().or(parent);
    // What an inherited property takes when it is not declared.
    let base = parent.unwrap_or(&initial);

    // font-size is resolved before the other length properties. Per the spec, `em` is
    // relative to "the parent element's computed font-size" (not its own value, to avoid a cycle).
    let resolved_font_size = values
        .font_size
        .map(|specified| specified.resolve(base.font_size.0, root_font_size))
        .unwrap_or(base.font_size);
    // For length properties other than font-size, `em` is relative to this element's own (just-resolved) font-size.
    let own_font_size = resolved_font_size.0;
    let resolve_lp_or_auto = |v: Option<SpecifiedLengthPercentageOrAuto>,
                              initial: LengthPercentageOrAuto| {
        v.map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(initial)
    };
    let resolve_lp = |v: Option<SpecifiedLengthPercentage>, initial: LengthPercentage| {
        v.map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(initial)
    };
    let resolve_max_size = |v: Option<SpecifiedMaxSize>| {
        v.map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(MaxSize::None)
    };
    let resolve_len = |v: Option<SpecifiedLength>, initial: Length| {
        v.map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(initial)
    };
    let resolve_corner_radius = |v: Option<SpecifiedCornerRadius>, initial: CornerRadius| {
        v.map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(initial)
    };

    let resolved_color = resolve_color(values.color, base.color);
    let resolved_float = values.float.unwrap_or(initial.float);
    let resolved_position = values.position.unwrap_or(initial.position);
    // CSS2.1 9.7: with a float other than `none`, or `position: absolute`/`fixed`, the
    // element automatically computes to block-level (even with `display: inline`).
    // That lets the `Block` arm of `box_tree.rs::child_kind` work unchanged, so an inline
    // element (`<span style="position: absolute">`) is also picked up by `box_tree`'s
    // Blocks loop.
    let resolved_display = blockify(
        values.display.unwrap_or(initial.display),
        resolved_float,
        resolved_position,
    );

    let mut style = ComputedStyle {
        display: resolved_display,
        width: resolve_lp_or_auto(values.width, initial.width),
        height: resolve_lp_or_auto(values.height, initial.height),
        min_width: resolve_lp(values.min_width, initial.min_width),
        min_height: resolve_lp(values.min_height, initial.min_height),
        max_width: resolve_max_size(values.max_width),
        max_height: resolve_max_size(values.max_height),
        aspect_ratio: values.aspect_ratio.unwrap_or_default(),
        margin_top: resolve_lp_or_auto(values.margin_top, initial.margin_top),
        margin_right: resolve_lp_or_auto(values.margin_right, initial.margin_right),
        margin_bottom: resolve_lp_or_auto(values.margin_bottom, initial.margin_bottom),
        margin_left: resolve_lp_or_auto(values.margin_left, initial.margin_left),
        padding_top: resolve_lp(values.padding_top, initial.padding_top),
        padding_right: resolve_lp(values.padding_right, initial.padding_right),
        padding_bottom: resolve_lp(values.padding_bottom, initial.padding_bottom),
        padding_left: resolve_lp(values.padding_left, initial.padding_left),
        border_top_width: resolve_len(values.border_top_width, initial.border_top_width),
        border_right_width: resolve_len(values.border_right_width, initial.border_right_width),
        border_bottom_width: resolve_len(values.border_bottom_width, initial.border_bottom_width),
        border_left_width: resolve_len(values.border_left_width, initial.border_left_width),
        // The initial value of `border-color` is `currentcolor` per the spec, so even when
        // unspecified it resolves to this element's own computed color (as it would if written
        // explicitly).
        border_top_color: resolve_color(values.border_top_color, resolved_color),
        border_right_color: resolve_color(values.border_right_color, resolved_color),
        border_bottom_color: resolve_color(values.border_bottom_color, resolved_color),
        border_left_color: resolve_color(values.border_left_color, resolved_color),
        border_top_style: values.border_top_style.unwrap_or(initial.border_top_style),
        border_right_style: values
            .border_right_style
            .unwrap_or(initial.border_right_style),
        border_bottom_style: values
            .border_bottom_style
            .unwrap_or(initial.border_bottom_style),
        border_left_style: values
            .border_left_style
            .unwrap_or(initial.border_left_style),
        border_top_left_radius: resolve_corner_radius(
            values.border_top_left_radius,
            initial.border_top_left_radius,
        ),
        border_top_right_radius: resolve_corner_radius(
            values.border_top_right_radius,
            initial.border_top_right_radius,
        ),
        border_bottom_right_radius: resolve_corner_radius(
            values.border_bottom_right_radius,
            initial.border_bottom_right_radius,
        ),
        border_bottom_left_radius: resolve_corner_radius(
            values.border_bottom_left_radius,
            initial.border_bottom_left_radius,
        ),
        font_size: resolved_font_size,
        font_family: values
            .font_family
            .unwrap_or_else(|| base.font_family.clone()),
        font_weight: values.font_weight.unwrap_or(base.font_weight),
        font_style: values.font_style.unwrap_or(base.font_style),
        color: resolved_color,
        // `background-color: currentcolor` uses this element's own computed color.
        background_color: values
            .background_color
            .map_or(initial.background_color, |c| {
                resolve_color(Some(c), resolved_color)
            }),
        background_image: values
            .background_image
            .or_else(|| initial.background_image.clone()),
        background_position: values
            .background_position
            .map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(initial.background_position),
        background_size: values
            .background_size
            .map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(initial.background_size),
        background_repeat: values
            .background_repeat
            .unwrap_or(initial.background_repeat),
        background_attachment: values
            .background_attachment
            .unwrap_or(initial.background_attachment),
        text_decoration_line: values
            .text_decoration_line
            .unwrap_or(base.text_decoration_line),
        pseudo_before_content: None,
        pseudo_after_content: None,
        break_before: values.break_before.unwrap_or(initial.break_before),
        break_after: values.break_after.unwrap_or(initial.break_after),
        break_inside: values.break_inside.unwrap_or(initial.break_inside),
        orphans: values.orphans.unwrap_or(initial.orphans),
        widows: values.widows.unwrap_or(initial.widows),
        bookmark_level: values.bookmark_level.unwrap_or(initial.bookmark_level),
        bookmark_label: values
            .bookmark_label
            .unwrap_or_else(|| initial.bookmark_label.clone()),
        bookmark_state: values.bookmark_state.unwrap_or(initial.bookmark_state),
        float: resolved_float,
        clear: values.clear.unwrap_or(initial.clear),
        position: resolved_position,
        top: resolve_lp_or_auto(values.top, initial.top),
        right: resolve_lp_or_auto(values.right, initial.right),
        bottom: resolve_lp_or_auto(values.bottom, initial.bottom),
        left: resolve_lp_or_auto(values.left, initial.left),
        text_align: match values.text_align.unwrap_or(base.text_align) {
            TextAlign::InternalCenter if base.text_align == TextAlign::Start => TextAlign::Center,
            TextAlign::InternalCenter => base.text_align,
            // As in browsers, `<center>` moves a table but not the text in its cells.
            TextAlign::WebkitLeft | TextAlign::WebkitRight | TextAlign::WebkitCenter
                if resolved_display == Display::Table =>
            {
                TextAlign::Start
            }
            text_align => text_align,
        },
        parent_text_align: original_parent.map_or(TextAlign::Start, |parent| parent.text_align),
        line_height: values.line_height.map_or(base.line_height, |v| {
            resolve_line_height(v, own_font_size, root_font_size)
        }),
        text_indent: resolve_lp(values.text_indent, base.text_indent),
        white_space: values.white_space.unwrap_or(base.white_space),
        letter_spacing: values
            .letter_spacing
            .map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(base.letter_spacing),
        word_spacing: values
            .word_spacing
            .map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(base.word_spacing),
        text_transform: values.text_transform.unwrap_or(base.text_transform),
        // `text-shadow` is inherited, so with no declaration the parent's already-resolved value
        // carries over unchanged (its colour stays resolved against the parent's `color`; the
        // CSS spec also fixes `currentcolor` at the value it had when inherited).
        text_shadow: match values.text_shadow {
            Some(shadows) => {
                resolve_text_shadows(shadows, own_font_size, root_font_size, resolved_color)
            }
            None => base.text_shadow.clone(),
        },
        text_overflow: values.text_overflow.unwrap_or_default(),
        word_break: values.word_break.unwrap_or(base.word_break),
        overflow_wrap: values.overflow_wrap.unwrap_or(base.overflow_wrap),
        hyphens: values.hyphens.unwrap_or(base.hyphens),
        text_emphasis_style: values
            .text_emphasis_style
            .unwrap_or_else(|| base.text_emphasis_style.clone()),
        // `text-emphasis-color` is inherited too. Its initial value is `currentcolor`
        // (that is, this element's own `color`).
        text_emphasis_color: match values.text_emphasis_color {
            Some(color) => resolve_color(Some(color), resolved_color),
            None => parent.map_or(resolved_color, |p| p.text_emphasis_color),
        },
        text_emphasis_position: values
            .text_emphasis_position
            .unwrap_or(base.text_emphasis_position),
        grid_template_columns: values
            .grid_template_columns
            .map(|list| list.resolve(own_font_size, root_font_size))
            .unwrap_or_default(),
        grid_template_rows: values
            .grid_template_rows
            .map(|list| list.resolve(own_font_size, root_font_size))
            .unwrap_or_default(),
        grid_auto_columns: values
            .grid_auto_columns
            .map(|sizes| resolve_track_sizes(&sizes, own_font_size, root_font_size))
            .unwrap_or_default(),
        grid_auto_rows: values
            .grid_auto_rows
            .map(|sizes| resolve_track_sizes(&sizes, own_font_size, root_font_size))
            .unwrap_or_default(),
        grid_auto_flow: values.grid_auto_flow.unwrap_or(initial.grid_auto_flow),
        grid_template_areas: values.grid_template_areas.unwrap_or_default(),
        grid_row_start: values.grid_row_start.unwrap_or(GridLine::Auto),
        grid_row_end: values.grid_row_end.unwrap_or(GridLine::Auto),
        grid_column_start: values.grid_column_start.unwrap_or(GridLine::Auto),
        grid_column_end: values.grid_column_end.unwrap_or(GridLine::Auto),
        justify_items: values.justify_items.unwrap_or(initial.justify_items),
        justify_self: values.justify_self.unwrap_or(initial.justify_self),
        border_collapse: values.border_collapse.unwrap_or(base.border_collapse),
        border_spacing_horizontal: resolve_len(
            values.border_spacing.map(|(h, _)| h),
            base.border_spacing_horizontal,
        ),
        border_spacing_vertical: resolve_len(
            values.border_spacing.map(|(_, v)| v),
            base.border_spacing_vertical,
        ),
        caption_side: values.caption_side.unwrap_or(base.caption_side),
        table_layout: values.table_layout.unwrap_or(initial.table_layout),
        empty_cells: values.empty_cells.unwrap_or(base.empty_cells),
        vertical_align: values
            .vertical_align
            .map(|v| v.resolve(own_font_size, root_font_size))
            .unwrap_or(initial.vertical_align),
        list_style_type: values.list_style_type.unwrap_or(base.list_style_type),
        list_style_position: values
            .list_style_position
            .unwrap_or(base.list_style_position),
        list_style_image: values
            .list_style_image
            .unwrap_or_else(|| base.list_style_image.clone()),
        overflow: values.overflow.unwrap_or(initial.overflow),
        box_sizing: values.box_sizing.unwrap_or(initial.box_sizing),
        z_index: values.z_index.unwrap_or(initial.z_index),
        visibility: values.visibility.unwrap_or(base.visibility),
        outline_width: resolve_len(values.outline_width, initial.outline_width),
        outline_style: values.outline_style.unwrap_or(initial.outline_style),
        // The initial value of `outline-color` is `currentcolor` too (per the spec).
        outline_color: resolve_color(values.outline_color, resolved_color),
        quotes: values.quotes.unwrap_or_else(|| base.quotes.clone()),
        first_letter_style: None,
        object_fit: values.object_fit.unwrap_or(initial.object_fit),
        object_position: values
            .object_position
            .map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(initial.object_position),
        box_shadow: resolve_box_shadows(
            values.box_shadow.unwrap_or_default(),
            own_font_size,
            root_font_size,
            resolved_color,
        ),
        flex_direction: values.flex_direction.unwrap_or(initial.flex_direction),
        flex_wrap: values.flex_wrap.unwrap_or(initial.flex_wrap),
        justify_content: values.justify_content.unwrap_or(initial.justify_content),
        align_items: values.align_items.unwrap_or(initial.align_items),
        align_content: values.align_content.unwrap_or(initial.align_content),
        align_self: values.align_self.unwrap_or(initial.align_self),
        flex_grow: values.flex_grow.unwrap_or(initial.flex_grow),
        flex_shrink: values.flex_shrink.unwrap_or(initial.flex_shrink),
        flex_basis: values
            .flex_basis
            .map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(initial.flex_basis),
        row_gap: values
            .row_gap
            .map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(initial.row_gap),
        column_gap: values
            .column_gap
            .map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(initial.column_gap),
        transform: values
            .transform
            .map(|functions| {
                functions
                    .into_iter()
                    .map(|f| f.resolve(own_font_size, root_font_size))
                    .collect()
            })
            .unwrap_or_else(|| initial.transform.clone()),
        transform_origin: values
            .transform_origin
            .map(|specified| specified.resolve(own_font_size, root_font_size))
            .unwrap_or(initial.transform_origin),
        opacity: values.opacity.unwrap_or(initial.opacity),
        custom_properties,
    };

    if let Some(parent) = original_parent {
        apply_inherit(&mut style, css_wide, parent);
    }
    style
}

/// The parent to inherit from when some inherited property is declared `initial`: `parent` with
/// those properties at their initial value. `None` when there is nothing to change.
///
/// It is used before the values are resolved, because `em` lengths and `currentcolor` depend on
/// the element's own `font-size` and `color`.
fn parent_with_initials(
    specified: &mut SpecifiedValues,
    css_wide: &CssWideLonghands,
    parent: Option<&ComputedStyle>,
    initial: &ComputedStyle,
) -> Option<ComputedStyle> {
    let mut patched: Option<ComputedStyle> = None;
    for (property, keyword) in css_wide {
        if *keyword != CssWideKeyword::Initial || !is_inherited(property) {
            continue;
        }
        if let PropertyDeclaration::TextEmphasisColor(_) = property {
            // Its initial value is `currentcolor`, which is this element's own colour.
            specified.text_emphasis_color = Some(Color::CurrentColor);
        } else if let Some(parent) = parent {
            copy_computed(
                patched.get_or_insert_with(|| parent.clone()),
                initial,
                property,
            );
        }
    }
    patched
}

/// `inherit` on a non-inherited property takes the parent's computed value as it is.
fn apply_inherit(style: &mut ComputedStyle, css_wide: &CssWideLonghands, parent: &ComputedStyle) {
    let mut copied = false;
    for (property, keyword) in css_wide {
        if *keyword == CssWideKeyword::Inherit && !is_inherited(property) {
            copy_computed(style, parent, property);
            copied = true;
        }
    }
    if copied {
        style.display = blockify(style.display, style.float, style.position);
    }
}

/// The `<number>`/`<percentage>` of `line-height` is inherited unmultiplied. A `<percentage>` is
/// already parsed as a fraction (50% -> 0.5), so it can be handled exactly like a `<number>`.
fn resolve_line_height(
    specified: SpecifiedLineHeight,
    font_size: f32,
    root_font_size: f32,
) -> LineHeight {
    match specified {
        SpecifiedLineHeight::Normal => LineHeight::Normal,
        SpecifiedLineHeight::Number(n) | SpecifiedLineHeight::Percentage(n) => {
            LineHeight::Number(n)
        }
        SpecifiedLineHeight::Length(l) => {
            LineHeight::Length(l.resolve(font_size, root_font_size).0)
        }
    }
}

/// `em`/`rem` and `currentcolor` resolution for each comma-separated `text-shadow` entry.
fn resolve_text_shadows(
    shadows: Vec<SpecifiedTextShadow>,
    font_size: f32,
    root_font_size: f32,
    color: RgbaColor,
) -> Vec<ComputedTextShadow> {
    shadows
        .into_iter()
        .map(|specified| {
            let resolved = specified.resolve(font_size, root_font_size);
            ComputedTextShadow {
                offset_x: resolved.offset_x,
                offset_y: resolved.offset_y,
                blur_radius: resolved.blur_radius.max(0.0),
                color: resolve_color(resolved.color, color),
            }
        })
        .collect()
}

/// `em`/`rem` and `currentcolor` resolution for each comma-separated `box-shadow` entry. The
/// spec makes a negative `blur-radius` invalid, but rather than reject it at parse time we
/// clamp anything below 0 here.
fn resolve_box_shadows(
    shadows: Vec<SpecifiedBoxShadow>,
    font_size: f32,
    root_font_size: f32,
    color: RgbaColor,
) -> Vec<ComputedBoxShadow> {
    shadows
        .into_iter()
        .map(|specified| {
            let resolved = specified.resolve(font_size, root_font_size);
            ComputedBoxShadow {
                offset_x: resolved.offset_x,
                offset_y: resolved.offset_y,
                blur_radius: resolved.blur_radius.max(0.0),
                spread_radius: resolved.spread_radius,
                color: resolve_color(resolved.color, color),
                inset: resolved.inset,
            }
        })
        .collect()
}

/// `em`/`rem` resolution for `grid-auto-columns`/`grid-auto-rows`.
fn resolve_track_sizes(
    sizes: &[SpecifiedTrackSize],
    font_size: f32,
    root_font_size: f32,
) -> Vec<TrackSize> {
    sizes
        .iter()
        .map(|size| size.resolve(font_size, root_font_size))
        .collect()
}
