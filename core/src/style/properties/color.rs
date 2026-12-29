//! Parsing of colours, `color-mix()` included.

use cssparser::{ParseError, Parser};
use palette::{FromColor, Lab, Lch, Oklab, Oklch, Srgb};

use crate::style::color_mix::{self, HueMethod, Space as ColorSpace};
use crate::style::values::Color;

/// The nesting limit for `color-mix()`. A brake so an invalid depth cannot eat the stack
/// (the same idea as `MAX_IMPORT_DEPTH`).
const MAX_COLOR_MIX_DEPTH: u32 = 16;

/// `lab`/`lch`/`oklab`/`oklch` are converted with the `palette` crate, because
/// `cssparser-color` does not expose sRGB conversion functions for them.
pub(super) fn parse_color<'i>(input: &mut Parser<'i, '_>) -> Result<Color, ParseError<'i, ()>> {
    parse_color_at_depth(input, 0)
}

fn parse_color_at_depth<'i>(
    input: &mut Parser<'i, '_>,
    depth: u32,
) -> Result<Color, ParseError<'i, ()>> {
    // `cssparser-color` does not handle `color-mix()` (it is left out pending better
    // `calc()` support), so we try our own first.
    if let Ok(mixed) = input.try_parse(|input| parse_color_mix(input, depth)) {
        return Ok(mixed);
    }
    let color = cssparser_color::Color::parse(input).map_err(|_| input.new_custom_error(()))?;
    match color {
        cssparser_color::Color::CurrentColor => Ok(Color::CurrentColor),
        cssparser_color::Color::Rgba(rgba) => Ok(Color::Rgba {
            red: rgba.red,
            green: rgba.green,
            blue: rgba.blue,
            alpha: rgba.alpha,
        }),
        cssparser_color::Color::Hsl(hsl) => {
            let (r, g, b) = cssparser_color::hsl_to_rgb(
                hsl.hue.unwrap_or(0.0) / 360.0,
                hsl.saturation.unwrap_or(0.0),
                hsl.lightness.unwrap_or(0.0),
            );
            Ok(rgba_from_unit_floats(r, g, b, hsl.alpha.unwrap_or(1.0)))
        }
        cssparser_color::Color::Hwb(hwb) => {
            let (r, g, b) = cssparser_color::hwb_to_rgb(
                hwb.hue.unwrap_or(0.0) / 360.0,
                hwb.whiteness.unwrap_or(0.0),
                hwb.blackness.unwrap_or(0.0),
            );
            Ok(rgba_from_unit_floats(r, g, b, hwb.alpha.unwrap_or(1.0)))
        }
        cssparser_color::Color::Lab(lab) => {
            let srgb = Srgb::from_color(Lab::new(
                lab.lightness.unwrap_or(0.0),
                lab.a.unwrap_or(0.0),
                lab.b.unwrap_or(0.0),
            ));
            Ok(rgba_from_unit_floats(
                srgb.red,
                srgb.green,
                srgb.blue,
                lab.alpha.unwrap_or(1.0),
            ))
        }
        cssparser_color::Color::Lch(lch) => {
            let srgb = Srgb::from_color(Lch::new(
                lch.lightness.unwrap_or(0.0),
                lch.chroma.unwrap_or(0.0),
                lch.hue.unwrap_or(0.0),
            ));
            Ok(rgba_from_unit_floats(
                srgb.red,
                srgb.green,
                srgb.blue,
                lch.alpha.unwrap_or(1.0),
            ))
        }
        cssparser_color::Color::Oklab(oklab) => {
            let srgb = Srgb::from_color(Oklab::new(
                oklab.lightness.unwrap_or(0.0),
                oklab.a.unwrap_or(0.0),
                oklab.b.unwrap_or(0.0),
            ));
            Ok(rgba_from_unit_floats(
                srgb.red,
                srgb.green,
                srgb.blue,
                oklab.alpha.unwrap_or(1.0),
            ))
        }
        cssparser_color::Color::Oklch(oklch) => {
            let srgb = Srgb::from_color(Oklch::new(
                oklch.lightness.unwrap_or(0.0),
                oklch.chroma.unwrap_or(0.0),
                oklch.hue.unwrap_or(0.0),
            ));
            Ok(rgba_from_unit_floats(
                srgb.red,
                srgb.green,
                srgb.blue,
                oklch.alpha.unwrap_or(1.0),
            ))
        }
        _ => Err(input.new_custom_error(())),
    }
}

/// `color-mix(in <color-space> [<hue-interpolation-method>]?, <color> <percentage>?, <color> <percentage>?)`.
///
/// A form with `currentcolor` as an operand is not supported. `currentcolor` is resolved
/// after the cascade (once the element's `color` is known), whereas the mixing happens
/// here, so the value is not known yet. As the spec says, it is treated as an invalid
/// colour and the declaration is dropped.
fn parse_color_mix<'i>(
    input: &mut Parser<'i, '_>,
    depth: u32,
) -> Result<Color, ParseError<'i, ()>> {
    if depth >= MAX_COLOR_MIX_DEPTH {
        return Err(input.new_custom_error(()));
    }
    if input.expect_function_matching("color-mix").is_err() {
        return Err(input.new_custom_error(()));
    }
    input.parse_nested_block(|input| {
        if input.expect_ident_matching("in").is_err() {
            return Err(input.new_custom_error(()));
        }
        let space = match input.expect_ident() {
            Ok(ident) => ColorSpace::parse(ident).ok_or(()),
            Err(_) => Err(()),
        }
        .map_err(|_| input.new_custom_error(()))?;

        // A `<hue-interpolation-method>` is meaningful only in a polar colour space.
        // Syntactically it is two idents in a row, as in `shorter hue`.
        let hue_method = input
            .try_parse(|input| {
                let method = match input.expect_ident() {
                    Ok(ident) => HueMethod::parse(ident).ok_or(()),
                    Err(_) => Err(()),
                }?;
                input.expect_ident_matching("hue").map_err(|_| ())?;
                Ok::<_, ()>(method)
            })
            .unwrap_or_default();

        input
            .expect_comma()
            .map_err(|_| input.new_custom_error(()))?;
        let (first, first_percentage) = parse_color_mix_operand(input, depth)?;
        input
            .expect_comma()
            .map_err(|_| input.new_custom_error(()))?;
        let (second, second_percentage) = parse_color_mix_operand(input, depth)?;

        let (w1, w2, alpha_multiplier) = normalize_mix_weights(first_percentage, second_percentage)
            .ok_or_else(|| input.new_custom_error(()))?;

        let (red, green, blue, alpha) = color_mix::mix(space, hue_method, first, w1, second, w2);
        Ok(rgba_from_unit_floats(
            red,
            green,
            blue,
            alpha * alpha_multiplier,
        ))
    })
}

/// `<color> <percentage>?` (in either order).
#[allow(clippy::type_complexity)]
fn parse_color_mix_operand<'i>(
    input: &mut Parser<'i, '_>,
    depth: u32,
) -> Result<(color_mix::UnitRgba, Option<f32>), ParseError<'i, ()>> {
    let leading = input.try_parse(parse_mix_percentage).ok();
    let color = parse_color_at_depth(input, depth + 1)?;
    let percentage = match leading {
        Some(p) => Some(p),
        None => input.try_parse(parse_mix_percentage).ok(),
    };

    let Color::Rgba {
        red,
        green,
        blue,
        alpha,
    } = color
    else {
        // `currentcolor`. As explained above, it cannot be resolved here.
        return Err(input.new_custom_error(()));
    };
    Ok((
        (
            red as f32 / 255.0,
            green as f32 / 255.0,
            blue as f32 / 255.0,
            alpha,
        ),
        percentage,
    ))
}

fn parse_mix_percentage<'i>(input: &mut Parser<'i, '_>) -> Result<f32, ParseError<'i, ()>> {
    match input.expect_percentage() {
        // A negative percentage is invalid.
        Ok(p) if p >= 0.0 => Ok(p),
        _ => Err(input.new_custom_error(())),
    }
}

/// Normalise the two weights (CSS Color 5 section 3.2). Returns
/// `(first weight, second weight, the factor to apply to the result's alpha)`. Both being 0% is invalid.
fn normalize_mix_weights(first: Option<f32>, second: Option<f32>) -> Option<(f32, f32, f32)> {
    match (first, second) {
        (None, None) => Some((0.5, 0.5, 1.0)),
        (Some(p), None) => Some((p, 1.0 - p, 1.0)),
        (None, Some(p)) => Some((1.0 - p, p, 1.0)),
        (Some(a), Some(b)) => {
            let sum = a + b;
            if sum <= 0.0 {
                return None;
            }
            // When they add up to less than 100%, the result is made transparent by the shortfall.
            let alpha_multiplier = if sum < 1.0 { sum } else { 1.0 };
            Some((a / sum, b / sum, alpha_multiplier))
        }
    }
}

/// Build a [`Color::Rgba`] from RGB components and an alpha in the range 0.0 to 1.0.
fn rgba_from_unit_floats(red: f32, green: f32, blue: f32, alpha: f32) -> Color {
    let to_u8 = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::Rgba {
        red: to_u8(red),
        green: to_u8(green),
        blue: to_u8(blue),
        alpha: alpha.clamp(0.0, 1.0),
    }
}
