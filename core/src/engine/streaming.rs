//! The `Mode::Streaming` pipeline: each top-level element directly under `<body>` goes
//! through style computation, layout, pagination, PDF writing and DOM release as soon as it
//! is final (see the parent module's docs).
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use super::fonts::warn_unresolved_font_families;
use super::toc::record_streaming_headings;
use super::{
    append_user_stylesheets, apply_content_options, apply_page_rule_settings_override,
    build_page_overlays, check_deadline, checked_page_count_add, collect_bookmarks,
    collect_headings, ensure_default_font, fonts_for_document, front_setup,
    load_overlay_font_faces, page_rules_with_extra, pdf_title, render_standalone_document,
    scaled_page_settings, shrunk_setup, Engine, EngineError, EngineOptions, Fonts, OverlayCache,
    PageValues, Pdf, TocHeading,
};
use crate::fonts::{
    ensure_cjk_fallback_font, load_new_font_faces, warn_uncovered_chars, FontCollection,
};
use crate::html::{
    collect_anchor_targets, collect_anchor_targets_in_subtree, find_base_href,
    find_document_language, find_document_title, Dom, NodeId,
};
use crate::img::{DocumentImageCache, ImageFetcher};
use crate::layout::{
    build_box_for_element, build_box_for_inline_run, build_box_for_table_run,
    collapse_adjacent_margins, collect_completed_subtree_roots, has_visible_decoration,
    layout_document_from_with_absolutes, layout_out_of_flow_root, resolve_background_images,
    resolve_border, resolve_images, resolve_lpa_or_zero, resolve_padding,
    resolve_width_and_horizontal_margins, shift_box_y_in_place, top_level_kind, LaidOutBox,
    LayoutBox, Page, PageSettings, PositionedBox, PositionedKind, PositionedLeftovers,
    StreamingPaginator, TopLevelKind,
};
use crate::pdf::{
    DestinationScope, DocumentSetup, DocumentValues, ImageAssetCache, LinkSettings, PageRole,
    PreparedImage, StreamingPdfWriter, SvgFontDb,
};
use crate::sink::Sink;
use crate::style::{
    compute_single_element_style, compute_styles_with_parent, extract_author_stylesheet,
    needs_preceding_siblings, root_custom_properties, streaming_unsafe_selectors,
    user_agent_stylesheet, ComputedStyle, DocumentPage, Float, LengthPercentageOrAuto, Stylesheet,
};

/// Builds the one box of a run of top-level nodes.
type BuildRunBox = fn(&Dom, &HashMap<NodeId, Rc<ComputedStyle>>, &[NodeId]) -> Option<LayoutBox>;

/// The state needed to process the top-level elements of one document under
/// `Mode::Streaming`, settled once when `<head>` closes (that is, when `<body>` is detected).
pub(super) struct StreamingState {
    ua: Stylesheet,
    author: Stylesheet,
    /// The persistent map accumulating the styles of every top-level element processed.
    /// One page can hold boxes from several top-level elements, so
    /// `StreamingPdfWriter::write_page` needs all of it.
    styles: HashMap<NodeId, Rc<ComputedStyle>>,
    /// The side map letting the decoded image of an element with a `background-image` be
    /// looked up by `NodeId`. Like `styles`, it accumulates the top-level elements processed
    /// so far.
    background_images: HashMap<NodeId, Rc<PreparedImage>>,
    root_font_size: f32,
    /// The CSS counter state. It depends on document order, so it has to persist across
    /// top-level elements and is held here alongside `root_font_size`.
    counters: HashMap<String, Vec<i32>>,
    /// The nesting depth of `quotes` (a single counter unrelated to the tree structure).
    quote_depth: i32,
    /// The computed style of the `<body>` element itself. Used as the parent style when
    /// computing each top-level element's styles.
    body_style: ComputedStyle,
    /// The containing width for a top-level element, reflecting `<body>`'s `padding`,
    /// `border` and `margin`.
    content_width: f32,
    /// `<body>`'s `margin-left` + `border-left` + `padding-left`.
    start_x: f32,
    /// The starting Y coordinate of the next top-level element (the accumulated height so far).
    cursor_y: f32,
    /// The effective bottom margin of the last in-flow top-level element, which collapses with
    /// the next one's top margin. `None` until the first one is laid out.
    prev_margin_bottom: Option<f32>,
    /// `<body>`'s top margin when it collapses with its first in-flow child's (no top border
    /// or padding, and `height: auto`, as batch requires).
    body_collapsible_margin_top: Option<f32>,
    /// The nodes of the `fixed` boxes' subtrees, which are drawn on every page from where they
    /// appear: the per-page freeing leaves their styles and background images alone.
    pinned: HashSet<NodeId>,
    /// The inline-level top-level elements (text included) since the last block. Batch wraps
    /// such a run in one anonymous block, so it is laid out when the run ends.
    inline_run: Vec<NodeId>,
    /// The top-level table boxes (`table-cell` and the like) since the last other box,
    /// which share one anonymous table. While it is not empty, `inline_run` holds only the
    /// whitespace met after them.
    table_run: Vec<NodeId>,
    /// The styles to free for each top-level box the paginator still holds, in document order.
    /// They move to `finished_runs` or `finished_undecorated` once the box is placed.
    unplaced: VecDeque<UnplacedStyles>,
    /// The nodes of the inline and table runs already placed, with the absolute index of the
    /// page each ends on: their styles are freed once that page is written.
    finished_runs: Vec<(usize, Vec<NodeId>)>,
    /// The top-level elements without a decoration already placed, with the absolute index
    /// of the page each ends on: their own styles are freed once that page is written.
    finished_undecorated: Vec<(usize, NodeId)>,
    /// The page the document is laid out on, made larger or smaller by the zoom.
    page_settings: PageSettings,
    /// The same page before the zoom (used to compute the overlay areas).
    unshrunk: PageSettings,
    /// The `font-family` names already warned about as unresolvable (so the same warning is
    /// not repeated).
    warned_font_families: Vec<String>,
    /// The characters already warned about as undrawable by any font. Streaming decides this
    /// per top-level element, so the characters already warned about are carried along to
    /// prevent duplicates.
    warned_uncovered_chars: HashSet<char>,
    /// Whether a `fixed` box, and an `absolute` one whose page was already written, have been
    /// warned about as not drawn (each is warned about once per document).
    warned_unplaced_fixed: bool,
    warned_unplaced_absolute: bool,
    /// Whether a processed top-level element may be freed along with its subtree.
    ///
    /// In a document using selectors that need the preceding sibling, such as `+`/`~` or
    /// `:first-child`, the freeing is limited to the descendants and the element itself is
    /// kept. Without it, a later element would see itself as "the first child".
    release_whole_subtree: bool,
    paginator: StreamingPaginator,
    /// What the header and footer say about the document.
    values: DocumentValues,
    /// The 0-based place of the document among the documents of the PDF.
    document_index: u32,
    /// The pages of the documents before, which the paginator's page indices do not count.
    pages_before: usize,
    /// `--page-offset`, added to every displayed page number.
    page_offset: usize,
    /// The TOC headings laid out but not on a written page yet, keyed on their element.
    pending_headings: HashMap<NodeId, TocHeading>,
    /// The cache memoising `<img>` fetch and decode results within the document.
    image_cache: ImageAssetCache,
}

/// The styles of a top-level box that no fragment on its pages leads to, so that they are freed
/// once the page it ends on is written.
enum UnplacedStyles {
    /// Those of the nodes of an inline or table run.
    Run(Vec<NodeId>),
    /// That of an element without a decoration.
    Undecorated(NodeId),
    /// None: the fragments of a decorated element lead to its styles.
    None,
}

/// Warn about the `fixed`/`absolute` boxes `Mode::Streaming` could not draw as batch does, once
/// per kind per document. Leaving them out silently would lose content with nothing said.
fn warn_unplaced_positioned(
    leftovers: &PositionedLeftovers,
    warned_fixed: &mut bool,
    warned_absolute: &mut bool,
) {
    if leftovers.fixed_missed_pages && !*warned_fixed {
        *warned_fixed = true;
        eprintln!(
            "warning: an element with position: fixed is not drawn on the pages written before it in streaming mode\n  \
             (in batch mode it repeats on every page).\n  \
             To draw it on every page, drop --streaming or move it to the start of <body>"
        );
    }
    if !leftovers.dropped.is_empty() && !*warned_absolute {
        *warned_absolute = true;
        eprintln!(
            "warning: an element with position: absolute and no positioned ancestor is not drawn in streaming mode\n  \
             once the first page has been written (it belongs on the first page).\n  \
             To draw it, drop --streaming"
        );
    }
}

/// Lay out one in-flow top-level element below the ones before it, the way the block loop of
/// `<body>` does in batch: its top margin collapses with the previous sibling's bottom margin
/// and, for the first one, with `<body>`'s own top margin (CSS2.1 section 8.3.1).
fn lay_out_in_flow_item(
    state: &mut StreamingState,
    fonts: &FontCollection,
    item_box: &LayoutBox,
    item_style: Option<&ComputedStyle>,
    page_area: (f32, f32),
) -> (LaidOutBox, Vec<PositionedBox>) {
    // A float takes no part in margin collapsing.
    let in_flow = item_style.is_none_or(|s| s.float == Float::None);
    if let (true, Some(prev_bottom)) = (in_flow, state.prev_margin_bottom) {
        let top = item_style.map_or(0.0, |s| {
            resolve_lpa_or_zero(s.margin_top, state.content_width)
        });
        state.cursor_y -= prev_bottom + top - collapse_adjacent_margins(prev_bottom, top);
    }
    let (mut laid_out, positioned) = layout_document_from_with_absolutes(
        item_box,
        &state.styles,
        fonts,
        state.content_width,
        state.start_x,
        state.cursor_y,
        page_area,
    );
    if in_flow && state.prev_margin_bottom.is_none() {
        if let Some(body_top) = state.body_collapsible_margin_top {
            // Batch lifts the first child's effective top margin out of `<body>` and moves
            // every child up by what that saves.
            let first_top = laid_out.layout.margin.top;
            let saved = body_top + first_top - collapse_adjacent_margins(body_top, first_top);
            shift_box_y_in_place(&mut laid_out, saved);
            state.cursor_y -= saved;
        }
    }
    state.cursor_y += laid_out.layout.margin_box_height();
    if in_flow {
        state.prev_margin_bottom = Some(laid_out.layout.margin.bottom);
    }
    (laid_out, positioned)
}

impl StreamingState {
    /// Add the nodes of `root`'s subtree to the pinned set, whose styles and background images
    /// the per-page freeing leaves alone. `dom` may already be tombstoned under `root`, since
    /// the tree links survive.
    fn pin_subtree_styles(&mut self, dom: &Dom, root: NodeId) {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            // A `::before`/`::after` has no node in the DOM, and no children.
            if id.pseudo_element_of().is_none() {
                stack.extend(dom.children(id));
                stack.extend([id.before(), id.after()]);
            }
            self.pinned.insert(id);
        }
    }
}

/// Free a processed top-level element.
///
/// With `whole` as `false`, only the descendants are freed and the element itself is kept.
/// A kept element retains its tag name, classes and id, so a later sibling still sees it as "the preceding sibling".
fn release_processed(mut dom: std::cell::RefMut<'_, Dom>, node: NodeId, whole: bool) {
    if whole {
        dom.release_subtree(node);
    } else {
        dom.release_descendants(node);
    }
}

impl<S: Sink> Engine<S> {
    /// Create the `StreamingState` of the current document if its `<body>` has been detected
    /// and one has not been created yet.
    pub(super) fn ensure_streaming_state_initialized(
        &mut self,
    ) -> Result<(), EngineError<S::Error>> {
        if self.streaming.is_some() {
            return Ok(());
        }
        let Some(body) = self.parser.body_node() else {
            return Ok(());
        };
        let state = self.init_streaming_state(body)?;
        self.streaming = Some(state);
        Ok(())
    }

    /// The initialisation done once per document when `<head>` closes (that is, when `<body>`
    /// is detected): resolving the fonts, computing the `<html>`/`<body>` styles, checking
    /// `<body>`'s decoration, and starting the document in the `StreamingPdfWriter`, which the
    /// first one makes.
    fn init_streaming_state(
        &mut self,
        body: NodeId,
    ) -> Result<StreamingState, EngineError<S::Error>> {
        let scope = DestinationScope::new(self.document_index);
        let base_dir = self.base_dir();
        let mut ua = user_agent_stylesheet();
        append_user_stylesheets(&mut ua, &self.options.content.user_stylesheets);
        // The fetcher and cache for retrieving external stylesheets (`<link>`). It is a
        // separate instance from the image `ImageAssetCache` (`image_cache` below).
        // `<base href>` appears in `<head>`, so it is already parsed by this point (when the
        // first top-level element becomes final).
        let base_href =
            find_base_href(&self.parser.dom()).or_else(|| self.options.base_href.clone());
        let css_fetcher = ImageFetcher::new(base_dir.clone(), self.options.allow_remote_assets)
            .with_base_href(base_href.clone())
            .with_local_access(
                self.options.local_access.allow,
                self.options.local_access.allowed_dirs.clone(),
            );
        let css_cache = DocumentImageCache::new();
        let author = {
            let dom = self.parser.dom();
            extract_author_stylesheet(&dom, &css_fetcher, &css_cache)
        };
        let root_properties = root_custom_properties(&self.parser.dom(), &ua, &author);
        let title = find_document_title(&self.parser.dom()).unwrap_or_default();
        let values = DocumentValues {
            doctitle: match &self.pdf {
                Some(pdf) => pdf.first.values.doctitle.clone(),
                None => pdf_title(&self.options.output, &title),
            },
            title,
            webpage: self.document.webpage.clone().unwrap_or_default(),
        };
        let page_rules = page_rules_with_extra(
            self.options.extra_page_css.as_deref(),
            &author.page_rules,
            &root_properties,
            &self.options.header_footer_html.placeholders,
            &values,
        );
        let unshrunk = apply_page_rule_settings_override(self.options.settings, &page_rules);
        // As `paginate_shrunk` does without smart shrinking, which is refused below.
        let factor = 1.0 / self.options.output.zoom;
        let page_settings = scaled_page_settings(&unshrunk, factor);
        // A backward-referencing selector always fails to match. It is not an error, but the
        // result changing silently is worth avoiding, so it is warned about.
        let unsafe_selectors = streaming_unsafe_selectors(&author);
        if !unsafe_selectors.is_empty() {
            eprintln!(
                "warning: {} gives a different result in streaming mode\n  \
                 (an element directly under <body> becomes final before its siblings either side are known).\n  \
                 To use them, drop --streaming",
                unsafe_selectors.join(", ")
            );
        }

        let Fonts {
            system: system_fonts,
            collection: fonts,
        } = fonts_for_document(&mut self.fonts, &self.options)?;
        let body_font_error =
            load_new_font_faces(&author.font_faces, &css_fetcher, system_fonts, fonts);
        // `load_missing_system_fonts` and `load_fonts_for_uncovered_chars` need the whole
        // document's styles (and characters), which genuine streaming never holds at once, so
        // they are not called here.
        // Instead, where no font has been supplied at all, a font covering CJK is added up
        // front alongside the default (latin) one.
        // Nothing is added unasked when `--font`/`@font-face` has supplied a font, to avoid
        // affecting the order of the faces (`unicode-range` being first-wins) and the
        // principle that "the font passed with `--font` is the default".
        let had_no_fonts = fonts.view_is_empty();
        ensure_default_font(fonts, system_fonts)?;
        if had_no_fonts {
            ensure_cjk_fallback_font(fonts, system_fonts);
        }
        let overlay_font_error = load_overlay_font_faces(
            &self.options.header_footer_html,
            self.options.allow_remote_assets,
            system_fonts,
            &self.overlay_cache.stylesheets,
            fonts,
        );
        // Nothing of the document is written yet, so there is no reason to wait for its end.
        if self.options.content.abort_on_media_error {
            if let Some(err) = css_cache
                .had_errors()
                .or(body_font_error)
                .or(overlay_font_error)
            {
                return Err(EngineError::MediaLoad(err));
            }
        }
        let fonts = &*fonts;

        // The CSS counters and quote depth are state depending on document order, so the same
        // state is carried consistently from <html> through each top-level element directly
        // under <body> (`StreamingState` persists it from then on).
        let mut counters = HashMap::new();
        let mut quote_depth = 0;
        let (html_style, body_style, root_font_size) = {
            let dom = self.parser.dom();
            let html_id = dom
                .parent(body)
                .expect("<body> should have a parent element (<html>)");
            let default_root_font_size = ComputedStyle::default().font_size.0;
            let html_style = compute_single_element_style(
                &dom,
                html_id,
                None,
                default_root_font_size,
                &ua,
                &author,
                &mut counters,
                &mut quote_depth,
            );
            let root_font_size = html_style.font_size.0;
            let body_style = compute_single_element_style(
                &dom,
                body,
                Some(&html_style),
                root_font_size,
                &ua,
                &author,
                &mut counters,
                &mut quote_depth,
            );
            (html_style, body_style, root_font_size)
        };
        let _ = html_style;

        if self.options.output.tagged {
            return Err(EngineError::UnsupportedInStreamingMode(
                "a tagged PDF cannot be written in streaming mode\n  \
                 (the structure tree needs the document's elements, which streaming frees as it goes).\n  \
                 To use it, drop --streaming",
            ));
        }
        if self.options.smart_shrinking {
            return Err(EngineError::UnsupportedInStreamingMode(
                "smart shrinking cannot be used in streaming mode\n  \
                 (it measures the whole document before laying it out again, and streaming writes pages as it goes).\n  \
                 To use it, drop --streaming",
            ));
        }

        let body_border = resolve_border(&body_style);
        if has_visible_decoration(&body_style, &body_border) {
            return Err(EngineError::UnsupportedInStreamingMode(
                "a <body> with a background colour or borders cannot be used in streaming mode\n  \
                 (decoration spanning several pages cannot be reproduced).\n  \
                 To use them, drop --streaming",
            ));
        }

        // The candidate destinations for `<a href="#id">`. Under `Mode::Streaming` only what
        // has been parsed by this point (when the first top-level element became final) is
        // visible, but a destination is recorded from "the box found when that page is
        // written", so elements parsed later are covered too (what is collected here is not a
        // list of `id`s but the mapping of which node has which name).

        let anchor_ids: HashMap<NodeId, String> = collect_anchor_targets(&self.parser.dom())
            .into_iter()
            .collect();

        let page_width = page_settings.content_width();
        let body_padding = resolve_padding(&body_style, page_width);
        let (body_content_width, body_margin_left, _) = resolve_width_and_horizontal_margins(
            &body_style,
            page_width,
            body_padding.left + body_padding.right,
            body_border.left + body_border.right,
        );
        let start_x = body_margin_left + body_border.left + body_padding.left;
        let body_margin_top = resolve_lpa_or_zero(body_style.margin_top, page_width);
        let start_y = body_margin_top + body_border.top + body_padding.top;
        let body_collapsible_margin_top = (body_border.top == 0.0
            && body_padding.top == 0.0
            && matches!(body_style.height, LengthPercentageOrAuto::Auto))
        .then_some(body_margin_top);

        let document = Rc::new(DocumentSetup {
            settings: page_settings,
            unshrunk,
            scale: self.options.output.scale / factor,
            page_rules: page_rules.clone(),
            base_href: base_href.clone(),
            fonts: fonts.view(),
            values: values.clone(),
        });
        // The first document makes the writer, and the cover comes before its pages.
        if self.pdf.is_none() {
            // With no `--title`, the `<title>` becomes the PDF's `/Title`. `<html lang>` becomes
            // the catalog's `/Lang`.
            let mut output = self.options.output.clone();
            output
                .metadata
                .fill_title_from_document(find_document_title(&self.parser.dom()));
            output
                .metadata
                .fill_language_from_document(find_document_language(&self.parser.dom()));

            let sink = self
                .sink
                .take()
                .expect("the sink is held until the writer is made");
            let mut writer = StreamingPdfWriter::with_options(
                fonts,
                unshrunk,
                sink,
                page_rules,
                LinkSettings {
                    anchor_names: HashMap::new(),
                    base_href: base_href.clone(),
                    external: self.options.content.external_links,
                    internal: self.options.content.internal_links,
                    keep_relative: self.options.content.keep_relative_links,
                    bookmarks: HashMap::new(),
                },
                output,
                // Tagging is refused in streaming mode above.
                HashMap::new(),
            )
            .map_err(EngineError::Io)?;
            // The cover is a separate document whose `NodeId`s would collide with the body's
            // anchors. It has none that anything links to, and is in the first scope, as it
            // always was: its `#id` links go to the first document's destinations.
            let front_setup = front_setup(
                &document,
                &self.options,
                &author.page_rules,
                &root_properties,
            );
            if let Some(html) = &self.options.cover_html {
                let (pages, styles, factor) = render_standalone_document(
                    html,
                    fonts,
                    &unshrunk,
                    self.options.output.zoom,
                    false,
                    self.options.deadline,
                )?;
                writer.begin_document(
                    DestinationScope::FIRST,
                    shrunk_setup(&front_setup, factor),
                    HashMap::new(),
                    None,
                );
                for page in pages {
                    check_deadline(self.options.deadline)?;
                    writer.set_next_page_role(PageRole::Cover);
                    writer.set_next_page_number(None);
                    writer
                        .write_page(&page, &styles, &HashMap::new(), fonts, None)
                        .map_err(EngineError::Io)?;
                }
            }
            self.pdf = Some(Pdf::new(writer, front_setup));
        }
        let pdf = self.pdf.as_mut().expect("made for the first document");
        if self.document_index > 0 {
            pdf.later_fonts.push(document.fonts.clone());
        }
        pdf.writer.begin_document(scope, document, anchor_ids, None);
        // With a TOC, every body page number moves by the TOC's length, which is only known
        // at the end, so the HTML header/footer is drawn then as well.
        pdf.writer.defer_page_overlays(
            self.options.toc.enabled
                || self.options.header_footer_html.uses_total_pages()
                || self.options.header_footer_html.uses_site_pages(),
        );
        let pages_before = pdf.writer.body_page_count();
        let image_cache = ImageAssetCache::with_fetcher(
            ImageFetcher::new(base_dir, self.options.allow_remote_assets)
                .with_base_href(base_href)
                .with_local_access(
                    self.options.local_access.allow,
                    self.options.local_access.allowed_dirs.clone(),
                ),
        )
        // `<text>` inside an SVG is drawn with the document's fonts. The document's are all
        // in `fonts` by this point (and none is added afterwards), so it can be built here.
        .with_svg_fonts(SvgFontDb::from_collection(fonts));

        // In a document not using selectors that need the preceding sibling, the whole subtree
        // is freed as before (keeping the element would accumulate one node per top-level
        // element, so it is not kept unless needed).
        let release_whole_subtree = !needs_preceding_siblings(&author);

        Ok(StreamingState {
            ua,
            author,
            styles: HashMap::new(),
            background_images: HashMap::new(),
            root_font_size,
            counters,
            quote_depth,
            body_style,
            content_width: body_content_width,
            start_x,
            cursor_y: start_y,
            prev_margin_bottom: None,
            body_collapsible_margin_top,
            pinned: HashSet::new(),
            inline_run: Vec::new(),
            table_run: Vec::new(),
            unplaced: VecDeque::new(),
            finished_runs: Vec::new(),
            finished_undecorated: Vec::new(),
            page_settings,
            unshrunk,
            warned_font_families: Vec::new(),
            warned_uncovered_chars: HashSet::new(),
            warned_unplaced_fixed: false,
            warned_unplaced_absolute: false,
            release_whole_subtree,
            paginator: StreamingPaginator::new(page_settings.content_height()),
            values,
            pages_before,
            document_index: self.document_index,
            page_offset: self.options.page_offset,
            pending_headings: HashMap::new(),
            image_cache,
        })
    }

    /// Take one settled top-level element (a child directly under `<body>`, text included)
    /// through style computation. A block goes on through [`Self::place_item`]; inline-level
    /// content and table boxes are held until their run ends ([`Self::flush_runs`]).
    pub(super) fn process_top_level_element(
        &mut self,
        node: NodeId,
    ) -> Result<(), EngineError<S::Error>> {
        // Checked before entering the layout and writing for this one element.
        self.check_deadline()?;
        let Engine {
            parser,
            streaming,
            options,
            fonts,
            pdf,
            ..
        } = self;
        let options_content = &options.content;
        let state = streaming.as_mut().expect(
            "process_top_level_element is only called after the streaming state is initialised",
        );
        let fonts = &fonts.as_ref().expect("made for the document").collection;
        let pdf = pdf.as_mut().expect("made for the first document");

        let (sub_styles, kind) = {
            let dom = parser.dom();
            let sub_styles = compute_styles_with_parent(
                &dom,
                node,
                &state.body_style,
                state.root_font_size,
                &state.ua,
                &state.author,
                &mut state.counters,
                &mut state.quote_depth,
            );
            let mut sub_styles = sub_styles;
            apply_content_options(&mut sub_styles, options_content);
            warn_unresolved_font_families(&sub_styles, fonts, &mut state.warned_font_families);
            // Streaming cannot top up fonts from the characters, so an undrawable character
            // is warned about each time one appears.
            warn_uncovered_chars(fonts, &dom, &sub_styles, &mut state.warned_uncovered_chars);
            // Read here, while the subtree's text and attributes are still in the DOM.
            pdf.writer.add_bookmarks(collect_bookmarks(
                &dom,
                &sub_styles,
                node,
                &mut pdf.bookmark_count,
            ));
            let kind = top_level_kind(&dom, &sub_styles, node);
            (sub_styles, kind)
        };
        if options_content.load_images {
            state
                .background_images
                .extend(resolve_background_images(&sub_styles, &state.image_cache));
        }
        state.styles.extend(sub_styles);

        match kind {
            // `display: none` and the like. As in batch, it does not end a run of inline content.
            TopLevelKind::None => {
                remove_subtree_styles(
                    &parser.dom(),
                    node,
                    &mut state.styles,
                    &mut state.background_images,
                    &state.pinned,
                );
                release_processed(parser.dom_mut(), node, state.release_whole_subtree);
                return Ok(());
            }
            // Batch wraps the whole run of inline content in one anonymous block, so the node
            // is held until the run ends.
            TopLevelKind::Inline => {
                self.flush_table_run()?;
                self.streaming
                    .as_mut()
                    .expect("the streaming state was used above")
                    .inline_run
                    .push(node);
                return Ok(());
            }
            // Whitespace does not end a run of table boxes: it generates nothing between two.
            TopLevelKind::Whitespace => {
                state.inline_run.push(node);
                return Ok(());
            }
            // Batch wraps a run of table boxes in one anonymous table.
            TopLevelKind::TablePart => {
                if state.table_run.is_empty() {
                    self.flush_inline_run()?;
                } else {
                    state.table_run.append(&mut state.inline_run);
                }
                self.streaming
                    .as_mut()
                    .expect("the streaming state was used above")
                    .table_run
                    .push(node);
                return Ok(());
            }
            TopLevelKind::Block => {}
        }
        self.flush_runs()?;

        let state = self
            .streaming
            .as_mut()
            .expect("the streaming state was used above");
        let item_box = {
            let dom = self.parser.dom();
            let mut item_box = build_box_for_element(&dom, &state.styles, node);
            if let (Some(item_box), true) = (&mut item_box, self.options.content.load_images) {
                resolve_images(item_box, &dom, &state.styles, &state.image_cache);
            }
            item_box
        };
        let Some(item_box) = item_box else {
            remove_subtree_styles(
                &self.parser.dom(),
                node,
                &mut state.styles,
                &mut state.background_images,
                &state.pinned,
            );
            release_processed(self.parser.dom_mut(), node, state.release_whole_subtree);
            return Ok(());
        };
        self.place_item(item_box, vec![node])
    }

    /// Lay out whatever runs are held. A run of table boxes comes before the whitespace held
    /// after it.
    fn flush_runs(&mut self) -> Result<(), EngineError<S::Error>> {
        self.flush_table_run()?;
        self.flush_inline_run()
    }

    /// Lay out the run of top-level table boxes held so far, in its anonymous table.
    fn flush_table_run(&mut self) -> Result<(), EngineError<S::Error>> {
        let state = self
            .streaming
            .as_mut()
            .expect("flush_table_run is only called after the streaming state is initialised");
        let nodes = std::mem::take(&mut state.table_run);
        self.place_run(nodes, build_box_for_table_run)
    }

    /// Lay out the run of inline-level top-level elements held so far, as one anonymous block.
    fn flush_inline_run(&mut self) -> Result<(), EngineError<S::Error>> {
        let state = self
            .streaming
            .as_mut()
            .expect("flush_inline_run is only called after the streaming state is initialised");
        let nodes = std::mem::take(&mut state.inline_run);
        self.place_run(nodes, build_box_for_inline_run)
    }

    /// Build the one box of the run made of `nodes` and write the pages it settles.
    fn place_run(
        &mut self,
        nodes: Vec<NodeId>,
        build: BuildRunBox,
    ) -> Result<(), EngineError<S::Error>> {
        if nodes.is_empty() {
            return Ok(());
        }
        let state = self
            .streaming
            .as_mut()
            .expect("a run is only held after the streaming state is initialised");
        let item_box = {
            let dom = self.parser.dom();
            let mut item_box = build(&dom, &state.styles, &nodes);
            if let (Some(item_box), true) = (&mut item_box, self.options.content.load_images) {
                resolve_images(item_box, &dom, &state.styles, &state.image_cache);
            }
            item_box
        };
        let Some(item_box) = item_box else {
            // Nothing but whitespace, which generates no box between blocks.
            for &node in &nodes {
                remove_subtree_styles(
                    &self.parser.dom(),
                    node,
                    &mut state.styles,
                    &mut state.background_images,
                    &state.pinned,
                );
                release_processed(self.parser.dom_mut(), node, state.release_whole_subtree);
            }
            return Ok(());
        };
        self.place_item(item_box, nodes)
    }

    /// Take one top-level box (an element's, or the anonymous one of a run made of
    /// `nodes`) through layout, pagination, PDF writing and DOM release.
    fn place_item(
        &mut self,
        item_box: LayoutBox,
        nodes: Vec<NodeId>,
    ) -> Result<(), EngineError<S::Error>> {
        let Engine {
            parser,
            streaming,
            options,
            fonts,
            pdf,
            ..
        } = self;
        let state = streaming
            .as_mut()
            .expect("place_item is only called after the streaming state is initialised");
        let fonts = &fonts.as_ref().expect("made for the document").collection;
        let pdf = pdf.as_mut().expect("made for the first document");

        // The `absolute`/`fixed` boxes are laid out against the page area, as `Mode::Batch`
        // lays them out, and overlaid once the element is paginated.
        let page_area = (
            state.page_settings.content_width(),
            state.page_settings.content_height(),
        );
        let own_node = item_box.node;
        let item_style = own_node.and_then(|node| state.styles.get(&node).cloned());
        // The anchors parsed after the streaming state was set up are only visible here. A TOC
        // heading with an `id` links to the name made from it, so they are read before the
        // headings.
        let mut anchors: HashMap<NodeId, String> = {
            let dom = parser.dom();
            nodes
                .iter()
                .flat_map(|&node| collect_anchor_targets_in_subtree(&dom, node))
                .collect()
        };
        let mut laid_out_in_flow = None;
        let positioned = if item_style
            .as_ref()
            .is_some_and(|s| s.position.is_out_of_flow())
        {
            // In batch the block loop of `<body>` takes this element out of the flow: it
            // takes no space, so the flow and its margins are left as they are.
            layout_out_of_flow_root(&item_box, &state.styles, fonts, page_area)
        } else {
            let (laid_out, positioned) =
                lay_out_in_flow_item(state, fonts, &item_box, item_style.as_deref(), page_area);

            // Read the TOC headings now, while the DOM still holds their text. Their page is
            // only known once the page they land on is written.
            if options.toc.enabled {
                for (heading_node, heading) in collect_headings(
                    &parser.dom(),
                    [std::slice::from_ref(&laid_out)],
                    &mut anchors,
                    pdf.heading_serial,
                    state.document_index,
                ) {
                    pdf.heading_serial += 1;
                    state.pending_headings.insert(heading_node, heading);
                }
            }
            // What `collect_completed_subtree_roots` below does not lead to is freed once the page
            // the box ends on is written. An anonymous box never shows up there. Neither does one
            // with no decoration (a background, borders or a background-image) that is split over
            // pages, which leaves no fragment of its own on them. One that is not split is drawn
            // with its style (`opacity`, `transform`, `overflow` and so on), so it is kept until
            // then too.
            state.unplaced.push_back(match own_node {
                None => UnplacedStyles::Run(nodes.clone()),
                Some(node) if !laid_out.has_visible_decoration => UnplacedStyles::Undecorated(node),
                Some(_) => UnplacedStyles::None,
            });
            laid_out_in_flow = Some(laid_out);
            positioned
        };

        pdf.writer.extend_anchor_names(anchors);

        // Layout is already complete and this DOM subtree (its text content, attributes and
        // so on) is never read again, so it can be freed immediately without waiting for the
        // page to flush (the `ComputedStyle`s are held separately in `state.styles`).
        for &node in &nodes {
            release_processed(parser.dom_mut(), node, state.release_whole_subtree);
        }

        // A `fixed` box is drawn on every page from here on, so its styles must outlive the
        // pages it is first drawn on. The tree links survive the release above.
        for pb in &positioned {
            if let (PositionedKind::Fixed, Some(root)) = (pb.kind, pb.laid.node) {
                state.pin_subtree_styles(&parser.dom(), root);
            }
        }
        let leftovers = state.paginator.place_positioned(positioned);
        warn_unplaced_positioned(
            &leftovers,
            &mut state.warned_unplaced_fixed,
            &mut state.warned_unplaced_absolute,
        );
        let mut pages = Vec::new();
        if let Some(mut laid_out) = laid_out_in_flow {
            pages = state.paginator.push_item(&mut laid_out);
            // The paginator may hold the box until the next one, and place some held before.
            for &last_page in state.paginator.ended_pages() {
                match state.unplaced.pop_front() {
                    Some(UnplacedStyles::Run(nodes)) => {
                        state.finished_runs.push((last_page, nodes));
                    }
                    Some(UnplacedStyles::Undecorated(node)) => {
                        state.finished_undecorated.push((last_page, node));
                    }
                    Some(UnplacedStyles::None) | None => {}
                }
            }
        }
        for page in &pages {
            write_streamed_page(options, fonts, pdf, &mut self.overlay_cache, state, page)?;
        }

        // Free the `ComputedStyle`s and background images of the descendant nodes really
        // placed on each page and not split further (`FragmentPosition::Whole`/`Last`).
        // The DOM itself is already tombstoned above, but the tree links survive, so it can
        // still be walked with `Dom::children`.
        let dom = parser.dom();
        for page in &pages {
            for root in collect_completed_subtree_roots(page) {
                remove_subtree_styles(
                    &dom,
                    root,
                    &mut state.styles,
                    &mut state.background_images,
                    &state.pinned,
                );
            }
        }
        // A box that is never drawn needs none of its styles either.
        for root in leftovers.dropped.iter().filter_map(|pb| pb.laid.node) {
            remove_subtree_styles(
                &dom,
                root,
                &mut state.styles,
                &mut state.background_images,
                &state.pinned,
            );
        }
        // Compared with the paginator's page indices, which count the body pages of this
        // document only.
        let written = pdf.writer.body_page_count() - state.pages_before;
        state.finished_runs.retain(|(last_page, nodes)| {
            if *last_page >= written {
                return true;
            }
            for &node in nodes {
                remove_subtree_styles(
                    &dom,
                    node,
                    &mut state.styles,
                    &mut state.background_images,
                    &state.pinned,
                );
            }
            false
        });
        state.finished_undecorated.retain(|(last_page, node)| {
            if *last_page >= written {
                return true;
            }
            state.styles.remove(node);
            state.background_images.remove(node);
            false
        });
        drop(dom);

        Ok(())
    }

    /// Finish the current document: every top-level element not yet processed (including
    /// the last one, which was being held back) is processed, and the last pages are
    /// written. `last` is whether no other document follows.
    pub(super) fn finish_streaming_document(
        &mut self,
        last: bool,
    ) -> Result<(), EngineError<S::Error>> {
        self.ensure_depth_within_limit()?;
        self.check_deadline()?;
        // A document of a PDF of several has a page of its own, as in batch, also when
        // nothing of it made a `<body>`: ending the input makes one.
        if !last || self.document_index > 0 {
            self.parser.end_input();
            self.ensure_depth_within_limit()?;
        }
        self.ensure_streaming_state_initialized()?;
        let remaining = self.parser.take_all_remaining_top_level_children();
        for node in remaining {
            self.process_top_level_element(node)?;
        }
        if self.streaming.is_some() {
            self.flush_runs()?;
        }

        let Some(mut state) = self.streaming.take() else {
            // `<body>` never appeared in the only document.
            return Ok(());
        };
        if self.options.content.abort_on_media_error {
            if let Some(err) = state.image_cache.had_errors() {
                return Err(EngineError::MediaLoad(err));
            }
        }
        let fonts = &self
            .fonts
            .as_ref()
            .expect("made for the document")
            .collection;
        let pdf = self.pdf.as_mut().expect("made for the first document");
        let paginator = std::mem::replace(&mut state.paginator, StreamingPaginator::new(0.0));
        for page in paginator.finish() {
            write_streamed_page(
                &self.options,
                fonts,
                pdf,
                &mut self.overlay_cache,
                &mut state,
                &page,
            )?;
        }
        Ok(())
    }
}

/// Write a page of the current document whose content is settled, with the HTML
/// header/footer unless that has to wait for the end.
fn write_streamed_page<S: Sink>(
    options: &EngineOptions,
    fonts: &FontCollection,
    pdf: &mut Pdf<S>,
    overlay_cache: &mut OverlayCache,
    state: &mut StreamingState,
    page: &Page,
) -> Result<(), EngineError<S::Error>> {
    record_streaming_headings(
        &pdf.writer,
        page,
        &mut state.pending_headings,
        &mut pdf.headings,
    );
    let page_number = body_page_number(state.page_offset, pdf.writer.body_page_count())?;
    // Overlays that depend on the TOC's length or the total are drawn at the end.
    if !options.header_footer_html.is_empty() && !pdf.writer.defers_page_overlays() {
        let overlays = build_page_overlays(
            &options.header_footer_html,
            fonts,
            &state.unshrunk,
            &PageValues {
                number: page_number,
                total: None,
                at: DocumentPage {
                    starts: false,
                    number: pdf.writer.body_page_count() - state.pages_before + 1,
                    count: None,
                },
                document: &state.values,
            },
            options.allow_remote_assets,
            overlay_cache,
            options.content.load_images,
            options.output.zoom,
            false,
            options.deadline,
        )?;
        if options.content.abort_on_media_error {
            if let Some(err) = overlay_cache.had_errors() {
                return Err(EngineError::MediaLoad(err));
            }
        }
        pdf.writer.set_page_overlays(overlays);
    }
    pdf.writer.set_next_page_number(Some(page_number));
    // Margin boxes that need the total are drawn at the end, as forms the page refers to
    // now.
    pdf.writer
        .write_page(page, &state.styles, &state.background_images, fonts, None)
        .map_err(EngineError::Io)
}

/// The displayed number of the next body page: `--page-offset`, plus the body pages written,
/// plus 1. The TOC's length is added later, when the deferred decorations are drawn.
fn body_page_number<E>(page_offset: usize, body_pages: usize) -> Result<usize, EngineError<E>> {
    checked_page_count_add(
        checked_page_count_add(page_offset, body_pages, "the body page number overflowed")?,
        1,
        "the body page number overflowed",
    )
}

/// Remove from `styles` the `ComputedStyle`s of the nodes in the subtree under `root`.
/// `dom` may already have had everything under `root` freed by [`Dom::release_subtree`]
/// (tombstoned), since the tree links themselves survive.
///
/// The subtrees of the `fixed` boxes in `pinned` are left alone: they are drawn on every page
/// from where they appear, so their styles must stay in `styles`.
fn remove_subtree_styles(
    dom: &Dom,
    root: NodeId,
    styles: &mut HashMap<NodeId, Rc<ComputedStyle>>,
    background_images: &mut HashMap<NodeId, Rc<PreparedImage>>,
    pinned: &HashSet<NodeId>,
) {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        // A pinned node's whole subtree is pinned too.
        if pinned.contains(&id) {
            continue;
        }
        // A `::before`/`::after` has no node in the DOM, and no children.
        if id.pseudo_element_of().is_none() {
            stack.extend(dom.children(id));
            stack.extend([id.before(), id.after()]);
        }
        styles.remove(&id);
        background_images.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::engine::{EngineOptions, FontSpec, Mode};
    use crate::layout::PageSettings;
    use crate::sink::MemorySink;
    use crate::Engine;

    const DEJAVU_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

    fn font_spec() -> FontSpec {
        FontSpec {
            path: PathBuf::from(DEJAVU_PATH),
            index: 0,
        }
    }

    #[test]
    fn streaming_mode_releases_computed_styles_of_hidden_top_level_elements() {
        // 200 `display: none` elements, each with a few descendants. They are never laid out,
        // so their styles must be freed as soon as they are processed.
        let mut html_src = String::from("<style>.hidden { display: none; }</style><body>");
        for i in 0..200 {
            html_src.push_str(&format!(
                r#"<div class="hidden"><p>item <b>{i}</b></p></div>"#
            ));
        }
        html_src.push_str("</body>");

        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            settings: PageSettings::default(),
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html_src.as_bytes()).unwrap();

        let styles_len = engine
            .streaming
            .as_ref()
            .expect("<body> should have been detected by now")
            .styles
            .len();
        assert!(
            styles_len < 20,
            "expected the styles of display: none elements to be freed, but the styles map \
             grew to {styles_len} entries"
        );

        let bytes = engine.finish().unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
    }

    #[test]
    fn streaming_mode_releases_computed_styles_for_flushed_pages() {
        // 200 undecorated <p>s. Holding every element's `ComputedStyle` until `finish` would
        // leave 200 elements' worth (over 400 entries) in `styles`. Freeing them as each page
        // is flushed keeps it to roughly the most recent unflushed page's worth (a few dozen entries).

        let mut html_src = String::from("<style>@page { @bottom-center { content: counter(pages); } } .item { height: 100px; margin: 0; }</style><body>");
        for i in 0..200 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</body>");

        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            settings: PageSettings::default(),
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html_src.as_bytes()).unwrap();

        let styles_len = engine
            .streaming
            .as_ref()
            .expect("<body> should have been detected by now")
            .styles
            .len();
        assert!(
            styles_len < 50,
            "expected the styles map to stay small while streaming (pages should \
             release their entries once flushed), but it grew to {styles_len} entries"
        );

        let bytes = engine.finish().unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
    }

    #[test]
    fn streaming_mode_does_not_hold_a_document_whose_every_break_is_avoided() {
        // Every element must stay with the next one, which a page cannot satisfy. An element
        // waits for the next ones only as long as they may still fit a page together, so the
        // styles held stay within the page being filled and a page of waiting elements (about
        // 9 elements of 100px each, with their text).
        let mut html_src = String::from(
            "<style>.item { height: 100px; margin: 0; break-after: avoid; }</style><body>",
        );
        for i in 0..200 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }

        let options = EngineOptions {
            mode: Mode::Streaming,
            fonts: vec![font_spec()],
            settings: PageSettings::default(),
            ..EngineOptions::default()
        };
        let mut engine = Engine::new(options, MemorySink::new());
        engine.feed(html_src.as_bytes()).unwrap();

        let state = engine
            .streaming
            .as_ref()
            .expect("<body> should have been detected by now");
        assert!(
            state.styles.len() < 50 && state.unplaced.len() < 15,
            "expected about a page of elements to wait, but {} do, and the styles map grew to \
             {} entries",
            state.unplaced.len(),
            state.styles.len()
        );
        engine.finish().unwrap();
    }

    #[test]
    fn streaming_collapses_adjacent_top_level_margins() {
        for (bottom, top, gap) in [(10, 10, 10), (20, 10, 20), (20, -10, 10), (-20, -10, -20)] {
            let mut engine = Engine::new(
                EngineOptions {
                    mode: Mode::Streaming,
                    fonts: vec![font_spec()],
                    disable_system_fonts: true,
                    ..EngineOptions::default()
                },
                MemorySink::new(),
            );
            let html = format!("<style>body {{ margin:0; padding:1px; }} div {{ height:40px; }} \
                #one {{ margin:0 0 {bottom}px; }} #two {{ margin:{top}px 0 0; }}</style>\
                <body><div id='one'></div><span style='display:none'></span><div id='two'></div><p>pending</p>");
            engine.feed(html.as_bytes()).unwrap();
            let state = engine.streaming.as_ref().unwrap();
            assert_eq!(
                state.cursor_y,
                (81 + gap) as f32,
                "adjacent margins {bottom}px and {top}px must collapse across a hidden element"
            );
        }
    }

    #[test]
    fn streaming_with_a_cover_keeps_the_styles_of_inline_runs_until_their_page_is_written() {
        // The pages of an inline run are counted by the paginator, which sees body pages
        // only. Comparing them with every page written, cover included, freed a run's
        // styles while its page was still held, so its boxes lost their background.
        let mut html = String::from(
            "<style>span { display: inline-block; width: 10px; height: 10px; \
             background: rgb(255, 0, 0); }</style><body>",
        );
        for i in 0..40 {
            html.push_str(&format!(
                "run {i} <span></span><div style='height: 40px'></div>"
            ));
        }
        let render = |mode| {
            let mut options = EngineOptions {
                mode,
                fonts: vec![font_spec()],
                disable_system_fonts: true,
                cover_html: Some(
                    "<p>one</p><p style='break-before:page'>two</p>\
                     <p style='break-before:page'>three</p>"
                        .into(),
                ),
                ..EngineOptions::default()
            };
            options.output.compress = false;
            let mut engine = Engine::new(options, MemorySink::new());
            engine.feed(html.as_bytes()).unwrap();
            engine.finish().unwrap()
        };
        let red = |bytes: &[u8]| {
            bytes
                .windows(b"1 0 0 rg".len())
                .filter(|w| *w == b"1 0 0 rg")
                .count()
        };
        let batch = render(Mode::Batch);
        let streaming = render(Mode::Streaming);
        assert!(red(&batch) > 0);
        assert_eq!(red(&streaming), red(&batch));
    }
}
