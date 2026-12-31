//! Parsing of the font and text properties.

use cssparser::{match_ignore_ascii_case, ParseError, Parser, Token};

use crate::style::values::{
    Color, EmphasisPosition, EmphasisShape, EmphasisStyle, FontStyle, FontWeight, Hyphens,
    OverflowWrap, SpecifiedLength, SpecifiedLengthPercentage, SpecifiedLineHeight,
    SpecifiedSpacing, SpecifiedTextShadow, SpecifiedVerticalAlign, TextAlign, TextDecorationLine,
    TextOverflow, TextTransform, WhiteSpace, WordBreak,
};

use super::color::parse_color;
use super::length::{
    parse_length, parse_length_percentage, parse_length_unit, parse_non_negative_length_percentage,
};
use super::PropertyDeclaration;

pub(super) fn parse_text_align<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<TextAlign, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "left" => TextAlign::Left,
        "right" => TextAlign::Right,
        "center" => TextAlign::Center,
        "justify" => TextAlign::Justify,
        _ => return Err(input.new_custom_error(())),
    })
}

pub(super) fn parse_white_space<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<WhiteSpace, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "normal" => WhiteSpace::Normal,
        "nowrap" => WhiteSpace::Nowrap,
        "pre" => WhiteSpace::Pre,
        _ => return Err(input.new_custom_error(())),
    })
}

pub(super) fn parse_text_transform<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<TextTransform, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "none" => TextTransform::None,
        "uppercase" => TextTransform::Uppercase,
        "lowercase" => TextTransform::Lowercase,
        "capitalize" => TextTransform::Capitalize,
        _ => return Err(input.new_custom_error(())),
    })
}

/// `line-height`. `normal | <number> | <length> | <percentage>`.
pub(super) fn parse_line_height<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedLineHeight, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("normal"))
        .is_ok()
    {
        return Ok(SpecifiedLineHeight::Normal);
    }
    let token = input.next()?.clone();
    match token {
        Token::Number { value, .. } => Ok(SpecifiedLineHeight::Number(value)),
        Token::Percentage { unit_value, .. } => Ok(SpecifiedLineHeight::Percentage(unit_value)),
        Token::Dimension {
            value, ref unit, ..
        } => Ok(SpecifiedLineHeight::Length(parse_length_unit(
            input, value, unit,
        )?)),
        _ => Err(input.new_custom_error(())),
    }
}

/// Shared by `letter-spacing`/`word-spacing`. `normal | <length>`.
pub(super) fn parse_spacing<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedSpacing, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("normal"))
        .is_ok()
    {
        return Ok(SpecifiedSpacing::Normal);
    }
    Ok(SpecifiedSpacing::Length(parse_length(input)?))
}

/// `vertical-align`. Accepts either a keyword or a length/percentage.
///
/// The inline-context values (`sub`/`super`/`text-top`/`text-bottom`/`<length>`/
/// `<percentage>`) are handled here too; a table cell keeps only the CSS2.1 subset.
pub(super) fn parse_vertical_align<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedVerticalAlign, ParseError<'i, ()>> {
    if let Ok(ident) = input.try_parse(|i| i.expect_ident_cloned()) {
        return Ok(match_ignore_ascii_case! { &ident,
            "top" => SpecifiedVerticalAlign::Top,
            "middle" => SpecifiedVerticalAlign::Middle,
            "bottom" => SpecifiedVerticalAlign::Bottom,
            "baseline" => SpecifiedVerticalAlign::Baseline,
            "sub" => SpecifiedVerticalAlign::Sub,
            "super" => SpecifiedVerticalAlign::Super,
            "text-top" => SpecifiedVerticalAlign::TextTop,
            "text-bottom" => SpecifiedVerticalAlign::TextBottom,
            _ => return Err(input.new_custom_error(())),
        });
    }
    Ok(SpecifiedVerticalAlign::LengthPercentage(
        parse_length_percentage(input)?,
    ))
}

/// The px of the keywords `xx-small` to `xxx-large` for a `medium` of 16px, as in browsers.
const FONT_SIZE_KEYWORDS: [(&str, f32); 8] = [
    ("xx-small", 9.0),
    ("x-small", 10.0),
    ("small", 13.0),
    ("medium", 16.0),
    ("large", 18.0),
    ("x-large", 24.0),
    ("xx-large", 32.0),
    ("xxx-large", 48.0),
];

/// `font-size`. `smaller` and `larger` are a step of 1.2 from the parent's font size.
pub(super) fn parse_font_size<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedLengthPercentage, ParseError<'i, ()>> {
    let Ok(ident) = input.try_parse(|input| input.expect_ident_cloned()) else {
        return parse_non_negative_length_percentage(input);
    };
    let length = if ident.eq_ignore_ascii_case("smaller") {
        SpecifiedLength::Em(1.0 / 1.2)
    } else if ident.eq_ignore_ascii_case("larger") {
        SpecifiedLength::Em(1.2)
    } else {
        FONT_SIZE_KEYWORDS
            .iter()
            .find(|(keyword, _)| ident.eq_ignore_ascii_case(keyword))
            .map(|(_, px)| SpecifiedLength::Px(*px))
            .ok_or_else(|| input.new_custom_error(()))?
    };
    Ok(SpecifiedLengthPercentage::Length(length))
}

/// Accepts both keywords (`normal`/`bold`) and numbers from 1 to 1000 (CSS Fonts 4), which
/// are kept as they are (rounded to an integer). `bolder`/`lighter` are not supported.
pub(crate) fn parse_font_weight<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<FontWeight, ParseError<'i, ()>> {
    if let Ok(ident) = input.try_parse(|input| input.expect_ident_cloned()) {
        return Ok(match_ignore_ascii_case! { &ident,
            "normal" => FontWeight::NORMAL,
            "bold" => FontWeight::BOLD,
            _ => return Err(input.new_custom_error(())),
        });
    }
    let value = input.expect_number()?;
    if !(1.0..=1000.0).contains(&value) {
        return Err(input.new_custom_error(()));
    }
    Ok(FontWeight(value.round() as u16))
}

pub(crate) fn parse_font_style<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<FontStyle, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "normal" => FontStyle::Normal,
        // `oblique` has no slant angle of its own, so it is treated as `italic`.
        "italic" | "oblique" => FontStyle::Italic,
        _ => return Err(input.new_custom_error(())),
    })
}

/// A simple implementation of `text-decoration`/`text-decoration-line`.
/// `underline`/`line-through` may be given together (`underline line-through`).
/// `overline`/`blink`, and the `text-decoration-style`/`text-decoration-color` parts of the `text-decoration` shorthand, are not supported.
pub(super) fn parse_text_decoration_line<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<TextDecorationLine, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(TextDecorationLine::default());
    }

    let mut line = TextDecorationLine::default();
    loop {
        let Ok(ident) = input.try_parse(|input| input.expect_ident_cloned()) else {
            break;
        };
        match_ignore_ascii_case! { &ident,
            "underline" => line.underline = true,
            "line-through" => line.line_through = true,
            _ => return Err(input.new_custom_error(())),
        }
    }
    Ok(line)
}

/// Whether `ident` is a value of `font-variant` or `font-stretch` that the `font` shorthand
/// accepts. Neither property is supported, so these values have no effect.
fn is_unsupported_font_value(ident: &str) -> bool {
    [
        "small-caps",
        "ultra-condensed",
        "extra-condensed",
        "condensed",
        "semi-condensed",
        "semi-expanded",
        "expanded",
        "extra-expanded",
        "ultra-expanded",
    ]
    .iter()
    .any(|value| ident.eq_ignore_ascii_case(value))
}

/// `font: [ <font-style> || <font-variant> || <font-weight> || <font-stretch> ]? <font-size>
/// [ / <line-height> ]? <font-family>#`. A part that is left out gets its initial value.
/// The system fonts (`caption`, `menu` and so on) are not supported.
pub(super) fn parse_font<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    let mut style = None;
    let mut weight = None;
    // Each of the four values can be given once, and `normal` can stand for any of them.
    for _ in 0..4 {
        let keyword = input.try_parse(|input| {
            let ident = input.expect_ident()?;
            if ident.eq_ignore_ascii_case("normal") || is_unsupported_font_value(ident) {
                Ok(())
            } else {
                Err(input.new_custom_error::<(), ()>(()))
            }
        });
        if keyword.is_ok() {
            continue;
        }
        if style.is_none() {
            style = input.try_parse(parse_font_style).ok();
            if style.is_some() {
                continue;
            }
        }
        if weight.is_none() {
            weight = input.try_parse(parse_font_weight).ok();
            if weight.is_some() {
                continue;
            }
        }
        break;
    }
    let size = parse_font_size(input)?;
    let line_height = if input.try_parse(|input| input.expect_delim('/')).is_ok() {
        parse_line_height(input)?
    } else {
        SpecifiedLineHeight::Normal
    };
    let family = parse_font_family(input)?;
    Ok(vec![
        PropertyDeclaration::FontStyle(style.unwrap_or(FontStyle::Normal)),
        PropertyDeclaration::FontWeight(weight.unwrap_or(FontWeight::NORMAL)),
        PropertyDeclaration::FontSize(size),
        PropertyDeclaration::LineHeight(line_height),
        PropertyDeclaration::FontFamily(family),
    ])
}

pub(super) fn parse_font_family<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<String>, ParseError<'i, ()>> {
    input.parse_comma_separated(parse_family_name)
}

/// Parse a single `<family-name>` (a quoted string, or a run of whitespace-separated
/// identifiers). Called both from the `font-family` property (a comma-separated list) and
/// from the `font-family` descriptor of `@font-face` (a single value).
pub(crate) fn parse_family_name<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<String, ParseError<'i, ()>> {
    if let Ok(name) = input.try_parse(|input| input.expect_string_cloned()) {
        return Ok(name.as_ref().to_string());
    }
    let mut name = input.expect_ident()?.as_ref().to_string();
    while let Ok(ident) = input.try_parse(|input| input.expect_ident_cloned()) {
        name.push(' ');
        name.push_str(&ident);
    }
    Ok(name)
}

/// `text-shadow: none | <shadow>#`.
/// Unlike `box-shadow` it has no spread and no inset.
pub(super) fn parse_text_shadow<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<SpecifiedTextShadow>, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(Vec::new());
    }
    input.parse_comma_separated(parse_single_text_shadow)
}

/// One `<shadow>`. The `<color>` may be written before or after the lengths (per the CSS spec).
fn parse_single_text_shadow<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedTextShadow, ParseError<'i, ()>> {
    let mut color = None;
    let mut lengths = None;

    loop {
        if color.is_none() {
            if let Ok(c) = input.try_parse(parse_color) {
                color = Some(c);
                continue;
            }
        }
        if lengths.is_none() {
            if let Ok(l) = input.try_parse(parse_text_shadow_lengths) {
                lengths = Some(l);
                continue;
            }
        }
        break;
    }

    let Some((offset_x, offset_y, blur_radius)) = lengths else {
        return Err(input.new_custom_error(()));
    };
    Ok(SpecifiedTextShadow {
        offset_x,
        offset_y,
        blur_radius,
        color,
    })
}

/// `<length>{2,3}` (offset-x offset-y [blur-radius]). An omitted blur is `0`.
fn parse_text_shadow_lengths<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<(SpecifiedLength, SpecifiedLength, SpecifiedLength), ParseError<'i, ()>> {
    let offset_x = parse_length(input)?;
    let offset_y = parse_length(input)?;
    let blur_radius = input
        .try_parse(parse_length)
        .unwrap_or(SpecifiedLength::Px(0.0));
    Ok((offset_x, offset_y, blur_radius))
}

/// `text-overflow: clip | ellipsis`.
pub(super) fn parse_text_overflow<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<TextOverflow, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "clip" => TextOverflow::Clip,
        "ellipsis" => TextOverflow::Ellipsis,
        _ => return Err(input.new_custom_error(())),
    })
}

/// `word-break: normal | break-all | keep-all`. `break-word` (a deprecated value) is
/// equivalent to `overflow-wrap: break-word`, but that would be a conversion across
/// properties, so it is not accepted (a known simplification).
pub(super) fn parse_word_break<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<WordBreak, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "normal" => WordBreak::Normal,
        "break-all" => WordBreak::BreakAll,
        "keep-all" => WordBreak::KeepAll,
        _ => return Err(input.new_custom_error(())),
    })
}

/// `overflow-wrap: normal | break-word | anywhere`.
pub(super) fn parse_overflow_wrap<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<OverflowWrap, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "normal" => OverflowWrap::Normal,
        // It differs from `anywhere` only in its effect on min-content width, so they are treated alike.
        "break-word" | "anywhere" => OverflowWrap::BreakWord,
        _ => return Err(input.new_custom_error(())),
    })
}

/// `hyphens: none | manual | auto`. `auto` behaves the same as `manual`, since we have no
/// dictionary.
pub(super) fn parse_hyphens<'i>(input: &mut Parser<'i, '_>) -> Result<Hyphens, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "none" => Hyphens::None,
        "manual" | "auto" => Hyphens::Manual,
        _ => return Err(input.new_custom_error(())),
    })
}

/// `text-emphasis-style`.
/// `none | [ filled | open ] || [ dot | circle | double-circle | triangle | sesame ] | <string>`.
pub(super) fn parse_text_emphasis_style<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<EmphasisStyle, ParseError<'i, ()>> {
    if let Ok(s) = input.try_parse(|input| input.expect_string_cloned()) {
        // Only the first character of a `<string>` is used (as the spec says). An empty string is invalid.
        let Some(ch) = s.chars().next() else {
            return Err(input.new_custom_error(()));
        };
        return Ok(EmphasisStyle::String(ch));
    }

    /// The keywords this property could interpret.
    enum Keyword {
        None,
        Filled(bool),
        Shape(EmphasisShape),
    }

    let mut filled = None;
    let mut shape = None;
    loop {
        // A keyword we cannot interpret (the `<color>` of the `text-emphasis` shorthand, say)
        // rewinds the whole `try_parse` and leaves the loop. Returning `Err` here would drop
        // the entire style for a legitimate setting such as
        // `text-emphasis: filled dot red`.
        let Ok(keyword) = input.try_parse(|input| -> Result<Keyword, ParseError<'i, ()>> {
            let ident = input.expect_ident()?.clone();
            Ok(match_ignore_ascii_case! { &ident,
                "none" => Keyword::None,
                "filled" => Keyword::Filled(true),
                "open" => Keyword::Filled(false),
                "dot" => Keyword::Shape(EmphasisShape::Dot),
                "circle" => Keyword::Shape(EmphasisShape::Circle),
                "double-circle" => Keyword::Shape(EmphasisShape::DoubleCircle),
                "triangle" => Keyword::Shape(EmphasisShape::Triangle),
                "sesame" => Keyword::Shape(EmphasisShape::Sesame),
                _ => return Err(input.new_custom_error(())),
            })
        }) else {
            break;
        };
        match keyword {
            Keyword::None => return Ok(EmphasisStyle::None),
            // Writing the same kind of keyword twice is invalid (`filled open`, say).
            Keyword::Filled(_) if filled.is_some() => return Err(input.new_custom_error(())),
            Keyword::Shape(_) if shape.is_some() => return Err(input.new_custom_error(())),
            Keyword::Filled(v) => filled = Some(v),
            Keyword::Shape(v) => shape = Some(v),
        }
    }

    if filled.is_none() && shape.is_none() {
        return Err(input.new_custom_error(()));
    }
    Ok(EmphasisStyle::Shape {
        // With the shape omitted the initial value is `dot`, and with the fill omitted it is `filled` (as the spec says).
        shape: shape.unwrap_or(EmphasisShape::Dot),
        filled: filled.unwrap_or(true),
    })
}

/// `text-emphasis-position`. In horizontal writing only `over`/`under` mean anything, so
/// `right`/`left` are accepted and then skipped.
pub(super) fn parse_text_emphasis_position<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<EmphasisPosition, ParseError<'i, ()>> {
    let mut position = None;
    loop {
        let Ok(ident) = input.try_parse(|input| input.expect_ident_cloned()) else {
            break;
        };
        match_ignore_ascii_case! { &ident,
            "over" if position.is_none() => position = Some(EmphasisPosition::Over),
            "under" if position.is_none() => position = Some(EmphasisPosition::Under),
            "right" | "left" => {},
            _ => return Err(input.new_custom_error(())),
        }
    }
    position.ok_or_else(|| input.new_custom_error(()))
}

/// The `text-emphasis` shorthand (`<style> || <color>`). Whichever side is not given is
/// reset to its initial value (the same policy as the `background` shorthand).
pub(super) fn parse_text_emphasis_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let mut style = None;
    let mut color = None;

    loop {
        if style.is_none() {
            if let Ok(s) = input.try_parse(parse_text_emphasis_style) {
                style = Some(s);
                continue;
            }
        }
        if color.is_none() {
            if let Ok(c) = input.try_parse(parse_color) {
                color = Some(c);
                continue;
            }
        }
        break;
    }

    if style.is_none() && color.is_none() {
        return Err(input.new_custom_error(()));
    }
    Ok(vec![
        D::TextEmphasisStyle(style.unwrap_or_default()),
        D::TextEmphasisColor(color.unwrap_or(Color::CurrentColor)),
    ])
}
