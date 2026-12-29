//! The fonts of a PDF: those given in the options, the generic families and the default font.

use std::collections::HashMap;
use std::rc::Rc;

use crate::fonts::{warn_font_cannot_render, Font, FontCollection, SystemFonts};
use crate::html::NodeId;
use crate::style::{ComputedStyle, FontStyle, FontWeight};

use super::error::EngineError;
use super::options::{EngineOptions, FontSpec, GenericFamily};

/// The fonts of a PDF, and the system fonts they are looked up in.
pub(super) struct Fonts {
    pub(super) system: SystemFonts,
    pub(super) collection: FontCollection,
}

/// The fonts, with the view of a new document: `--font` and the generic fonts, which every
/// document has. They are made when the first one needs them.
pub(super) fn fonts_for_document<'a, E>(
    fonts: &'a mut Option<Fonts>,
    options: &EngineOptions,
) -> Result<&'a mut Fonts, EngineError<E>> {
    if fonts.is_none() {
        let system = if options.disable_system_fonts {
            SystemFonts::none()
        } else {
            SystemFonts::scan()
        };
        let mut collection = FontCollection::new(load_explicit_fonts(&options.fonts)?);
        register_generic_fonts(&mut collection, &options.generic_fonts)?;
        collection.share_fonts();
        *fonts = Some(Fonts { system, collection });
    }
    let fonts = fonts.as_mut().expect("made above");
    fonts.collection.begin_document();
    Ok(fonts)
}

/// Load the fonts named explicitly with `--font`.
fn load_explicit_fonts<E>(specs: &[FontSpec]) -> Result<Vec<Font>, EngineError<E>> {
    let mut loaded = Vec::with_capacity(specs.len());
    for spec in specs {
        let font = Font::load_indexed(&spec.path, spec.index)
            .map_err(|e| EngineError::Font(format!("failed to load the font: {e}")))?;
        // Even when named explicitly, a font with no outlines is not taken. Embedding it would
        // draw nothing while defeating subsetting and bloating the PDF.
        if !font.can_render() {
            warn_font_cannot_render(&spec.path.display().to_string());
            continue;
        }
        loaded.push(font);
    }
    Ok(loaded)
}

/// Where no font at all remains after `--font`, `@font-face` and system font discovery, fill
/// in the system's `sans-serif` candidate as the default font.
///
/// With no font at all there is nowhere to draw text with no `font-family` (the default
/// `font-family` being empty). Filling it in from the system fonts rather than requiring
/// `--font` gives the same feel as wkhtmltopdf (at the cost of the output depending on the
/// environment when nothing is specified).
///
/// It does nothing when `@font-face` supplied a font, because adding one here would change
/// the order of the faces.
pub(super) fn ensure_default_font<E>(
    fonts: &mut FontCollection,
    system: &SystemFonts,
) -> Result<(), EngineError<E>> {
    if !fonts.view_is_empty() {
        return Ok(());
    }
    match system.load_generic("sans-serif", FontWeight::NORMAL, FontStyle::Normal) {
        Some(font) => {
            fonts.push_system_face("sans-serif".to_string(), font, false);
            Ok(())
        }
        None => Err(EngineError::Font(
            "no usable font (no system font was found).\n  \
             Specify a font file with --font"
                .to_string(),
        )),
    }
}

/// Warn when a `font-family` could not be resolved under `Mode::Streaming`.
///
/// In streaming, [`crate::pdf::StreamingPdfWriter`] fixes the font count at `new`, so a
/// system font cannot be looked up by `font-family` name and added later
/// (`load_missing_system_fonts` cannot be called).
/// Such a setting would silently be drawn in the default font, so it is warned about once.
pub(super) fn warn_unresolved_font_families(
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    fonts: &FontCollection,
    warned: &mut Vec<String>,
) {
    for style in styles.values() {
        for family in &style.font_family {
            if fonts.has_matching_face(family, style.font_weight, style.font_style) {
                continue;
            }
            if warned.iter().any(|f| f == family) {
                continue;
            }
            warned.push(family.clone());
            eprintln!(
                "warning: font-family \"{family}\" cannot be resolved in streaming mode\n  \
                 (the fonts have to be settled before processing begins). It will be drawn in the default font.\n  \
                 Name it explicitly with --font/--gothic-font/--serif-font/--mono-font or @font-face"
            );
        }
    }
}

/// Register `--gothic-font` as the concrete font for `font-family: sans-serif`.
/// It is added with `push_font_face` under the declared family name `"sans-serif"`, so
/// `select_for_char`'s ordinary family matching picks it up as-is.
/// `has_matching_face("sans-serif", ...)` then returns true, so the later
/// `load_missing_system_fonts` skips the system gothic search. This registers a font named
/// explicitly for a CSS generic family so it can be looked up by that generic name.
fn register_generic_fonts<E>(
    fonts: &mut FontCollection,
    generic_fonts: &[(GenericFamily, FontSpec)],
) -> Result<(), EngineError<E>> {
    for (family, spec) in generic_fonts {
        let font = Font::load_indexed(&spec.path, spec.index).map_err(|e| {
            EngineError::Font(format!(
                "failed to load the font for {}: {e}",
                family.css_name()
            ))
        })?;
        if !font.can_render() {
            warn_font_cannot_render(&spec.path.display().to_string());
            continue;
        }
        fonts.push_font_face(family.css_name().to_string(), None, None, Vec::new(), font);
    }
    Ok(())
}
