//! The header and footer HTML: the templates, their placeholders, and laying them out for each
//! page.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::fonts::{load_new_font_faces, FontCollection, FontView, SystemFonts};
use crate::img::{DocumentImageCache, ImageFetcher};
use crate::layout::{
    paginate_document, paginate_document_with_absolutes, resolve_background_images, EdgeSizes,
    PageSettings, Rect,
};
use crate::pdf::{DocumentSetup, DocumentValues, ImageAssetCache, PageOverlay, SvgFontDb};
use crate::style::{
    compute_styles, extract_author_stylesheet, user_agent_stylesheet_for, DocumentPage,
};

use super::error::EngineError;
use super::options::EngineOptions;
use super::page_setup::{paginate_shrunk, scaled_page_settings};

/// The `--header-html`/`--footer-html` templates.
///
/// The contents are the HTML text before placeholder expansion. Where it contains a page
/// number, it is expanded and laid out again per page.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct HeaderFooterHtml {
    /// The HTML drawn in the top margin of every page.
    pub header: Option<String>,
    /// The HTML drawn in the bottom margin of every page.
    pub footer: Option<String>,
    /// The document-level values used to fill in the placeholders whose value changes per
    /// page (`[page]`/`[topage]`).
    pub placeholders: HeaderFooterPlaceholders,
}

/// The text that stands for a page number in [`HeaderFooterHtml`] templates, and for what
/// differs between the documents of a PDF of several (#173). An empty one of those stands
/// for nothing.
///
/// Any other placeholder is expected to be expanded by the caller before the templates are
/// passed in. The command uses `[page]` and `[topage]`.
///
/// The title, PDF title and source tokens are also replaced in the text of the margin boxes
/// of [`EngineOptions::extra_page_css`], where the page's number within its document and the
/// number of its pages are `counter(sitepage)` and `counter(sitepages)`.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct HeaderFooterPlaceholders {
    /// Replaced with the current page number.
    pub page_token: String,
    /// Replaced with the total number of pages, including in
    /// [`Mode::Streaming`](super::Mode::Streaming).
    pub total_pages_token: String,
    /// Replaced with the page's number within its document, from 1.
    #[doc(hidden)]
    pub site_page_token: String,
    /// Replaced with the number of pages of the page's document.
    #[doc(hidden)]
    pub site_pages_token: String,
    /// Replaced with the `<title>` of the page's document.
    #[doc(hidden)]
    pub title_token: String,
    /// Replaced with the title of the PDF.
    #[doc(hidden)]
    pub doctitle_token: String,
    /// Replaced with where the page's document came from
    /// ([`DocumentOptions::webpage`](super::DocumentOptions::webpage)).
    #[doc(hidden)]
    pub webpage_token: String,
}

impl HeaderFooterHtml {
    #[doc(hidden)]
    pub fn is_empty(&self) -> bool {
        self.header.is_none() && self.footer.is_none()
    }

    /// Whether it contains a page number placeholder (if not, the layout result can be reused
    /// across pages).
    #[doc(hidden)]
    pub fn depends_on_page(&self) -> bool {
        let placeholders = &self.placeholders;
        [self.header.as_deref(), self.footer.as_deref()]
            .into_iter()
            .flatten()
            .any(|html| {
                html.contains(&placeholders.page_token)
                    || html.contains(&placeholders.total_pages_token)
                    || contains_token(html, &placeholders.site_page_token)
                    || contains_token(html, &placeholders.site_pages_token)
            })
    }

    /// Whether it uses the number of pages of a document, which under `Mode::Streaming` is
    /// only known once the document ends.
    pub(super) fn uses_site_pages(&self) -> bool {
        [self.header.as_deref(), self.footer.as_deref()]
            .into_iter()
            .flatten()
            .any(|html| contains_token(html, &self.placeholders.site_pages_token))
    }

    /// Whether it uses the total page count, requiring deferred overlays in streaming mode.
    #[doc(hidden)]
    pub fn uses_total_pages(&self) -> bool {
        if self.placeholders.total_pages_token.is_empty() {
            return false;
        }
        [self.header.as_deref(), self.footer.as_deref()]
            .into_iter()
            .flatten()
            .any(|html| html.contains(&self.placeholders.total_pages_token))
    }

    fn expand(&self, template: &str, page: &PageValues<'_>) -> String {
        let number_or_empty = |n: Option<usize>| n.map(|n| n.to_string()).unwrap_or_default();
        let placeholders = &self.placeholders;
        let numbered = template
            .replace(&placeholders.page_token, &page.number.to_string())
            .replace(
                &placeholders.total_pages_token,
                &number_or_empty(page.total),
            );
        // The titles come last and all at once, so nothing in one is taken for a placeholder.
        replace_tokens(
            &numbered,
            &[
                (&placeholders.site_page_token, &page.at.number.to_string()),
                (
                    &placeholders.site_pages_token,
                    &number_or_empty(page.at.count),
                ),
                (
                    &placeholders.title_token,
                    &escape_html(&page.document.title),
                ),
                (
                    &placeholders.doctitle_token,
                    &escape_html(&page.document.doctitle),
                ),
                (
                    &placeholders.webpage_token,
                    &escape_html(&page.document.webpage),
                ),
            ],
        )
    }
}

/// The values of one page's header and footer.
pub(super) struct PageValues<'a> {
    /// The displayed page number.
    pub(super) number: usize,
    pub(super) total: Option<usize>,
    pub(super) at: DocumentPage,
    pub(super) document: &'a DocumentValues,
}

fn contains_token(text: &str, token: &str) -> bool {
    !token.is_empty() && text.contains(token)
}

/// Replace every token of `replacements` in one pass over `text`, leaving empty tokens out.
pub(super) fn replace_tokens(text: &str, replacements: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((at, token, value)) = replacements
        .iter()
        .filter(|(token, _)| !token.is_empty())
        .filter_map(|&(token, value)| Some((rest.find(token)?, token, value)))
        .min_by_key(|&(at, ..)| at)
    {
        out.push_str(&rest[..at]);
        out.push_str(value);
        rest = &rest[at + token.len()..];
    }
    out.push_str(rest);
    out
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Build the `PageSettings` and clip rectangle relative to the margin area, for the header
/// (`top = true`) or the footer.
///
/// The header is clipped to the top margin, and the footer to everything below the top margin.
pub(super) fn overlay_area(settings: &PageSettings, top: bool) -> (PageSettings, Rect) {
    let size = settings.size;
    let (margin, clip) = if top {
        (
            EdgeSizes {
                top: 0.0,
                right: settings.margin.right,
                bottom: size.height - settings.margin.top,
                left: settings.margin.left,
            },
            Rect {
                x: settings.margin.left,
                y: 0.0,
                width: settings.content_width(),
                height: settings.margin.top,
            },
        )
    } else {
        (
            EdgeSizes {
                top: size.height - settings.margin.bottom,
                right: settings.margin.right,
                bottom: 0.0,
                left: settings.margin.left,
            },
            // The footer is still laid out in the bottom margin, but what it pulls up (with a
            // negative margin, say) may also draw over the content area, never over the
            // header's margin. With `[page]`/`[topage]` that lets a footer show a block above
            // the margin on the last page only, while the body reserves that room only where it
            // ends (#139).
            Rect {
                x: settings.margin.left,
                y: settings.margin.top,
                width: settings.content_width(),
                height: size.height - settings.margin.top,
            },
        )
    };
    (PageSettings { size, margin }, clip)
}

/// Lay one header/footer HTML out against the margin area and turn it into a [`PageOverlay`].
///
/// Embedded images use the same layout pipeline as body images. Remote resources follow
/// `overlay_fetcher`; local files are never read. It is zoomed as the body is, and with
/// `smart_shrinking` it is shrunk on its own.
#[allow(clippy::too_many_arguments)]
fn layout_overlay<E>(
    html: &str,
    fonts: &FontCollection,
    settings: &PageSettings,
    top: bool,
    fetcher: &ImageFetcher,
    cache: &DocumentImageCache,
    image_cache: Option<&ImageAssetCache>,
    zoom: f32,
    smart_shrinking: bool,
    deadline: Option<std::time::Instant>,
) -> Result<Option<PageOverlay>, EngineError<E>> {
    let (area_settings, _) = overlay_area(settings, top);
    if area_settings.content_height() <= 0.0 || area_settings.content_width() <= 0.0 {
        return Ok(None);
    }

    let mut dom = crate::html::parse(html.as_bytes());
    let ua = user_agent_stylesheet_for(&dom);
    let author = extract_author_stylesheet(&dom, fetcher, cache);
    let styles = compute_styles(&dom, &ua, &author);
    let (pages, factor) = paginate_shrunk(
        &mut dom,
        &styles,
        &area_settings,
        zoom,
        smart_shrinking,
        deadline,
        |dom, settings| match image_cache {
            Some(images) => paginate_document_with_absolutes(dom, &styles, fonts, settings, images),
            None => paginate_document(dom, &styles, fonts, settings),
        },
    )?;
    let background_images = if let Some(images) = image_cache {
        resolve_background_images(&styles, images)
    } else {
        HashMap::new()
    };
    let (area_settings, clip) = overlay_area(&scaled_page_settings(settings, factor), top);
    let Some(boxes) = pages.into_iter().next().map(|page| page.boxes) else {
        return Ok(None);
    };
    if boxes.is_empty() {
        return Ok(None);
    }

    Ok(Some(PageOverlay {
        boxes,
        styles,
        background_images,
        settings: area_settings,
        clip,
    }))
}

/// The fetcher for the header/footer HTML. `data:` URIs are always allowed, remote URLs
/// only with `allow_remote_assets`, and local files never.
pub(crate) fn overlay_fetcher(allow_remote_assets: bool) -> ImageFetcher {
    ImageFetcher::new(PathBuf::from("."), allow_remote_assets).with_local_access(false, Vec::new())
}

/// Register the `@font-face` rules declared by the header/footer HTML (inline `<style>` or
/// `<link>` stylesheets) in the document's fonts. The PDF writer fixes its font set before
/// the first page, so this has to run once up front rather than while an overlay is laid
/// out. The families are visible to the whole document, as the body's own are.
///
/// Returns the first rule with no usable `src`, as [`load_new_font_faces`] does.
pub(crate) fn load_overlay_font_faces(
    html: &HeaderFooterHtml,
    allow_remote_assets: bool,
    system_fonts: &SystemFonts,
    cache: &DocumentImageCache,
    fonts: &mut FontCollection,
) -> Option<String> {
    let fetcher = overlay_fetcher(allow_remote_assets);
    let mut error = None;
    for template in [&html.header, &html.footer].into_iter().flatten() {
        let dom = crate::html::parse(template.as_bytes());
        let author = extract_author_stylesheet(&dom, &fetcher, cache);
        let failed = load_new_font_faces(&author.font_faces, &fetcher, system_fonts, fonts);
        error = error.or(failed);
    }
    error
}

/// Keep decoded images alive across page-dependent overlay layouts so PDF
/// resource identities remain stable and repeated logos are embedded only once.
#[derive(Default)]
pub(super) struct OverlayCache {
    /// The overlays of templates without a page number, and the page and titles they were
    /// laid out for: the header and footer are shared by the documents of a PDF, which can
    /// differ in them (#173).
    pages: Option<(PageSettings, DocumentValues, Vec<PageOverlay>)>,
    images: Option<ImageAssetCache>,
    /// Fetched stylesheets, kept so a remote `<link>` is not fetched again for every page.
    pub(super) stylesheets: DocumentImageCache,
    /// The stylesheet fetcher, built once so its connection pool is reused across pages.
    fetcher: Option<ImageFetcher>,
    /// The fonts of the document both were made with.
    view: Option<FontView>,
}

impl OverlayCache {
    /// The first image or stylesheet that failed to load, for `abort_on_media_error`.
    pub(super) fn had_errors(&self) -> Option<String> {
        self.images
            .as_ref()
            .and_then(ImageAssetCache::had_errors)
            .or_else(|| self.stylesheets.had_errors())
    }
}

/// The header and footer of one page, whose `settings` are those before smart shrinking,
/// failing where an image or stylesheet of theirs did not load and that is to abort the
/// conversion.
pub(super) fn checked_page_overlays<E>(
    options: &EngineOptions,
    fonts: &FontCollection,
    settings: &PageSettings,
    page: &PageValues<'_>,
    cache: &mut OverlayCache,
) -> Result<Vec<PageOverlay>, EngineError<E>> {
    if options.header_footer_html.is_empty() {
        return Ok(Vec::new());
    }
    let overlays = build_page_overlays(
        &options.header_footer_html,
        fonts,
        settings,
        page,
        options.allow_remote_assets,
        cache,
        options.content.load_images,
        options.output.zoom,
        options.smart_shrinking,
        options.deadline,
    )?;
    if options.content.abort_on_media_error {
        if let Some(err) = cache.had_errors() {
            return Err(EngineError::MediaLoad(err));
        }
    }
    Ok(overlays)
}

/// The values of the header and footer of one page of the table of contents. It belongs to
/// the PDF rather than to a document, and its pages are counted by themselves.
pub(super) fn toc_page_values(
    number: usize,
    total: Option<usize>,
    index: usize,
    count: usize,
    setup: &DocumentSetup,
) -> PageValues<'_> {
    PageValues {
        number,
        total,
        at: DocumentPage {
            starts: false,
            number: index + 1,
            count: Some(count),
        },
        document: &setup.values,
    }
}

/// Build the header/footer overlays to composite onto this page, whose `settings` are those
/// before the zoom and smart shrinking.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_page_overlays<E>(
    html: &HeaderFooterHtml,
    fonts: &FontCollection,
    settings: &PageSettings,
    page: &PageValues<'_>,
    allow_remote_assets: bool,
    cached: &mut OverlayCache,
    load_images: bool,
    zoom: f32,
    smart_shrinking: bool,
    deadline: Option<std::time::Instant>,
) -> Result<Vec<PageOverlay>, EngineError<E>> {
    // The header and footer draw with the fonts of the page's document, so what was made
    // with those of another is not used again.
    let view = fonts.view();
    if cached.view.as_ref() != Some(&view) {
        cached.pages = None;
        if let Some(images) = cached.images.as_mut() {
            images.replace_svg_fonts(SvgFontDb::from_collection(fonts));
        }
        cached.view = Some(view);
    }
    // Where no page number is involved, the layout is reused for pages like the one it
    // was made for.
    if !html.depends_on_page() {
        if let Some((laid_out_for, values, overlays)) = cached.pages.as_ref() {
            if laid_out_for == settings && values == page.document {
                return Ok(overlays.clone());
            }
        }
    }

    let images = if load_images {
        Some(cached.images.get_or_insert_with(|| {
            ImageAssetCache::with_fetcher(overlay_fetcher(allow_remote_assets))
                .with_svg_fonts(SvgFontDb::from_collection(fonts))
        }))
    } else {
        None
    };
    let fetcher = cached
        .fetcher
        .get_or_insert_with(|| overlay_fetcher(allow_remote_assets));
    let mut overlays = Vec::new();
    for (template, top) in [(&html.header, true), (&html.footer, false)] {
        let Some(template) = template else { continue };
        let text = html.expand(template, page);
        if let Some(overlay) = layout_overlay(
            &text,
            fonts,
            settings,
            top,
            fetcher,
            &cached.stylesheets,
            images.as_deref(),
            zoom,
            smart_shrinking,
            deadline,
        )? {
            overlays.push(overlay);
        }
    }
    if !html.depends_on_page() {
        cached.pages = Some((*settings, page.document.clone(), overlays.clone()));
    }
    Ok(overlays)
}
