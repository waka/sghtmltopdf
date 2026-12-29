//! Parsing of lengths, percentages and `calc()`, and of the sizes made of them.

use cssparser::{ParseError, Parser, Token};

use crate::style::values::{
    AspectRatio, SpecifiedCalc, SpecifiedLength, SpecifiedLengthPercentage,
    SpecifiedLengthPercentageOrAuto, SpecifiedMaxSize,
};

/// For properties that accept no negative value, such as `padding`. A negative value is
/// invalid in CSS, so it is made a parse error and the whole declaration is dropped.
/// `calc()` passes through here, its sign being unknown until resolved
/// (CSS also specifies clamping a negative result to 0).
pub(super) fn parse_non_negative_length_percentage<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedLengthPercentage, ParseError<'i, ()>> {
    let value = parse_length_percentage(input)?;
    if value.is_negative() {
        return Err(input.new_custom_error(()));
    }
    Ok(value)
}

pub(super) fn parse_length_percentage<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedLengthPercentage, ParseError<'i, ()>> {
    // `calc(...)`.
    if let Ok(calc) = input.try_parse(parse_calc) {
        return Ok(SpecifiedLengthPercentage::Calc(calc));
    }
    let token = input.next()?.clone();
    match token {
        Token::Percentage { unit_value, .. } => {
            Ok(SpecifiedLengthPercentage::Percentage(unit_value))
        }
        Token::Number { value: 0.0, .. } => {
            Ok(SpecifiedLengthPercentage::Length(SpecifiedLength::Px(0.0)))
        }
        Token::Dimension {
            value, ref unit, ..
        } => Ok(SpecifiedLengthPercentage::Length(parse_length_unit(
            input, value, unit,
        )?)),
        _ => Err(input.new_custom_error(())),
    }
}

/// An intermediate `calc` value. It holds a linear combination of the length dimensions
/// (px/em/rem), a percentage and a pure number.
#[derive(Debug, Clone, Copy, Default)]
struct CalcValue {
    px: f32,
    em: f32,
    rem: f32,
    /// The percentage as a ratio (50% = 0.5).
    percent: f32,
    /// A unitless number (the coefficient of a `* 2` or `/ 3`, or an invalid bare number).
    number: f32,
}

impl CalcValue {
    fn number(n: f32) -> Self {
        Self {
            number: n,
            ..Default::default()
        }
    }
    /// Whether it has no dimension or percentage component (that is, it is a pure number).
    fn is_pure_number(&self) -> bool {
        self.px == 0.0 && self.em == 0.0 && self.rem == 0.0 && self.percent == 0.0
    }
    fn add(self, other: Self) -> Self {
        Self {
            px: self.px + other.px,
            em: self.em + other.em,
            rem: self.rem + other.rem,
            percent: self.percent + other.percent,
            number: self.number + other.number,
        }
    }
    fn scale(self, factor: f32) -> Self {
        Self {
            px: self.px * factor,
            em: self.em * factor,
            rem: self.rem * factor,
            percent: self.percent * factor,
            number: self.number * factor,
        }
    }
}

/// The depth limit for accepting nested `calc()` and parentheses.
///
/// The parser is recursive descent, so depth translates directly into stack use (untrusted
/// CSS could otherwise overflow the stack). Real CSS such as `calc(calc(...) * calc(...))`
/// fits in a few levels, so anything past this deliberately generous value is treated as
/// invalid and the declaration is dropped.
/// The same idea as [`crate::html::MAX_ELEMENT_DEPTH`] for DOM depth.
const MAX_CALC_DEPTH: u32 = 32;

/// Parse `calc(...)` into [`SpecifiedCalc`]. An expression that leaves a bare number (which
/// is invalid as a length) is an error. `min`/`max`/`clamp` are not supported.
fn parse_calc<'i>(input: &mut Parser<'i, '_>) -> Result<SpecifiedCalc, ParseError<'i, ()>> {
    input.expect_function_matching("calc")?;
    let value = input.parse_nested_block(|input| parse_calc_sum(input, 1))?;
    if value.number != 0.0 {
        // A bare number left over, as in `calc(2)`, is invalid in a length context.
        return Err(input.new_custom_error(()));
    }
    Ok(SpecifiedCalc {
        px: value.px,
        em: value.em,
        rem: value.rem,
        percent: value.percent,
    })
}

fn parse_calc_sum<'i>(
    input: &mut Parser<'i, '_>,
    depth: u32,
) -> Result<CalcValue, ParseError<'i, ()>> {
    let mut acc = parse_calc_product(input, depth)?;
    loop {
        // Whitespace is required either side of `+`/`-` (per the CSS spec). cssparser makes
        // a signed number such as `+5` a single token, so we leave the loop when it is not a Delim.
        let sign = input.try_parse(|input| {
            let token = input.next()?.clone();
            match token {
                Token::Delim('+') => Ok(1.0),
                Token::Delim('-') => Ok(-1.0),
                _ => Err(input.new_custom_error::<(), ()>(())),
            }
        });
        match sign {
            Ok(sign) => {
                let rhs = parse_calc_product(input, depth)?;
                acc = acc.add(rhs.scale(sign));
            }
            Err(_) => return Ok(acc),
        }
    }
}

fn parse_calc_product<'i>(
    input: &mut Parser<'i, '_>,
    depth: u32,
) -> Result<CalcValue, ParseError<'i, ()>> {
    let mut acc = parse_calc_value(input, depth)?;
    loop {
        enum Op {
            Mul,
            Div,
        }
        let op = input.try_parse(|input| {
            let token = input.next()?.clone();
            match token {
                Token::Delim('*') => Ok(Op::Mul),
                Token::Delim('/') => Ok(Op::Div),
                _ => Err(input.new_custom_error::<(), ()>(())),
            }
        });
        match op {
            Ok(Op::Mul) => {
                let rhs = parse_calc_value(input, depth)?;
                // Dimension times dimension is not allowed (at least one side must be a pure number, per the CSS spec).
                if acc.is_pure_number() {
                    acc = rhs.scale(acc.number);
                } else if rhs.is_pure_number() {
                    acc = acc.scale(rhs.number);
                } else {
                    return Err(input.new_custom_error(()));
                }
            }
            Ok(Op::Div) => {
                let rhs = parse_calc_value(input, depth)?;
                if !rhs.is_pure_number() || rhs.number == 0.0 {
                    return Err(input.new_custom_error(()));
                }
                acc = acc.scale(1.0 / rhs.number);
            }
            Err(_) => return Ok(acc),
        }
    }
}

/// What `infinity` is inside `calc()`: large enough to exceed any box, small enough to stay finite.
const CALC_INFINITY: f32 = 1.0e9;

fn parse_calc_value<'i>(
    input: &mut Parser<'i, '_>,
    depth: u32,
) -> Result<CalcValue, ParseError<'i, ()>> {
    // Parentheses, or a nested `calc()` (CSS Values 4 treats both the same).
    // Tailwind v4's `space-y-*`/`divide-*` emit a nested `calc()` like
    // `calc(calc(var(--spacing) * N) * calc(1 - var(--tw-space-y-reverse)))`
    // (issue #17).
    if input
        .try_parse(|input| input.expect_parenthesis_block())
        .is_ok()
        || input
            .try_parse(|input| input.expect_function_matching("calc"))
            .is_ok()
    {
        if depth >= MAX_CALC_DEPTH {
            return Err(input.new_custom_error(()));
        }
        return input.parse_nested_block(|input| parse_calc_sum(input, depth + 1));
    }
    let token = input.next()?.clone();
    match token {
        Token::Number { value, .. } => Ok(CalcValue::number(value)),
        // Tailwind v4's `rounded-full` is `calc(infinity * 1px)`. A huge finite number stands
        // in for infinity, which the used value clamps to the box anyway.
        Token::Ident(ref ident) if ident.eq_ignore_ascii_case("infinity") => {
            Ok(CalcValue::number(CALC_INFINITY))
        }
        Token::Percentage { unit_value, .. } => Ok(CalcValue {
            percent: unit_value,
            ..Default::default()
        }),
        Token::Dimension {
            value, ref unit, ..
        } => {
            let mut v = CalcValue::default();
            if let Some(px_per_unit) = absolute_length_px(unit) {
                v.px = value * px_per_unit;
            } else if unit.eq_ignore_ascii_case("em") {
                v.em = value;
            } else if unit.eq_ignore_ascii_case("rem") {
                v.rem = value;
            } else {
                return Err(input.new_custom_error(()));
            }
            Ok(v)
        }
        _ => Err(input.new_custom_error(())),
    }
}

/// `aspect-ratio: auto || <ratio>`. `auto` and `<ratio>` may be given together in either
/// order. `<ratio>` is `<number> [ / <number> ]?` (the denominator defaults to 1), and a
/// degenerate ratio containing zero or a negative number is invalid, so the whole declaration is ignored (as the spec says).
pub(super) fn parse_aspect_ratio<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<AspectRatio, ParseError<'i, ()>> {
    let mut auto = false;
    let mut ratio = None;

    loop {
        if !auto
            && input
                .try_parse(|input| input.expect_ident_matching("auto"))
                .is_ok()
        {
            auto = true;
            continue;
        }
        if ratio.is_none() {
            if let Ok(r) = input.try_parse(parse_ratio) {
                ratio = Some(r);
                continue;
            }
        }
        break;
    }

    if !auto && ratio.is_none() {
        return Err(input.new_custom_error(()));
    }
    Ok(AspectRatio { auto, ratio })
}

/// `<ratio> = <number> [ / <number> ]?`. Returns the `width / height` ratio.
fn parse_ratio<'i>(input: &mut Parser<'i, '_>) -> Result<f32, ParseError<'i, ()>> {
    let width = input.expect_number()?;
    let height = input
        .try_parse(|input| {
            input.expect_delim('/')?;
            input.expect_number()
        })
        .unwrap_or(1.0);
    if width <= 0.0 || height <= 0.0 {
        return Err(input.new_custom_error(()));
    }
    Ok(width / height)
}

/// `max-width`/`max-height`. `none | <length-percentage>`.
/// `min-content`/`max-content`/`fit-content` are not supported.
pub(super) fn parse_max_size<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedMaxSize, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(SpecifiedMaxSize::None);
    }
    Ok(SpecifiedMaxSize::LengthPercentage(parse_length_percentage(
        input,
    )?))
}

pub(super) fn parse_length_percentage_or_auto<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedLengthPercentageOrAuto, ParseError<'i, ()>> {
    if input
        .try_parse(|input| input.expect_ident_matching("auto"))
        .is_ok()
    {
        return Ok(SpecifiedLengthPercentageOrAuto::Auto);
    }
    parse_length_percentage(input).map(SpecifiedLengthPercentageOrAuto::LengthPercentage)
}

pub(crate) fn parse_length<'i>(
    input: &mut Parser<'i, '_>,
) -> Result<SpecifiedLength, ParseError<'i, ()>> {
    let token = input.next()?.clone();
    match token {
        Token::Number { value: 0.0, .. } => Ok(SpecifiedLength::Px(0.0)),
        Token::Dimension {
            value, ref unit, ..
        } => parse_length_unit(input, value, unit),
        _ => Err(input.new_custom_error(())),
    }
}

/// How many CSS px one absolute unit is. `None` for anything that is not an absolute unit other than `px`.
///
/// Every CSS absolute unit has a fixed ratio to px (1in = 96px), so they are folded into px
/// at parse time. That keeps units out of [`SpecifiedLength`] entirely and changes nothing
/// about computed value resolution or layout. Viewport units (`vh` and friends) are out of
/// scope, print having no concept of a viewport.
fn absolute_length_px(unit: &str) -> Option<f32> {
    const PX_PER_IN: f32 = 96.0;
    if unit.eq_ignore_ascii_case("px") {
        Some(1.0)
    } else if unit.eq_ignore_ascii_case("in") {
        Some(PX_PER_IN)
    } else if unit.eq_ignore_ascii_case("cm") {
        Some(PX_PER_IN / 2.54)
    } else if unit.eq_ignore_ascii_case("mm") {
        Some(PX_PER_IN / 25.4)
    } else if unit.eq_ignore_ascii_case("q") {
        // 1Q = 1/4mm.
        Some(PX_PER_IN / 25.4 / 4.0)
    } else if unit.eq_ignore_ascii_case("pt") {
        Some(PX_PER_IN / 72.0)
    } else if unit.eq_ignore_ascii_case("pc") {
        // 1pc = 12pt.
        Some(PX_PER_IN / 6.0)
    } else {
        None
    }
}

/// Read the unit part of `<number><unit>` as either an absolute unit
/// (`px`/`mm`/`cm`/`in`/`pt`/`pc`/`Q`) or a relative unit (`em`/`rem`).
/// Viewport units (`vh` and friends) are not supported.
pub(super) fn parse_length_unit<'i>(
    input: &Parser<'i, '_>,
    value: f32,
    unit: &str,
) -> Result<SpecifiedLength, ParseError<'i, ()>> {
    if let Some(px_per_unit) = absolute_length_px(unit) {
        Ok(SpecifiedLength::Px(value * px_per_unit))
    } else if unit.eq_ignore_ascii_case("em") {
        Ok(SpecifiedLength::Em(value))
    } else if unit.eq_ignore_ascii_case("rem") {
        Ok(SpecifiedLength::Rem(value))
    } else {
        Err(input.new_custom_error(()))
    }
}
