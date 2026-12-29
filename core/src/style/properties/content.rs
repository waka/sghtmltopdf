//! Parsing of generated content: `content`, counters, `quotes`, list markers and bookmarks.

use cssparser::{match_ignore_ascii_case, ParseError, Parser};

use crate::style::values::{
    BookmarkLabelPart, BookmarkState, ContentPart, ListStylePosition, ListStyleType, QuotePair,
};

use super::backgrounds::parse_background_image;
use super::{parse_positive_integer, PropertyDeclaration};

pub(super) fn parse_list_style_type<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<ListStyleType, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "disc" => ListStyleType::Disc,
        "circle" => ListStyleType::Circle,
        "square" => ListStyleType::Square,
        "decimal" => ListStyleType::Decimal,
        "decimal-leading-zero" => ListStyleType::DecimalLeadingZero,
        "lower-roman" => ListStyleType::LowerRoman,
        "upper-roman" => ListStyleType::UpperRoman,
        "lower-alpha" | "lower-latin" => ListStyleType::LowerAlpha,
        "upper-alpha" | "upper-latin" => ListStyleType::UpperAlpha,
        "none" => ListStyleType::None,
        _ => return Err(input.new_custom_error(())),
    })
}

pub(super) fn parse_list_style_position<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<ListStylePosition, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "outside" => ListStylePosition::Outside,
        "inside" => ListStylePosition::Inside,
        _ => return Err(input.new_custom_error(())),
    })
}

/// `list-style-image`. The same `url(...) | none` form as `background-image`.
/// In practice it always falls back to `list-style-type` and is never used for drawing.
pub(super) fn parse_list_style_image<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Option<String>, ParseError<'i, ()>> {
    parse_background_image(input)
}

/// A simple implementation of the `list-style` shorthand.
/// `list-style-type`/`list-style-position`/`list-style-image` are accepted in any order
/// with any of them omitted (the same pattern as the `border` shorthand). `none` is a valid
/// value for both `list-style-type` and `list-style-image`, so it fills whichever slot is
/// not yet decided, in order (`type: none` if `type` is undecided, `image: none` if it is
/// already decided). That resolves both
/// `list-style: square none` (type=square, image=none) and
/// `list-style: none` (both none) correctly.
pub(super) fn parse_list_style_shorthand<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<PropertyDeclaration>, ParseError<'i, ()>> {
    use PropertyDeclaration as D;
    let mut ty = None;
    let mut position = None;
    let mut image = None;

    loop {
        if position.is_none() {
            if let Ok(p) = input.try_parse(parse_list_style_position) {
                position = Some(p);
                continue;
            }
        }
        if ty.is_none() {
            if let Ok(t) = input.try_parse(parse_list_style_type) {
                ty = Some(t);
                continue;
            }
        }
        if image.is_none() {
            if let Ok(img) = input.try_parse(parse_list_style_image) {
                image = Some(img);
                continue;
            }
        }
        break;
    }

    let mut decls = Vec::new();
    if let Some(p) = position {
        decls.push(D::ListStylePosition(p));
    }
    decls.push(D::ListStyleType(ty.unwrap_or_default()));
    decls.push(D::ListStyleImage(image.unwrap_or(None)));
    Ok(decls)
}

/// `bookmark-level`: `none` or an integer of 1 or more.
pub(super) fn parse_bookmark_level<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Option<u32>, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(None);
    }
    parse_positive_integer(input).map(Some)
}

/// `bookmark-label`: a sequence of string literals, `attr()` and `content()`/`content(text)`.
/// `content(before)` and friends (the generated content) are not supported.
pub(super) fn parse_bookmark_label<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<BookmarkLabelPart>, ParseError<'i, ()>> {
    let mut parts = Vec::new();
    loop {
        if let Ok(s) = input.try_parse(|input| input.expect_string_cloned()) {
            parts.push(BookmarkLabelPart::String(s.as_ref().to_string()));
            continue;
        }
        let Ok(function) = input.try_parse(|input| input.expect_function().cloned()) else {
            break;
        };
        if function.eq_ignore_ascii_case("attr") {
            parts.push(input.parse_nested_block(|input| {
                let ident = input.expect_ident()?.clone();
                Ok(BookmarkLabelPart::Attr(ident.as_ref().to_string()))
            })?);
        } else if function.eq_ignore_ascii_case("content") {
            input.parse_nested_block(|input| {
                if !input.is_exhausted() {
                    input.expect_ident_matching("text")?;
                }
                Ok(())
            })?;
            parts.push(BookmarkLabelPart::Text);
        } else {
            return Err(input.new_custom_error(()));
        }
    }
    if parts.is_empty() {
        return Err(input.new_custom_error(()));
    }
    Ok(parts)
}

pub(super) fn parse_bookmark_state<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<BookmarkState, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "open" => BookmarkState::Open,
        "closed" => BookmarkState::Closed,
        _ => return Err(input.new_custom_error(())),
    })
}

/// `content`. Accepts a sequence of string literals, `attr`, `counter`/`counters` and quote
/// keywords, concatenating any number of them. `none`/`normal` are treated as `None`,
/// meaning "no generated box".
pub(super) fn parse_content<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Option<Vec<ContentPart>>, ParseError<'i, ()>> {
    if input
        .try_parse(|input| -> Result<(), ParseError<'i, ()>> {
            let ident = input.expect_ident()?.clone();
            match_ignore_ascii_case! { &ident,
                "none" | "normal" => Ok(()),
                _ => Err(input.new_custom_error(())),
            }
        })
        .is_ok()
    {
        return Ok(None);
    }

    let mut parts = Vec::new();
    loop {
        if let Ok(s) = input.try_parse(|input| input.expect_string_cloned()) {
            parts.push(ContentPart::String(s.as_ref().to_string()));
            continue;
        }
        if let Ok(part) = input.try_parse(parse_content_quote_keyword) {
            parts.push(part);
            continue;
        }
        if let Ok(part) = input.try_parse(parse_content_function) {
            parts.push(part);
            continue;
        }
        break;
    }
    if parts.is_empty() {
        return Err(input.new_custom_error(()));
    }
    Ok(Some(parts))
}

fn parse_content_quote_keyword<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<ContentPart, ParseError<'i, ()>> {
    let ident = input.expect_ident()?.clone();
    Ok(match_ignore_ascii_case! { &ident,
        "open-quote" => ContentPart::OpenQuote,
        "close-quote" => ContentPart::CloseQuote,
        "no-open-quote" => ContentPart::NoOpenQuote,
        "no-close-quote" => ContentPart::NoCloseQuote,
        _ => return Err(input.new_custom_error(())),
    })
}

/// `attr(name)`/`counter(name [, style])`/`counters(name, separator [, style])`.
fn parse_content_function<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<ContentPart, ParseError<'i, ()>> {
    let name = input.expect_function()?.clone();
    if name.eq_ignore_ascii_case("attr") {
        return input.parse_nested_block(|input| {
            let ident = input.expect_ident()?.clone();
            Ok(ContentPart::Attr(ident.as_ref().to_string()))
        });
    }
    if name.eq_ignore_ascii_case("counter") {
        return input.parse_nested_block(|input| {
            let counter_name = input.expect_ident()?.as_ref().to_string();
            let style = if input.try_parse(|input| input.expect_comma()).is_ok() {
                parse_list_style_type(input)?
            } else {
                ListStyleType::Decimal
            };
            Ok(ContentPart::Counter(counter_name, style))
        });
    }
    if name.eq_ignore_ascii_case("counters") {
        return input.parse_nested_block(|input| {
            let counter_name = input.expect_ident()?.as_ref().to_string();
            input.expect_comma()?;
            let separator = input.expect_string()?.as_ref().to_string();
            let style = if input.try_parse(|input| input.expect_comma()).is_ok() {
                parse_list_style_type(input)?
            } else {
                ListStyleType::Decimal
            };
            Ok(ContentPart::Counters(counter_name, separator, style))
        });
    }
    Err(input.new_custom_error(()))
}

/// Shared by `counter-reset`/`counter-increment`. `none` is an empty list; otherwise it is
/// a repetition of `name [<integer>]` (the value defaults to `default_value`).
pub(super) fn parse_counter_list<'i>(
    input: &mut Parser<'i, '_>,
    default_value: i32,
) -> Result<Vec<(String, i32)>, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    loop {
        let Ok(name) = input.try_parse(|input| input.expect_ident_cloned()) else {
            break;
        };
        let value = input
            .try_parse(|input| input.expect_integer())
            .unwrap_or(default_value);
        result.push((name.as_ref().to_string(), value));
    }
    if result.is_empty() {
        return Err(input.new_custom_error(()));
    }
    Ok(result)
}

/// `quotes`. `none` becomes `None` (always generating an empty string); otherwise it is a
/// repetition of `"open" "close"` pairs, shallowest nesting depth first.
pub(super) fn parse_quotes<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Option<Vec<QuotePair>>, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(None);
    }
    let mut pairs = Vec::new();
    loop {
        let Ok(open) = input.try_parse(|input| input.expect_string_cloned()) else {
            break;
        };
        let close = input.expect_string()?.as_ref().to_string();
        pairs.push(QuotePair {
            open: open.as_ref().to_string(),
            close,
        });
    }
    if pairs.is_empty() {
        return Err(input.new_custom_error(()));
    }
    Ok(Some(pairs))
}
