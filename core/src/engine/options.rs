//! The options of an [`Engine`](super::Engine) and of each document given to it.

use std::path::PathBuf;

use crate::layout::PageSettings;
use crate::pdf::PdfOutputOptions;

use super::overlays::HeaderFooterHtml;
use super::toc::TocSettings;

/// What one document of a PDF of several brings besides its HTML, for
/// [`Engine::begin_document`](super::Engine::begin_document).
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct DocumentOptions {
    /// The directory its relative references resolve against, and, with no
    /// [`LocalAccess::allowed_dirs`], the only one it may read local files from. `None` uses
    /// [`EngineOptions::base_dir`].
    pub base_dir: Option<PathBuf>,
    /// Where the document came from, which
    /// [`HeaderFooterPlaceholders::webpage_token`](super::HeaderFooterPlaceholders::webpage_token)
    /// stands for.
    pub webpage: Option<String>,
}

/// Selects batch or streaming processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Build the whole DOM first and lay it out in one pass when
    /// [`Engine::finish`](super::Engine::finish) is called.
    ///
    /// Every CSS feature the engine supports is available.
    #[default]
    Batch,
    /// Lay out and write each top-level element under `<body>` as soon as it has been
    /// parsed, then release it, so memory does not grow with the document.
    ///
    /// Features that need the whole document are rejected with
    /// [`EngineError::UnsupportedInStreamingMode`](super::EngineError::UnsupportedInStreamingMode):
    /// a `<style>` after `<body>` has started, and the like. Total-dependent margin boxes and HTML
    /// headers/footers are written at finalization using forward-referenced PDF forms. A TOC
    /// retains heading metadata only; its pages are written last but ordered before the body in
    /// the final page tree.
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

/// The initialisation options for [`Engine`](super::Engine).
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
