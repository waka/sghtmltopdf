//! Parsing of `border`, `border-radius`, `outline` and `box-shadow`.

use cssparser::{match_ignore_ascii_case, ParseError, Parser};

use crate::style::values::{
    BorderStyle, Color, SpecifiedBoxShadow, SpecifiedCornerRadius, SpecifiedLength,
};

use super::color::parse_color;
use super::length::{parse_length, parse_length_percentage};
use super::{parse_four_sides, PropertyDeclaration};

/// The edge [`mirror_border_side`] copies onto.
#[derive(Clone, Copy)]
pub(super) enum Side {
    Right,
    Bottom,
}

/// For `border-inline`/`border-block`. Copies the per-edge shorthand expansion of one side
/// (left/top) onto the other (right/bottom).
///
/// Declarations that cannot be copied are dropped. Per-edge shorthands only return width,
/// style and colour, so that does not currently happen, but passing them through unchanged
/// would emit the left (top) declaration twice, so nothing is passed through blindly.
pub(super) fn mirror_border_side(
    decls: &[PropertyDeclaration],
    to: Side,
) -> Vec<PropertyDeclaration> {
    use PropertyDeclaration as D;
    decls
        .iter()
        .filter_map(|d| {
            Some(match (d, to) {
                (D::BorderLeftWidth(w), Side::Right) => D::BorderRightWidth(*w),
                (D::BorderLeftStyle(s), Side::Right) => D::BorderRightStyle(*s),
                (D::BorderLeftColor(c), Side::Right) => D::BorderRightColor(*c),
                (D::BorderTopWidth(w), Side::Bottom) => D::BorderBottomWidth(*w),
                (D::BorderTopStyle(s), Side::Bottom) => D::BorderBottomStyle(*s),
                (D::BorderTopColor(c), Side::Bottom) => D::BorderBottomColor(*c),
                _ => return None,
            })
        })
        .collect()
}

/// The parse shared by `border`/`border-top`/`border-right`/`border-bottom`/`border-left`:
/// `<width>`/`<style>`/`<color>` in any order, any of them omitted (as the CSS spec says).
fn parse_border_edge_values<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<(SpecifiedLength, BorderStyle, Option<Color>), ParseError<'i, ()>> {
    let mut width = SpecifiedLength::Px(0.0);
    let mut style = BorderStyle::None;
    let mut color = None;

    loop {
        if let Ok(w) = input.try_parse(parse_length) {
            width = w;
            continue;
        }
        if let Ok(s) = input.try_parse(parse_border_style_keyword) {
            style = s;
            continue;
        }
        if let Ok(c) = input.try_parse(parse_color) {
            color = Some(c);
            continue;
        }
        break;
    }
    Ok((width, style, color))
}

/// A simple implementation of the `border` shorthand. `border-width`/`border-style`/
/// `border-color` may be given together in any order (as the CSS `border` shorthand spec
/// says). All of them apply the same value to all four edges (to vary them per edge, use a
/// per-edge shorthand such as `border-top`, or a longhand such as `border-top-width`).
/// When `border-color` is omitted no declaration is generated (the computed style treats it
/// as the initial value `currentcolor`).
pub(super) fn parse_border_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (width, style, color) = parse_border_edge_values(input)?;

    let mut decls = vec![
        D::BorderTopWidth(width),
        D::BorderRightWidth(width),
        D::BorderBottomWidth(width),
        D::BorderLeftWidth(width),
        D::BorderTopStyle(style),
        D::BorderRightStyle(style),
        D::BorderBottomStyle(style),
        D::BorderLeftStyle(style),
    ];
    if let Some(c) = color {
        decls.extend([
            D::BorderTopColor(c),
            D::BorderRightColor(c),
            D::BorderBottomColor(c),
            D::BorderLeftColor(c),
        ]);
    }
    Ok(decls)
}

/// The per-edge shorthands `border-top`/`border-right`/`border-bottom`/`border-left`.
/// The same value grammar as the `border` shorthand (`<width>`/`<style>`/`<color>`, any
/// order, any omitted), but applying only to the one edge named.
pub(super) fn parse_border_top_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (width, style, color) = parse_border_edge_values(input)?;
    let mut decls = vec![D::BorderTopWidth(width), D::BorderTopStyle(style)];
    if let Some(c) = color {
        decls.push(D::BorderTopColor(c));
    }
    Ok(decls)
}

pub(super) fn parse_border_right_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (width, style, color) = parse_border_edge_values(input)?;
    let mut decls = vec![D::BorderRightWidth(width), D::BorderRightStyle(style)];
    if let Some(c) = color {
        decls.push(D::BorderRightColor(c));
    }
    Ok(decls)
}

pub(super) fn parse_border_bottom_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (width, style, color) = parse_border_edge_values(input)?;
    let mut decls = vec![D::BorderBottomWidth(width), D::BorderBottomStyle(style)];
    if let Some(c) = color {
        decls.push(D::BorderBottomColor(c));
    }
    Ok(decls)
}

pub(super) fn parse_border_left_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (width, style, color) = parse_border_edge_values(input)?;
    let mut decls = vec![D::BorderLeftWidth(width), D::BorderLeftStyle(style)];
    if let Some(c) = color {
        decls.push(D::BorderLeftColor(c));
    }
    Ok(decls)
}

pub(super) fn parse_border_width_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (top, right, bottom, left) = parse_four_sides(input, parse_length)?;
    Ok(vec![
        D::BorderTopWidth(top),
        D::BorderRightWidth(right),
        D::BorderBottomWidth(bottom),
        D::BorderLeftWidth(left),
    ])
}

pub(super) fn parse_border_color_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (top, right, bottom, left) = parse_four_sides(input, parse_color)?;
    Ok(vec![
        D::BorderTopColor(top),
        D::BorderRightColor(right),
        D::BorderBottomColor(bottom),
        D::BorderLeftColor(left),
    ])
}

pub(super) fn parse_border_style_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (top, right, bottom, left) = parse_four_sides(input, parse_border_style_keyword)?;
    Ok(vec![
        D::BorderTopStyle(top),
        D::BorderRightStyle(right),
        D::BorderBottomStyle(bottom),
        D::BorderLeftStyle(left),
    ])
}

/// A simple implementation of the `border-radius` shorthand. CSS corner radii go
/// top-left, top-right, bottom-right, bottom-left rather than top, right, bottom, left even
/// in the four-value expansion, but `parse_four_sides` is a generic helper concerned only
/// with the expansion rule for the number of values given (1 to 4) and takes no part in
/// what each slot means, so it can be reused unchanged.
///
/// The elliptical syntax, which gives separate horizontal and vertical radii either side of
/// a `/`, is supported.
///
/// Each corner ends up as a (horizontal, vertical) pair; a true circle has the two equal.
pub(super) fn parse_border_radius_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let (h_tl, h_tr, h_br, h_bl) = parse_four_sides(input, parse_length_percentage)?;
    let vertical = if input.try_parse(|input| input.expect_delim('/')).is_ok() {
        Some(parse_four_sides(input, parse_length_percentage)?)
    } else {
        None
    };
    let (v_tl, v_tr, v_br, v_bl) = vertical.unwrap_or((h_tl, h_tr, h_br, h_bl));

    Ok(vec![
        D::BorderTopLeftRadius(SpecifiedCornerRadius {
            horizontal: h_tl,
            vertical: v_tl,
        }),
        D::BorderTopRightRadius(SpecifiedCornerRadius {
            horizontal: h_tr,
            vertical: v_tr,
        }),
        D::BorderBottomRightRadius(SpecifiedCornerRadius {
            horizontal: h_br,
            vertical: v_br,
        }),
        D::BorderBottomLeftRadius(SpecifiedCornerRadius {
            horizontal: h_bl,
            vertical: v_bl,
        }),
    ])
}

/// Longhands such as `border-top-left-radius`. Accepts `<length-percentage>{1,2}` (horizontal then
/// vertical; when omitted the vertical equals the horizontal, giving a true circle), the same pattern as `border-spacing`.
pub(super) fn parse_corner_radius<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedCornerRadius, ParseError<'i, ()>> {
    let horizontal = parse_length_percentage(input)?;
    let vertical = input
        .try_parse(parse_length_percentage)
        .unwrap_or(horizontal);
    Ok(SpecifiedCornerRadius {
        horizontal,
        vertical,
    })
}

/// The keywords shared by `border-style`/`outline-style`. `groove`/`ridge`/`inset`/
/// `outset` (deriving a two-tone pseudo-3D shading from border-color) are supported too.
pub(super) fn parse_border_style_keyword<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<BorderStyle, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "none" | "hidden" => BorderStyle::None,
        "solid" => BorderStyle::Solid,
        "dashed" => BorderStyle::Dashed,
        "dotted" => BorderStyle::Dotted,
        "double" => BorderStyle::Double,
        "groove" => BorderStyle::Groove,
        "ridge" => BorderStyle::Ridge,
        "inset" => BorderStyle::Inset,
        "outset" => BorderStyle::Outset,
        _ => return Err(input.new_custom_error(())),
    })
}

/// A simple implementation of the `outline` shorthand. `outline-width`/`outline-style`/
/// `outline-color` are accepted in any order with any of them omitted (the same pattern as
/// the `border` shorthand). `outline-offset` is not supported and is always 0.
pub(super) fn parse_outline_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let mut width = SpecifiedLength::Px(0.0);
    let mut style = BorderStyle::None;
    let mut color = None;

    loop {
        if let Ok(w) = input.try_parse(parse_length) {
            width = w;
            continue;
        }
        if let Ok(s) = input.try_parse(parse_border_style_keyword) {
            style = s;
            continue;
        }
        if let Ok(c) = input.try_parse(parse_color) {
            color = Some(c);
            continue;
        }
        break;
    }

    let mut decls = vec![D::OutlineWidth(width), D::OutlineStyle(style)];
    if let Some(c) = color {
        decls.push(D::OutlineColor(c));
    }
    Ok(decls)
}

/// `box-shadow: none | <shadow>#`.
pub(super) fn parse_box_shadow<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<SpecifiedBoxShadow>, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(Vec::new());
    }
    input.parse_comma_separated(parse_single_box_shadow)
}

/// One `<shadow>`. `inset` and `<color>` may be written either before or after, but the run
/// of lengths (`<length>{2,4}`, in the order offset-x/offset-y/blur-radius/spread-radius)
/// is parsed as one block, as the CSS spec requires.
fn parse_single_box_shadow<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedBoxShadow, ParseError<'i, ()>> {
    let mut inset = false;
    let mut color = None;
    let mut lengths = None;

    loop {
        if !inset
            && input
                .try_parse(|input| input.expect_ident_matching("inset"))
                .is_ok()
        {
            inset = true;
            continue;
        }
        if color.is_none() {
            if let Ok(c) = input.try_parse(parse_color) {
                color = Some(c);
                continue;
            }
        }
        if lengths.is_none() {
            if let Ok(l) = input.try_parse(parse_box_shadow_lengths) {
                lengths = Some(l);
                continue;
            }
        }
        break;
    }

    let Some((offset_x, offset_y, blur_radius, spread_radius)) = lengths else {
        return Err(input.new_custom_error(()));
    };
    Ok(SpecifiedBoxShadow {
        offset_x,
        offset_y,
        blur_radius,
        spread_radius,
        color,
        inset,
    })
}

/// `<length>{2,4}` (offset-x offset-y [blur-radius [spread-radius]]).
/// offset-x/offset-y are required; blur-radius/spread-radius default to `0`.
#[allow(clippy::type_complexity)]
fn parse_box_shadow_lengths<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<
    (
        SpecifiedLength,
        SpecifiedLength,
        SpecifiedLength,
        SpecifiedLength,
    ),
    ParseError<'i, ()>,
> {
    let offset_x = parse_length(input)?;
    let offset_y = parse_length(input)?;
    let blur_radius = input
        .try_parse(parse_length)
        .unwrap_or(SpecifiedLength::Px(0.0));
    let spread_radius = input
        .try_parse(parse_length)
        .unwrap_or(SpecifiedLength::Px(0.0));
    Ok((offset_x, offset_y, blur_radius, spread_radius))
}
