//! `Engine`: the core entry point unifying everything from feeding HTML chunks to writing
//! the PDF bytes into a single API.
//!
//! It implements the coarse-grained Sink-based `new`/`feed`/`finish` API, corresponding
//! almost one to one with the Ruby FFI boundary (`Engine.new(options)`, `feed(html_chunk)`,
//! `each_pdf_chunk { |bytes| ... }`, `finish`).
//!
//! ## The pipeline differs between `Mode::Batch` and `Mode::Streaming`
//!
//! `Mode::Batch` is a thin wrapper over the batch API, processing the whole DOM at once when
//! (`compute_styles`/`build_box_tree`/`layout_document`/
//! `paginate_document_streaming`).
//!
//! `Mode::Streaming` performs genuine streaming: each time a top-level block element
//! directly under `<body>` becomes final, that subtree alone goes through style computation,
//! layout, pagination, PDF writing and DOM release.
//! The styles of `<html>`/`<body>` themselves are computed once, before the first top-level
//! element is final, and used as the starting point (the inherited source) for computing
//! each later top-level element's styles. This pipeline lives in the `streaming` submodule.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::fonts::{
    load_fonts_for_uncovered_chars, load_missing_system_fonts, load_new_font_faces,
    warn_font_cannot_render, warn_uncovered_chars, Font, FontCollection, FontView, SystemFonts,
};
use crate::html::{
    collect_anchor_targets, find_base_href, find_document_language, find_document_title, Dom,
    NodeData, NodeId, StreamingParser,
};
use crate::img::{DocumentImageCache, ImageFetcher};
use crate::layout::{
    paginate_document, paginate_document_with_absolutes, resolve_background_images, EdgeSizes,
    LaidOutBox, LaidOutContent, Page, PageSettings, Rect,
};
use crate::pdf::{
    collect_tag_roles, Bookmark, DestinationScope, DocumentSetup, DocumentValues, ImageAssetCache,
    LinkSettings, PageOverlay, PageRole, PdfOutputOptions, PreparedImage, StreamingPdfWriter,
    SvgFontDb,
};
use crate::sink::Sink;
use crate::style::{
    compute_styles, extract_author_stylesheet, resolve_page_rule_variables, resolve_page_rules,
    root_custom_properties, rules_use_page_count, user_agent_stylesheet, BookmarkLabelPart,
    BookmarkState, ComputedStyle, ContentPart, CustomProperties, Display, DocumentPage,
    LengthPercentageOrAuto, PageRule, Position, PropertyDeclaration, RgbaColor, Stylesheet,
};
use crate::style::{FontStyle, FontWeight};

mod streaming;

use streaming::StreamingState;

/// What one document of a PDF of several brings besides its HTML (#173), for
/// [`Engine::begin_document`].
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct DocumentOptions {
    /// The directory its relative references resolve against, and, with no
    /// [`LocalAccess::allowed_dirs`], the only one it may read local files from. `None` uses
    /// [`EngineOptions::base_dir`].
    pub base_dir: Option<PathBuf>,
    /// Where the document came from, which
    /// [`HeaderFooterPlaceholders::webpage_token`] stands for.
    pub webpage: Option<String>,
}

/// The fonts of a PDF, and the system fonts they are looked up in.
struct Fonts {
    system: SystemFonts,
    collection: FontCollection,
}

/// What runs across the documents of a PDF, from the first one laid out on.
struct Pdf<S: Sink> {
    writer: StreamingPdfWriter<S>,
    /// The setup the table of contents is drawn with when it is written after the last
    /// document: the first document's, before smart shrinking, with the PDF's title.
    first: Rc<DocumentSetup>,
    /// The fonts of the documents after the first, which the table of contents falls back to
    /// for the headings the first one's fonts cannot draw.
    later_fonts: Vec<FontView>,
    /// The number of bookmarked elements so far, so each continues the document order.
    bookmark_count: usize,
    /// The TOC headings whose page is known, in document order, where the TOC is written
    /// after the body (under `Mode::Streaming`, and with several documents).
    headings: Vec<TocHeading>,
    /// The number of headings collected so far, so automatic anchors stay unique.
    heading_serial: usize,
}

impl<S: Sink> Pdf<S> {
    fn new(writer: StreamingPdfWriter<S>, first: Rc<DocumentSetup>) -> Self {
        Self {
            writer,
            first,
            later_fonts: Vec::new(),
            bookmark_count: 0,
            headings: Vec::new(),
            heading_serial: 0,
        }
    }
}

/// The title of the PDF: `--title`, else the first document's `<title>`.
fn pdf_title(output: &PdfOutputOptions, first_title: &str) -> String {
    let mut metadata = output.metadata.clone();
    metadata.fill_title_from_document(Some(first_title.to_owned()));
    metadata.title.unwrap_or_default()
}

/// The setup the cover and the table of contents are written with: the first document's,
/// with the PDF's title for a title and no source.
fn front_setup(
    first: &DocumentSetup,
    options: &EngineOptions,
    author: &[PageRule],
    root_properties: &CustomProperties,
) -> Rc<DocumentSetup> {
    let values = DocumentValues {
        title: first.values.doctitle.clone(),
        doctitle: first.values.doctitle.clone(),
        webpage: String::new(),
    };
    Rc::new(DocumentSetup {
        page_rules: page_rules_with_extra(
            options.extra_page_css.as_deref(),
            author,
            root_properties,
            &options.header_footer_html.placeholders,
            &values,
        ),
        values,
        settings: first.unshrunk,
        scale: options.output.scale,
        ..first.clone()
    })
}

/// `front`, the setup of the cover and the table of contents before smart shrinking, for pages
/// made `factor` times larger.
fn shrunk_setup(front: &DocumentSetup, factor: f32) -> Rc<DocumentSetup> {
    Rc::new(DocumentSetup {
        settings: scaled_page_settings(&front.unshrunk, factor),
        scale: front.scale / factor,
        ..front.clone()
    })
}

/// The fonts, with the view of a new document: `--font` and the generic fonts, which every
/// document has. They are made when the first one needs them.
fn fonts_for_document<'a, E>(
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

/// Selects batch or streaming processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Build the whole DOM first and lay it out in one pass when [`Engine::finish`] is called.
    ///
    /// Every CSS feature the engine supports is available.
    #[default]
    Batch,
    /// Lay out and write each top-level element under `<body>` as soon as it has been
    /// parsed, then release it, so memory does not grow with the document.
    ///
    /// Features that need the whole document are rejected with
    /// [`EngineError::UnsupportedInStreamingMode`]: a `<style>` after
    /// `<body>` has started, and the like. Total-dependent margin boxes and HTML
    /// headers/footers are written at finalization using forward-referenced PDF forms.
    /// A TOC retains heading metadata only; its pages are written last but ordered before
    /// the body in the final page tree.
    Streaming,
}

/// The CSS generic family names whose concrete font can be given explicitly.
/// `cursive`/`fantasy` are not covered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenericFamily {
    /// `sans-serif`
    SansSerif,
    /// `serif`
    Serif,
    /// `monospace`
    Monospace,
}

impl GenericFamily {
    /// The name as written in CSS. The font is registered in the collection under this name.
    pub fn css_name(self) -> &'static str {
        match self {
            Self::SansSerif => "sans-serif",
            Self::Serif => "serif",
            Self::Monospace => "monospace",
        }
    }
}

/// An explicit font specification, the equivalent of `--font`.
#[derive(Debug, Clone)]
pub struct FontSpec {
    /// A TrueType or OpenType font file (`.ttf`, `.otf`, `.ttc`).
    pub path: PathBuf,
    /// The face index in a file containing several faces, such as a TrueType Collection (`.ttc`).
    pub index: u32,
}

/// Options changing the behaviour of what is rendered.
///
/// The "what is drawn" counterpart of [`crate::pdf::PdfOutputOptions`], which changes only
/// how the PDF is written.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ContentOptions {
    /// Whether to load `<img>` and CSS `background-image` (false with `--no-images`).
    pub load_images: bool,
    /// Whether to paint element backgrounds (colours and images) (false with `--no-background`).
    pub draw_backgrounds: bool,
    /// User-origin CSS (`--user-style-sheet`). Concatenated after the UA stylesheet
    /// (stronger than the UA, weaker than author CSS).
    pub user_stylesheets: Vec<String>,
    /// The lower bound on the computed `font-size` (`--minimum-font-size`).
    pub minimum_font_size: Option<f32>,
    /// Whether to emit annotations for external links (false with `--disable-external-links`).
    pub external_links: bool,
    /// Whether to emit annotations for internal links (`#id`) (false with `--disable-internal-links`).
    pub internal_links: bool,
    /// Whether to write a relative external link URL as-is rather than making it absolute
    /// with `<base href>` (true with `--keep-relative-links`).
    pub keep_relative_links: bool,
    /// Whether to abort when fetching an image, stylesheet or font fails
    /// (`--load-media-error-handling abort`).
    pub abort_on_media_error: bool,
}

impl Default for ContentOptions {
    fn default() -> Self {
        Self {
            load_images: true,
            draw_backgrounds: true,
            user_stylesheets: Vec::new(),
            minimum_font_size: None,
            external_links: true,
            internal_links: true,
            keep_relative_links: false,
            abort_on_media_error: false,
        }
    }
}

/// The initialisation options for [`Engine`].
///
/// The struct is `#[non_exhaustive]`: start from [`Default`] and assign the fields you need.
///
/// ```
/// use sghtmltopdf::{EngineOptions, FontSpec, Mode, PageSize};
///
/// let mut options = EngineOptions::default();
/// options.mode = Mode::Streaming;
/// options.settings.size = PageSize::LETTER;
/// options.fonts = vec![FontSpec { path: "fonts/NotoSansJP-Regular.ttf".into(), index: 0 }];
/// ```
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct EngineOptions {
    /// Batch or streaming processing. Batch by default.
    pub mode: Mode,
    /// The initial page size and margins. An `@page` rule in the document overrides them
    /// property by property.
    pub settings: PageSettings,
    /// Explicit font specifications, the equivalent of `--font` (repeatable).
    pub fonts: Vec<FontSpec>,
    /// Give the concrete font for a CSS generic family name (`sans-serif`/`serif`/`monospace`)
    /// explicitly (the equivalent of `--gothic-font`/`--serif-font`/`--mono-font`). A generic
    /// name given here resolves to that font first, and one left unset resolves through the
    /// system font candidate list. The default `font-family` (unset) falls back to the
    /// `--font` font regardless.
    pub generic_fonts: Vec<(GenericFamily, FontSpec)>,
    /// Stop looking up system fonts (the equivalent of `--disable-system-fonts`).
    ///
    /// Defaults to `false`. When `true`, text is composed only from the fonts given via
    /// `fonts`, `generic_fonts` and `@font-face`. Nothing is added to fill gaps in family
    /// names or glyph coverage either. Characters that cannot be drawn are dropped with a
    /// warning.
    ///
    /// Use this to get the same PDF from the same HTML regardless of environment (to make
    /// local, CI and container output match). A combination with no matching face among
    /// the explicit fonts, such as the italic of `font-family: serif`, would otherwise be
    /// filled with whatever system font each machine has, so the bytes would not match.
    pub disable_system_fonts: bool,
    /// The base directory for resolving `src: url(...)` in `@font-face` relatively.
    /// Where the input corresponds to no file (a Rack body, say) it may be `None`, and the
    /// current directory is then the base. The same base directory is used for resolving
    /// local relative paths in `<img src>` too.
    pub base_dir: Option<PathBuf>,
    /// The base URL for resolving relative references (the equivalent of `--base-url`).
    /// A `<base href>` in the HTML wins (this value only supplies the default from outside).
    /// An http(s) URL is expected; to use a local directory as the base, use `base_dir`
    /// instead.
    pub base_href: Option<String>,
    /// Whether to allow http(s) absolute URL fetches for `<img src>` and
    /// `<link rel=stylesheet href>`. `false` by default (the "disabled by default, explicit
    /// opt-in" rule; this one flag governs both images and external stylesheets). Local
    /// relative paths and `data:` URIs are always allowed regardless.
    pub allow_remote_assets: bool,
    /// The PDF output options (metadata, compression, scale and grayscale).
    pub output: PdfOutputOptions,
    /// The behaviour of what is drawn ([`ContentOptions`]).
    pub content: ContentOptions,
    /// Whether local file references are allowed, and which directories are permitted
    /// (`--enable/disable-local-file-access` and `--allow`).
    /// The default is the CLI's traditional behaviour: allowed, with no directory restriction.
    pub local_access: LocalAccess,
    /// The `--header-html`/`--footer-html` templates.
    pub header_footer_html: HeaderFooterHtml,
    /// The `--cover` HTML (with placeholders already expanded).
    pub cover_html: Option<String>,
    /// The table-of-contents settings.
    pub toc: TocSettings,
    /// `--page-offset`. Shifts the starting page number of the TOC and the body.
    pub page_offset: usize,
    /// Extra CSS whose `@page` rules are placed before the author CSS's page rules, so an
    /// author declaration of the same property or margin box wins. Only the `@page` rules in
    /// it are used; other rules are ignored.
    ///
    /// The CLI composes its simple header/footer options (`--header-center` and friends) into this.
    pub extra_page_css: Option<String>,
    /// The time at which the conversion is abandoned. `None` means unlimited (the CLI default).
    ///
    /// HTTP server mode supplies it from `--timeout`, to stop one request occupying a worker
    /// indefinitely.
    ///
    /// It is checked per chunk fed, per top-level element and per page written. It never
    /// looks inside a single layout call, so an overrun is noticed at worst one such interval late.
    pub deadline: Option<std::time::Instant>,
    /// Lay the document out on a wider page and draw it smaller, as wkhtmltopdf's smart
    /// shrinking does (`--enable-smart-shrinking`): at least 1.25 times wider, and as wide as
    /// the content when that is wider, at most twice as wide. The cover, the table of contents
    /// and the header and footer HTML are each shrunk on their own. Margin boxes and the header
    /// and footer lines are not shrunk. Not available in streaming mode, which writes pages
    /// before the whole document is known.
    pub smart_shrinking: bool,
}

/// The permission settings for local file references.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct LocalAccess {
    /// Whether local files may be read at all. `false` is `--disable-local-file-access`.
    pub allow: bool,
    /// If non-empty, only files under these directories may be read.
    pub allowed_dirs: Vec<PathBuf>,
}

impl Default for LocalAccess {
    fn default() -> Self {
        Self {
            allow: true,
            allowed_dirs: Vec::new(),
        }
    }
}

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
    /// Replaced with the total number of pages, including in [`Mode::Streaming`].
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
    /// Replaced with where the page's document came from ([`DocumentOptions::webpage`]).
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
    fn uses_site_pages(&self) -> bool {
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
struct PageValues<'a> {
    /// The displayed page number.
    number: usize,
    total: Option<usize>,
    at: DocumentPage,
    document: &'a DocumentValues,
}

fn contains_token(text: &str, token: &str) -> bool {
    !token.is_empty() && text.contains(token)
}

/// Replace every token of `replacements` in one pass over `text`, leaving empty tokens out.
fn replace_tokens(text: &str, replacements: &[(&str, &str)]) -> String {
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
fn overlay_area(settings: &PageSettings, top: bool) -> (PageSettings, Rect) {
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
    let ua = user_agent_stylesheet();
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
struct OverlayCache {
    /// The overlays of templates without a page number, and the page and titles they were
    /// laid out for: the header and footer are shared by the documents of a PDF, which can
    /// differ in them (#173).
    pages: Option<(PageSettings, DocumentValues, Vec<PageOverlay>)>,
    images: Option<ImageAssetCache>,
    /// Fetched stylesheets, kept so a remote `<link>` is not fetched again for every page.
    stylesheets: DocumentImageCache,
    /// The stylesheet fetcher, built once so its connection pool is reused across pages.
    fetcher: Option<ImageFetcher>,
    /// The fonts of the document both were made with.
    view: Option<FontView>,
}

impl OverlayCache {
    /// The first image or stylesheet that failed to load, for `abort_on_media_error`.
    fn had_errors(&self) -> Option<String> {
        self.images
            .as_ref()
            .and_then(ImageAssetCache::had_errors)
            .or_else(|| self.stylesheets.had_errors())
    }
}

/// The header and footer of one page, whose `settings` are those before smart shrinking,
/// failing where an image or stylesheet of theirs did not load and that is to abort the
/// conversion.
fn checked_page_overlays<E>(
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
fn toc_page_values(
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
fn build_page_overlays<E>(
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

/// The function building the table-of-contents HTML from the list of headings.
///
/// The command supplies one that follows wkhtmltopdf's default table of contents.
pub type TocHtmlBuilder = Rc<dyn Fn(&[TocHeading]) -> String>;

/// The table-of-contents (`--toc`) settings.
///
/// The appearance is entirely up to the HTML that `build_html` returns, so the engine holds
/// only whether it is enabled and the builder.
#[derive(Clone)]
#[non_exhaustive]
pub struct TocSettings {
    /// Whether to insert a table of contents before the body.
    pub enabled: bool,
    /// The function building the table of contents' HTML from the list of headings.
    pub build_html: TocHtmlBuilder,
    /// Whether to link headings back to the table of contents (`--enable-toc-back-links`).
    pub back_links: bool,
}

impl Default for TocSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            build_html: Rc::new(|_| String::new()),
            back_links: false,
        }
    }
}

impl std::fmt::Debug for TocSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TocSettings")
            .field("enabled", &self.enabled)
            .field("back_links", &self.back_links)
            .finish_non_exhaustive()
    }
}

/// One heading listed in the table of contents.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TocHeading {
    /// `h1` = 1 ... `h6` = 6.
    pub level: u8,
    /// The heading's text.
    pub title: String,
    /// The 0-based page number within the body. The displayed number is
    /// `body_page + 1 + the TOC page count + page_offset`.
    pub body_page: usize,
    /// The heading's `id`, or `__sgtoc_N` for a heading without one. Link to the heading
    /// with `href="#<anchor>"`, as to any element. It is the value as the document has it,
    /// so escape it for the HTML.
    ///
    /// In a PDF of several documents the same `id` can be in more than one, so the anchor is
    /// the name of the heading's destination in full, which a link names as it is (#173).
    pub anchor: String,
    /// The 0-based place of the heading's document among those of the PDF (#173).
    #[doc(hidden)]
    pub document_index: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PageNumberPlan {
    toc_pages: usize,
    body_pages: usize,
    page_offset: usize,
}

impl PageNumberPlan {
    fn new<E>(
        cover_pages: usize,
        toc_pages: usize,
        body_pages: usize,
        page_offset: usize,
    ) -> Result<Self, EngineError<E>> {
        let total =
            checked_page_count_add::<E>(toc_pages, body_pages, "the total page count overflowed")?;
        checked_page_count_add::<E>(cover_pages, total, "the physical page count overflowed")?;
        Ok(Self {
            toc_pages,
            body_pages,
            page_offset,
        })
    }

    fn displayed_toc_page<E>(&self, toc_index: usize) -> Result<usize, EngineError<E>> {
        checked_page_count_add::<E>(
            checked_page_count_add::<E>(
                self.page_offset,
                toc_index,
                "the TOC page number overflowed",
            )?,
            1,
            "the TOC page number overflowed",
        )
    }

    fn displayed_body_page<E>(&self, body_index: usize) -> Result<usize, EngineError<E>> {
        checked_page_count_add::<E>(
            checked_page_count_add::<E>(
                self.page_offset,
                checked_page_count_add::<E>(
                    self.toc_pages,
                    body_index,
                    "the body page number overflowed",
                )?,
                "the body page number overflowed",
            )?,
            1,
            "the body page number overflowed",
        )
    }

    fn total_pages<E>(&self) -> Result<usize, EngineError<E>> {
        checked_page_count_add::<E>(
            self.toc_pages,
            self.body_pages,
            "the total page count overflowed",
        )
    }
}

fn checked_page_count_add<E>(
    lhs: usize,
    rhs: usize,
    message: &'static str,
) -> Result<usize, EngineError<E>> {
    lhs.checked_add(rhs)
        .ok_or(EngineError::PageNumberOverflow(message))
}

/// Pick out the `h1` to `h6` from the body's pages and collect their page numbers and anchor names.
///
/// A heading with no `id` is given an automatic `__sgtoc_<serial>`, which is added to
/// `anchor_ids`.
fn collect_headings<'a>(
    dom: &Dom,
    pages: impl IntoIterator<Item = &'a [LaidOutBox]>,
    anchor_ids: &mut HashMap<NodeId, String>,
    serial_start: usize,
    document_index: u32,
) -> Vec<(NodeId, TocHeading)> {
    fn heading_level(dom: &Dom, node: NodeId) -> Option<u8> {
        let NodeData::Element { name, .. } = &dom.node(node).data else {
            return None;
        };
        match &*name.local {
            "h1" => Some(1),
            "h2" => Some(2),
            "h3" => Some(3),
            "h4" => Some(4),
            "h5" => Some(5),
            "h6" => Some(6),
            _ => None,
        }
    }

    fn text_of(dom: &Dom, node: NodeId, out: &mut String) {
        match &dom.node(node).data {
            NodeData::Text { contents } => out.push_str(contents),
            NodeData::Element { .. } => {
                for child in dom.children(node) {
                    text_of(dom, child, out);
                }
            }
            _ => {}
        }
    }

    fn walk(
        dom: &Dom,
        b: &LaidOutBox,
        page_index: usize,
        seen: &mut Vec<NodeId>,
        out: &mut Vec<(NodeId, u8, usize)>,
    ) {
        // A `::before`/`::after` box has no DOM node, and is no heading.
        if let Some(node) = b.node.filter(|node| node.pseudo_element_of().is_none()) {
            if let Some(level) = heading_level(dom, node) {
                if !seen.contains(&node) {
                    seen.push(node);
                    out.push((node, level, page_index));
                }
            }
        }
        // The children are walked with the same structure as `pdf::document::collect_link_areas`.
        match &b.content {
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                for child in children {
                    walk(dom, child, page_index, seen, out);
                }
            }
            LaidOutContent::Grid(grid) => {
                for child in grid.rows.iter().flat_map(|row| &row.items) {
                    walk(dom, child, page_index, seen, out);
                }
            }
            LaidOutContent::Table(table) => {
                if let Some(caption) = &table.caption {
                    walk(dom, caption, page_index, seen, out);
                }
                for row in &table.rows {
                    for cell in &row.cells {
                        walk(dom, cell, page_index, seen, out);
                    }
                }
            }
            LaidOutContent::Inline(lines) => {
                for line in lines {
                    for atomic in &line.atomics {
                        walk(dom, &atomic.content, page_index, seen, out);
                    }
                }
            }
            _ => {}
        }
    }

    let mut found: Vec<(NodeId, u8, usize)> = Vec::new();
    let mut seen: Vec<NodeId> = Vec::new();
    for (index, boxes) in pages.into_iter().enumerate() {
        for b in boxes {
            walk(dom, b, index, &mut seen, &mut found);
        }
    }

    found
        .into_iter()
        .enumerate()
        .map(|(i, (node, level, body_page))| {
            // A heading with no `id` is given an automatic one.
            let id = anchor_ids
                .entry(node)
                .or_insert_with(|| format!("__sgtoc_{}", serial_start + i));
            let anchor = id.clone();
            let mut title = String::new();
            text_of(dom, node, &mut title);
            (
                node,
                TocHeading {
                    level,
                    title: title.split_whitespace().collect::<Vec<_>>().join(" "),
                    body_page,
                    anchor,
                    document_index,
                },
            )
        })
        .collect()
}

/// Resolve the outline entry of every element under `root` with a `bookmark-level`: its label
/// from `bookmark-label` (the element's text, `content()`, by default) with the CSS white
/// space collapsed. An element whose label comes out empty gets no entry.
///
/// `display: none` subtrees are skipped, as are `<html>` and `<body>`, which have no box of
/// their own in streaming mode. Streaming calls this per top-level element, before its DOM is
/// released, so `next_order` (each entry's [`Bookmark::order`]) carries on across the calls.
fn collect_bookmarks(
    dom: &Dom,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    root: NodeId,
    next_order: &mut usize,
) -> HashMap<NodeId, Bookmark> {
    /// The text of `node` and its descendants, leaving out what `display: none` hides. A
    /// `<br>` and the edges of a block-level child are a space, as the lines they break are.
    fn text_of(
        dom: &Dom,
        styles: &HashMap<NodeId, Rc<ComputedStyle>>,
        node: NodeId,
        out: &mut String,
    ) {
        match &dom.node(node).data {
            NodeData::Text { contents } => out.push_str(contents),
            NodeData::Element { name, .. } => {
                let display = styles.get(&node).map(|s| s.display);
                if display == Some(Display::None) {
                    return;
                }
                let breaks = &*name.local == "br"
                    || !matches!(
                        display,
                        None | Some(Display::Inline | Display::InlineBlock | Display::InlineFlex)
                    );
                if breaks {
                    out.push(' ');
                }
                for child in dom.children(node) {
                    text_of(dom, styles, child, out);
                }
                if breaks {
                    out.push(' ');
                }
            }
            _ => {}
        }
    }

    fn visit(
        dom: &Dom,
        styles: &HashMap<NodeId, Rc<ComputedStyle>>,
        node: NodeId,
        next_order: &mut usize,
        out: &mut HashMap<NodeId, Bookmark>,
    ) {
        if let NodeData::Element { name, attrs, .. } = &dom.node(node).data {
            let Some(style) = styles.get(&node) else {
                return;
            };
            if style.display == Display::None {
                return;
            }
            if let (Some(level), false) = (
                style.bookmark_level,
                matches!(&*name.local, "html" | "body"),
            ) {
                let mut label = String::new();
                match &style.bookmark_label {
                    None => text_of(dom, styles, node, &mut label),
                    Some(parts) => {
                        for part in parts {
                            match part {
                                BookmarkLabelPart::String(s) => label.push_str(s),
                                BookmarkLabelPart::Text => text_of(dom, styles, node, &mut label),
                                BookmarkLabelPart::Attr(name) => {
                                    if let Some(attr) =
                                        attrs.iter().find(|a| &*a.name.local == name)
                                    {
                                        label.push_str(&attr.value);
                                    }
                                }
                            }
                        }
                    }
                }
                // Only CSS white space collapses; a no-break space is part of the label.
                let title = label
                    .split([' ', '\t', '\n', '\r', '\x0c'])
                    .filter(|word| !word.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !title.is_empty() {
                    out.insert(
                        node,
                        Bookmark {
                            level,
                            title,
                            open: style.bookmark_state == BookmarkState::Open,
                            order: *next_order,
                        },
                    );
                    *next_order += 1;
                }
            }
        }
        for child in dom.children(node) {
            visit(dom, styles, child, next_order, out);
        }
    }

    let mut bookmarks = HashMap::new();
    visit(dom, styles, root, next_order, &mut bookmarks);
    bookmarks
}

/// The laid-out pages of a cover or TOC, their style map and the factor of [`paginate_shrunk`].
/// Each is an independent document, so drawing it needs its own style map.
type StandalonePages = (
    Vec<crate::layout::Page>,
    HashMap<NodeId, Rc<ComputedStyle>>,
    f32,
);

/// Lay out an independent HTML document (a cover or TOC) into a list of pages, with the style
/// map that drawing them needs.
/// It fetches no remote resources and reads no local files.
fn render_standalone_document<E>(
    html: &str,
    fonts: &FontCollection,
    settings: &PageSettings,
    zoom: f32,
    smart_shrinking: bool,
    deadline: Option<std::time::Instant>,
) -> Result<StandalonePages, EngineError<E>> {
    let mut dom = crate::html::parse(html.as_bytes());
    let ua = user_agent_stylesheet();
    let author =
        extract_author_stylesheet(&dom, &overlay_fetcher(false), &DocumentImageCache::new());
    let styles = compute_styles(&dom, &ua, &author);
    let (pages, factor) = paginate_shrunk(
        &mut dom,
        &styles,
        settings,
        zoom,
        smart_shrinking,
        deadline,
        |dom, settings| paginate_document(dom, &styles, fonts, settings),
    )?;
    Ok((pages, styles, factor))
}

/// Rebuild the table of contents' pages until the page count converges.
#[allow(clippy::too_many_arguments)]
fn build_toc_pages<E>(
    headings: &[TocHeading],
    toc: &TocSettings,
    page_offset: usize,
    fonts: &FontCollection,
    settings: &PageSettings,
    zoom: f32,
    smart_shrinking: bool,
    deadline: Option<std::time::Instant>,
) -> Result<StandalonePages, EngineError<E>> {
    const MAX_ROUNDS: usize = 3;

    let mut toc_page_count = 1;
    let mut result: StandalonePages = (Vec::new(), HashMap::new(), 1.0);

    for round in 0..MAX_ROUNDS {
        let numbering = PageNumberPlan::new(0, toc_page_count, 0, page_offset)?;
        let numbered: Vec<TocHeading> = headings
            .iter()
            .map(|h| {
                Ok(TocHeading {
                    body_page: numbering.displayed_body_page(h.body_page)?,
                    ..h.clone()
                })
            })
            .collect::<Result<_, EngineError<E>>>()?;
        let html = (toc.build_html)(&numbered);

        let mut dom = crate::html::parse(html.as_bytes());
        let ua = user_agent_stylesheet();
        let author =
            extract_author_stylesheet(&dom, &overlay_fetcher(false), &DocumentImageCache::new());
        let styles = compute_styles(&dom, &ua, &author);
        let (pages, factor) = paginate_shrunk(
            &mut dom,
            &styles,
            settings,
            zoom,
            smart_shrinking,
            deadline,
            |dom, settings| paginate_document(dom, &styles, fonts, settings),
        )?;

        let converged = pages.len() == toc_page_count;
        toc_page_count = pages.len().max(1);
        result = (pages, styles, factor);
        if converged {
            return Ok(result);
        }
        if round + 1 == MAX_ROUNDS {
            eprintln!(
                "warning: the table of contents' page count did not converge (using the last result).\n  \
                 The page numbers in the table of contents may be off by one page"
            );
        }
    }
    Ok(result)
}

fn record_streaming_headings<S: Sink>(
    writer: &StreamingPdfWriter<S>,
    page: &crate::layout::Page,
    pending: &mut HashMap<NodeId, TocHeading>,
    headings: &mut Vec<TocHeading>,
) {
    fn walk(
        b: &LaidOutBox,
        body_page: usize,
        pending: &mut HashMap<NodeId, TocHeading>,
        headings: &mut Vec<TocHeading>,
    ) {
        if let Some(mut heading) = b.node.and_then(|node| pending.remove(&node)) {
            heading.body_page = body_page;
            headings.push(heading);
        }
        match &b.content {
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                for child in children {
                    walk(child, body_page, pending, headings);
                }
            }
            LaidOutContent::Grid(grid) => {
                for child in grid.rows.iter().flat_map(|row| &row.items) {
                    walk(child, body_page, pending, headings);
                }
            }
            LaidOutContent::Table(table) => {
                if let Some(caption) = &table.caption {
                    walk(caption, body_page, pending, headings);
                }
                for cell in table.rows.iter().flat_map(|row| &row.cells) {
                    walk(cell, body_page, pending, headings);
                }
            }
            LaidOutContent::Inline(lines) => {
                for atomic in lines.iter().flat_map(|line| &line.atomics) {
                    walk(&atomic.content, body_page, pending, headings);
                }
            }
            LaidOutContent::Image(_) => {}
        }
    }
    for b in &page.boxes {
        walk(b, writer.body_page_count(), pending, headings);
    }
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
fn ensure_default_font<E>(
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
fn warn_unresolved_font_families(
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

/// Replace tokens in the strings of the margin boxes' `content`.
fn replace_in_margin_boxes(rules: &mut [PageRule], replacements: &[(&str, &str)]) {
    let boxes = rules
        .iter_mut()
        .flat_map(|rule| rule.margin_boxes.values_mut());
    for declaration in boxes.flatten() {
        let PropertyDeclaration::Content(Some(parts)) = declaration else {
            continue;
        };
        for part in parts {
            if let ContentPart::String(text) = part {
                *text = replace_tokens(text, replacements);
            }
        }
    }
}

/// Return the `@page` rules of `EngineOptions::extra_page_css` placed before the author's rules.
///
/// `var()` inside `@page` is resolved against the custom properties of the root element
/// (`:root`), since a page has no element of its own.
fn page_rules_with_extra(
    extra_css: Option<&str>,
    author: &[PageRule],
    root_properties: &CustomProperties,
    placeholders: &HeaderFooterPlaceholders,
    values: &DocumentValues,
) -> Vec<PageRule> {
    let mut rules = extra_css
        .map(|css| crate::style::parse_stylesheet(css).page_rules)
        .unwrap_or_default();
    // The shared header and footer say what each document's are. The documents' own rules
    // are left as written.
    replace_in_margin_boxes(
        &mut rules,
        &[
            (&placeholders.title_token, &values.title),
            (&placeholders.doctitle_token, &values.doctitle),
            (&placeholders.webpage_token, &values.webpage),
        ],
    );
    rules.extend_from_slice(author);
    resolve_page_rule_variables(&rules, root_properties)
}

/// Concatenate the user-origin CSS after the UA stylesheet.
///
/// In the CSS cascade the user origin is "stronger than the UA, weaker than author CSS".
/// Placing it at the end of the UA sheet makes it win on source order within that origin
/// while still losing to author CSS, so this approximation gives the intended strength
/// (`!important` is unsupported, so there is no inversion to worry about either).
fn append_user_stylesheets(ua: &mut Stylesheet, user_css: &[String]) {
    for css in user_css {
        let sheet = crate::style::parse_stylesheet(css);
        ua.rules.extend(sheet.rules);
        ua.property_registrations
            .extend(sheet.property_registrations);
    }
}

/// The bulk post-processing after style computation (`--no-background` and `--minimum-font-size`).
fn apply_content_options(
    styles: &mut HashMap<NodeId, Rc<ComputedStyle>>,
    content: &ContentOptions,
) {
    for shared in styles.values_mut() {
        // It rewrites a shared style, so it is cloned only when it has to be.
        if !content.draw_backgrounds {
            let style = Rc::make_mut(shared);
            style.background_color = RgbaColor::TRANSPARENT;
            style.background_image = None;
        }
        if let Some(min) = content.minimum_font_size {
            if shared.font_size.0 < min {
                Rc::make_mut(shared).font_size.0 = min;
            }
        }
    }
}

/// The errors [`Engine`] returns. `E` is the error type of the [`Sink`].
#[derive(Debug)]
#[non_exhaustive]
pub enum EngineError<E> {
    /// The sink failed to write.
    Io(E),
    /// The document uses something [`Mode::Streaming`] cannot handle. The message names it
    /// and suggests an alternative.
    UnsupportedInStreamingMode(&'static str),
    /// A font given in [`EngineOptions`] could not be loaded, or no usable font was found
    /// at all (no explicit font and no system font).
    Font(String),
    /// The DOM nesting exceeded the limit (256 levels).
    ///
    /// Style computation, layout and drawing all recurse as deep as that, so without stopping
    /// here a stack overflow would take the whole process down.
    DepthLimitExceeded {
        /// The depth reached.
        depth: u32,
        /// The limit.
        limit: u32,
    },
    /// The number of nodes held exceeded the limit (500,000). In [`Mode::Streaming`] only
    /// the nodes not yet written count.
    ///
    /// Styles, the box tree and the layout result all pile up in proportion to the node
    /// count, so without stopping here memory would be exhausted.
    NodeLimitExceeded {
        /// The number of nodes held.
        nodes: usize,
        /// The limit.
        limit: usize,
    },
    /// Abandoned because [`EngineOptions::deadline`] passed.
    TimedOut,
    /// The page-number arithmetic overflowed.
    PageNumberOverflow(&'static str),
    /// Fetching an image, external CSS or the like failed under `--load-media-error-handling abort`.
    MediaLoad(String),
}

impl<E> From<E> for EngineError<E> {
    fn from(e: E) -> Self {
        Self::Io(e)
    }
}

impl<E: std::fmt::Display> std::fmt::Display for EngineError<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::UnsupportedInStreamingMode(msg) => write!(f, "{msg}"),
            Self::Font(msg) => write!(f, "{msg}"),
            Self::DepthLimitExceeded { depth, limit } => write!(
                f,
                "the HTML is nested too deeply (depth {depth}, limit {limit}).\n  \
                 Reduce the nesting, or check for a missing closing tag"
            ),
            Self::NodeLimitExceeded { nodes, limit } => write!(
                f,
                "the HTML has too many elements ({nodes} nodes, limit {limit}).\n  \
                 Split the document, or process it incrementally with --streaming"
            ),
            Self::TimedOut => write!(f, "the conversion exceeded the time limit"),
            Self::PageNumberOverflow(msg) => write!(f, "{msg}"),
            Self::MediaLoad(msg) => write!(f, "failed to fetch a resource: {msg}"),
        }
    }
}

impl<E: std::fmt::Debug + std::fmt::Display> std::error::Error for EngineError<E> {}

/// Check the depth and node count limits together.
///
/// It is a free function so it can be called both from `Engine`'s methods and from part-way
/// through `finish_batch`, which has no `self`.
fn check_document_limits<E>(depth: u32, nodes: usize) -> Result<(), EngineError<E>> {
    if depth > crate::html::MAX_ELEMENT_DEPTH {
        return Err(EngineError::DepthLimitExceeded {
            depth,
            limit: crate::html::MAX_ELEMENT_DEPTH,
        });
    }
    if nodes > crate::html::MAX_NODES {
        return Err(EngineError::NodeLimitExceeded {
            nodes,
            limit: crate::html::MAX_NODES,
        });
    }
    Ok(())
}

/// Return [`EngineError::TimedOut`] if `deadline` has passed.
fn check_deadline<E>(deadline: Option<std::time::Instant>) -> Result<(), EngineError<E>> {
    match deadline {
        Some(deadline) if std::time::Instant::now() >= deadline => Err(EngineError::TimedOut),
        _ => Ok(()),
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

/// The rendering engine: feed it HTML and it writes the PDF into a [`Sink`].
///
/// ```no_run
/// use sghtmltopdf::{Engine, EngineOptions, MemorySink};
///
/// let mut engine = Engine::new(EngineOptions::default(), MemorySink::new());
/// for chunk in [&b"<!DOCTYPE html><h1>Title</h1>"[..], b"<p>Body</p>"] {
///     engine.feed(chunk)?;
/// }
/// let pdf: Vec<u8> = engine.finish()?;
/// # Ok::<(), sghtmltopdf::EngineError<std::io::Error>>(())
/// ```
///
/// In [`Mode::Batch`] the PDF is written during [`finish`](Self::finish). In
/// [`Mode::Streaming`] each page is written into the sink as soon as its layout is final,
/// during [`feed`](Self::feed).
///
/// Rendering recurses as deep as the document, so run it on a thread with a large enough
/// stack, for example through [`with_render_stack`](crate::with_render_stack).
pub struct Engine<S: Sink> {
    options: EngineOptions,
    /// The parser of the current document.
    parser: StreamingParser,
    /// Kept until the writer is made with it, when the first document is laid out.
    sink: Option<S>,
    /// Under `Mode::Streaming`, the state of the current document.
    streaming: Option<StreamingState>,
    fonts: Option<Fonts>,
    pdf: Option<Pdf<S>>,
    /// What the header and footer HTML loads, shared by the documents of the PDF.
    overlay_cache: OverlayCache,
    /// The 0-based place of the current document among those of the PDF.
    document_index: u32,
    document: DocumentOptions,
    /// Whether the current document has been begun or fed.
    document_open: bool,
}

impl<S: Sink> Engine<S> {
    /// Create an engine that writes into `sink`. Nothing is read or written until the first
    /// [`feed`](Self::feed).
    pub fn new(options: EngineOptions, sink: S) -> Self {
        Self {
            options,
            parser: StreamingParser::new(),
            sink: Some(sink),
            streaming: None,
            fonts: None,
            pdf: None,
            overlay_cache: OverlayCache::default(),
            document_index: 0,
            document: DocumentOptions::default(),
            document_open: false,
        }
    }

    /// Start a document of a PDF of several (#173): what is fed from now on is its HTML.
    ///
    /// The document before, if one was begun or fed, is finished first: its pages are
    /// written and its memory freed, so only one is held at a time. The documents each start
    /// on a new page, and their page numbers and `counter(pages)` run across the PDF. CSS
    /// and `@page` are each document's own, as are `id`s and the `#id` links to them. The
    /// header and footer, the user style sheets and the cover are shared, and the PDF's
    /// title and language are those of the first document.
    ///
    /// `@page :first` matches the first page of each document after the first. The first
    /// document's is matched by its page number, as in a PDF of one document, so with
    /// `page_offset` set it has no `:first` page.
    ///
    /// Call it before feeding the first document too, to give that one its options. An error
    /// leaves the engine unusable, and fails the whole PDF.
    #[doc(hidden)]
    pub fn begin_document(
        &mut self,
        document: DocumentOptions,
    ) -> Result<(), EngineError<S::Error>> {
        if self.document_open {
            self.finish_document(false)?;
            self.parser = StreamingParser::new();
            self.document_index += 1;
        }
        self.document = document;
        self.document_open = true;
        Ok(())
    }

    /// Check that the nesting of what has been parsed stays within the limit.
    ///
    /// It is always passed before anything walks the DOM recursively. It is called on every
    /// `feed`, but costs nothing: the depth is just a read of a value already updated while
    /// the tree was built.
    ///
    /// It does not descend into layout, so it can only sit at convenient boundaries. It is
    /// called per chunk fed, per top-level element and per page written.
    fn check_deadline(&self) -> Result<(), EngineError<S::Error>> {
        check_deadline(self.options.deadline)
    }

    fn ensure_depth_within_limit(&self) -> Result<(), EngineError<S::Error>> {
        let dom = self.parser.dom();
        check_document_limits(dom.max_depth(), dom.node_count())
    }

    /// Feed one chunk of HTML bytes. May be called any number of times.
    ///
    /// Under `Mode::Streaming` it returns an error if a `<style>` tag after `<body>` is
    /// detected once fed. `Mode::Batch` does no such check, merely
    /// accumulating the DOM and doing no real work until `finish`. Under `Mode::Streaming`,
    /// the top-level elements directly under `<body>` that have become final are processed
    /// here.
    pub fn feed(&mut self, chunk: &[u8]) -> Result<(), EngineError<S::Error>> {
        self.document_open = true;
        self.parser.feed(chunk);
        // Check the accumulated depth before anything walks the DOM (including the
        // `find_base_href` below, which recurses). Parsing itself is arena-based and safe at any depth.
        self.ensure_depth_within_limit()?;
        self.check_deadline()?;
        if self.options.mode == Mode::Streaming && self.parser.has_late_css_source() {
            return Err(EngineError::UnsupportedInStreamingMode(
                "a <style>/<link rel=stylesheet> after <body> cannot be used in streaming mode\n  \
                 (it cannot be applied retroactively to pages already written).\n  \
                 To use them, drop --streaming",
            ));
        }

        if self.options.mode != Mode::Streaming {
            return Ok(());
        }

        self.ensure_streaming_state_initialized()?;
        if self.streaming.is_some() {
            let completed = self.parser.take_completed_top_level_children();
            for node in completed {
                self.process_top_level_element(node)?;
            }
        }
        Ok(())
    }

    /// Do all the remaining work and write to `sink`.
    ///
    /// Under `Mode::Batch` everything is processed at once, after the DOM is final. Under
    /// `Mode::Streaming`, every top-level element not yet processed (including the last one,
    /// which was being held back) is processed, and then `StreamingPdfWriter::finish` writes
    /// the font embedding, xref and trailer.
    pub fn finish(mut self) -> Result<S::Output, EngineError<S::Error>> {
        self.finish_document(true)?;
        self.finish_pdf()
    }

    /// Do what is left of the current document, writing its pages. `last` is whether no
    /// other follows it.
    fn finish_document(&mut self, last: bool) -> Result<(), EngineError<S::Error>> {
        if self.options.mode != Mode::Streaming {
            return self.render_batch_document(last);
        }
        self.finish_streaming_document(last)
    }

    /// The base directory of the current document.
    fn base_dir(&self) -> PathBuf {
        self.document
            .base_dir
            .as_deref()
            .or(self.options.base_dir.as_deref())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    }

    /// Lay the current document out and write its pages, with the cover and the table of
    /// contents before those of the first.
    fn render_batch_document(&mut self, last: bool) -> Result<(), EngineError<S::Error>> {
        let base_dir = self.base_dir();
        let mut dom = std::mem::take(&mut self.parser).finish();
        let options = &self.options;
        // `parser.finish()` can add nodes while closing unclosed tags, so it is checked here
        // as well as on `feed` (the recursive DOM walk starts right after this).
        check_deadline(options.deadline)?;
        check_document_limits(dom.max_depth(), dom.node_count())?;
        // With other documents the total is not known yet, and what needs it is drawn at
        // the end.
        let several = !last || self.document_index > 0;
        let scope = DestinationScope::new(self.document_index);

        let mut ua = user_agent_stylesheet();
        append_user_stylesheets(&mut ua, &options.content.user_stylesheets);
        let base_href = find_base_href(&dom).or_else(|| options.base_href.clone());
        let css_fetcher = ImageFetcher::new(base_dir.clone(), options.allow_remote_assets)
            .with_base_href(base_href.clone())
            .with_local_access(
                options.local_access.allow,
                options.local_access.allowed_dirs.clone(),
            );
        let css_cache = DocumentImageCache::new();
        let author = extract_author_stylesheet(&dom, &css_fetcher, &css_cache);
        let mut styles = compute_styles(&dom, &ua, &author);
        apply_content_options(&mut styles, &options.content);
        // The candidate destinations for `<a href="#id">`.
        let mut anchor_ids: HashMap<NodeId, String> =
            collect_anchor_targets(&dom).into_iter().collect();
        let root_properties = root_custom_properties(&dom, &ua, &author);
        let title = find_document_title(&dom).unwrap_or_default();
        let values = DocumentValues {
            doctitle: match &self.pdf {
                Some(pdf) => pdf.first.values.doctitle.clone(),
                None => pdf_title(&options.output, &title),
            },
            title,
            webpage: self.document.webpage.clone().unwrap_or_default(),
        };
        let placeholders = &options.header_footer_html.placeholders;
        let page_rules = page_rules_with_extra(
            options.extra_page_css.as_deref(),
            &author.page_rules,
            &root_properties,
            placeholders,
            &values,
        );
        let page_settings = apply_page_rule_settings_override(options.settings, &page_rules);

        let Fonts {
            system: system_fonts,
            collection: fonts,
        } = fonts_for_document(&mut self.fonts, options)?;
        let body_font_error =
            load_new_font_faces(&author.font_faces, &css_fetcher, system_fonts, fonts);
        load_missing_system_fonts(fonts, &styles, system_fonts);
        // Top up from character coverage the characters a family name gives no clue about
        // (Japanese with no `font-family`, say). It need not come before `ensure_default_font`,
        // but getting the document's own fonts in place before adding the default keeps the
        // order of the faces easier to read.
        load_fonts_for_uncovered_chars(fonts, &dom, &styles, system_fonts);
        ensure_default_font(fonts, system_fonts)?;
        // After the document's own faces, so those win over the header's and footer's of
        // the same family, and for each document, so they are in its view.
        let overlay_font_error = load_overlay_font_faces(
            &options.header_footer_html,
            options.allow_remote_assets,
            system_fonts,
            &self.overlay_cache.stylesheets,
            fonts,
        );
        // Warn if any character remains undrawable even after topping up.
        warn_uncovered_chars(fonts, &dom, &styles, &mut HashSet::new());
        let fonts = &*fonts;

        let tag_roles = if options.output.tagged {
            collect_tag_roles(&dom)
        } else {
            HashMap::new()
        };

        let image_cache = ImageAssetCache::with_fetcher(
            ImageFetcher::new(base_dir, options.allow_remote_assets)
                .with_base_href(base_href.clone())
                .with_local_access(
                    options.local_access.allow,
                    options.local_access.allowed_dirs.clone(),
                ),
        )
        // `<text>` inside an SVG is drawn with the document's fonts. Topping the fonts up
        // (`load_missing_system_fonts` and friends) is already done before this point.
        .with_svg_fonts(SvgFontDb::from_collection(fonts));
        // A `background-image` is draw-time-only information that does not affect layout
        // sizing, so it can be built once from the whole document's `styles`, independently
        // of `resolve_images` (box tree construction).
        let background_images = if options.content.load_images {
            resolve_background_images(&styles, &image_cache)
        } else {
            HashMap::new()
        };

        // `Mode::Batch` settles every page, overlays the absolute positioning and then writes
        // them in order. Duplicating `fixed` onto every page and resolving an `absolute`'s
        // ancestor page both require every page to be settled, so this is used rather than
        // `paginate_document_streaming` (which frees incrementally).
        //
        // For the cover and TOC, the body's pages are settled before the writer is created,
        // because the `id`s assigned automatically to headings have to be given to the writer.
        let (pages, factor) = paginate_shrunk(
            &mut dom,
            &styles,
            &page_settings,
            options.output.zoom,
            options.smart_shrinking,
            options.deadline,
            |dom, settings| {
                paginate_document_with_absolutes(dom, &styles, fonts, settings, &image_cache)
            },
        )?;

        let pages_before = self
            .pdf
            .as_ref()
            .map_or(0, |pdf| pdf.writer.body_page_count());
        // A table of contents over several documents is only complete after the last, so it
        // is written then, as under `Mode::Streaming`.
        let toc_at_end = options.toc.enabled && several;

        // Collecting the headings for the table of contents. A heading with no `id` is given
        // an automatic `id`, which is added to `anchor_ids`.
        let headings: Vec<TocHeading> = if options.toc.enabled {
            collect_headings(
                &dom,
                pages.iter().map(|page| page.boxes.as_slice()),
                &mut anchor_ids,
                0,
                scope.index(),
            )
            .into_iter()
            .map(|(_, mut heading)| {
                heading.body_page += pages_before;
                heading
            })
            .collect()
        } else {
            Vec::new()
        };

        // What this document's own `@page` rules, `<base href>`, fonts and titles say, for
        // pages made `factor` times larger.
        let setup = |factor: f32| {
            Rc::new(DocumentSetup {
                settings: scaled_page_settings(&page_settings, factor),
                unshrunk: page_settings,
                scale: options.output.scale / factor,
                page_rules: page_rules.clone(),
                base_href: base_href.clone(),
                fonts: fonts.view(),
                values: values.clone(),
            })
        };
        let document = setup(factor);

        // The cover page is assembled first, as an independent document.
        let first_document = self.pdf.is_none();
        // The cover and the TOC are written with the first document's setup, as pages of the
        // PDF rather than of that document, each with a factor of its own.
        let front_setup = first_document
            .then(|| front_setup(&setup(1.0), options, &author.page_rules, &root_properties));
        let (cover_pages, cover_styles, cover_factor) = match &options.cover_html {
            Some(html) if first_document => render_standalone_document(
                html,
                fonts,
                &page_settings,
                options.output.zoom,
                options.smart_shrinking,
                options.deadline,
            )?,
            _ => (Vec::new(), HashMap::new(), 1.0),
        };

        // The table of contents shifts the body's page numbers by its own page count, so it
        // is rebuilt up to three times until the page count converges.
        let (toc_pages, toc_styles, toc_factor) = if options.toc.enabled && !toc_at_end {
            build_toc_pages(
                &headings,
                &options.toc,
                options.page_offset,
                fonts,
                &page_settings,
                options.output.zoom,
                options.smart_shrinking,
                options.deadline,
            )?
        } else {
            (Vec::new(), HashMap::new(), 1.0)
        };

        let numbering = PageNumberPlan::new(
            cover_pages.len(),
            toc_pages.len(),
            checked_page_count_add(pages_before, pages.len(), "the total page count overflowed")?,
            options.page_offset,
        )?;

        // `counter(pages)` and HTML header/footer totals exclude the cover
        // and include the TOC and body pages.
        let total_pages = if !several
            && (rules_use_page_count(&page_rules) || options.header_footer_html.uses_total_pages())
        {
            Some(numbering.total_pages()?)
        } else {
            None
        };

        // The tag roles of the first document are given to the writer as it is made.
        let tag_roles = if first_document {
            let mut output = options.output.clone();
            output
                .metadata
                .fill_title_from_document(find_document_title(&dom));
            output
                .metadata
                .fill_language_from_document(find_document_language(&dom));
            let sink = self
                .sink
                .take()
                .expect("the sink is held until the writer is made");
            let mut writer = StreamingPdfWriter::with_options(
                fonts,
                page_settings,
                sink,
                page_rules.clone(),
                LinkSettings {
                    // Each document brings its own anchors (`begin_document`, below).
                    anchor_names: HashMap::new(),
                    base_href: base_href.clone(),
                    external: options.content.external_links,
                    internal: options.content.internal_links,
                    keep_relative: options.content.keep_relative_links,
                    bookmarks: HashMap::new(),
                },
                output,
                tag_roles,
            )
            .map_err(EngineError::Io)?;
            // With the TOC at the end, every body page number moves by its length.
            writer.defer_page_overlays(
                toc_at_end || (several && options.header_footer_html.uses_total_pages()),
            );

            // The write order is cover, then TOC, then body. Page numbers do not count the
            // cover and start from `1 + --page-offset` at the TOC.
            let empty_images: HashMap<NodeId, Rc<PreparedImage>> = HashMap::new();

            // The cover and the TOC are separate documents with no anchors of their own that
            // anything links to, and whose `NodeId`s would collide with the body's. They are
            // in the first scope, as they always were: their `#id` links go to the first
            // document's destinations.
            let front_setup = front_setup.expect("made for the first document");
            writer.begin_document(
                DestinationScope::FIRST,
                shrunk_setup(&front_setup, cover_factor),
                HashMap::new(),
                None,
            );
            for page in &cover_pages {
                // A page with no number: no margin boxes and no header/footer.
                writer.set_next_page_role(PageRole::Cover);
                writer.set_next_page_number(None);
                writer
                    .write_page(page, &cover_styles, &empty_images, fonts, total_pages)
                    .map_err(EngineError::Io)?;
            }

            writer.begin_document(
                DestinationScope::FIRST,
                shrunk_setup(&front_setup, toc_factor),
                HashMap::new(),
                None,
            );
            for (index, page) in toc_pages.iter().enumerate() {
                let number = numbering.displayed_toc_page(index)?;
                if !writer.defers_page_overlays() {
                    let count = toc_pages.len();
                    writer.set_page_overlays(checked_page_overlays(
                        options,
                        fonts,
                        &front_setup.unshrunk,
                        &toc_page_values(number, total_pages, index, count, &front_setup),
                        &mut self.overlay_cache,
                    )?);
                }
                writer.set_next_page_role(PageRole::Toc);
                writer.set_next_page_number(Some(number));
                writer
                    .write_page(page, &toc_styles, &empty_images, fonts, total_pages)
                    .map_err(EngineError::Io)?;
            }
            self.pdf = Some(Pdf::new(writer, front_setup));
            None
        } else {
            Some(tag_roles)
        };

        let pdf = self.pdf.as_mut().expect("made for the first document");
        if self.document_index > 0 {
            pdf.later_fonts.push(document.fonts.clone());
        }
        if toc_at_end {
            pdf.headings.extend(headings);
        }
        // The cover and the TOC are separate documents whose `NodeId`s would collide with the
        // body's, so the body's bookmarks are registered only after them.
        let values = document.values.clone();
        pdf.writer
            .begin_document(scope, document, anchor_ids, tag_roles);
        pdf.writer.add_bookmarks(collect_bookmarks(
            &dom,
            &styles,
            dom.document(),
            &mut pdf.bookmark_count,
        ));

        for (index, page) in pages.iter().enumerate() {
            check_deadline(options.deadline)?;
            let page_number = numbering.displayed_body_page(pages_before + index)?;
            if !options.header_footer_html.is_empty() && !pdf.writer.defers_page_overlays() {
                let overlays = build_page_overlays(
                    &options.header_footer_html,
                    fonts,
                    &page_settings,
                    &PageValues {
                        number: page_number,
                        total: total_pages,
                        at: DocumentPage {
                            starts: false,
                            number: index + 1,
                            count: Some(pages.len()),
                        },
                        document: &values,
                    },
                    options.allow_remote_assets,
                    &mut self.overlay_cache,
                    options.content.load_images,
                    options.output.zoom,
                    options.smart_shrinking,
                    options.deadline,
                )?;
                if options.content.abort_on_media_error {
                    if let Some(err) = self.overlay_cache.had_errors() {
                        return Err(EngineError::MediaLoad(err));
                    }
                }
                pdf.writer.set_page_overlays(overlays);
            }
            pdf.writer.set_next_page_role(PageRole::Body);
            pdf.writer.set_next_page_number(Some(page_number));
            pdf.writer
                .write_page(page, &styles, &background_images, fonts, total_pages)
                .map_err(EngineError::Io)?;
        }

        if options.content.abort_on_media_error {
            if let Some(err) = image_cache
                .had_errors()
                .or_else(|| css_cache.had_errors())
                .or(body_font_error)
                .or(overlay_font_error)
            {
                return Err(EngineError::MediaLoad(err));
            }
        }
        Ok(())
    }

    /// Write what comes after the documents' pages: under `Mode::Streaming` the table of
    /// contents, then what waited for the total, and the fonts, xref and trailer.
    fn finish_pdf(mut self) -> Result<S::Output, EngineError<S::Error>> {
        let (Some(mut pdf), Some(fonts)) = (self.pdf.take(), self.fonts.as_mut()) else {
            // Under `Mode::Streaming`, `<body>` never appeared (an empty document, invalid
            // input and so on). It is treated as an empty sink (not a zero-page PDF, but
            // finished with nothing written).
            let sink = self
                .sink
                .take()
                .expect("with no writer made, the sink should still be held");
            return sink.finish().map_err(EngineError::Io);
        };
        let fonts = &mut fonts.collection;

        // The TOC pages are written after the body, but the page tree lists them before it.
        // The TOC of a single batch document is already written.
        if self.options.toc.enabled
            && (self.options.mode == Mode::Streaming || self.document_index > 0)
        {
            check_deadline(self.options.deadline)?;
            fonts.use_view(&pdf.first.fonts);
            for later in &pdf.later_fonts {
                fonts.show_view(later);
            }
            // Over several documents the same `id` can be in more than one, so a link names its
            // heading's destination in full.
            let several = self.document_index > 0;
            let headings: Vec<TocHeading> = if several {
                pdf.headings
                    .iter()
                    .map(|heading| TocHeading {
                        anchor: DestinationScope::new(heading.document_index)
                            .destination_name(&heading.anchor),
                        ..heading.clone()
                    })
                    .collect()
            } else {
                std::mem::take(&mut pdf.headings)
            };
            pdf.writer.name_toc_destinations(several);
            let (toc_pages, toc_styles, toc_factor) = build_toc_pages(
                &headings,
                &self.options.toc,
                self.options.page_offset,
                fonts,
                &pdf.first.unshrunk,
                self.options.output.zoom,
                self.options.smart_shrinking,
                self.options.deadline,
            )?;
            let numbering = PageNumberPlan::new(
                0,
                toc_pages.len(),
                pdf.writer.body_page_count(),
                self.options.page_offset,
            )?;
            if pdf.writer.body_page_count() > 0 {
                numbering.displayed_body_page::<S::Error>(pdf.writer.body_page_count() - 1)?;
            }
            pdf.writer
                .shift_deferred_page_numbers(toc_pages.len())
                .ok_or(EngineError::PageNumberOverflow(
                    "the body page number overflowed",
                ))?;
            pdf.writer.defer_page_overlays(false);
            // The TOC is a separate document whose `NodeId`s must not alias the body's anchors
            // or bookmarks. Like the cover, it is in the first scope. Its pages are the first
            // document's, but its fonts are those just put together.
            let front = DocumentSetup {
                fonts: fonts.view(),
                ..(*pdf.first).clone()
            };
            let setup = shrunk_setup(&front, toc_factor);
            pdf.writer.begin_document(
                DestinationScope::FIRST,
                Rc::clone(&setup),
                HashMap::new(),
                None,
            );
            let total = numbering.total_pages()?;
            for (index, page) in toc_pages.iter().enumerate() {
                check_deadline(self.options.deadline)?;
                let number = numbering.displayed_toc_page(index)?;
                let count = toc_pages.len();
                pdf.writer.set_page_overlays(checked_page_overlays(
                    &self.options,
                    fonts,
                    &setup.unshrunk,
                    &toc_page_values(number, Some(total), index, count, &setup),
                    &mut self.overlay_cache,
                )?);
                pdf.writer.set_next_page_role(PageRole::Toc);
                pdf.writer.set_next_page_number(Some(number));
                pdf.writer
                    .write_page(page, &toc_styles, &HashMap::new(), fonts, Some(total))
                    .map_err(EngineError::Io)?;
            }
        }

        let options = &self.options;
        let overlay_cache = &mut self.overlay_cache;
        pdf.writer
            .write_deferred_decorations(fonts, |fonts, page| {
                check_deadline(options.deadline)?;
                if !page.overlays {
                    return Ok(Vec::new());
                }
                let overlays = build_page_overlays(
                    &options.header_footer_html,
                    fonts,
                    &page.document.unshrunk,
                    &PageValues {
                        number: page.page_number,
                        total: Some(page.total_pages),
                        at: page.at,
                        document: &page.document.values,
                    },
                    options.allow_remote_assets,
                    overlay_cache,
                    options.content.load_images,
                    options.output.zoom,
                    options.smart_shrinking,
                    options.deadline,
                )?;
                if options.content.abort_on_media_error {
                    if let Some(err) = overlay_cache.had_errors() {
                        return Err(EngineError::MediaLoad(err));
                    }
                }
                Ok(overlays)
            })?;
        pdf.writer.finish(fonts).map_err(EngineError::Io)
    }
}

/// The least factor by which smart shrinking widens the page: WebKit's minimum shrink factor
/// for printing, which wkhtmltopdf uses.
const SMART_SHRINKING_MIN_FACTOR: f32 = 1.25;
/// The greatest factor by which smart shrinking widens the page: WebKit's maximum shrink factor
/// for printing.
const SMART_SHRINKING_MAX_FACTOR: f32 = 2.0;
/// The tolerance (px) used when deciding whether the content is wider than the page area, so that
/// a rounding error does not cost a second layout.
const SMART_SHRINKING_EPSILON: f32 = 0.01;

/// Lay `dom` out on pages with `paginate`, and return them with the factor the page and its
/// margins were made larger by: `1 / zoom` without `smart_shrinking`. `deadline` is checked
/// before each layout.
///
/// As in wkhtmltopdf, `--zoom` changes the size of the content and keeps the paper and the
/// margins: a page made `1 / zoom` times larger is drawn at `zoom` times the scale.
///
/// Smart shrinking lays the document out as wkhtmltopdf does (WebKit's printing): always on a
/// page at least 1.25 times wider, drawn smaller to keep the paper size, then once more on a
/// page as wide as its content when that is wider, at most twice as wide in all, whatever
/// `--zoom`. Content that is still wider, such as a box wider than the page area, is cut:
/// measuring again would shrink it on every pass.
fn paginate_shrunk<E>(
    dom: &mut Dom,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    settings: &PageSettings,
    zoom: f32,
    smart_shrinking: bool,
    deadline: Option<std::time::Instant>,
    paginate: impl Fn(&mut Dom, &PageSettings) -> Vec<Page>,
) -> Result<(Vec<Page>, f32), EngineError<E>> {
    check_deadline(deadline)?;
    if !smart_shrinking {
        let factor = 1.0 / zoom;
        let pages = paginate(dom, &scaled_page_settings(settings, factor));
        return Ok((pages, factor));
    }
    let factor = SMART_SHRINKING_MIN_FACTOR / zoom;
    let larger = scaled_page_settings(settings, factor);
    let pages = paginate(dom, &larger);
    let right_edge = content_right_edge(dom, &pages, styles);
    let overflow = right_edge / larger.content_width();
    if overflow <= 1.0 || right_edge <= larger.content_width() + SMART_SHRINKING_EPSILON {
        return Ok((pages, factor));
    }
    // The first layout's pages are let go of before the second one is made, so the two are
    // never held at once.
    drop(pages);
    check_deadline(deadline)?;
    let factor = (SMART_SHRINKING_MIN_FACTOR * overflow).min(SMART_SHRINKING_MAX_FACTOR) / zoom;
    let pages = paginate(dom, &scaled_page_settings(settings, factor));
    Ok((pages, factor))
}

/// The right edge of the laid-out content furthest to the right on any page, relative to the
/// left edge of the page area: boxes, table cells, grid and flex items, the inline-blocks and
/// images of lines, and the text of lines, which can run past their box (`white-space: nowrap`,
/// an unbreakable word). What a box with `overflow` other than `visible` clips is not drawn
/// past it, so only that box counts. The root element's `overflow` applies to the viewport, and
/// so does the body's when the root's is `visible` (CSS Overflow 3, section 3.3): printing does
/// not clip the viewport. A fixed box does not count.
fn content_right_edge(
    dom: &Dom,
    pages: &[Page],
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
) -> f32 {
    fn walk(
        dom: &Dom,
        b: &LaidOutBox,
        styles: &HashMap<NodeId, Rc<ComputedStyle>>,
        edge: &mut f32,
    ) {
        let style = b.node.and_then(|node| styles.get(&node));
        // A fixed box is placed against each page, not in the flow, so it does not count, as in
        // wkhtmltopdf.
        if style.is_some_and(|style| style.position == Position::Fixed) {
            return;
        }
        let border_box = b.layout.border_box();
        if border_box.width > 0.0 {
            *edge = edge.max(border_box.x + border_box.width);
        }
        let applies_to_viewport = b
            .node
            .filter(|node| node.pseudo_element_of().is_none())
            .is_some_and(|node| match &dom.node(node).data {
                NodeData::Element { name, .. } if &*name.local == "html" => true,
                NodeData::Element { name, .. } if &*name.local == "body" => dom
                    .parent(node)
                    .and_then(|root| styles.get(&root))
                    .is_none_or(|root| !root.overflow.clips()),
                _ => false,
            });
        if style.is_some_and(|style| style.overflow.clips()) && !applies_to_viewport {
            return;
        }
        match &b.content {
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                for child in children {
                    walk(dom, child, styles, edge);
                }
            }
            LaidOutContent::Grid(grid) => {
                for item in grid.rows.iter().flat_map(|row| &row.items) {
                    walk(dom, item, styles, edge);
                }
            }
            LaidOutContent::Table(table) => {
                if let Some(caption) = &table.caption {
                    walk(dom, caption, styles, edge);
                }
                for row in &table.rows {
                    for cell in &row.cells {
                        walk(dom, cell, styles, edge);
                    }
                }
            }
            LaidOutContent::Inline(lines) => {
                for line in lines {
                    for run in &line.runs {
                        *edge = edge.max(line.rect.x + run.x_offset + run.width);
                    }
                    for atomic in &line.atomics {
                        walk(dom, &atomic.content, styles, edge);
                    }
                }
            }
            LaidOutContent::Image(_) => {}
        }
    }

    let mut edge = 0.0;
    for page in pages {
        for b in &page.boxes {
            walk(dom, b, styles, &mut edge);
        }
    }
    edge
}

/// `settings` with the page and its margins `factor` times larger, so that drawn at `1 / factor`
/// of the scale the page keeps its paper size.
fn scaled_page_settings(settings: &PageSettings, factor: f32) -> PageSettings {
    let mut scaled = *settings;
    scaled.size.width *= factor;
    scaled.size.height *= factor;
    scaled.margin = EdgeSizes {
        top: settings.margin.top * factor,
        right: settings.margin.right * factor,
        bottom: settings.margin.bottom * factor,
        left: settings.margin.left * factor,
    };
    scaled
}

/// Return the `PageSettings` with the `size`/`margin` declarations of the `@page` rules
/// (unconditional `@page{}` rules only) applied to `base` (the CLI options or the defaults).
/// `:first`/`:left`/`:right` are used only to vary the margin boxes (the header/footer
/// content), so only the unconditional rules matter here (the `size_px`/`margin_*` that
/// `resolve_page_rules` returns are unaffected by either value of `is_first`/`is_left`).
fn apply_page_rule_settings_override(base: PageSettings, page_rules: &[PageRule]) -> PageSettings {
    let resolved = resolve_page_rules(page_rules, false, false);
    let mut settings = base;
    if let Some((width, height)) = resolved.size_px {
        settings.size.width = width;
        settings.size.height = height;
    }
    let resolve_edge = |value: Option<LengthPercentageOrAuto>, base: f32, basis: f32| match value {
        None | Some(LengthPercentageOrAuto::Auto) => base,
        Some(LengthPercentageOrAuto::LengthPercentage(lp)) => match lp {
            crate::style::LengthPercentage::Length(px) => px,
            crate::style::LengthPercentage::Percentage(p) => basis * p,
            crate::style::LengthPercentage::Calc { px, percent } => px + basis * percent,
        },
    };
    settings.margin.top = resolve_edge(
        resolved.margin_top,
        settings.margin.top,
        settings.size.height,
    );
    settings.margin.bottom = resolve_edge(
        resolved.margin_bottom,
        settings.margin.bottom,
        settings.size.height,
    );
    settings.margin.left = resolve_edge(
        resolved.margin_left,
        settings.margin.left,
        settings.size.width,
    );
    settings.margin.right = resolve_edge(
        resolved.margin_right,
        settings.margin.right,
        settings.size.width,
    );
    settings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::img::ImgSrc;
    use crate::layout::paginate_document;
    use crate::pdf::{anchor_destination_name, write_document};
    use crate::sink::MemorySink;

    const DEJAVU_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

    fn font_spec() -> FontSpec {
        FontSpec {
            path: PathBuf::from(DEJAVU_PATH),
            index: 0,
        }
    }

    fn count_occurrences(haystack: &[u8], needle: &[u8]) -> usize {
        haystack
            .windows(needle.len())
            .filter(|w| *w == needle)
            .count()
    }

    /// A helper letting the expected `/MediaBox` be written in CSS px.
    fn media_box(width_px: f32, height_px: f32) -> String {
        format!(
            "/MediaBox [0 0 {} {}]",
            width_px * crate::pdf::DEFAULT_SCALE,
            height_px * crate::pdf::DEFAULT_SCALE
        )
    }

    /// Return every `stream` to `endstream` region in the PDF bytes, inflated and
    /// concatenated. Each stream's `/Length N` is parsed and exactly `N` bytes are taken from
    /// just after `stream\n` (the identically named helper in `core/src/pdf/document.rs`
    /// naively searches for the string `\nendstream`, so a chance occurrence of those bytes
    /// inside an embedded font binary cuts in the wrong place and loses the streams that
    /// follow. That really was observed making `sanity check: batched output should draw
    /// strokes` fail spuriously, hence the exact `/Length`-based implementation here).
    fn decompressed_stream_bytes(pdf_bytes: &[u8]) -> Vec<u8> {
        fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
            haystack.windows(needle.len()).position(|w| w == needle)
        }

        let mut out = Vec::new();
        let mut i = 0;
        // The trailing whitespace distinguishes it from `/Length1` (the font's original size).
        while let Some(pos) = find_subslice(&pdf_bytes[i..], b"/Length ") {
            let len_start = i + pos + b"/Length ".len();
            let mut len_end = len_start;
            while len_end < pdf_bytes.len() && pdf_bytes[len_end].is_ascii_digit() {
                len_end += 1;
            }
            let Some(length) = std::str::from_utf8(&pdf_bytes[len_start..len_end])
                .ok()
                .and_then(|s| s.parse::<usize>().ok())
            else {
                i = len_end.max(i + pos + 1);
                continue;
            };
            let Some(stream_rel) = find_subslice(&pdf_bytes[len_end..], b"stream\n") else {
                break;
            };
            let data_start = len_end + stream_rel + b"stream\n".len();
            let data_end = data_start + length;
            if data_end > pdf_bytes.len() {
                i = len_end;
                continue;
            }
            let raw = &pdf_bytes[data_start..data_end];

            let mut decoder = flate2::read::ZlibDecoder::new(raw);
            let mut decompressed = Vec::new();
            if std::io::Read::read_to_end(&mut decoder, &mut decompressed).is_ok() {
                out.extend_from_slice(&decompressed);
            } else {
                out.extend_from_slice(raw);
            }
            out.push(b'\n');

            i = data_end;
        }
        out
    }

    #[test]
    fn a_footer_may_draw_over_the_content_area_but_not_over_the_header_margin() {
        let settings = PageSettings::default();
        let (header_area, header_clip) = overlay_area(&settings, true);
        assert!((header_area.content_height() - settings.margin.top).abs() < 0.01);
        assert_eq!(
            (header_clip.y, header_clip.height),
            (0.0, settings.margin.top)
        );

        // The footer is laid out in the bottom margin only...
        let (footer_area, footer_clip) = overlay_area(&settings, false);
        assert!((footer_area.content_height() - settings.margin.bottom).abs() < 0.01);
        // ...but is clipped to everything below the header's margin.
        assert_eq!(footer_clip.y, settings.margin.top);
        assert!((footer_clip.y + footer_clip.height - settings.size.height).abs() < 0.01);
        assert_eq!(footer_clip.width, settings.content_width());
    }

    #[test]
    fn engine_produces_a_valid_pdf_from_a_single_feed() {
        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(b"<p>Hello, world!</p>").unwrap();
        let bytes = engine.finish().unwrap();

        assert!(bytes.starts_with(b"%PDF-"));
        assert!(count_occurrences(&bytes, b"%%EOF") > 0);
        assert!(count_occurrences(&bytes, b"/MediaBox") > 0);
    }

    #[test]
    fn the_toc_skips_the_boxes_of_pseudo_elements() {
        // A block-level `::before` is a box with no DOM node of its own, next to the heading's.
        let mut options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        options.toc.enabled = true;
        let mut engine = Engine::new(options, MemorySink::new());
        engine
            .feed(b"<style>h1::before { content: '#'; display: block }</style><h1>Title</h1>")
            .unwrap();
        let bytes = engine.finish().unwrap();

        assert!(bytes.starts_with(b"%PDF-"));
    }

    #[test]
    fn engine_produces_a_valid_pdf_from_multiple_feeds() {
        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(b"<p>Hello").unwrap();
        engine.feed(b", ").unwrap();
        engine.feed(b"world!</p>").unwrap();
        let bytes = engine.finish().unwrap();

        assert!(bytes.starts_with(b"%PDF-"));
    }

    #[test]
    fn streaming_mode_matches_batch_mode_for_a_decorated_wrapper_spanning_pages() {
        // The case of a single top-level element (a wrapper with a background colour and
        // borders) spanning several pages. `process_top_level_element` is called only once, so
        // several pages are flushed within a single `push_item` call. Whether the `styles`
        // release logic (`collect_completed_subtree_roots`) wrongly removed the wrapper's own
        // `ComputedStyle` while it was still needed may not be detectable from the page count
        // alone, because `render_box` silently falls back to `ComputedStyle::default()` when
        // `styles.get` fails (`core/src/pdf/document.rs`). So the output bytes themselves are
        // compared against the batch API.

        let mut html_src = String::from(r#"<div class="wrapper">"#);
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");

        let author_css = ".wrapper { border: 2px solid black; padding: 5px; margin: 0; } \
             .item { height: 100px; margin: 0; }";
        let settings = PageSettings::default();

        let dom = crate::html::parse(html_src.as_bytes());
        let ua = user_agent_stylesheet();
        let author = crate::style::parse_stylesheet(author_css);
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = FontCollection::new(vec![Font::load(DEJAVU_PATH).unwrap()]);
        let batched_pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert!(batched_pages.len() > 1, "expected multiple pages");
        let batched_bytes = write_document(
            &batched_pages,
            &styles,
            &HashMap::new(),
            &fonts,
            &settings,
            MemorySink::new(),
        )
        .unwrap();

        let html_with_style = format!("<style>{author_css}</style>{html_src}");
        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            settings,
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html_with_style.as_bytes()).unwrap();
        let streamed_bytes = engine.finish().unwrap();

        assert_eq!(
            count_occurrences(&streamed_bytes, b"/MediaBox"),
            count_occurrences(&batched_bytes, b"/MediaBox"),
        );
        // The drawing content (the number of `closepath` plus `fill` used for border drawing)
        // should match too. If the wrapper's `ComputedStyle` were lost from `styles` too
        // early, the decoration (border) drawing commands would be missing and this count
        // would change. The content stream is `/FlateDecode` compressed, so searching the
        // compressed `bytes` as a string is meaningless and it has to be inflated first (as
        // `solid_border_fills_a_mitered_quad_per_side` shows, a single-colour border is drawn
        // as a per-edge fill path rather than a stroke, hence counting `h\nf\n`).

        let streamed_stream = decompressed_stream_bytes(&streamed_bytes);
        let batched_stream = decompressed_stream_bytes(&batched_bytes);
        let streamed_fills = count_occurrences(&streamed_stream, b"h\nf\n");
        let batched_fills = count_occurrences(&batched_stream, b"h\nf\n");
        assert!(
            batched_fills > 0,
            "sanity check: batched output should draw border fill paths"
        );
        assert_eq!(
            streamed_fills, batched_fills,
            "border fill path count should match (border rendering should be identical)"
        );
    }

    #[test]
    fn engine_output_matches_the_batch_api_page_count() {
        let mut html_src = String::from("<style>.item { height: 100px; margin: 0; }</style><div>");
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");

        let settings = PageSettings::default();

        // Through the existing batch API.
        let dom = crate::html::parse(html_src.as_bytes());
        let ua = user_agent_stylesheet();
        let css_fetcher = ImageFetcher::new(std::path::PathBuf::from("."), false);
        let css_cache = DocumentImageCache::new();
        let author = crate::style::extract_author_stylesheet(&dom, &css_fetcher, &css_cache);
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = FontCollection::new(vec![Font::load(DEJAVU_PATH).unwrap()]);
        let batched_pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert!(batched_pages.len() > 1, "expected multiple pages");
        let batched_bytes = write_document(
            &batched_pages,
            &styles,
            &HashMap::new(),
            &fonts,
            &settings,
            MemorySink::new(),
        )
        .unwrap();

        // Through the Engine (Mode::Batch).
        let options = EngineOptions {
            fonts: vec![font_spec()],
            settings,
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html_src.as_bytes()).unwrap();
        let engine_bytes = engine.finish().unwrap();

        assert_eq!(
            count_occurrences(&engine_bytes, b"/MediaBox"),
            count_occurrences(&batched_bytes, b"/MediaBox"),
            "Engine (batch mode) and the batch API should produce the same page count"
        );
    }

    #[test]
    fn streaming_mode_produces_the_same_page_count_as_batch_mode() {
        let mut html_src = String::from("<style>.item { height: 100px; margin: 0; }</style><div>");
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");

        let settings = PageSettings::default();

        let batch_options = EngineOptions {
            mode: Mode::Batch,
            fonts: vec![font_spec()],
            settings,
            ..EngineOptions::default()
        };
        let mut batch_engine = Engine::new(batch_options, MemorySink::new());
        batch_engine.feed(html_src.as_bytes()).unwrap();
        let batch_bytes = batch_engine.finish().unwrap();
        let batch_pages = count_occurrences(&batch_bytes, b"/MediaBox");
        assert!(batch_pages > 1, "expected multiple pages");

        let streaming_options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            settings,
            ..EngineOptions::default()
        };
        let mut streaming_engine = Engine::new(streaming_options, MemorySink::new());
        streaming_engine.feed(html_src.as_bytes()).unwrap();
        let streaming_bytes = streaming_engine.finish().unwrap();

        assert_eq!(
            count_occurrences(&streaming_bytes, b"/MediaBox"),
            batch_pages,
            "Mode::Streaming should produce the same page count as Mode::Batch"
        );
    }

    #[test]
    fn streaming_mode_works_when_fed_one_byte_at_a_time() {
        let mut html_src =
            String::from("<style>.item { height: 100px; margin: 0; }</style><body><div>");
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div></body>");

        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            settings: PageSettings::default(),
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        for byte in html_src.as_bytes() {
            engine.feed(std::slice::from_ref(byte)).unwrap();
        }
        let bytes = engine.finish().unwrap();

        assert!(bytes.starts_with(b"%PDF-"));
        assert!(count_occurrences(&bytes, b"/MediaBox") > 1);
    }

    #[test]
    fn streaming_mode_rejects_a_style_tag_after_body_starts() {
        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(b"<body><p>x</p>").unwrap();

        match engine.feed(b"<style>p{color:red}</style>") {
            Err(EngineError::UnsupportedInStreamingMode(_)) => {}
            other => panic!("expected UnsupportedInStreamingMode, got {other:?}"),
        }
    }

    #[test]
    fn batch_mode_allows_a_style_tag_after_body_starts() {
        let options = EngineOptions {
            mode: Mode::Batch,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(b"<body><p>x</p>").unwrap();
        engine
            .feed(b"<style>p{color:red}</style>")
            .expect("Mode::Batch should not reject a late <style> tag");
        let bytes = engine.finish().unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
    }

    #[test]
    fn apply_page_rule_settings_override_uses_only_unconditional_rules() {
        let base = PageSettings::default();
        let sheet = crate::style::parse_stylesheet(
            "@page { size: 300px 400px; margin: 20px; } \
             @page :first { size: 999px 999px; margin: 999px; }",
        );
        let overridden = apply_page_rule_settings_override(base, &sheet.page_rules);
        assert_eq!(overridden.size.width, 300.0);
        assert_eq!(overridden.size.height, 400.0);
        assert_eq!(overridden.margin.top, 20.0);
        assert_eq!(overridden.margin.left, 20.0);
    }

    #[test]
    fn apply_page_rule_settings_override_leaves_settings_unchanged_without_at_page() {
        let base = PageSettings::default();
        let overridden = apply_page_rule_settings_override(base, &[]);
        assert_eq!(overridden, base);
    }

    #[test]
    fn a_shared_header_is_laid_out_for_the_page_it_is_drawn_on() {
        // #173: the header and footer options are shared by the documents of a PDF, and each
        // document's `@page` gives its pages their own size and margins. A header without a
        // page number, laid out once, must not keep the margins of an earlier document.
        let fonts = FontCollection::new(vec![
            Font::load(DEJAVU_PATH).expect("should load bundled test font")
        ]);
        let html = HeaderFooterHtml {
            header: Some("<p>head</p>".to_string()),
            footer: None,
            placeholders: HeaderFooterPlaceholders {
                page_token: "[page]".to_string(),
                total_pages_token: "[topage]".to_string(),
                ..Default::default()
            },
        };
        assert!(!html.depends_on_page());
        let first = PageSettings::default();
        let mut second = first;
        second.size.width = 400.0;
        second.size.height = 300.0;
        second.margin.left = 10.0;

        let mut cached = OverlayCache::default();
        let mut header_for = |settings: &PageSettings| {
            let overlays = build_page_overlays::<std::io::Error>(
                &html,
                &fonts,
                settings,
                &PageValues {
                    number: 1,
                    total: None,
                    at: DocumentPage::default(),
                    document: &DocumentValues::default(),
                },
                false,
                &mut cached,
                false,
                1.0,
                false,
                None,
            )
            .unwrap();
            let clip = overlays[0].clip;
            (clip.x, clip.width, clip.height)
        };

        for settings in [first, second, first] {
            assert_eq!(
                header_for(&settings),
                (
                    settings.margin.left,
                    settings.content_width(),
                    settings.margin.top
                )
            );
        }
    }

    #[test]
    fn at_page_size_overrides_the_pdf_media_box_in_batch_mode() {
        let options = EngineOptions {
            mode: Mode::Batch,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine
            .feed(b"<html><head><style>@page { size: 300px 400px; }</style></head><body><p>x</p></body></html>")
            .unwrap();
        let bytes = engine.finish().unwrap();
        assert!(
            count_occurrences(&bytes, media_box(300.0, 400.0).as_bytes()) > 0,
            "@page size should override the PDF MediaBox"
        );
    }

    #[test]
    fn at_page_size_overrides_the_pdf_media_box_in_streaming_mode() {
        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine
            .feed(b"<html><head><style>@page { size: 300px 400px; }</style></head><body><p>x</p></body></html>")
            .unwrap();
        let bytes = engine.finish().unwrap();
        assert!(
            count_occurrences(&bytes, media_box(300.0, 400.0).as_bytes()) > 0,
            "@page size should override the PDF MediaBox in streaming mode too"
        );
    }

    #[test]
    fn margin_box_content_glyphs_are_embedded_in_the_font_subset_in_batch_mode() {
        // A margin box's content goes through its own path (collect_margin_box_usage) rather
        // than the ordinary BoxContent::Inline one (collect_usage), so this is a regression
        // check that it has no collection gap of its own (the same class of bug as the missed
        // list marker glyphs). A digit that never appears in the body is displayed as the page
        // number in `@bottom-right`, and that glyph is confirmed to be embedded in the ToUnicode CMap.
        let options = EngineOptions {
            mode: Mode::Batch,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine
            .feed(
                b"<html><head><style>\
                    @page { @bottom-right { content: counter(page); } }\
                  </style></head><body><p>no digits here</p></body></html>",
            )
            .unwrap();
        let bytes = engine.finish().unwrap();
        let decompressed = decompressed_stream_bytes(&bytes);
        assert!(
            count_occurrences(&decompressed, b"<0031>") > 0,
            "the margin box counter(page) glyph ('1') should be embedded in the ToUnicode CMap"
        );
    }

    #[test]
    fn counter_pages_in_a_margin_box_is_supported_in_streaming_mode() {
        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine
            .feed(
                b"<html><head><style>\
                @page { @bottom-center { content: counter(pages); } }\
              </style></head><body><p>x</p></body></html>",
            )
            .unwrap();
        let bytes = engine.finish().unwrap();
        let decompressed = decompressed_stream_bytes(&bytes);
        assert!(count_occurrences(&decompressed, b"<0031>") > 0);
        assert!(count_occurrences(&bytes, b"/Subtype /Form") > 0);
    }

    #[test]
    fn streaming_toc_preserves_css_margin_boxes_without_totals() {
        for content in ["'X'", "counter(page)"] {
            let html = format!(
                "<style>@page {{ @bottom-center {{ content: {content}; }} }}</style>\
                 <h1>Heading</h1><p>Body</p>"
            );
            let mut outputs = Vec::new();
            for mode in [Mode::Batch, Mode::Streaming] {
                let mut options = EngineOptions {
                    mode,
                    fonts: vec![font_spec()],
                    disable_system_fonts: true,
                    toc: TocSettings {
                        enabled: true,
                        build_html: Rc::new(|_| "<p>Contents</p>".into()),
                        ..TocSettings::default()
                    },
                    ..EngineOptions::default()
                };
                options.output.compress = false;
                let mut engine = Engine::new(options, MemorySink::new());
                engine.feed(html.as_bytes()).unwrap();
                outputs.push(engine.finish().unwrap());
            }
            assert_eq!(
                count_occurrences(&outputs[1], b" TJ\n"),
                count_occurrences(&outputs[0], b" TJ\n"),
                "deferred body margin box must match batch text drawing: {content}"
            );
            assert_eq!(count_occurrences(&outputs[1], b" TJ\n"), 5);
        }
    }

    #[test]
    fn streaming_toc_keeps_duplicate_ids_as_separate_headings() {
        for separate_pages in [false, true] {
            let captured = Rc::new(std::cell::RefCell::new(Vec::new()));
            let copy = captured.clone();
            let options = EngineOptions {
                mode: Mode::Streaming,
                fonts: vec![font_spec()],
                disable_system_fonts: true,
                toc: TocSettings {
                    enabled: true,
                    build_html: Rc::new(move |headings| {
                        *copy.borrow_mut() = headings.to_vec();
                        "<p>Contents</p>".into()
                    }),
                    ..TocSettings::default()
                },
                ..EngineOptions::default()
            };
            let mut engine = Engine::new(options, MemorySink::new());
            engine.feed(b"<body><h1 id='x'>A</h1>").unwrap();
            let break_style = if separate_pages {
                "break-before:page"
            } else {
                ""
            };
            engine
                .feed(format!("<h1 id='x' style='{break_style}'>B</h1><h1>C</h1>").as_bytes())
                .unwrap();
            let bytes = engine.finish().unwrap();
            let headings = captured.borrow();
            assert_eq!(
                headings
                    .iter()
                    .map(|h| (h.title.as_str(), h.body_page))
                    .collect::<Vec<_>>(),
                vec![
                    ("A", 2),
                    ("B", if separate_pages { 3 } else { 2 }),
                    ("C", if separate_pages { 3 } else { 2 })
                ]
            );
            assert_eq!(headings[0].anchor, headings[1].anchor);
            let text = String::from_utf8_lossy(&bytes);
            let kids = text
                .split("/Kids [")
                .nth(1)
                .unwrap()
                .split(']')
                .next()
                .unwrap();
            let body_page_id = kids.split_whitespace().nth(3).unwrap();
            assert!(
                text.contains(&format!(
                    "/{} [{} 0 R /XYZ",
                    anchor_destination_name(&headings[0].anchor),
                    body_page_id
                )),
                "duplicate destinations must still resolve to the first heading"
            );
        }
    }

    #[test]
    fn streaming_toc_keeps_body_append_only_and_reorders_page_references() {
        struct ObservedSink(Rc<std::cell::RefCell<Vec<u8>>>);
        impl Sink for ObservedSink {
            type Output = Vec<u8>;
            type Error = std::io::Error;
            fn write(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
                self.0.borrow_mut().extend_from_slice(bytes);
                Ok(())
            }
            fn finish(self) -> Result<Self::Output, Self::Error> {
                Ok(self.0.borrow().clone())
            }
        }
        let observed = Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = Rc::new(std::cell::RefCell::new(Vec::new()));
        let copy = captured.clone();
        let mut options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            page_offset: 10,
            cover_html: Some("<p>cover</p><p style='break-before:page'>cover two</p>".into()),
            toc: TocSettings {
                enabled: true,
                build_html: Rc::new(move |headings| {
                    *copy.borrow_mut() = headings.to_vec();
                    "<p>contents</p><p style='break-before:page'>contents two</p>".into()
                }),
                ..TocSettings::default()
            },
            ..EngineOptions::default()
        };
        options.output.compress = false;
        let mut engine = Engine::new(options, ObservedSink(observed.clone()));
        engine
            .feed(b"<html><body><h1 id='first'>First</h1><p>body</p>")
            .unwrap();
        engine.feed(b"<h2 style='break-before:page'>Second</h2><p>body two</p><p style='break-before:page'>last</p><p>end</p>").unwrap();
        let prefix = observed.borrow().clone();
        assert!(
            count_occurrences(&prefix, b"/MediaBox") > 2,
            "body pages must be emitted before finish"
        );
        let bytes = engine.finish().unwrap();
        assert!(bytes.starts_with(&prefix));
        let headings = captured.borrow();
        assert_eq!(
            headings
                .iter()
                .map(|h| (h.title.as_str(), h.body_page))
                .collect::<Vec<_>>(),
            vec![("First", 13), ("Second", 14)]
        );
        assert_ne!(headings[0].anchor, headings[1].anchor);
        let text = String::from_utf8_lossy(&bytes);
        let kids = text
            .split("/Kids [")
            .nth(1)
            .unwrap()
            .split(']')
            .next()
            .unwrap();
        let ids: Vec<usize> = kids
            .split_whitespace()
            .collect::<Vec<_>>()
            .chunks(3)
            .map(|parts| parts[0].parse().unwrap())
            .collect();
        assert_eq!(ids.len(), 7);
        assert!(
            ids[2] > ids[4],
            "TOC objects are written late but precede body in /Kids"
        );
        for (heading, page_id) in headings.iter().zip(&ids[4..]) {
            assert!(
                text.contains(&format!(
                    "/{} [{} 0 R /XYZ",
                    anchor_destination_name(&heading.anchor),
                    page_id
                )),
                "heading destinations must resolve to body pages, not cover/TOC DOM IDs"
            );
        }
    }

    const DEJAVU_MONO_PATH: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fonts/DejaVuSansMono.ttf"
    );

    fn font_face_html(family: &str, path: &str) -> String {
        use base64::Engine as _;
        let bytes = std::fs::read(path).unwrap();
        let uri = base64::engine::general_purpose::STANDARD.encode(bytes);
        format!(
            "<style>@font-face {{ font-family: {family}; src: url(data:font/ttf;base64,{uri}); }}</style>"
        )
    }

    fn register_body_faces(html: &str, fonts: &mut FontCollection) {
        let fetcher = ImageFetcher::new(PathBuf::from("."), false);
        let dom = crate::html::parse(html.as_bytes());
        let author = extract_author_stylesheet(&dom, &fetcher, &DocumentImageCache::new());
        load_new_font_faces(&author.font_faces, &fetcher, &SystemFonts::none(), fonts);
    }

    fn register_overlay_faces(header: Option<&str>, footer: Option<&str>) -> FontCollection {
        let mut fonts = FontCollection::new(Vec::new());
        register_overlay_faces_into(header, footer, &mut fonts);
        fonts
    }

    fn register_overlay_faces_into(
        header: Option<&str>,
        footer: Option<&str>,
        fonts: &mut FontCollection,
    ) {
        let html = HeaderFooterHtml {
            header: header.map(str::to_string),
            footer: footer.map(str::to_string),
            ..HeaderFooterHtml::default()
        };
        load_overlay_font_faces(
            &html,
            false,
            &SystemFonts::none(),
            &DocumentImageCache::new(),
            fonts,
        );
    }

    #[test]
    fn a_face_declared_by_the_body_and_the_footer_is_loaded_once() {
        let face = font_face_html("Brand", DEJAVU_PATH);
        let mut fonts = FontCollection::new(Vec::new());
        register_body_faces(&face, &mut fonts);
        assert_eq!(fonts.len(), 1);

        register_overlay_faces_into(None, Some(&face), &mut fonts);

        assert_eq!(fonts.len(), 1);
    }

    #[test]
    fn a_face_declared_by_the_header_and_the_footer_is_loaded_once() {
        let face = font_face_html("Brand", DEJAVU_PATH);

        let fonts = register_overlay_faces(Some(&face), Some(&face));

        assert_eq!(fonts.len(), 1);
        assert!(fonts.has_family("Brand"));
    }

    #[test]
    fn a_footer_face_the_body_does_not_declare_is_added_after_the_body_faces() {
        let mut fonts = FontCollection::new(Vec::new());
        register_body_faces(&font_face_html("Brand", DEJAVU_PATH), &mut fonts);

        register_overlay_faces_into(
            None,
            Some(&font_face_html("FooterMono", DEJAVU_MONO_PATH)),
            &mut fonts,
        );

        assert_eq!(fonts.len(), 2);
        assert_eq!(fonts.declared_family(0), Some("Brand"));
        assert_eq!(fonts.declared_family(1), Some("FooterMono"));
    }

    #[test]
    fn a_footer_face_of_the_bodys_family_from_another_file_is_added_after_the_bodys() {
        let mut fonts = FontCollection::new(Vec::new());
        register_body_faces(&font_face_html("Brand", DEJAVU_PATH), &mut fonts);

        register_overlay_faces_into(
            None,
            Some(&font_face_html("Brand", DEJAVU_MONO_PATH)),
            &mut fonts,
        );

        assert_eq!(fonts.len(), 2);
        let index = fonts.select_for_char(
            &["Brand".to_string()],
            FontWeight::NORMAL,
            FontStyle::Normal,
            'A',
        );
        assert_eq!(index, Some(0), "the body's face still wins");
    }

    fn footer_media_error(footer: &str, allow_remote_assets: bool, mode: Mode) -> String {
        let mut options = EngineOptions {
            mode,
            fonts: vec![font_spec()],
            allow_remote_assets,
            header_footer_html: HeaderFooterHtml {
                footer: Some(footer.into()),
                placeholders: HeaderFooterPlaceholders {
                    page_token: "[page]".into(),
                    total_pages_token: "[topage]".into(),
                    ..Default::default()
                },
                ..HeaderFooterHtml::default()
            },
            ..EngineOptions::default()
        };
        options.content.load_images = true;
        options.content.abort_on_media_error = true;
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(b"<p>body</p>").unwrap();
        match engine.finish() {
            Err(EngineError::MediaLoad(message)) => message,
            other => panic!("expected a media error, got {:?}", other.map(|_| ())),
        }
    }

    fn footer_image_error(allow_remote_assets: bool, mode: Mode) -> String {
        let footer = "<p><img src=\"http://127.0.0.1:9/logo.png\"></p>";
        footer_media_error(footer, allow_remote_assets, mode)
    }

    #[test]
    fn overlay_fetcher_refuses_remote_urls_unless_allowed() {
        let remote = ImgSrc::RemoteUrl("http://127.0.0.1:9/a.css".to_string());
        let refused = overlay_fetcher(false)
            .fetch(&remote)
            .unwrap_err()
            .to_string();
        assert!(refused.contains("disabled by default"), "{refused}");
        let attempted = overlay_fetcher(true).fetch(&remote);
        assert!(
            !attempted.is_err_and(|e| e.to_string().contains("disabled by default")),
            "an allowed fetch must reach the resolver, which blocks the loopback address offline"
        );
    }

    #[test]
    fn overlay_fetcher_never_reads_local_files_and_always_allows_data_uris() {
        for allow_remote in [false, true] {
            let fetcher = overlay_fetcher(allow_remote);
            assert!(fetcher.fetch(&ImgSrc::LocalPath("x.png".into())).is_err());
            let data = fetcher.resolve("data:text/plain;base64,aGk=").unwrap();
            assert_eq!(fetcher.fetch(&data).unwrap(), b"hi");
        }
    }

    #[test]
    fn header_footer_remote_images_are_refused_by_default_in_both_modes() {
        for mode in [Mode::Batch, Mode::Streaming] {
            let message = footer_image_error(false, mode);
            assert!(
                message.contains("disabled by default"),
                "{mode:?}: {message}"
            );
        }
    }

    #[test]
    fn header_footer_remote_images_are_attempted_with_allow_remote_assets() {
        for mode in [Mode::Batch, Mode::Streaming] {
            let message = footer_image_error(true, mode);
            assert!(
                !message.contains("disabled by default"),
                "{mode:?}: {message}"
            );
        }
    }

    const FOOTER_STYLESHEET: &str = "<link rel=\"stylesheet\" href=\"http://127.0.0.1:9/a.css\">";

    #[test]
    fn header_footer_stylesheet_errors_abort_in_batch_mode() {
        let footer = format!("{FOOTER_STYLESHEET}<p>footer</p>");
        let message = footer_media_error(&footer, true, Mode::Batch);
        assert!(message.contains("a.css"), "{message}");
    }

    #[test]
    fn header_footer_stylesheet_errors_abort_in_streaming_mode() {
        // `[topage]` defers the footer to the end of the document, which has its own check.
        for text in ["footer", "[topage]"] {
            let footer = format!("{FOOTER_STYLESHEET}<p>{text}</p>");
            let message = footer_media_error(&footer, true, Mode::Streaming);
            assert!(message.contains("a.css"), "{text}: {message}");
        }
    }

    /// The media error that converting `html` stops with, if any.
    fn media_error(html: &str, footer: Option<&str>, abort: bool, mode: Mode) -> Option<String> {
        let mut options = EngineOptions {
            mode,
            fonts: vec![font_spec()],
            header_footer_html: HeaderFooterHtml {
                footer: footer.map(str::to_string),
                ..HeaderFooterHtml::default()
            },
            ..EngineOptions::default()
        };
        options.content.abort_on_media_error = abort;
        let mut engine = Engine::new(options, MemorySink::new());
        let result = engine
            .feed(html.as_bytes())
            .and_then(|_| engine.finish().map(|_| ()));
        match result {
            Ok(()) => None,
            Err(EngineError::MediaLoad(message)) => Some(message),
            Err(other) => panic!("expected a media error or none, got {other:?}"),
        }
    }

    const MISSING_FONT_FACE: &str =
        "<style>@font-face { font-family: Brand; src: url(missing.ttf); }</style>";

    #[test]
    fn body_stylesheet_errors_abort_in_both_modes() {
        let html = "<link rel=\"stylesheet\" href=\"missing.css\"><p>body</p>";
        for mode in [Mode::Batch, Mode::Streaming] {
            let message = media_error(html, None, true, mode).expect("should abort");
            assert!(message.contains("missing.css"), "{mode:?}: {message}");
            assert_eq!(media_error(html, None, false, mode), None, "{mode:?}");
        }
    }

    #[test]
    fn a_font_face_without_a_usable_src_aborts_in_both_modes() {
        let body = format!("{MISSING_FONT_FACE}<p>body</p>");
        let footer = format!("{MISSING_FONT_FACE}<p>footer</p>");
        for mode in [Mode::Batch, Mode::Streaming] {
            for (html, footer) in [
                (body.as_str(), None),
                ("<p>body</p>", Some(footer.as_str())),
            ] {
                let message = media_error(html, footer, true, mode).expect("should abort");
                assert!(message.contains("Brand"), "{mode:?}: {message}");
                assert_eq!(media_error(html, footer, false, mode), None, "{mode:?}");
            }
        }
    }

    #[test]
    fn a_font_face_that_falls_back_to_a_later_src_does_not_abort() {
        let face = font_face_html("Brand", DEJAVU_PATH)
            .replace("src: url(", "src: url(missing.ttf), url(");
        let html = format!("{face}<p>body</p>");
        for mode in [Mode::Batch, Mode::Streaming] {
            assert_eq!(media_error(&html, None, true, mode), None, "{mode:?}");
        }
    }

    #[test]
    fn streaming_deferred_media_error_aborts_before_writing_any_decoration() {
        struct ObservedSink(Rc<std::cell::RefCell<Vec<u8>>>);
        impl Sink for ObservedSink {
            type Output = ();
            type Error = std::io::Error;
            fn write(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
                self.0.borrow_mut().extend_from_slice(bytes);
                Ok(())
            }
            fn finish(self) -> Result<(), Self::Error> {
                Ok(())
            }
        }
        let bytes = Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            header_footer_html: HeaderFooterHtml {
                footer: Some("<p>[topage]<img src=\"data:image/png;base64,invalid\"></p>".into()),
                placeholders: HeaderFooterPlaceholders {
                    page_token: "[page]".into(),
                    total_pages_token: "[topage]".into(),
                    ..Default::default()
                },
                ..HeaderFooterHtml::default()
            },
            ..EngineOptions::default()
        };
        options.content.abort_on_media_error = true;
        let mut engine = Engine::new(options, ObservedSink(bytes.clone()));
        engine.feed(b"<p>first</p><p style=\"break-before:page\">second</p><p style=\"break-before:page\">third</p>").unwrap();
        assert!(matches!(engine.finish(), Err(EngineError::MediaLoad(_))));
        let bytes = bytes.borrow();
        assert_eq!(count_occurrences(&bytes, b"/MediaBox"), 3);
        assert_eq!(count_occurrences(&bytes, b"/Subtype /Form"), 0);
    }

    #[test]
    fn counter_page_alone_is_allowed_in_streaming_mode() {
        // `counter(page)` on its own (without `counter(pages)`) has a value once a page is
        // settled, so it should work fine in streaming too.
        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine
            .feed(
                b"<html><head><style>\
                    @page { @bottom-right { content: counter(page); } }\
                  </style></head><body><p>x</p></body></html>",
            )
            .expect("counter(page) alone should be allowed in streaming mode");
        let bytes = engine.finish().unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
    }

    #[test]
    fn counter_pages_resolves_to_the_actual_total_page_count_in_batch_mode() {
        // Give `@page` an explicit `size`/`margin` to make the page count deterministic: with
        // a page content height of 300px (margin 0), two 300px-tall divs should split into
        // exactly two pages.
        let options = EngineOptions {
            mode: Mode::Batch,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        let html = b"<html><head><style>\
               @page { size: 200px 300px; margin: 0; @bottom-right { content: counter(pages); } }\
               body { margin: 0; } div { height: 300px; }\
             </style></head><body><div></div><div></div></body></html>";
        engine.feed(html).unwrap();
        let bytes = engine.finish().unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        assert_eq!(
            count_occurrences(&bytes, media_box(200.0, 300.0).as_bytes()),
            2,
            "expected exactly 2 pages"
        );
        let decompressed = decompressed_stream_bytes(&bytes);
        assert!(
            count_occurrences(&decompressed, b"<0032>") > 0,
            "counter(pages) should resolve to the actual total page count ('2') in the ToUnicode CMap"
        );
    }

    #[test]
    fn streaming_mode_rejects_a_decorated_body() {
        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        match engine.feed(
            b"<html><head><style>body { background-color: red; }</style></head><body><p>x</p>",
        ) {
            Err(EngineError::UnsupportedInStreamingMode(_)) => {}
            other => panic!("expected UnsupportedInStreamingMode, got {other:?}"),
        }
    }

    /// Build deeply nested HTML.
    fn deeply_nested_html(depth: usize) -> String {
        format!(
            "<html><body>{}x{}</body></html>",
            "<div>".repeat(depth),
            "</div>".repeat(depth)
        )
    }

    /// Nesting past the limit must be rejected with an error before anything walks the DOM
    /// recursively. Without that, style computation, layout, drawing or the recursive Drop of
    /// `LayoutBox` would overflow the stack and abort the whole process.
    #[test]
    fn html_nested_beyond_the_depth_limit_is_rejected_in_batch_mode() {
        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        let html = deeply_nested_html(crate::html::MAX_ELEMENT_DEPTH as usize + 10);

        let result = engine.feed(html.as_bytes()).and_then(|()| {
            engine.finish()?;
            Ok(())
        });
        match result {
            Err(EngineError::DepthLimitExceeded { depth, limit }) => {
                assert!(
                    depth > limit,
                    "a depth of {depth} should exceed the limit of {limit}"
                );
            }
            other => panic!("expected DepthLimitExceeded, got {other:?}"),
        }
    }

    /// It must be rejected in streaming mode too (there the subtree processing starts
    /// part-way through `feed`, so it has to stop without waiting for `finish`).
    #[test]
    fn html_nested_beyond_the_depth_limit_is_rejected_in_streaming_mode() {
        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        let html = deeply_nested_html(crate::html::MAX_ELEMENT_DEPTH as usize + 10);

        let result = engine.feed(html.as_bytes()).and_then(|()| {
            engine.finish()?;
            Ok(())
        });
        assert!(
            matches!(result, Err(EngineError::DepthLimitExceeded { .. })),
            "exceeding the depth should be rejected in streaming too: {result:?}"
        );
    }

    /// Input exceeding the node count limit must be rejected.
    ///
    /// Styles, the box tree and the layout result pile up in proportion to the node count, so
    /// without stopping here memory would be exhausted (measured at worst 1210B per node).
    #[test]
    fn html_with_too_many_nodes_is_rejected() {
        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        // `<p>a</p>` is 2 nodes: the element plus the text.
        let body = "<p>a</p>".repeat(crate::html::MAX_NODES);
        let html = format!("<html><body>{body}</body></html>");

        let result = engine.feed(html.as_bytes()).and_then(|()| {
            engine.finish()?;
            Ok(())
        });
        match result {
            Err(EngineError::NodeLimitExceeded { nodes, limit }) => {
                assert!(
                    nodes > limit,
                    "a node count of {nodes} should exceed the limit of {limit}"
                );
            }
            other => panic!("expected NodeLimitExceeded, got {other:?}"),
        }
    }

    /// A document within the limits must still pass as before.
    #[test]
    fn html_within_the_node_limit_still_renders() {
        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        let body = "<p>a</p>".repeat(1000);
        let html = format!("<html><body>{body}</body></html>");

        engine
            .feed(html.as_bytes())
            .expect("within the limit, so it passes");
        let pdf = engine
            .finish()
            .expect("within the limit, so it can be written");
        assert!(pdf.starts_with(b"%PDF-"));
    }

    /// In streaming mode a freed node must count back towards the limit.
    ///
    /// As long as it frees as it goes, a document can be converted even where the total node
    /// count exceeds the limit (so the limit does not negate streaming's low-memory benefit).
    ///
    /// Freeing happens when a top-level element is processed, so as in the CLI the input has
    /// to be fed in chunks to check this. Feeding it all at once would pile up the DOM before
    /// any freeing ran, and really would use the memory.
    #[test]
    fn released_nodes_do_not_count_towards_the_node_limit() {
        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        // The total node count is over twice the limit, but incremental freeing keeps it clear.
        let body = "<p>a</p>".repeat(crate::html::MAX_NODES);
        let html = format!("<html><body>{body}</body></html>");

        // The same 64KiB steps as `cli::convert`'s FEED_CHUNK.
        for chunk in html.as_bytes().chunks(64 * 1024) {
            engine
                .feed(chunk)
                .expect("freeing works, so the limit is not hit");
        }
        let pdf = engine.finish().expect("streaming can write it out");
        assert!(pdf.starts_with(b"%PDF-"));
    }

    /// A conversion past its deadline must be abandoned (batch).
    #[test]
    fn a_deadline_that_has_already_passed_stops_the_conversion() {
        // `check_deadline` compares with `>=`, so using the current time as the deadline
        // guarantees it has passed by the time it is checked.
        let options = EngineOptions {
            fonts: vec![font_spec()],
            deadline: Some(std::time::Instant::now()),
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());

        let result = engine
            .feed(b"<html><body><p>x</p></body></html>")
            .and_then(|()| {
                engine.finish()?;
                Ok(())
            });
        assert!(
            matches!(result, Err(EngineError::TimedOut)),
            "an expired deadline should return TimedOut: {result:?}"
        );
    }

    /// It must be abandoned the same way in streaming mode.
    #[test]
    fn a_passed_deadline_stops_the_conversion_in_streaming_mode() {
        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            deadline: Some(std::time::Instant::now()),
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());

        let result = engine
            .feed(b"<html><body><p>x</p></body></html>")
            .and_then(|()| {
                engine.finish()?;
                Ok(())
            });
        assert!(
            matches!(result, Err(EngineError::TimedOut)),
            "an expired deadline returns TimedOut in streaming too: {result:?}"
        );
    }

    /// The cover and the header must be abandoned the same way.
    #[test]
    fn a_passed_deadline_stops_the_layout_of_the_cover_and_of_the_header() {
        let fonts = FontCollection::new(vec![
            Font::load(DEJAVU_PATH).expect("should load bundled test font")
        ]);
        let settings = PageSettings::default();
        let deadline = Some(std::time::Instant::now());
        let cover = render_standalone_document::<std::io::Error>(
            "<p>cover</p>",
            &fonts,
            &settings,
            1.0,
            true,
            deadline,
        );
        assert!(
            matches!(cover, Err(EngineError::TimedOut)),
            "an expired deadline returns TimedOut for the cover too"
        );

        let html = HeaderFooterHtml {
            header: Some("<p>head</p>".to_string()),
            ..HeaderFooterHtml::default()
        };
        let header = build_page_overlays::<std::io::Error>(
            &html,
            &fonts,
            &settings,
            &PageValues {
                number: 1,
                total: None,
                at: DocumentPage::default(),
                document: &DocumentValues::default(),
            },
            false,
            &mut OverlayCache::default(),
            false,
            1.0,
            true,
            deadline,
        );
        assert!(
            matches!(header, Err(EngineError::TimedOut)),
            "an expired deadline returns TimedOut for the header too"
        );
    }

    /// With the deadline in the future it must run to the end as before.
    #[test]
    fn a_deadline_in_the_future_does_not_interfere() {
        let options = EngineOptions {
            fonts: vec![font_spec()],
            deadline: Some(std::time::Instant::now() + std::time::Duration::from_secs(300)),
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());

        engine
            .feed(b"<html><body><p>x</p></body></html>")
            .expect("within the deadline, so it passes");
        let pdf = engine
            .finish()
            .expect("within the deadline, so it can be written");
        assert!(pdf.starts_with(b"%PDF-"));
    }

    /// With no deadline given it is unlimited (the CLI default).
    #[test]
    fn no_deadline_means_no_limit() {
        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        assert!(options.deadline.is_none());
    }

    /// Just inside the limit must pass (checking that the limit does not catch practical documents).
    ///
    /// A test thread's default stack is 2MiB, and at about 11KiB per level in a debug build
    /// that is not enough for the limit's worth of recursion. As with the CLI and the server,
    /// it is run after allocating with [`crate::render_stack::with_render_stack`]
    /// (which also confirms that the limit and the stack only mean anything as a pair).
    #[test]
    fn html_just_within_the_depth_limit_still_renders() {
        let pdf = crate::render_stack::with_render_stack(|| {
            let options = EngineOptions {
                fonts: vec![font_spec()],
                ..EngineOptions::default()
            };
            let mut engine = Engine::new(options, MemorySink::new());
            // A little headroom for the few levels of <html>/<body>.
            let html = deeply_nested_html(crate::html::MAX_ELEMENT_DEPTH as usize - 10);

            engine
                .feed(html.as_bytes())
                .expect("within the limit, so it should pass");
            engine
                .finish()
                .expect("within the limit, so it should be writable")
        });
        assert!(pdf.starts_with(b"%PDF-"));
    }

    #[test]
    fn engine_resolves_at_font_face_relative_to_base_dir() {
        // Check the same `@font-face` plus base_dir resolution scenario as the existing CLI
        // E2E test (cli.rs), through the Engine.
        let dir = std::env::temp_dir().join(format!(
            "sghtmltopdf-engine-test-{}-{}",
            std::process::id(),
            "font_face"
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let font_dest = dir.join("embedded.ttf");
        std::fs::copy(DEJAVU_PATH, &font_dest).unwrap();

        let html = r#"<html><head><style>
            @font-face { font-family: "Embedded"; src: url("embedded.ttf"); }
            p { font-family: "Embedded"; }
        </style></head><body><p>hello</p></body></html>"#;

        let options = EngineOptions {
            base_dir: Some(dir.clone()),
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html.as_bytes()).unwrap();
        let bytes = engine.finish().unwrap();

        assert!(bytes.starts_with(b"%PDF-"));
        assert!(count_occurrences(&bytes, b"/FontFile2") > 0);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unicode_range_hard_filter_excludes_a_face_end_to_end_through_the_engine() {
        // The first `@font-face` (index 0) is DejaVu Sans but declares
        // `unicode-range: U+0-7F` (Basic Latin only). 'e-acute' (U+00E9) is a glyph DejaVu
        // Sans really can draw, but it is outside the declared range and should be excluded
        // by the hard filter. The second `@font-face` (index 1) registers the same DejaVu
        // Sans again with no range, and should be the one chosen. A regression check through
        // the real CSS parse -> `Engine` -> `FontCollection` pipeline.

        let base_dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts"));
        let html = r#"<html><head><style>
            @font-face { font-family: "Brand"; src: url("DejaVuSans.ttf"); unicode-range: U+0-7F; }
            @font-face { font-family: "Brand"; src: url("DejaVuSans.ttf"); }
            p { font-family: "Brand"; }
        </style></head><body><p>ééé</p></body></html>"#;

        let options = EngineOptions {
            base_dir: Some(base_dir.to_path_buf()),
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html.as_bytes()).unwrap();
        let bytes = engine.finish().unwrap();

        assert!(bytes.starts_with(b"%PDF-"));
        let stream = decompressed_stream_bytes(&bytes);
        assert!(
            count_occurrences(&stream, b"/F1 ") > 0,
            "should select the unrestricted second face (index 1) for U+00E9"
        );
        assert_eq!(
            count_occurrences(&stream, b"/F0 "),
            0,
            "the range-restricted first face (index 0) should never be selected for U+00E9, \
             even though it physically has the glyph"
        );
    }

    #[test]
    fn unicode_range_split_between_latin_and_cjk_faces_matches_in_batch_and_streaming_mode() {
        // The classic "an alphanumeric font and a CJK font used together under one family name, split by unicode-range" pattern.
        // It also confirms that `Mode::Batch` and `Mode::Streaming` give the same result.
        let base_dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts"));
        let html_src = r#"<style>
            @font-face { font-family: "Brand"; src: url("DejaVuSans.ttf"); unicode-range: U+0-24F; }
            @font-face { font-family: "Brand"; src: url("NotoSansCJK-Regular.ttc"); unicode-range: U+4E00-9FFF; }
            p { font-family: "Brand"; }
        </style><body><p>A&#26085;</p></body>"#;

        let run = |mode: Mode| {
            let options = EngineOptions {
                mode,
                base_dir: Some(base_dir.to_path_buf()),
                ..EngineOptions::default()
            };
            let mut engine = Engine::new(options, MemorySink::new());
            engine.feed(html_src.as_bytes()).unwrap();
            engine.finish().unwrap()
        };

        let batch_bytes = run(Mode::Batch);
        let streaming_bytes = run(Mode::Streaming);

        for (label, bytes) in [("batch", &batch_bytes), ("streaming", &streaming_bytes)] {
            assert!(
                bytes.starts_with(b"%PDF-"),
                "{label} output should be a valid PDF"
            );
            let stream = decompressed_stream_bytes(bytes);
            assert!(
                count_occurrences(&stream, b"/F0 ") > 0,
                "{label}: the Latin-range face (index 0) should be used for 'A'"
            );
            assert!(
                count_occurrences(&stream, b"/F1 ") > 0,
                "{label}: the CJK-range face (index 1) should be used for U+65E5"
            );
        }
    }

    #[test]
    fn font_face_weights_are_matched_by_closeness_not_declaration_order() {
        // #151: three faces of one family declared as 500, 300, 400. Each of the three
        // weights should get its own face; before, every weight below 600 took the first
        // declared face (index 0, the 500 one).
        let base_dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts"));
        let html_src = r#"<style>
            @font-face { font-family: "Brand"; src: url("DejaVuSans.ttf"); font-weight: 500; }
            @font-face { font-family: "Brand"; src: url("DejaVuSans.ttf"); font-weight: 300; }
            @font-face { font-family: "Brand"; src: url("DejaVuSans.ttf"); font-weight: 400; }
            p { font-family: "Brand"; }
        </style><body>
            <p style="font-weight: 300">light</p>
            <p style="font-weight: 400">regular</p>
            <p style="font-weight: 500">medium</p>
        </body>"#;

        for mode in [Mode::Batch, Mode::Streaming] {
            let options = EngineOptions {
                mode,
                base_dir: Some(base_dir.to_path_buf()),
                ..EngineOptions::default()
            };
            let mut engine = Engine::new(options, MemorySink::new());
            engine.feed(html_src.as_bytes()).unwrap();
            let stream = decompressed_stream_bytes(&engine.finish().unwrap());
            for (face, weight) in [(b"/F0 ", 500), (b"/F1 ", 300), (b"/F2 ", 400)] {
                assert_eq!(
                    count_occurrences(&stream, face),
                    1,
                    "{mode:?}: the {weight} face should draw exactly the font-weight: {weight} line"
                );
            }
        }
    }

    const JPEG_FIXTURE_PATH: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/images/spike_gradient.jpg"
    );
    const PNG_ALPHA_FIXTURE_PATH: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/images/spike_gradient_alpha.png"
    );

    fn data_uri(path: &str, mime_type: &str) -> String {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine;
        let bytes = std::fs::read(path).unwrap();
        format!("data:{mime_type};base64,{}", STANDARD.encode(bytes))
    }

    #[test]
    fn image_data_uri_is_embedded_as_a_dctdecode_xobject_end_to_end() {
        // Check the whole image embedding pipeline (DOM attribute extraction, data: URI
        // classification, decoding, box tree, layout, PDF XObject writing) through a data: URI,
        // which involves no fetching at all.
        let html = format!(
            r#"<html><body><img src="{}" width="32" height="24"></body></html>"#,
            data_uri(JPEG_FIXTURE_PATH, "image/jpeg")
        );

        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html.as_bytes()).unwrap();
        let bytes = engine.finish().unwrap();

        assert!(bytes.starts_with(b"%PDF-"));
        // A JPEG is embedded as-is with the DCTDecode filter rather than decoded, so the raw
        // JPEG bytes themselves should appear.
        let jpeg_bytes = std::fs::read(JPEG_FIXTURE_PATH).unwrap();
        assert!(count_occurrences(&bytes, b"/DCTDecode") > 0);
        assert!(
            count_occurrences(&bytes, &jpeg_bytes) > 0,
            "the original JPEG bytes should be embedded verbatim (no re-encode)"
        );
        assert!(count_occurrences(&bytes, b"/Width 32") > 0);
        assert!(count_occurrences(&bytes, b"/Height 24") > 0);
    }

    #[test]
    fn png_with_alpha_data_uri_produces_an_smask_xobject_end_to_end() {
        let html = format!(
            r#"<html><body><img src="{}"></body></html>"#,
            data_uri(PNG_ALPHA_FIXTURE_PATH, "image/png")
        );

        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html.as_bytes()).unwrap();
        let bytes = engine.finish().unwrap();

        assert!(bytes.starts_with(b"%PDF-"));
        assert!(
            count_occurrences(&bytes, b"/SMask") > 0,
            "a PNG with an alpha channel should produce an SMask-linked XObject"
        );
        // The intrinsic size (16x16, the fixture's real dimensions) should be used as-is,
        // with no width/height attributes.
        assert!(count_occurrences(&bytes, b"/Width 16") > 0);
        assert!(count_occurrences(&bytes, b"/Height 16") > 0);
    }

    /// An E2E test for `object-fit`/`object-position`.
    /// The geometry of `object_fit_rect` itself is covered by the unit tests in
    /// `pdf/document.rs`, so this narrows to confirming the real pipeline (data: URI
    /// decoding, box tree, layout, PDF encoding) connects up and emits the clip.
    fn build_object_fit_pdf(object_fit_css: &str) -> Vec<u8> {
        let html = format!(
            r#"<html><body><img src="{}" style="width: 150px; height: 80px; {}"></body></html>"#,
            data_uri(JPEG_FIXTURE_PATH, "image/jpeg"),
            object_fit_css
        );
        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html.as_bytes()).unwrap();
        let bytes = engine.finish().unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        bytes
    }

    #[test]
    fn object_fit_cover_and_none_render_valid_pdfs_with_a_single_image_draw_each() {
        for object_fit in ["cover", "contain", "none", "scale-down", "fill"] {
            let bytes = build_object_fit_pdf(&format!("object-fit: {object_fit};"));
            let decompressed = decompressed_stream_bytes(&bytes);
            assert_eq!(
                count_occurrences(&decompressed, b" Do\n"),
                1,
                "object-fit: {object_fit} should draw the image exactly once (no tiling)"
            );
        }
    }

    #[test]
    fn object_fit_always_clips_to_the_content_box_even_for_the_default_fill() {
        // It always clips to the content box whatever the `object-fit` value (`Fill` fits
        // exactly to begin with, but takes the same path as a no-op). This confirms the clip
        // path construction (`re` then `W n`) really is emitted.
        let bytes = build_object_fit_pdf("");
        let decompressed = decompressed_stream_bytes(&bytes);
        assert_eq!(count_occurrences(&decompressed, b" re\n"), 1);
        assert!(count_occurrences(&decompressed, b"W\n") > 0);
    }

    #[test]
    fn object_fit_cover_and_fill_produce_different_geometry_end_to_end() {
        // Drawing an intrinsic 32x24 into a 150x80 box, `fill` (stretching non-uniformly) and
        // `cover` (scaling with the aspect ratio preserved and clipping the overflow) should
        // give different transformation matrices (`cm`) for the drawn image, so the content
        // streams as a whole should not match byte for byte either.
        let fill_bytes = decompressed_stream_bytes(&build_object_fit_pdf("object-fit: fill;"));
        let cover_bytes = decompressed_stream_bytes(&build_object_fit_pdf("object-fit: cover;"));
        assert_ne!(fill_bytes, cover_bytes);
    }

    #[test]
    fn object_position_moves_the_image_within_the_content_box_end_to_end() {
        let center_bytes = decompressed_stream_bytes(&build_object_fit_pdf("object-fit: contain;"));
        let right_bottom_bytes = decompressed_stream_bytes(&build_object_fit_pdf(
            "object-fit: contain; object-position: right bottom;",
        ));
        assert_ne!(center_bytes, right_bottom_bytes);
    }

    #[test]
    fn image_rendering_matches_between_batch_and_streaming_mode() {
        let html = format!(
            r#"<html><body><p>before</p><img src="{}" width="32" height="24"><p>after</p></body></html>"#,
            data_uri(JPEG_FIXTURE_PATH, "image/jpeg")
        );

        let run = |mode: Mode| {
            let options = EngineOptions {
                mode,
                fonts: vec![font_spec()],
                ..EngineOptions::default()
            };
            let mut engine = Engine::new(options, MemorySink::new());
            engine.feed(html.as_bytes()).unwrap();
            engine.finish().unwrap()
        };

        let batch_bytes = run(Mode::Batch);
        let streaming_bytes = run(Mode::Streaming);

        for (label, bytes) in [("batch", &batch_bytes), ("streaming", &streaming_bytes)] {
            assert!(
                bytes.starts_with(b"%PDF-"),
                "{label} output should be a valid PDF"
            );
            assert!(
                count_occurrences(bytes, b"/DCTDecode") > 0,
                "{label}: image should be embedded"
            );
        }
    }

    #[test]
    fn background_image_on_a_plain_div_is_embedded_as_a_dctdecode_xobject_end_to_end() {
        // Check the whole pipeline (parsing, the cascade, `resolve_background_images` and PDF
        // XObject writing). The `<div>` has neither a `background-color` nor borders.

        let html = format!(
            r#"<html><body><div style="background-image: url('{}'); width: 32px; height: 24px;"></div></body></html>"#,
            data_uri(JPEG_FIXTURE_PATH, "image/jpeg")
        );

        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html.as_bytes()).unwrap();
        let bytes = engine.finish().unwrap();

        assert!(bytes.starts_with(b"%PDF-"));
        let jpeg_bytes = std::fs::read(JPEG_FIXTURE_PATH).unwrap();
        assert!(count_occurrences(&bytes, b"/DCTDecode") > 0);
        assert!(
            count_occurrences(&bytes, &jpeg_bytes) > 0,
            "the background-image's original JPEG bytes should be embedded verbatim"
        );
    }

    #[test]
    fn background_image_rendering_matches_between_batch_and_streaming_mode() {
        let html = format!(
            r#"<html><body><p>before</p><div style="background-image: url('{}'); width: 32px; height: 24px;"></div><p>after</p></body></html>"#,
            data_uri(JPEG_FIXTURE_PATH, "image/jpeg")
        );

        let run = |mode: Mode| {
            let options = EngineOptions {
                mode,
                fonts: vec![font_spec()],
                ..EngineOptions::default()
            };
            let mut engine = Engine::new(options, MemorySink::new());
            engine.feed(html.as_bytes()).unwrap();
            engine.finish().unwrap()
        };

        let batch_bytes = run(Mode::Batch);
        let streaming_bytes = run(Mode::Streaming);

        for (label, bytes) in [("batch", &batch_bytes), ("streaming", &streaming_bytes)] {
            assert!(
                bytes.starts_with(b"%PDF-"),
                "{label} output should be a valid PDF"
            );
            assert!(
                count_occurrences(bytes, b"/DCTDecode") > 0,
                "{label}: background image should be embedded"
            );
        }
    }

    #[test]
    fn a_broken_background_image_url_degrades_gracefully_instead_of_failing_the_whole_document() {
        // A failed fetch or decode leaves only that element's background image empty and does
        // not stop the whole document.
        let html = r#"<html><body><p>before</p>
            <div style="background-image: url('does-not-exist-anywhere.png'); width: 50px; height: 50px;"></div>
            <p>after</p></body></html>"#;

        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html.as_bytes()).unwrap();
        let bytes = engine
            .finish()
            .expect("a broken background-image url must not fail the whole document");

        assert!(bytes.starts_with(b"%PDF-"));
        assert_eq!(
            count_occurrences(&bytes, b"/DCTDecode"),
            0,
            "no image XObject should have been written for the failed fetch"
        );
    }

    #[test]
    fn a_broken_image_src_degrades_to_an_empty_box_instead_of_failing_the_whole_document() {
        // A failed fetch or decode leaves only that element empty and does not stop the whole
        // document (so a broken URL is not a DoS vector).
        let html = r#"<html><body><p>before</p>
            <img src="does-not-exist-anywhere.png" width="50" height="50">
            <p>after</p></body></html>"#;

        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html.as_bytes()).unwrap();
        let bytes = engine
            .finish()
            .expect("a broken image src must not fail the whole document");

        assert!(bytes.starts_with(b"%PDF-"));
        assert_eq!(
            count_occurrences(&bytes, b"/DCTDecode"),
            0,
            "no image XObject should have been written for the failed fetch"
        );
    }

    #[test]
    fn external_stylesheet_via_link_is_applied_end_to_end() {
        // Check the whole external stylesheet pipeline (<link> detection, fetch, parse,
        // cascade) by whether it really shows up in the PDF content stream as a difference in
        // font-size.
        let dir = std::env::temp_dir().join(format!(
            "sghtmltopdf-engine-test-{}-external_stylesheet",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.css"), b"p { font-size: 40px; }").unwrap();

        let html = r#"<html><head><link rel="stylesheet" href="main.css"></head>
            <body><p>hello</p></body></html>"#;
        let options = EngineOptions {
            fonts: vec![font_spec()],
            base_dir: Some(dir.clone()),
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html.as_bytes()).unwrap();
        let bytes = engine.finish().unwrap();

        assert!(bytes.starts_with(b"%PDF-"));
        let stream = decompressed_stream_bytes(&bytes);
        assert!(
            count_occurrences(&stream, b"/F0 40 Tf") > 0,
            "the font-size from the fetched external stylesheet should apply"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn external_stylesheet_matches_between_batch_and_streaming_mode() {
        let dir = std::env::temp_dir().join(format!(
            "sghtmltopdf-engine-test-{}-external_stylesheet_parity",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.css"), b"p { font-size: 40px; }").unwrap();

        let html = r#"<html><head><link rel="stylesheet" href="main.css"></head>
            <body><p>hello</p></body></html>"#;

        let run = |mode: Mode| {
            let options = EngineOptions {
                mode,
                fonts: vec![font_spec()],
                base_dir: Some(dir.clone()),
                ..EngineOptions::default()
            };
            let mut engine = Engine::new(options, MemorySink::new());
            engine.feed(html.as_bytes()).unwrap();
            engine.finish().unwrap()
        };

        let batch_bytes = run(Mode::Batch);
        let streaming_bytes = run(Mode::Streaming);

        for (label, bytes) in [("batch", &batch_bytes), ("streaming", &streaming_bytes)] {
            assert!(
                bytes.starts_with(b"%PDF-"),
                "{label} output should be a valid PDF"
            );
            let stream = decompressed_stream_bytes(bytes);
            assert!(
                count_occurrences(&stream, b"/F0 40 Tf") > 0,
                "{label}: the fetched external stylesheet's font-size should apply"
            );
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn at_import_inside_an_external_stylesheet_is_applied_end_to_end() {
        // Check the whole @import pipeline (fetching the <link>, detecting and recursively
        // fetching the @import, expanding, parsing, cascading) by whether it really shows up
        // in the PDF content stream as a difference in font-size.
        let dir = std::env::temp_dir().join(format!(
            "sghtmltopdf-engine-test-{}-at_import",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.css"), br#"@import url("base.css");"#).unwrap();
        std::fs::write(dir.join("base.css"), b"p { font-size: 40px; }").unwrap();

        let html = r#"<html><head><link rel="stylesheet" href="main.css"></head>
            <body><p>hello</p></body></html>"#;
        let options = EngineOptions {
            fonts: vec![font_spec()],
            base_dir: Some(dir.clone()),
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html.as_bytes()).unwrap();
        let bytes = engine.finish().unwrap();

        assert!(bytes.starts_with(b"%PDF-"));
        let stream = decompressed_stream_bytes(&bytes);
        assert!(
            count_occurrences(&stream, b"/F0 40 Tf") > 0,
            "the font-size from the @import-ed stylesheet should apply"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn at_import_matches_between_batch_and_streaming_mode() {
        let dir = std::env::temp_dir().join(format!(
            "sghtmltopdf-engine-test-{}-at_import_parity",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.css"), br#"@import url("base.css");"#).unwrap();
        std::fs::write(dir.join("base.css"), b"p { font-size: 40px; }").unwrap();

        let html = r#"<html><head><link rel="stylesheet" href="main.css"></head>
            <body><p>hello</p></body></html>"#;

        let run = |mode: Mode| {
            let options = EngineOptions {
                mode,
                fonts: vec![font_spec()],
                base_dir: Some(dir.clone()),
                ..EngineOptions::default()
            };
            let mut engine = Engine::new(options, MemorySink::new());
            engine.feed(html.as_bytes()).unwrap();
            engine.finish().unwrap()
        };

        let batch_bytes = run(Mode::Batch);
        let streaming_bytes = run(Mode::Streaming);

        for (label, bytes) in [("batch", &batch_bytes), ("streaming", &streaming_bytes)] {
            assert!(
                bytes.starts_with(b"%PDF-"),
                "{label} output should be a valid PDF"
            );
            let stream = decompressed_stream_bytes(bytes);
            assert!(
                count_occurrences(&stream, b"/F0 40 Tf") > 0,
                "{label}: the @import-ed stylesheet's font-size should apply"
            );
        }

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn streaming_mode_rejects_a_late_link_stylesheet_after_body_starts() {
        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(b"<body><p>x</p>").unwrap();

        match engine.feed(br#"<link rel="stylesheet" href="late.css">"#) {
            Err(EngineError::UnsupportedInStreamingMode(_)) => {}
            other => panic!("expected UnsupportedInStreamingMode, got {other:?}"),
        }
    }

    #[test]
    fn streaming_mode_allows_a_late_link_that_is_not_a_stylesheet() {
        // A link other than rel="stylesheet" (a favicon, say) should be outside streaming
        // mode's restriction even when it appears after <body>.
        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(b"<body><p>x</p>").unwrap();
        engine
            .feed(br#"<link rel="icon" href="favicon.ico">"#)
            .expect("a non-stylesheet <link> after <body> should not be rejected");
    }

    #[test]
    fn a_failed_external_stylesheet_does_not_fail_the_whole_document() {
        // A failed fetch of an external stylesheet ignores only that stylesheet and does not
        // stop the whole document (the same policy as images).
        let html = r#"<html><head><link rel="stylesheet" href="does-not-exist.css"></head>
            <body><p>hello</p></body></html>"#;
        let options = EngineOptions {
            fonts: vec![font_spec()],
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html.as_bytes()).unwrap();
        let bytes = engine
            .finish()
            .expect("a broken external stylesheet must not fail the whole document");

        assert!(bytes.starts_with(b"%PDF-"));
    }
}
