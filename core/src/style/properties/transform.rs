//! Parsing of `transform`.

use cssparser::{match_ignore_ascii_case, ParseError, Parser, Token};

use crate::style::values::{
    SpecifiedLength, SpecifiedLengthPercentage, SpecifiedTransformFunction,
};

use super::length::parse_length_percentage;

/// `transform: none | <transform-function>+`.
pub(super) fn parse_transform<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<Vec<SpecifiedTransformFunction>, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(Vec::new());
    }
    let mut functions = Vec::new();
    while let Ok(f) = input.try_parse(parse_transform_function) {
        functions.push(f);
    }
    if functions.is_empty() {
        return Err(input.new_custom_error(()));
    }
    Ok(functions)
}

/// One `<transform-function>` (`translate(...)` and the like).
fn parse_transform_function<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedTransformFunction, ParseError<'i, ()>> {
    use SpecifiedTransformFunction as F;
    let name = match input.next()?.clone() {
        Token::Function(name) => name,
        _ => return Err(input.new_custom_error(())),
    };
    input.parse_nested_block(|input| {
        Ok(match_ignore_ascii_case! { &name,
            "translate" => {
                let x = parse_length_percentage(input)?;
                let y = input
                    .try_parse(|input| {
                        input.expect_comma()?;
                        parse_length_percentage(input)
                    })
                    .unwrap_or(SpecifiedLengthPercentage::Length(SpecifiedLength::Px(0.0)));
                F::Translate(x, y)
            },
            "translatex" => F::TranslateX(parse_length_percentage(input)?),
            "translatey" => F::TranslateY(parse_length_percentage(input)?),
            "scale" => {
                let x = input.expect_number()?;
                let y = input
                    .try_parse(|input| {
                        input.expect_comma()?;
                        input.expect_number()
                    })
                    .unwrap_or(x);
                F::Scale(x, y)
            },
            "scalex" => F::ScaleX(input.expect_number()?),
            "scaley" => F::ScaleY(input.expect_number()?),
            "rotate" => F::Rotate(parse_angle_radians(input)?),
            "skew" => {
                let x = parse_angle_radians(input)?;
                let y = input
                    .try_parse(|input| {
                        input.expect_comma()?;
                        parse_angle_radians(input)
                    })
                    .unwrap_or(0.0);
                F::Skew(x, y)
            },
            "skewx" => F::SkewX(parse_angle_radians(input)?),
            "skewy" => F::SkewY(parse_angle_radians(input)?),
            "matrix" => {
                let a = input.expect_number()?;
                input.expect_comma()?;
                let b = input.expect_number()?;
                input.expect_comma()?;
                let c = input.expect_number()?;
                input.expect_comma()?;
                let d = input.expect_number()?;
                input.expect_comma()?;
                let e = input.expect_number()?;
                input.expect_comma()?;
                let f = input.expect_number()?;
                F::Matrix(a, b, c, d, e, f)
            },
            _ => return Err(input.new_custom_error(())),
        })
    })
}

/// Normalise an angle value (`deg`/`rad`/`grad`/`turn`) to radians. A unitless `0` is valid
/// too (as the CSS spec says).
fn parse_angle_radians<'i>(input: &mut Parser<'i, '_>) -> Result<f32, ParseError<'i, ()>> {
    let token = input.next()?.clone();
    match token {
        Token::Number { value: 0.0, .. } => Ok(0.0),
        Token::Dimension {
            value, ref unit, ..
        } => {
            if unit.eq_ignore_ascii_case("deg") {
                Ok(value.to_radians())
            } else if unit.eq_ignore_ascii_case("rad") {
                Ok(value)
            } else if unit.eq_ignore_ascii_case("grad") {
                Ok(value * std::f32::consts::PI / 200.0)
            } else if unit.eq_ignore_ascii_case("turn") {
                Ok(value * std::f32::consts::TAU)
            } else {
                Err(input.new_custom_error(()))
            }
        }
        _ => Err(input.new_custom_error(())),
    }
}
