//! The `Mode::Batch` pipeline: each document is laid out as a whole, then its pages are written.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::fonts::{
    load_fonts_for_uncovered_chars, load_missing_system_fonts, load_new_font_faces,
    warn_uncovered_chars, FontCollection,
};
use crate::html::{
    collect_anchor_targets, find_base_href, find_document_language, find_document_title, Dom,
    NodeId,
};
use crate::img::{DocumentImageCache, ImageFetcher};
use crate::layout::{
    paginate_document_with_absolutes, resolve_background_images, Page, PageSettings,
};
use crate::pdf::{
    collect_tag_roles, DestinationScope, DocumentSetup, DocumentValues, ImageAssetCache,
    LinkSettings, PageRole, PreparedImage, StreamingPdfWriter, SvgFontDb, TagRole,
};
use crate::sink::Sink;
use crate::style::{
    compute_styles, extract_author_stylesheet, root_custom_properties, rules_use_page_count,
    user_agent_stylesheet, ComputedStyle, CustomProperties, DocumentPage, PageRule, Stylesheet,
};

use super::{
    append_user_stylesheets, apply_content_options, apply_page_rule_settings_override,
    build_toc_pages, check_deadline, check_document_limits, checked_page_count_add,
    checked_page_overlays, collect_bookmarks, collect_headings, ensure_default_font,
    fonts_for_document, front_setup, load_overlay_font_faces, page_rules_with_extra,
    paginate_shrunk, pdf_title, render_standalone_document, scaled_page_settings, shrunk_setup,
    write_toc_pages, Engine, EngineError, EngineOptions, Fonts, PageNumberPlan, PageValues, Pdf,
    StandalonePages, TocHeading, TocPages,
};

impl<S: Sink> Engine<S> {
    /// Lay the current document out and write its pages, with the cover and the table of
    /// contents before those of the first.
    pub(super) fn render_batch_document(
        &mut self,
        last: bool,
    ) -> Result<(), EngineError<S::Error>> {
        let base_dir = self.base_dir();
        let dom = std::mem::take(&mut self.parser).finish();
        let options = &self.options;
        // `parser.finish()` can add nodes while closing unclosed tags, so it is checked here
        // as well as on `feed` (the recursive DOM walk starts right after this).
        check_deadline(options.deadline)?;
        check_document_limits(dom.max_depth(), dom.node_count())?;
        // With other documents the total is not known yet, and what needs it is drawn at
        // the end.
        let several = !last || self.document_index > 0;
        let scope = DestinationScope::new(self.document_index);

        let doctitle = self
            .pdf
            .as_ref()
            .map(|pdf| pdf.first.values.doctitle.clone());
        let webpage = self.document.webpage.clone().unwrap_or_default();
        let mut source = BatchSource::new(dom, options, base_dir, webpage, doctitle);
        // The candidate destinations for `<a href="#id">`.
        let mut anchor_ids: HashMap<NodeId, String> =
            collect_anchor_targets(&source.dom).into_iter().collect();
        let (fonts, font_error) = load_document_fonts(
            &mut self.fonts,
            &source,
            options,
            &self.overlay_cache.stylesheets,
        )?;
        let tag_roles = if options.output.tagged {
            collect_tag_roles(&source.dom)
        } else {
            HashMap::new()
        };

        // `<text>` inside an SVG is drawn with the document's fonts. Topping the fonts up
        // (`load_missing_system_fonts` and friends) is already done before this point.
        let image_cache = ImageAssetCache::with_fetcher(source.fetcher(options))
            .with_svg_fonts(SvgFontDb::from_collection(fonts));
        // A `background-image` is draw-time-only information that does not affect layout
        // sizing, so it can be built once from the whole document's `styles`, independently
        // of `resolve_images` (box tree construction).
        let background_images = if options.content.load_images {
            resolve_background_images(&source.styles, &image_cache)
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
        let styles = &source.styles;
        let (pages, factor) = paginate_shrunk(
            &mut source.dom,
            styles,
            &source.page_settings,
            options.output.zoom,
            options.smart_shrinking,
            options.deadline,
            |dom, settings| {
                paginate_document_with_absolutes(dom, styles, fonts, settings, &image_cache)
            },
        )?;

        let pages_before = self
            .pdf
            .as_ref()
            .map_or(0, |pdf| pdf.writer.body_page_count());
        // A table of contents over several documents is only complete after the last, so it
        // is written then, as under `Mode::Streaming`.
        let toc_at_end = options.toc.enabled && several;
        let mut back_links = HashMap::new();
        let headings = if options.toc.enabled {
            let earlier = self.pdf.as_ref().map_or(0, |pdf| pdf.headings.len());
            toc_headings(
                &source.dom,
                &pages,
                &mut anchor_ids,
                scope,
                pages_before,
                options.toc.back_links.then_some((earlier, &mut back_links)),
            )
        } else {
            Vec::new()
        };

        let front = match self.pdf {
            None => Some(FrontPages::lay_out(
                &source,
                options,
                fonts,
                (!toc_at_end).then_some(headings.as_slice()),
            )?),
            Some(_) => None,
        };
        let numbering = PageNumberPlan::new(
            front.as_ref().map_or(0, |front| front.cover.0.len()),
            front.as_ref().map_or(0, |front| front.toc.pages.0.len()),
            checked_page_count_add(pages_before, pages.len(), "the total page count overflowed")?,
            options.page_offset,
        )?;

        // `counter(pages)` and HTML header/footer totals exclude the cover
        // and include the TOC and body pages.
        let total_pages = if !several
            && (rules_use_page_count(&source.page_rules)
                || options.header_footer_html.uses_total_pages())
        {
            Some(numbering.total_pages()?)
        } else {
            None
        };

        // The tag roles of the first document are given to the writer as it is made.
        let tag_roles = if let Some(front) = front {
            let sink = self
                .sink
                .take()
                .expect("the sink is held until the writer is made");
            let mut writer = new_writer(sink, &source, options, fonts, tag_roles)?;
            // With the TOC at the end, every body page number moves by its length.
            writer.defer_page_overlays(
                toc_at_end || (several && options.header_footer_html.uses_total_pages()),
            );
            // The write order is cover, then TOC, then body. Page numbers do not count the
            // cover and start from `1 + --page-offset` at the TOC.
            write_cover_pages(&mut writer, &front.cover, &front.setup, fonts, total_pages)?;
            write_toc_pages(
                &mut writer,
                &front.toc,
                &front.setup,
                &numbering,
                total_pages,
                fonts,
                options,
                &mut self.overlay_cache,
            )?;
            self.pdf = Some(Pdf::new(writer, front.setup));
            None
        } else {
            Some(tag_roles)
        };

        let document = source.setup(options, fonts, factor);
        let pdf = self.pdf.as_mut().expect("made for the first document");
        if self.document_index > 0 {
            pdf.later_fonts.push(document.fonts.clone());
        }
        if toc_at_end {
            pdf.headings.extend(headings);
        }
        // The cover and the TOC are separate documents whose `NodeId`s would collide with the
        // body's, so the body's bookmarks are registered only after them.
        pdf.writer
            .begin_document(scope, document, anchor_ids, tag_roles);
        pdf.writer
            .add_back_links(back_links.iter().map(|(&node, name)| (node, name.as_str())));
        pdf.writer.add_bookmarks(collect_bookmarks(
            &source.dom,
            &source.styles,
            source.dom.document(),
            &mut pdf.bookmark_count,
        ));

        for (index, page) in pages.iter().enumerate() {
            check_deadline(options.deadline)?;
            let number = numbering.displayed_body_page(pages_before + index)?;
            if !options.header_footer_html.is_empty() && !pdf.writer.defers_page_overlays() {
                let values = PageValues {
                    number,
                    total: total_pages,
                    at: DocumentPage {
                        starts: false,
                        number: index + 1,
                        count: Some(pages.len()),
                    },
                    document: &source.values,
                };
                pdf.writer.set_page_overlays(checked_page_overlays(
                    options,
                    fonts,
                    &source.page_settings,
                    &values,
                    &mut self.overlay_cache,
                )?);
            }
            pdf.writer.set_next_page_role(PageRole::Body);
            pdf.writer.set_next_page_number(Some(number));
            pdf.writer
                .write_page(page, &source.styles, &background_images, fonts, total_pages)
                .map_err(EngineError::Io)?;
        }

        if options.content.abort_on_media_error {
            if let Some(err) = image_cache
                .had_errors()
                .or_else(|| source.css_cache.had_errors())
                .or(font_error)
            {
                return Err(EngineError::MediaLoad(err));
            }
        }
        Ok(())
    }
}

/// A parsed document with its styles, and what its own `@page` rules, `<base href>` and title
/// say.
struct BatchSource {
    dom: Dom,
    base_dir: PathBuf,
    base_href: Option<String>,
    author: Stylesheet,
    css_cache: DocumentImageCache,
    styles: HashMap<NodeId, Rc<ComputedStyle>>,
    root_properties: CustomProperties,
    values: DocumentValues,
    page_rules: Vec<PageRule>,
    /// Before the zoom and smart shrinking.
    page_settings: PageSettings,
}

impl BatchSource {
    /// Load the style sheets of `dom` and compute its styles. `doctitle` is the title of the
    /// PDF, or `None` for the first document, which gives it.
    fn new(
        dom: Dom,
        options: &EngineOptions,
        base_dir: PathBuf,
        webpage: String,
        doctitle: Option<String>,
    ) -> Self {
        let mut ua = user_agent_stylesheet();
        append_user_stylesheets(&mut ua, &options.content.user_stylesheets);
        let base_href = find_base_href(&dom).or_else(|| options.base_href.clone());
        let css_cache = DocumentImageCache::new();
        let author = extract_author_stylesheet(
            &dom,
            &asset_fetcher(options, &base_dir, &base_href),
            &css_cache,
        );
        let mut styles = compute_styles(&dom, &ua, &author);
        apply_content_options(&mut styles, &options.content);
        let root_properties = root_custom_properties(&dom, &ua, &author);
        let title = find_document_title(&dom).unwrap_or_default();
        let values = DocumentValues {
            doctitle: doctitle.unwrap_or_else(|| pdf_title(&options.output, &title)),
            title,
            webpage,
        };
        let page_rules = page_rules_with_extra(
            options.extra_page_css.as_deref(),
            &author.page_rules,
            &root_properties,
            &options.header_footer_html.placeholders,
            &values,
        );
        let page_settings = apply_page_rule_settings_override(options.settings, &page_rules);
        Self {
            dom,
            base_dir,
            base_href,
            author,
            css_cache,
            styles,
            root_properties,
            values,
            page_rules,
            page_settings,
        }
    }

    /// A fetcher for what the document refers to.
    fn fetcher(&self, options: &EngineOptions) -> ImageFetcher {
        asset_fetcher(options, &self.base_dir, &self.base_href)
    }

    /// The setup the document's pages are written with, for pages made `factor` times larger.
    fn setup(
        &self,
        options: &EngineOptions,
        fonts: &FontCollection,
        factor: f32,
    ) -> Rc<DocumentSetup> {
        Rc::new(DocumentSetup {
            settings: scaled_page_settings(&self.page_settings, factor),
            unshrunk: self.page_settings,
            scale: options.output.scale / factor,
            page_rules: self.page_rules.clone(),
            base_href: self.base_href.clone(),
            fonts: fonts.view(),
            values: self.values.clone(),
        })
    }
}

fn asset_fetcher(
    options: &EngineOptions,
    base_dir: &Path,
    base_href: &Option<String>,
) -> ImageFetcher {
    ImageFetcher::new(base_dir.to_path_buf(), options.allow_remote_assets)
        .with_base_href(base_href.clone())
        .with_local_access(
            options.local_access.allow,
            options.local_access.allowed_dirs.clone(),
        )
}

/// Load the fonts of the document, and those of the header and footer. Also returns what went
/// wrong with an `@font-face`, for `--load-media-error-handling abort`.
fn load_document_fonts<'a, E>(
    fonts: &'a mut Option<Fonts>,
    source: &BatchSource,
    options: &EngineOptions,
    overlay_stylesheets: &DocumentImageCache,
) -> Result<(&'a FontCollection, Option<String>), EngineError<E>> {
    let Fonts {
        system: system_fonts,
        collection: fonts,
    } = fonts_for_document(fonts, options)?;
    let body_error = load_new_font_faces(
        &source.author.font_faces,
        &source.fetcher(options),
        system_fonts,
        fonts,
    );
    load_missing_system_fonts(fonts, &source.styles, system_fonts);
    // Top up from character coverage the characters a family name gives no clue about
    // (Japanese with no `font-family`, say). It need not come before `ensure_default_font`,
    // but getting the document's own fonts in place before adding the default keeps the
    // order of the faces easier to read.
    load_fonts_for_uncovered_chars(fonts, &source.dom, &source.styles, system_fonts);
    ensure_default_font(fonts, system_fonts)?;
    // After the document's own faces, so those win over the header's and footer's of
    // the same family, and for each document, so they are in its view.
    let overlay_error = load_overlay_font_faces(
        &options.header_footer_html,
        options.allow_remote_assets,
        system_fonts,
        overlay_stylesheets,
        fonts,
    );
    // Warn if any character remains undrawable even after topping up.
    warn_uncovered_chars(fonts, &source.dom, &source.styles, &mut HashSet::new());
    Ok((fonts, body_error.or(overlay_error)))
}

/// Collect the headings for the table of contents. A heading with no `id` is given an automatic
/// `id`, which is added to `anchor_ids`.
///
/// To link the headings back to their entries, `back_links` has the number of headings in the
/// documents before, and takes the name of each heading's entry.
fn toc_headings(
    dom: &Dom,
    pages: &[Page],
    anchor_ids: &mut HashMap<NodeId, String>,
    scope: DestinationScope,
    pages_before: usize,
    mut back_links: Option<(usize, &mut HashMap<NodeId, String>)>,
) -> Vec<TocHeading> {
    collect_headings(
        dom,
        pages.iter().map(|page| page.boxes.as_slice()),
        anchor_ids,
        0,
        scope.index(),
    )
    .into_iter()
    .enumerate()
    .map(|(index, (node, mut heading))| {
        heading.body_page += pages_before;
        if let Some((earlier, names)) = &mut back_links {
            let name = heading.set_back_anchor(*earlier + index);
            names.insert(node, name.to_owned());
        }
        heading
    })
    .collect()
}

/// The cover and the table of contents, which come before the first document.
struct FrontPages {
    /// They are written with the first document's setup, as pages of the PDF rather than of
    /// that document, each with a factor of its own.
    setup: Rc<DocumentSetup>,
    cover: StandalonePages,
    toc: TocPages,
}

impl FrontPages {
    /// `headings` is `None` where the table of contents is written after the last document.
    fn lay_out<E>(
        first: &BatchSource,
        options: &EngineOptions,
        fonts: &FontCollection,
        headings: Option<&[TocHeading]>,
    ) -> Result<Self, EngineError<E>> {
        let setup = front_setup(
            &first.setup(options, fonts, 1.0),
            options,
            &first.author.page_rules,
            &first.root_properties,
        );
        let cover = match &options.cover_html {
            Some(html) => render_standalone_document(
                html,
                fonts,
                &first.page_settings,
                options.output.zoom,
                options.smart_shrinking,
                options.deadline,
            )?,
            None => (Vec::new(), HashMap::new(), 1.0),
        };
        // The table of contents shifts the body's page numbers by its own page count, so it
        // is rebuilt up to three times until the page count converges.
        let toc = match headings {
            Some(headings) if options.toc.enabled => build_toc_pages(
                headings,
                &options.toc,
                options.page_offset,
                fonts,
                &first.page_settings,
                options.output.zoom,
                options.smart_shrinking,
                options.deadline,
            )?,
            _ => TocPages::none(),
        };
        Ok(Self { setup, cover, toc })
    }
}

/// Make the writer of the PDF, whose title and language are those of its `first` document.
fn new_writer<S: Sink>(
    sink: S,
    first: &BatchSource,
    options: &EngineOptions,
    fonts: &FontCollection,
    tag_roles: HashMap<NodeId, TagRole>,
) -> Result<StreamingPdfWriter<S>, EngineError<S::Error>> {
    let mut output = options.output.clone();
    output
        .metadata
        .fill_title_from_document(find_document_title(&first.dom));
    output
        .metadata
        .fill_language_from_document(find_document_language(&first.dom));
    StreamingPdfWriter::with_options(
        fonts,
        first.page_settings,
        sink,
        first.page_rules.clone(),
        LinkSettings {
            // Each document brings its own anchors (`begin_document`).
            anchor_names: HashMap::new(),
            base_href: first.base_href.clone(),
            external: options.content.external_links,
            internal: options.content.internal_links,
            keep_relative: options.content.keep_relative_links,
            bookmarks: HashMap::new(),
        },
        output,
        tag_roles,
    )
    .map_err(EngineError::Io)
}

/// Write the cover, whose pages have no number, no margin boxes and no header or footer.
///
/// Like the table of contents, it is a separate document whose `NodeId`s would collide with the
/// body's, and it has no anchors of its own that anything links to. Both are in the first
/// scope: their `#id` links go to the first document's destinations.
fn write_cover_pages<S: Sink>(
    writer: &mut StreamingPdfWriter<S>,
    (pages, styles, factor): &StandalonePages,
    setup: &DocumentSetup,
    fonts: &FontCollection,
    total_pages: Option<usize>,
) -> Result<(), EngineError<S::Error>> {
    writer.begin_document(
        DestinationScope::FIRST,
        shrunk_setup(setup, *factor),
        HashMap::new(),
        None,
    );
    let no_images: HashMap<NodeId, Rc<PreparedImage>> = HashMap::new();
    for page in pages {
        writer.set_next_page_role(PageRole::Cover);
        writer.set_next_page_number(None);
        writer
            .write_page(page, styles, &no_images, fonts, total_pages)
            .map_err(EngineError::Io)?;
    }
    Ok(())
}
