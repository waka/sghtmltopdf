//! Running the convert subcommand (the default when no subcommand is given).

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use clap::ArgMatches;

use crate::engine::{
    DocumentOptions, Engine, EngineError, EngineOptions, FontSpec as EngineFontSpec,
    HeaderFooterHtml, HeaderFooterPlaceholders, TocHeading, TocSettings,
};
use crate::sink::{FileSink, Sink, StdoutSink};

use super::converter::Document;
use super::header_footer::PlaceholderValues;
use super::options::{ConvertArgs, FontArg, STD_STREAM};
use super::toc::{build_toc_html_of_documents, TocEntry};
use super::ConvertError;

/// Wraps the output target (file or stdout) in a single type.
/// [`Engine`] is generic over `S: Sink`, so the branching is absorbed here.
enum OutputSink {
    File(FileSink),
    Stdout(StdoutSink),
}

impl Sink for OutputSink {
    type Output = ();
    type Error = io::Error;

    fn write(&mut self, bytes: &[u8]) -> Result<(), Self::Error> {
        match self {
            Self::File(sink) => sink.write(bytes),
            Self::Stdout(sink) => sink.write(bytes),
        }
    }

    fn finish(self) -> Result<Self::Output, Self::Error> {
        match self {
            Self::File(sink) => sink.finish(),
            Self::Stdout(sink) => sink.finish(),
        }
    }
}

pub fn run(args: &ConvertArgs, matches: &ArgMatches) -> Result<(), ConvertError> {
    let fonts = args.font_specs(matches).map_err(ConvertError::Usage)?;
    args.validate_inputs().map_err(ConvertError::Usage)?;
    let output_path = args.output_path().map_err(ConvertError::Usage)?;

    let sink = match output_path.as_ref() {
        Some(path) => OutputSink::File(FileSink::create(path).map_err(|e| {
            ConvertError::Input(format!("failed to create {}: {e}", path.display()))
        })?),
        None => OutputSink::Stdout(StdoutSink::new()),
    };

    let documents = args.inputs.iter().map(|input| open_input(input));
    render_documents_with(args, &fonts, documents, sink)?;

    if !args.is_quiet() {
        match output_path.as_ref() {
            Some(path) => eprintln!("wrote the PDF to {}", path.display()),
            None => eprintln!("wrote the PDF to standard output"),
        }
    }
    Ok(())
}

/// How much of a single `read` is handed to `Engine::feed` at a time.
const FEED_CHUNK: usize = 64 * 1024;

/// Convert the HTML read from `reader` and write the result to `sink`.
///
/// [`render_documents_with`] for the one document of a request to the HTTP server
/// ([`super::server`]) or of [`super::Converter::render`].
pub(crate) fn render_with<S: Sink<Error = io::Error>>(
    args: &ConvertArgs,
    fonts: &[FontArg],
    reader: impl Read,
    sink: S,
) -> Result<S::Output, ConvertError> {
    let document = Document::new(reader);
    render_documents_with(args, fonts, std::iter::once(Ok(document)), sink)
}

/// Convert `documents` in order into one PDF and write it to `sink`.
///
/// The shared execution path for the CLI (`run`), the HTTP server ([`super::server`]) and
/// [`super::Converter`]. Fonts are resolved by the caller and passed in (the CLI uses the
/// order the `--font` options appear in; the server builds them from its startup options).
///
/// The input is passed to `Engine::feed` in chunks rather than read to the end.
/// Only the prefix needed to detect the encoding is buffered internally by
/// [`crate::html::StreamingDecoder`]. A document is taken from `documents` only once the
/// one before has been read and dropped.
pub(crate) fn render_documents_with<'a, S: Sink<Error = io::Error>>(
    args: &ConvertArgs,
    fonts: &[FontArg],
    documents: impl IntoIterator<Item = Result<Document<'a>, ConvertError>>,
    sink: S,
) -> Result<S::Output, ConvertError> {
    let (base_dir, base_href) = resolve_base(args)?;

    // The CLI's page settings are the *initial* values: an author `@page` declaration wins
    // per property. `engine::apply_page_rule_settings_override` does the merging.
    let settings = args.page_settings().map_err(ConvertError::Usage)?;
    args.validate_scaling().map_err(ConvertError::Usage)?;
    let content_options = args.content_options().map_err(ConvertError::Input)?;

    // Fold the simple header/footer options into `@page` rules.
    let replacements = args.replacements().map_err(ConvertError::Usage)?;
    let placeholders = PlaceholderValues::new(args.title.clone(), replacements);
    let extra_page_css = args.simple_header_footer().to_page_css(&placeholders);

    // For `--header-html`/`--footer-html`, expand at read time every placeholder that is the
    // same on every page; the engine fills the rest in per page and per document.
    // The cover is not in any document, so everything in it is expanded here.
    let cover_html = read_optional_html(args.cover.as_deref())?
        .map(|html| placeholders.expand_all(&html, 1, None));

    // Table of contents. Building the HTML lives in the CLI layer (`cli::toc`); the engine
    // just receives it as a "heading list -> HTML" function.
    let toc_options = args.toc_options();
    let back_links = args.enable_toc_back_links;
    let toc_settings = TocSettings {
        enabled: args.toc,
        build_html: std::rc::Rc::new(move |headings: &[TocHeading]| {
            let entries: Vec<TocEntry> = headings
                .iter()
                .enumerate()
                .map(|(i, h)| TocEntry {
                    level: h.level,
                    title: h.title.clone(),
                    page: h.body_page,
                    anchor: h.anchor.clone(),
                    back_anchor: back_links.then(|| format!("__sgtocback_{i}")),
                })
                .collect();
            let mut documents = Vec::new();
            let mut rest = entries.as_slice();
            for run in headings.chunk_by(|a, b| a.document_index == b.document_index) {
                let (document, after) = rest.split_at(run.len());
                documents.push(document);
                rest = after;
            }
            build_toc_html_of_documents(&documents, &toc_options)
        }),
        back_links,
    };

    let header_footer_html = HeaderFooterHtml {
        header: match &args.header_html_content {
            Some(html) => Some(html.clone()),
            None => read_optional_html(args.header_html.as_deref())?,
        }
        .map(|html| placeholders.expand_shared(&html)),
        footer: match &args.footer_html_content {
            Some(html) => Some(html.clone()),
            None => read_optional_html(args.footer_html.as_deref())?,
        }
        .map(|html| placeholders.expand_shared(&html)),
        placeholders: HeaderFooterPlaceholders {
            page_token: "[page]".to_string(),
            total_pages_token: "[topage]".to_string(),
            site_page_token: "[sitepage]".to_string(),
            site_pages_token: "[sitepages]".to_string(),
            title_token: "[title]".to_string(),
            doctitle_token: "[doctitle]".to_string(),
            webpage_token: "[webpage]".to_string(),
        },
    };

    let engine_options = EngineOptions {
        mode: args.mode(),
        settings,
        fonts: fonts
            .iter()
            .map(|spec| EngineFontSpec {
                path: spec.path.clone(),
                index: spec.index,
            })
            .collect(),
        generic_fonts: args
            .generic_font_specs()
            .into_iter()
            .map(|(family, spec)| {
                (
                    family,
                    EngineFontSpec {
                        path: spec.path,
                        index: spec.index,
                    },
                )
            })
            .collect(),
        base_dir: base_dir.clone(),
        base_href,
        allow_remote_assets: args.allow_remote_assets,
        disable_system_fonts: args.disable_system_fonts,
        output: args.pdf_output_options(),
        content: content_options,
        local_access: args.local_access().map_err(ConvertError::Input)?,
        extra_page_css,
        deadline: args.deadline,
        header_footer_html,
        cover_html,
        toc: toc_settings,
        page_offset: args.page_offset,
        smart_shrinking: args.enable_smart_shrinking,
    };

    let mut engine = Engine::new(engine_options, sink);
    let mut any = false;
    for document in documents {
        let Document {
            html,
            base_dir: own_dir,
            webpage,
        } = document?;
        let options = DocumentOptions {
            // An explicit `--base-url` directory applies to every document.
            base_dir: base_dir.clone().or(own_dir),
            webpage,
        };
        engine.begin_document(options).map_err(engine_error)?;
        feed(&mut engine, html, args.encoding.as_deref())?;
        any = true;
    }
    if !any {
        return Err(ConvertError::Usage("no document was given".to_string()));
    }
    engine.finish().map_err(engine_error)
}

/// Feed the HTML of one document to `engine` as it is read.
fn feed<S: Sink<Error = io::Error>>(
    engine: &mut Engine<S>,
    mut reader: impl Read,
    encoding: Option<&str>,
) -> Result<(), ConvertError> {
    // Normalise the input to UTF-8 (BOM > --encoding > <meta charset> > UTF-8) and
    // `feed` it as it is read.
    let mut decoder = crate::html::StreamingDecoder::new(encoding).map_err(ConvertError::Usage)?;
    let mut buffer = vec![0u8; FEED_CHUNK];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|e| ConvertError::Input(format!("failed to read the input: {e}")))?;
        if read == 0 {
            break;
        }
        let text = decoder.push(&buffer[..read]);
        if !text.is_empty() {
            engine.feed(text.as_bytes()).map_err(engine_error)?;
        }
    }
    let tail = decoder.finish();
    if !tail.is_empty() {
        engine.feed(tail.as_bytes()).map_err(engine_error)?;
    }
    Ok(())
}

/// Map an `EngineError` to an exit code. Write failures and font-loading failures are
/// resource errors (2); the engine's own limits are rendering errors (3).
fn engine_error(e: EngineError<io::Error>) -> ConvertError {
    match e {
        EngineError::Io(e) => ConvertError::Input(format!("failed to write the PDF: {e}")),
        EngineError::Font(msg) => ConvertError::Input(msg),
        EngineError::UnsupportedInStreamingMode(msg) => ConvertError::Render(msg.to_string()),
        // This is a problem with the input HTML, so treat it as an input error (server mode
        // then returns 400: "the HTML you sent is invalid", not "the server broke").
        e @ EngineError::DepthLimitExceeded { .. } => ConvertError::Input(e.to_string()),
        e @ EngineError::NodeLimitExceeded { .. } => ConvertError::Input(e.to_string()),
        e @ EngineError::TimedOut => ConvertError::Timeout(e.to_string()),
        e @ EngineError::PageNumberOverflow(_) => ConvertError::Render(e.to_string()),
        EngineError::MediaLoad(msg) => {
            ConvertError::Input(format!("failed to fetch a resource: {msg}"))
        }
    }
}

/// Read the `--header-html`/`--footer-html`/`--cover` file.
fn read_optional_html(path: Option<&Path>) -> Result<Option<String>, ConvertError> {
    let Some(path) = path else {
        return Ok(None);
    };
    let bytes = std::fs::read(path)
        .map_err(|e| ConvertError::Input(format!("failed to read {}: {e}", path.display())))?;
    let text = crate::html::decode_html(&bytes, None).map_err(ConvertError::Usage)?;
    Ok(Some(text))
}

/// Open an input of the command line, whose relative references resolve against the directory
/// holding it (the current directory for standard input).
///
/// It stays a `Read`, so a large HTML file is never held in memory whole.
fn open_input(input: &str) -> Result<Document<'static>, ConvertError> {
    if input == STD_STREAM {
        return Ok(Document::new(io::stdin().lock()).with_webpage(input));
    }
    let path = Path::new(input);
    let file = std::fs::File::open(path)
        .map_err(|e| ConvertError::Input(format!("failed to read {}: {e}", path.display())))?;
    let document = Document::new(file).with_webpage(input);
    Ok(match path.parent() {
        Some(dir) => document.with_base_dir(dir),
        None => document,
    })
}

/// What `--base-url` says relative references resolve against, for every document: a
/// directory, or a default for `<base href>`. Without a directory, each document has its own.
///
/// * If `--base-url` is an http(s) URL, pass it as the default for `<base href>`
///   (a `<base href>` in the HTML still wins)
/// * If `--base-url` is a directory, use it as the base directory for local resolution
fn resolve_base(args: &ConvertArgs) -> Result<(Option<PathBuf>, Option<String>), ConvertError> {
    let Some(base_url) = args.base_url.as_deref() else {
        return Ok((None, None));
    };

    let lower = base_url.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok((None, Some(base_url.to_string())));
    }

    let dir = PathBuf::from(base_url);
    if !dir.is_dir() {
        return Err(ConvertError::Input(format!(
            "--base-url must be a directory or an http(s) URL: {base_url}"
        )));
    }
    Ok((Some(dir), None))
}
