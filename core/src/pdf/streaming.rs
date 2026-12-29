//! A streaming writer that emits the PDF bytes to a [`Sink`] as each page is settled.
//!
//! Each page's content stream is built and written to the `Sink` the moment that page's
//! [`Page`] is settled (CIDs are always the original glyph IDs; `render_box`/`render_line`
//! are passed `remaps: None`). Font embedding (subsetting and building the `/CIDToGIDMap`
//! stream) is done all at once when [`StreamingPdfWriter::finish`] is called,
//! after every page has been processed.
//!
//! `pdf_writer::Pdf` keeps the xref and trailer construction in a private implementation, so
//! we write to the `Sink` a `Chunk` (a self-contained byte string per object) at a time,
//! record `(Ref, the offset it was written at)` ourselves, and assemble the xref and trailer
//! in [`StreamingPdfWriter::finish`]. Total-dependent decorations use forward-referenced
//! Form XObjects defined only after the page count is known. No objects are rewritten,
//! so a single final xref suffices even for non-seekable sinks.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::RandomState;
use std::rc::{Rc, Weak};

use pdf_writer::types::TabOrder;
use pdf_writer::writers::Catalog;
use pdf_writer::{Chunk, Content, Filter, Finish, Name, Rect as PdfRect, Ref, TextStr};

use crate::fonts::{FontCollection, FontView};
use crate::html::NodeId;
use crate::layout::{Page, PageSettings};
use crate::sink::Sink;
use crate::style::{ComputedStyle, DocumentPage, PageRule};

use super::color_font::{write_color_fonts, FontPlan};
use super::document::{
    allocate_opacity_forms, alpha_gs_resource_name, collect_image_uses, collect_usage,
    form_resource_name, render_box, write_document_info, write_resources, RefAllocator,
    RenderTarget, ALPHA_STEPS,
};
use super::file_id::{id_entry, FileIdHasher};
use super::font::{embed_font_streaming_chunks, FontUsage, StreamCompressor};
use super::img::{
    embed_image_streaming_chunks, ids_for_image, image_key, ImageIds, ImageKey, PreparedImage,
};
use super::links::{
    collect_anchor_positions, collect_link_areas, internal_anchor_target, write_link_annotation,
    DestinationScope, LinkArea, LinkSettings,
};
use super::margin_boxes::{
    collect_margin_box_usage, render_header_footer_rules, render_margin_boxes, render_page_overlay,
    PageOverlay,
};
use super::options::PdfOutputOptions;
use super::outline::{collect_bookmark_positions, write_outline, Bookmark, OutlineEntry};
use super::tagging::{strip_empty_artifacts, Bounds, TagRole, Tagger};
use super::text::TextFonts;
use super::xmp::xmp_packet;

const PDF_HEADER: &[u8] = b"%PDF-1.7\n%\x80\x80\x80\x80\n\n";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PageRole {
    Cover,
    Toc,
    #[default]
    Body,
}

/// What a header or footer says about a document and the PDF it is in (#173).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DocumentValues {
    /// The document's own title.
    pub(crate) title: String,
    /// The title of the PDF.
    pub(crate) doctitle: String,
    /// Where the document came from.
    pub(crate) webpage: String,
}

/// A page whose decorations are drawn at the end of the PDF, as
/// [`StreamingPdfWriter::write_deferred_decorations`] gives it to its callback.
#[derive(Debug)]
pub(crate) struct DeferredPage<'a> {
    pub(crate) page_number: usize,
    pub(crate) total_pages: usize,
    pub(crate) document: &'a DocumentSetup,
    pub(crate) at: DocumentPage,
    /// Whether the HTML header and footer are still to be laid out. They are not where they
    /// were drawn as the page was written, and only the margin boxes had to wait.
    pub(crate) overlays: bool,
}

/// What one document says about its own pages, in a PDF of one or several documents (#173).
#[derive(Debug, Clone)]
pub(crate) struct DocumentSetup {
    /// The page size and margins: `--page-size` and the margin options, with the `size` and
    /// `margin` of the document's own `@page` rules applied over them.
    pub(crate) settings: PageSettings,
    /// The same page before the zoom and smart shrinking, which lay the document out on a page
    /// of another size. What is in the margins is laid out from it: margin boxes and the header
    /// and footer lines are neither zoomed nor shrunk, and the header and footer HTML is zoomed
    /// and shrunk on its own.
    pub(crate) unshrunk: PageSettings,
    /// The CSS px to PDF pt factor of `settings`: that of [`PdfOutputOptions::scale`], times the
    /// zoom, and smaller when the document is shrunk.
    pub(crate) scale: f32,
    /// The `@page` rules, for drawing the margin boxes.
    pub(crate) page_rules: Vec<PageRule>,
    /// The `<base href>` the document's relative links resolve against, or the one given
    /// from outside.
    pub(crate) base_href: Option<String>,
    /// The fonts the document can use, for drawing its margin boxes, header and footer.
    pub(crate) fonts: FontView,
    /// What the header and footer say about the document.
    pub(crate) values: DocumentValues,
}

impl DocumentSetup {
    /// As [`PdfOutputOptions::to_pt`], for the pages of this document.
    fn to_pt(&self, px: f32) -> f32 {
        px * self.scale
    }
}

/// The decorations of one page drawn at the end of the PDF, through a form the page refers
/// to already.
struct DeferredDecoration {
    id: Ref,
    page_number: usize,
    /// Whether the page is the first of a document after the first (`@page :first`).
    starts_document: bool,
    /// The page's number within its document, and the number of pages of the document,
    /// which grows until the document ends.
    site_page: usize,
    site_pages: Rc<Cell<usize>>,
    /// Whether the HTML header and footer are drawn with the form.
    overlays: bool,
    /// The setup of the document the page belongs to.
    document: Rc<DocumentSetup>,
}

/// A link annotation to write, held back until `finish` when its destination name depends
/// on anchors that may still be added.
struct DeferredLink {
    id: Ref,
    area: LinkArea,
    scope: Option<DestinationScope>,
    /// The scale of the document the link is in.
    scale: f32,
    struct_parent: Option<i32>,
}

impl DeferredDecoration {
    fn at(&self) -> DocumentPage {
        DocumentPage {
            starts: self.starts_document,
            number: self.site_page,
            count: Some(self.site_pages.get()),
        }
    }
}

/// A writer emitting the PDF bytes to a `Sink` as each page is settled.
///
/// `new` writes the file header immediately, `write_page` is called as each page is settled,
/// and finally `finish` writes the font embedding, xref and trailer and closes the `sink`.
pub struct StreamingPdfWriter<S: Sink> {
    sink: S,
    output_len: usize,
    /// The `/ID` hash, fed every byte before the trailer.
    id_hasher: FileIdHasher,
    offsets: Vec<(Ref, usize)>,
    alloc: RefAllocator,
    catalog_id: Ref,
    pages_tree_id: Ref,
    /// Font resources (Type0 for outline glyphs, Type 3 for colour glyphs).
    ///
    /// Allocated up front because each page writes its own `/Resources`
    /// dictionary as soon as the page is final: there is no later point at
    /// which a font could be added to a page already written out.
    font_plan: FontPlan,
    usages: Vec<FontUsage>,
    page_ids: Vec<Ref>,
    cover_page_ids: Vec<Ref>,
    toc_page_ids: Vec<Ref>,
    body_page_ids: Vec<Ref>,
    /// The setup of the document being written ([`Self::begin_document`]).
    document: Rc<DocumentSetup>,
    /// The PDF-wide map of image Refs, keyed on `Rc::as_ptr` (the identity of the decode
    /// result). Unlike fonts, images need no cross-page usage tally (subsetting), so this is
    /// filled in per page on a "write it if this is its first appearance" basis, rather than
    /// waiting for `finish`.
    image_ids: HashMap<usize, ImageIds>,
    /// The keys of SVGs whose Ref renumbering failed in `ids_for_image`. A cache so the same
    /// SVG used many times warns only once (a raster image fails at the decode stage and
    /// never reaches here).
    failed_svg_ids: HashMap<usize, Weak<PreparedImage>>,
    /// The images the documents before the current one wrote, by content: each document
    /// decodes its own copy, and one is enough in the PDF (#173).
    earlier_images: HashMap<ImageKey, Ref>,
    /// The images written for the current document. It does not look among its own, so
    /// that a PDF of one document is written as it always was.
    document_images: Vec<(ImageKey, Ref)>,
    image_hasher: RandomState,
    /// The ExtGStates for semi-transparent drawing of `background-color`/`box-shadow`
    /// (21 steps of 0.05). Allocated once for the whole document, as in batch mode (`encode_pdf`).
    alpha_gs_ids: Vec<Ref>,
    alpha_gs_names: Vec<String>,
    /// The settings for generating link annotations. `anchor_names`, `base_href` and
    /// `bookmarks` are those of the document being written ([`Self::begin_document`]).
    links: LinkSettings,
    /// The headings of the document being written that link back to the table of contents,
    /// with the `href` of the link ([`Self::add_back_links`]).
    back_links: HashMap<NodeId, Rc<str>>,
    /// The scope of the destination names of the document being written.
    scope: DestinationScope,
    /// The positions of the anchors found on the pages written so far
    /// (name, page Ref, x, y). Written out as the `/Dests` dictionary in `finish`.
    destinations: Vec<(String, Ref, f32, f32)>,
    /// The bookmarked elements found on the pages written so far, in box order.
    /// Written out as the `/Outlines` tree in `finish`.
    outline_entries: Vec<OutlineEntry>,
    /// Metadata, compression, scale and grayscale.
    output: PdfOutputOptions,
    compressor: Option<StreamCompressor>,
    /// The subdocument to composite onto the next page written
    /// (`--header-html`/`--footer-html`). Consumed by `write_page`.
    pending_overlays: Vec<PageOverlay>,
    /// The page number of the next page written.
    ///
    /// * `Some(Some(n))`: treat it as page number `n`
    /// * `Some(None)`: a page with no number (a cover). Neither margin boxes nor
    ///   headers/footers are drawn
    /// * `None`: not specified (the number of pages written so far, plus 1)
    pending_page_number: Option<Option<usize>>,
    pending_page_role: PageRole,
    defer_overlays: bool,
    /// Forward references only; no body layout or content is retained.
    deferred_decorations: Vec<DeferredDecoration>,
    /// Whether the next numbered page is the first of a document after the first.
    document_starts: bool,
    /// The `id` of every anchor of every document so far, with its scope. Unlike
    /// `links.anchor_names` it outlives [`Self::begin_document`], as `finish` needs it.
    anchor_ids: HashSet<(DestinationScope, String)>,
    /// The destination names of the table the writer was created with, which has no ids.
    given_names: HashSet<String>,
    /// The links whose destination name depends on anchors that may still be added.
    deferred_links: Vec<DeferredLink>,
    /// Whether the links of the table of contents name their destinations in full
    /// ([`Self::name_toc_destinations`]).
    toc_names_destinations: bool,
    /// The numbered pages of the current document so far.
    document_pages: Rc<Cell<usize>>,
    /// Present when writing a tagged PDF (`PdfOutputOptions::tagged`).
    tagger: Option<Tagger>,
}

impl<S: Sink> StreamingPdfWriter<S> {
    /// Create a new writer, writing the PDF file header to `sink` immediately.
    /// `links` is the internal anchor table plus `<base href>` ([`LinkSettings`]).
    /// With the default value, only external link annotations are generated.
    pub fn new(
        fonts: &FontCollection,
        settings: PageSettings,
        sink: S,
        page_rules: Vec<PageRule>,
        links: LinkSettings,
    ) -> Result<Self, S::Error> {
        Self::with_options(
            fonts,
            settings,
            sink,
            page_rules,
            links,
            PdfOutputOptions::default(),
            HashMap::new(),
        )
    }

    /// The version taking an explicit [`PdfOutputOptions`].
    ///
    /// `tag_roles` says which elements become which structure elements of a tagged PDF
    /// ([`PdfOutputOptions::tagged`]), as found by
    /// [`collect_tag_roles`](super::collect_tag_roles). It is unused otherwise.
    pub fn with_options(
        fonts: &FontCollection,
        settings: PageSettings,
        mut sink: S,
        page_rules: Vec<PageRule>,
        links: LinkSettings,
        output: PdfOutputOptions,
        tag_roles: HashMap<NodeId, TagRole>,
    ) -> Result<Self, S::Error> {
        sink.write(PDF_HEADER)?;
        let mut id_hasher = FileIdHasher::new();
        id_hasher.update(PDF_HEADER);

        let mut alloc = RefAllocator::default();
        let catalog_id = alloc.next();
        let pages_tree_id = alloc.next();
        // Streaming cannot know how many colour glyphs the document will use,
        // so reserve the upper bound for every font that could have any. Slots
        // that go unused are written as empty Type 3 fonts at `finish`.
        let font_plan = FontPlan::new(fonts, &mut alloc, &FontPlan::upper_bound_counts(fonts));
        let usages = (0..fonts.len()).map(|_| FontUsage::default()).collect();
        let alpha_gs_ids: Vec<Ref> = (0..=ALPHA_STEPS).map(|_| alloc.next()).collect();
        let alpha_gs_names: Vec<String> = (0..=ALPHA_STEPS).map(alpha_gs_resource_name).collect();
        let tagger = output.tagged.then(|| Tagger::new(tag_roles));
        // The first document, and the only one unless `begin_document` brings another.
        let document = Rc::new(DocumentSetup {
            settings,
            unshrunk: settings,
            scale: output.scale,
            page_rules,
            base_href: links.base_href.clone(),
            fonts: fonts.view(),
            values: DocumentValues::default(),
        });

        let mut writer = Self {
            sink,
            output_len: PDF_HEADER.len(),
            id_hasher,
            offsets: Vec::new(),
            alloc,
            catalog_id,
            pages_tree_id,
            font_plan,
            usages,
            page_ids: Vec::new(),
            cover_page_ids: Vec::new(),
            toc_page_ids: Vec::new(),
            body_page_ids: Vec::new(),
            document,
            image_ids: HashMap::new(),
            earlier_images: HashMap::new(),
            document_images: Vec::new(),
            image_hasher: RandomState::new(),
            failed_svg_ids: HashMap::new(),
            alpha_gs_ids: alpha_gs_ids.clone(),
            alpha_gs_names,
            toc_names_destinations: false,
            anchor_ids: HashSet::new(),
            given_names: links.anchor_names.values().cloned().collect(),
            deferred_links: Vec::new(),
            links,
            back_links: HashMap::new(),
            scope: DestinationScope::FIRST,
            destinations: Vec::new(),
            outline_entries: Vec::new(),
            compressor: None,
            output,
            pending_overlays: Vec::new(),
            pending_page_number: None,
            pending_page_role: PageRole::Body,
            defer_overlays: false,
            deferred_decorations: Vec::new(),
            document_starts: false,
            document_pages: Rc::default(),
            tagger,
        };
        for (step, id) in alpha_gs_ids.into_iter().enumerate() {
            let a = step as f32 / ALPHA_STEPS as f32;
            let mut chunk = Chunk::new();
            chunk
                .ext_graphics(id)
                .non_stroking_alpha(a)
                .stroking_alpha(a);
            writer.write_chunk(id, &chunk)?;
        }
        Ok(writer)
    }

    /// Set the subdocument to composite onto the page `write_page` writes next.
    ///
    /// The entry point for compositing the header/footer HTML without changing `write_page`'s
    /// signature. The content can vary per page (`[page]`), so the caller sets it per page.
    /// The number of pages written so far (the next page number being `+1`).
    pub fn page_count(&self) -> usize {
        self.page_ids.len()
    }

    pub fn body_page_count(&self) -> usize {
        self.body_page_ids.len()
    }

    /// Give the fonts appended to `fonts` since the last call their object IDs and usage
    /// slots. A font collection only grows, so the fonts the writer already knows keep their
    /// index and the pages written so far stay valid.
    ///
    /// It makes the collection no longer have to be complete when the writer is created: a
    /// font found while reading a later document is usable from the next page on. The IDs of
    /// such a font are allocated here, so they follow the objects written so far. Nothing is
    /// allocated when no font was appended, which keeps the output of a single document
    /// unchanged.
    fn sync_fonts(&mut self, fonts: &FontCollection) {
        self.font_plan.extend(fonts, &mut self.alloc);
        self.usages.resize_with(fonts.len(), FontUsage::default);
    }

    /// Add anchors to the document being written: the `id` of each element that a `#id` link
    /// can point at. Their destinations are named in the document's scope
    /// (see [`Self::begin_document`]).
    pub(crate) fn extend_anchor_names(&mut self, ids: HashMap<NodeId, String>) {
        for (node, id) in ids {
            let name = self.scope.destination_name(&id);
            self.anchor_ids.insert((self.scope, id));
            self.links.anchor_names.insert(node, name);
        }
    }

    /// Make elements of the document being written, its headings, link to the destinations of
    /// these names, which are those of the entries of the table of contents
    /// ([`Self::name_toc_entries`]).
    pub(crate) fn add_back_links<'a>(
        &mut self,
        names: impl IntoIterator<Item = (NodeId, &'a str)>,
    ) {
        self.back_links.extend(
            names
                .into_iter()
                .map(|(node, name)| (node, format!("#{name}").into())),
        );
    }

    /// Give the entries of the table of contents being written destinations of these names.
    /// They are in no document's scope: a name that starts with no scope's prefix
    /// ([`DestinationScope`]) is not that of an `id`.
    pub(crate) fn name_toc_entries(&mut self, names: HashMap<NodeId, String>) {
        self.links.anchor_names.extend(names);
    }

    /// Start a document: the pages written from now on belong to it, until the next call.
    ///
    /// Its pages have the size and margins, and its margin boxes the `@page` rules, of
    /// `setup`, also where they are drawn only at the end of the PDF.
    ///
    /// A `NodeId` only means something within its own document, so what is keyed by it is
    /// dropped: `ids` (those of the new document's anchors, as in
    /// [`Self::extend_anchor_names`]) take the place of the previous anchors, and the
    /// bookmarks no page held are forgotten ([`Self::add_bookmarks`] adds this document's).
    /// Both the destinations and the `#id` links of its pages are named within `scope`.
    /// Writing a cover or a table of contents between two pages of the body, or the other
    /// way round, does not mix their anchors up.
    ///
    /// `tag_roles` are those of the new document's elements in a tagged PDF. `None` keeps
    /// the ones in use: the cover and the table of contents are drawn with the body's, as
    /// they always were.
    ///
    /// In a scope other than the first, the next numbered page is the first of its document,
    /// which `@page :first` matches as it does page number 1.
    ///
    /// The rest runs across the documents: the page numbers and the total, the fonts, the
    /// images, and the destinations and bookmarks of the pages written.
    pub(crate) fn begin_document(
        &mut self,
        scope: DestinationScope,
        setup: Rc<DocumentSetup>,
        ids: HashMap<NodeId, String>,
        tag_roles: Option<HashMap<NodeId, TagRole>>,
    ) {
        self.scope = scope;
        self.document_starts = scope != DestinationScope::FIRST;
        // The first scope is also that of the cover and the table of contents.
        if scope != DestinationScope::FIRST {
            self.earlier_images.extend(self.document_images.drain(..));
        }
        self.document_pages = Rc::default();
        self.links.anchor_names.clear();
        self.extend_anchor_names(ids);
        self.links.base_href.clone_from(&setup.base_href);
        self.links.bookmarks.clear();
        self.back_links.clear();
        if let (Some(tagger), Some(roles)) = (&mut self.tagger, tag_roles) {
            tagger.begin_document(roles);
        }
        self.document = setup;
    }

    /// The `Ref` of the XObject that draws `image`, writing it unless the PDF has it
    /// already. `None` when it cannot be drawn.
    fn write_image(&mut self, image: &Rc<PreparedImage>) -> Result<Option<Ref>, S::Error> {
        let address = Rc::as_ptr(image) as usize;
        let mut key = None;
        if !self.image_ids.contains_key(&address) {
            let new_key = image_key(image, &self.image_hasher);
            key = Some(new_key);
            if let Some(&root) = self.earlier_images.get(&new_key) {
                self.image_ids
                    .insert(address, ImageIds::written(root, image));
            }
        }
        // An SVG whose `Ref` renumbering failed becomes `None` (and is not drawn).
        let Some((ids, is_new)) = ids_for_image(
            &mut self.alloc,
            &mut self.image_ids,
            &mut self.failed_svg_ids,
            image,
        ) else {
            return Ok(None);
        };
        let root = ids.root;
        if !is_new {
            return Ok(Some(root));
        }
        // Writing borrows `self` mutably, so the `ids` borrowed from `self.image_ids` are
        // released here before moving on to `write_objects`.
        let embedded = embed_image_streaming_chunks(image, ids, self.output.grayscale);
        for embed in &embedded {
            self.write_objects(&embed.chunk, &embed.offsets)?;
        }
        self.document_images.extend(key.map(|key| (key, root)));
        Ok(Some(root))
    }

    pub(crate) fn shift_deferred_page_numbers(&mut self, offset: usize) -> Option<()> {
        for decoration in &mut self.deferred_decorations {
            decoration.page_number = decoration.page_number.checked_add(offset)?;
        }
        Some(())
    }

    pub fn set_page_overlays(&mut self, overlays: Vec<PageOverlay>) {
        self.pending_overlays = overlays;
    }

    pub fn set_next_page_role(&mut self, role: PageRole) {
        self.pending_page_role = role;
    }

    /// Make the links of the table of contents, on the pages written as [`PageRole::Toc`],
    /// name their destinations in full: what follows the `#` is the destination's name, as
    /// the headings of several documents, whose ids can be alike, need. Otherwise a link is
    /// to the `#id` of an element of the first document, as in any other page.
    pub(crate) fn name_toc_destinations(&mut self, on: bool) {
        self.toc_names_destinations = on;
    }

    /// Defer HTML overlays until the final page count is known.
    pub(crate) fn defer_page_overlays(&mut self, defer: bool) {
        self.defer_overlays = defer;
    }

    /// Whether HTML overlays are deferred (see [`Self::defer_page_overlays`]).
    pub(crate) fn defers_page_overlays(&self) -> bool {
        self.defer_overlays
    }

    /// Set the page number of the next page written explicitly.
    ///
    /// `Some(n)` treats it as that number; `None` makes it a page with no number (a cover),
    /// drawing neither margin boxes nor headers/footers.
    pub fn set_next_page_number(&mut self, number: Option<usize>) {
        self.pending_page_number = Some(number);
    }

    /// Encode one settled page into a content stream immediately and write it to `sink`. The
    /// glyphs used are only accumulated internally as a lightweight [`FontUsage`], so `page`
    /// (the layout result) may be discarded after the call.
    ///
    /// `total_pages` can supply a pre-counted total. When absent, total-dependent
    /// margin boxes are emitted as forward-referenced forms at finalization.
    pub fn write_page(
        &mut self,
        page: &Page,
        styles: &HashMap<NodeId, Rc<ComputedStyle>>,
        background_images: &HashMap<NodeId, Rc<PreparedImage>>,
        fonts: &FontCollection,
        total_pages: Option<usize>,
    ) -> Result<(), S::Error> {
        self.sync_fonts(fonts);
        // By default the page number is "the number of pages written so far, plus 1"
        // (1-based), but it can be given explicitly for a cover or a table of contents.
        // `None` means "a page with no number", drawing no margin boxes and no header/footer.
        let explicit = self.pending_page_number.take();
        let numbered = explicit.map(|n| n.is_some()).unwrap_or(true);
        let page_number = explicit
            .flatten()
            .unwrap_or_else(|| self.page_ids.len() + 1);

        let starts_document = numbered && std::mem::take(&mut self.document_starts);
        let document = Rc::clone(&self.document);
        if numbered {
            self.document_pages.set(self.document_pages.get() + 1);
        }
        // How many pages the document has is not known before it ends.
        let at = DocumentPage {
            starts: starts_document,
            number: self.document_pages.get(),
            count: None,
        };
        let defer_margins = self.defer_overlays
            || (total_pages.is_none() && crate::style::rules_use_page_count(&document.page_rules))
            || crate::style::rules_use_counter(&document.page_rules, "sitepages");
        let decoration_id = (numbered && (defer_margins || self.defer_overlays)).then(|| {
            let id = self.alloc.next();
            self.deferred_decorations.push(DeferredDecoration {
                id,
                page_number,
                starts_document,
                site_page: at.number,
                site_pages: Rc::clone(&self.document_pages),
                overlays: self.defer_overlays,
                document: Rc::clone(&document),
            });
            id
        });

        for b in &page.boxes {
            collect_usage(b, fonts, &mut self.usages);
        }
        let overlays = if numbered {
            std::mem::take(&mut self.pending_overlays)
        } else {
            self.pending_overlays.clear();
            Vec::new()
        };
        for overlay in &overlays {
            for b in &overlay.boxes {
                collect_usage(b, fonts, &mut self.usages);
            }
        }
        if numbered && !defer_margins {
            collect_margin_box_usage(
                &document.unshrunk,
                fonts,
                &document.page_rules,
                page_number,
                at,
                total_pages,
                &mut self.usages,
            );
        }

        // Which fonts this page draws outline glyphs with. The page's `/Resources` lists only
        // those: a font nothing draws with is never embedded (see `finish`), so listing it
        // would leave a dangling reference, and would make preflight tools report it as used.
        let outline_fonts_used: Vec<bool> = self
            .usages
            .iter_mut()
            .map(FontUsage::take_outline_use)
            .collect();

        // Unlike fonts, images need no cross-page usage tally (subsetting), so anything
        // appearing for the first time on this page is written out as an XObject right here.
        // Both `<img>` itself and `background-image` are collected together at this point.

        let mut used_images = Vec::new();
        for b in &page.boxes {
            collect_image_uses(b, background_images, &mut used_images);
        }
        for overlay in &overlays {
            for b in &overlay.boxes {
                collect_image_uses(b, &overlay.background_images, &mut used_images);
            }
        }
        let mut page_image_refs = Vec::with_capacity(used_images.len());
        for image in &used_images {
            // An SVG whose `Ref` renumbering failed becomes `None` (and is not drawn).
            if let Some(root) = self.write_image(image)? {
                page_image_refs.push(root);
            }
        }

        // Collect the elements with `opacity < 1` first and allocate their Refs (the same
        // structure as batch mode's `encode_pdf`).
        let opacity_form_ids = allocate_opacity_forms(&page.boxes, styles, &mut self.alloc);
        let mut pending_forms: Vec<(Ref, Vec<u8>)> = Vec::new();

        let page_id = self.alloc.next();
        let content_id = self.alloc.next();
        self.page_ids.push(page_id);
        let role = std::mem::replace(&mut self.pending_page_role, PageRole::Body);
        // The links of a table of contents over several documents name the headings'
        // destinations themselves, whichever document each heading is in.
        let link_scope =
            (role != PageRole::Toc || !self.toc_names_destinations).then_some(self.scope);
        match role {
            PageRole::Cover => self.cover_page_ids.push(page_id),
            PageRole::Toc => self.toc_page_ids.push(page_id),
            PageRole::Body => self.body_page_ids.push(page_id),
        }
        if let Some(tagger) = &mut self.tagger {
            tagger.begin_page(page_id);
        }

        let mut content = Content::new();
        // The CSS px to PDF pt conversion is done by the page's overall CTM. Every coordinate
        // in the content stream from here on can stay in CSS px.
        let scale = document.scale;
        content.transform([scale, 0.0, 0.0, scale, 0.0, 0.0]);
        // A wrapper interposing the colour conversion.
        let mut target = RenderTarget::new(&mut content, self.output.grayscale)
            .with_tagger(self.tagger.as_mut());
        // `remaps: None` — CIDs stay the original glyph IDs in streaming mode.
        let text_fonts = TextFonts {
            any_color: self.usages.iter().any(|u| u.color_font_count() > 0),
            remaps: None,
            plan: &self.font_plan,
            usages: &self.usages,
        };
        for b in &page.boxes {
            render_box(
                &mut target,
                b,
                styles,
                fonts,
                &document.settings,
                &text_fonts,
                &self.image_ids,
                background_images,
                &self.alpha_gs_names,
                &opacity_form_ids,
                &mut pending_forms,
            );
        }
        // The header, footer and margin boxes are page furniture, not document content.
        let mut overlay_forms = Vec::with_capacity(overlays.len());
        for overlay in &overlays {
            target.as_artifact(|target| {
                overlay_forms.push(render_page_overlay(
                    target,
                    overlay,
                    &document.settings,
                    fonts,
                    &text_fonts,
                    &self.alpha_gs_names,
                    &self.image_ids,
                    &mut self.alloc,
                ));
            });
        }
        if numbered {
            target.as_artifact(|target| {
                render_header_footer_rules(
                    target,
                    &document.unshrunk,
                    &document.settings,
                    self.output.header_line,
                    self.output.footer_line,
                );
                if !defer_margins {
                    render_margin_boxes(
                        target,
                        &document.unshrunk,
                        &document.settings,
                        fonts,
                        &document.page_rules,
                        page_number,
                        at,
                        total_pages,
                        &text_fonts,
                    );
                }
            });
        }
        // The deferred margin boxes and overlays are page furniture as well.
        if let Some(id) = decoration_id {
            target.as_artifact(|target| {
                target.x_object(Name(form_resource_name(id).as_bytes()));
            });
        }
        let mut content_bytes = content.finish();
        if self.output.tagged {
            content_bytes = strip_empty_artifacts(content_bytes);
        }
        let stream_bytes = if self.output.compress {
            self.compressor
                .get_or_insert_with(StreamCompressor::new)
                .compress(&content_bytes)
        } else {
            content_bytes.to_vec()
        };

        let mut chunk = Chunk::new();
        let mut content_stream = chunk.stream(content_id, &stream_bytes);
        if self.output.compress {
            content_stream.filter(Filter::FlateDecode);
        }
        content_stream.finish();
        if let Some(compressor) = &mut self.compressor {
            compressor.recycle(stream_bytes);
        }
        self.write_chunk(content_id, &chunk)?;

        // The `<a href>` annotations, and the positions of the anchors landing on this page.
        // An annotation only references a named destination, so even a link pointing at a
        // later page can be written out fully at this point.
        let mut page_links = Vec::new();
        let mut page_anchors = Vec::new();
        for b in &page.boxes {
            collect_link_areas(b, &self.back_links, &document.settings, &mut page_links);
            collect_anchor_positions(
                b,
                &self.links.anchor_names,
                &document.settings,
                &mut page_anchors,
            );
        }
        self.links.retain_enabled(&mut page_links);
        for (name, x, y) in page_anchors {
            if !self
                .destinations
                .iter()
                .any(|(existing, ..)| *existing == name)
            {
                self.destinations
                    .push((name, page_id, document.to_pt(x), document.to_pt(y)));
            }
        }
        if !self.links.bookmarks.is_empty() {
            let mut page_bookmarks = Vec::new();
            for b in &page.boxes {
                collect_bookmark_positions(
                    b,
                    &self.links.bookmarks,
                    &document.settings,
                    &mut page_bookmarks,
                );
            }
            for (node, x, y) in page_bookmarks {
                // Taken out of the table so an element split across pages is listed once,
                // at the page it starts on, and the table shrinks as the document goes.
                if let Some(bookmark) = self.links.bookmarks.remove(&node) {
                    self.outline_entries.push(OutlineEntry {
                        bookmark,
                        scope: self.scope,
                        page: page_id,
                        x: document.to_pt(x),
                        y: document.to_pt(y),
                    });
                }
            }
        }
        let mut annotation_ids = Vec::with_capacity(page_links.len());
        for area in &page_links {
            let id = self.alloc.next();
            annotation_ids.push(id);
            // A tagged PDF puts the annotation in the `Link` element over the same text.
            let struct_parent = self.tagger.as_mut().map(|tagger| {
                let bounds = Bounds {
                    x0: area.x0,
                    y0: area.y0,
                    x1: area.x1,
                    y1: area.y1,
                };
                tagger.attach_annotation(page_id, &area.href, bounds, id)
            });
            let scope = link_scope.filter(|_| !area.names_destination);
            // A fragment with a percent escape may name an anchor in either of two ways, and
            // the one as written wins: until it is there, a later page may still bring it.
            let waits = scope.is_some_and(|scope| {
                internal_anchor_target(&area.href).is_some_and(|fragment| {
                    fragment.contains('%') && !self.has_anchor(scope, fragment)
                })
            });
            let link = DeferredLink {
                id,
                area: area.clone(),
                scope,
                scale: document.scale,
                struct_parent,
            };
            if waits {
                self.deferred_links.push(link);
            } else {
                self.write_link(&link)?;
            }
        }

        let form_refs: Vec<Ref> = pending_forms
            .iter()
            .chain(overlay_forms.iter().flatten())
            .map(|(id, _)| *id)
            .chain(decoration_id)
            .collect();
        let mut chunk = Chunk::new();
        {
            let mut p = chunk.page(page_id);
            p.parent(self.pages_tree_id);
            p.media_box(PdfRect::new(
                0.0,
                0.0,
                self.output.to_pt(document.unshrunk.size.width),
                self.output.to_pt(document.unshrunk.size.height),
            ));
            p.contents(content_id);
            if let Some(tagger) = &self.tagger {
                p.tab_order(TabOrder::StructureOrder);
                if let Some(key) = tagger.current_page_key() {
                    p.struct_parents(key);
                }
            }
            if !annotation_ids.is_empty() {
                p.annotations(annotation_ids.iter().copied());
            }
            write_resources(
                p.resources(),
                &self.font_plan,
                Some(&outline_fonts_used),
                &page_image_refs,
                &form_refs,
                &self.alpha_gs_names,
                &self.alpha_gs_ids,
            );
        }
        self.write_chunk(page_id, &chunk)?;

        self.write_opacity_forms(
            &pending_forms,
            &document.settings,
            &outline_fonts_used,
            &page_image_refs,
        )?;
        for (overlay, forms) in overlays.iter().zip(&overlay_forms) {
            self.write_opacity_forms(
                forms,
                &overlay.settings,
                &outline_fonts_used,
                &page_image_refs,
            )?;
        }

        Ok(())
    }

    /// Write out the Form XObjects of the opacity groups for real
    /// (the same policy as batch mode).
    ///
    /// `pending_forms` are those of one document, drawn with `settings`. They list each other in
    /// their `/Resources`, but not the forms of the other documents of the page: with the body,
    /// the header and the footer all referring to each other, Ghostscript left text out.
    fn write_opacity_forms(
        &mut self,
        pending_forms: &[(Ref, Vec<u8>)],
        settings: &PageSettings,
        outline_fonts_used: &[bool],
        page_image_refs: &[Ref],
    ) -> Result<(), S::Error> {
        let form_refs: Vec<Ref> = pending_forms.iter().map(|(id, _)| *id).collect();
        for (form_ref, bytes) in pending_forms {
            let mut chunk = Chunk::new();
            {
                let mut form = chunk.form_xobject(*form_ref, bytes);
                form.bbox(PdfRect::new(
                    0.0,
                    0.0,
                    settings.size.width,
                    settings.size.height,
                ));
                form.group().transparency().isolated(true).knockout(false);
                if let Some(key) = self.tagger.as_ref().and_then(|t| t.form_key(*form_ref)) {
                    form.struct_parents(key);
                }
                write_resources(
                    form.resources(),
                    &self.font_plan,
                    Some(outline_fonts_used),
                    page_image_refs,
                    &form_refs,
                    &self.alpha_gs_names,
                    &self.alpha_gs_ids,
                );
            }
            self.write_chunk(*form_ref, &chunk)?;
        }

        Ok(())
    }

    /// Define the forward-referenced decorations, one page at a time, before font subsetting.
    /// The callback runs before every form, including CSS-only forms; an error stops output
    /// before that form is written and propagates unchanged to the caller. It is given the
    /// fonts, with the view of the page's document in use, the page's number, the total and
    /// the unshrunk settings of that document, to lay the overlays out with.
    pub(crate) fn write_deferred_decorations<E: From<S::Error>>(
        &mut self,
        fonts: &mut FontCollection,
        mut overlays_for_page: impl FnMut(
            &FontCollection,
            &DeferredPage<'_>,
        ) -> Result<Vec<PageOverlay>, E>,
    ) -> Result<(), E> {
        self.sync_fonts(fonts);
        let total = self.total_numbered_pages();
        for decoration in std::mem::take(&mut self.deferred_decorations) {
            fonts.use_view(&decoration.document.fonts);
            // Run the fallible callback even for CSS-only decorations so callers can cancel.
            let page = DeferredPage {
                page_number: decoration.page_number,
                total_pages: total,
                document: &decoration.document,
                at: decoration.at(),
                overlays: decoration.overlays,
            };
            let overlays = overlays_for_page(fonts, &page)?;
            self.write_decoration(fonts, &decoration, total, &overlays)?;
        }
        Ok(())
    }

    /// Whether an element with this `id` has been added as an anchor in `scope`.
    fn has_anchor(&self, scope: DestinationScope, id: &str) -> bool {
        self.anchor_ids.contains(&(scope, id.to_string()))
            || self.given_names.contains(&scope.destination_name(id))
    }

    /// Write the annotation object of one link, choosing the destination name from the
    /// anchors known so far.
    fn write_link(&mut self, link: &DeferredLink) -> Result<(), S::Error> {
        let mut chunk = Chunk::new();
        write_link_annotation(
            chunk.annotation(link.id),
            &link.area,
            link.scope,
            |id| link.scope.is_some_and(|scope| self.has_anchor(scope, id)),
            self.links.annotation_base_href(),
            link.scale,
            link.struct_parent,
        );
        self.write_chunk(link.id, &chunk)
    }

    /// The total that `counter(pages)` stands for: every page but the cover.
    fn total_numbered_pages(&self) -> usize {
        self.toc_page_ids.len() + self.body_page_ids.len()
    }

    /// Define the form of one page's deferred decorations: `overlays` and its margin boxes.
    fn write_decoration(
        &mut self,
        fonts: &FontCollection,
        decoration: &DeferredDecoration,
        total: usize,
        overlays: &[PageOverlay],
    ) -> Result<(), S::Error> {
        let at = decoration.at();
        let DeferredDecoration {
            id,
            page_number,
            ref document,
            ..
        } = *decoration;
        collect_margin_box_usage(
            &document.unshrunk,
            fonts,
            &document.page_rules,
            page_number,
            at,
            Some(total),
            &mut self.usages,
        );
        let mut images = Vec::new();
        for overlay in overlays {
            for b in &overlay.boxes {
                collect_usage(b, fonts, &mut self.usages);
                collect_image_uses(b, &overlay.background_images, &mut images);
            }
        }
        // The fonts this form draws outline glyphs with, as in `write_page`: its
        // `/Resources` must not list a font that ends up not embedded.
        let outline_fonts_used: Vec<bool> = self
            .usages
            .iter_mut()
            .map(FontUsage::take_outline_use)
            .collect();
        let mut image_refs = Vec::new();
        for image in &images {
            if let Some(root) = self.write_image(image)? {
                image_refs.push(root);
            }
        }
        let mut content = Content::new();
        let mut target = RenderTarget::new(&mut content, self.output.grayscale);
        let text_fonts = TextFonts {
            any_color: self.usages.iter().any(|u| u.color_font_count() > 0),
            remaps: None,
            plan: &self.font_plan,
            usages: &self.usages,
        };
        let mut overlay_forms = Vec::with_capacity(overlays.len());
        for overlay in overlays {
            overlay_forms.push(render_page_overlay(
                &mut target,
                overlay,
                &document.settings,
                fonts,
                &text_fonts,
                &self.alpha_gs_names,
                &self.image_ids,
                &mut self.alloc,
            ));
        }
        let form_refs: Vec<Ref> = overlay_forms.iter().flatten().map(|(id, _)| *id).collect();
        render_margin_boxes(
            &mut target,
            &document.unshrunk,
            &document.settings,
            fonts,
            &document.page_rules,
            page_number,
            at,
            Some(total),
            &text_fonts,
        );
        let bytes = content.finish();
        let bytes = if self.output.compress {
            self.compressor
                .get_or_insert_with(StreamCompressor::new)
                .compress(&bytes)
        } else {
            bytes
        };
        let mut chunk = Chunk::new();
        {
            let mut form = chunk.form_xobject(id, &bytes);
            form.bbox(PdfRect::new(
                0.0,
                0.0,
                document.settings.size.width,
                document.settings.size.height,
            ));
            if self.output.compress {
                form.filter(Filter::FlateDecode);
            }
            write_resources(
                form.resources(),
                &self.font_plan,
                Some(&outline_fonts_used),
                &image_refs,
                &form_refs,
                &self.alpha_gs_names,
                &self.alpha_gs_ids,
            );
        }
        if let Some(compressor) = &mut self.compressor {
            compressor.recycle(bytes);
        }
        self.write_chunk(id, &chunk)?;
        for (overlay, forms) in overlays.iter().zip(&overlay_forms) {
            self.write_opacity_forms(forms, &overlay.settings, &outline_fonts_used, &image_refs)?;
        }
        Ok(())
    }

    /// Write out every remaining object (font embedding, the page tree, the catalog, the xref
    /// and the trailer) and call `sink.finish()`.
    pub fn finish(mut self, fonts: &FontCollection) -> Result<S::Output, S::Error> {
        // Margin boxes still waiting for the total, if the caller has not drawn them.
        self.sync_fonts(fonts);
        let total = self.total_numbered_pages();
        for decoration in std::mem::take(&mut self.deferred_decorations) {
            self.write_decoration(fonts, &decoration, total, &[])?;
        }
        self.compressor = None;
        let usages = std::mem::take(&mut self.usages);
        for (index, font) in fonts.fonts().iter().enumerate() {
            let Some(simple) = self.font_plan.simple(index) else {
                // A font without outlines has no Type0 font: every glyph it
                // contributes is drawn by a Type 3 colour font instead.
                continue;
            };
            let ids = simple.ids;
            let empty = FontUsage::default();
            let usage = usages.get(index).unwrap_or(&empty);
            if !usage.has_outline_glyphs() {
                // No page drew with this font (the pre-loaded CJK fallback in a document
                // without CJK text, say), and no page's `/Resources` lists it, so there is
                // nothing to embed.
                continue;
            }
            for (id, chunk) in embed_font_streaming_chunks(font, ids, usage, self.output.compress) {
                self.write_chunk(id, &chunk)?;
            }
        }
        let mut alloc = std::mem::take(&mut self.alloc);
        let color_chunks = write_color_fonts(
            fonts,
            &self.font_plan,
            &usages,
            &mut alloc,
            &self.output.clone(),
        );
        self.alloc = alloc;
        for (id, chunk) in color_chunks {
            self.write_chunk(id, &chunk)?;
        }

        let mut chunk = Chunk::new();
        chunk
            .pages(self.pages_tree_id)
            .kids(
                self.cover_page_ids
                    .iter()
                    .chain(&self.toc_page_ids)
                    .chain(&self.body_page_ids)
                    .copied(),
            )
            .count(self.page_ids.len() as i32);
        self.write_chunk(self.pages_tree_id, &chunk)?;

        // Every anchor is known now, so the links that waited for one can be written.
        for link in std::mem::take(&mut self.deferred_links) {
            self.write_link(&link)?;
        }

        // The named destinations are resolved here, once every page has been written.
        // A forward-referencing link only gets its destination at this point.
        let destinations = std::mem::take(&mut self.destinations);
        let dests_id = (!destinations.is_empty()).then(|| self.alloc.next());
        if let Some(dests_id) = dests_id {
            let mut chunk = Chunk::new();
            {
                let mut dests = chunk.destinations(dests_id);
                for (name, page_id, x, y) in &destinations {
                    dests
                        .insert(Name(name.as_bytes()))
                        .page(*page_id)
                        .xyz(*x, *y, None);
                }
            }
            self.write_chunk(dests_id, &chunk)?;
        }

        // The structure tree of a tagged PDF.
        let mut struct_tree_root = None;
        if let Some(tagger) = self.tagger.take() {
            let tree = tagger.write(|| self.alloc.next());
            if let Some((root_id, objects)) = tree {
                for (id, chunk) in &objects {
                    self.write_chunk(*id, chunk)?;
                }
                struct_tree_root = Some(root_id);
            }
        }

        // The outline is written here for the same reason: it needs every entry.
        let entries = std::mem::take(&mut self.outline_entries);
        let mut alloc = std::mem::take(&mut self.alloc);
        let outline = write_outline(entries, &mut alloc);
        self.alloc = alloc;
        let outline_id = match outline {
            Some((root, chunks)) => {
                for (id, chunk) in &chunks {
                    self.write_chunk(*id, chunk)?;
                }
                Some(root)
            }
            None => None,
        };

        // One instant for the Info dictionary, the XMP stream and the `/ID`.
        let datetime = self.output.metadata.datetime();
        let metadata_id = self.alloc.next();
        let mut chunk = Chunk::new();
        {
            let mut catalog = chunk.indirect(self.catalog_id).start::<Catalog>();
            catalog.pages(self.pages_tree_id);
            if let Some(dests_id) = dests_id {
                catalog.destinations(dests_id);
            }
            catalog.metadata(metadata_id);
            if let Some(outline_id) = outline_id {
                catalog.outlines(outline_id);
            }
            if let Some(language) = self.output.metadata.language.as_deref() {
                catalog.lang(TextStr(language));
            }
            if self.output.tagged {
                // A tagged PDF is marked even when nothing ended up in the tree (an empty page).
                catalog.mark_info().marked(true);
                if let Some(root_id) = struct_tree_root {
                    catalog.pair(Name(b"StructTreeRoot"), root_id);
                }
                if self.output.metadata.title.is_some() {
                    catalog.viewer_preferences().display_doc_title(true);
                }
            }
        }
        self.write_chunk(self.catalog_id, &chunk)?;

        let mut chunk = Chunk::new();
        chunk.metadata(metadata_id, &xmp_packet(&self.output.metadata, datetime));
        self.write_chunk(metadata_id, &chunk)?;

        let info_id = self.alloc.next();
        let mut chunk = Chunk::new();
        write_document_info(
            chunk
                .indirect(info_id)
                .start::<pdf_writer::writers::DocumentInfo>(),
            &self.output.metadata,
            datetime,
        );
        self.write_chunk(info_id, &chunk)?;

        self.write_xref_and_trailer(info_id)?;

        self.sink.finish()
    }

    /// Add bookmarked elements of the document being written, on pages still to come
    /// (see [`LinkSettings::bookmarks`]).
    pub fn add_bookmarks(&mut self, bookmarks: impl IntoIterator<Item = (NodeId, Bookmark)>) {
        self.links.bookmarks.extend(bookmarks);
    }

    /// Write `chunk`'s bytes (assumed to hold a single indirect object) to `sink` and record
    /// its starting offset for the xref.
    fn write_chunk(&mut self, id: Ref, chunk: &Chunk) -> Result<(), S::Error> {
        self.write_objects(chunk, &[(id, 0)])
    }

    /// Write a chunk containing several objects. `offsets` are the starting positions of each
    /// object within the chunk (used where one chunk holds several objects, as with an SVG's
    /// Form XObjects).
    fn write_objects(&mut self, chunk: &Chunk, offsets: &[(Ref, usize)]) -> Result<(), S::Error> {
        for &(id, offset) in offsets {
            self.offsets.push((id, self.output_len + offset));
        }
        let bytes = chunk.as_bytes();
        self.output_len += bytes.len();
        self.id_hasher.update(bytes);
        self.sink.write(bytes)
    }

    fn write_xref_and_trailer(&mut self, info_id: Ref) -> Result<(), S::Error> {
        let xref_offset = self.output_len;
        let size = self
            .offsets
            .iter()
            .map(|(id, _)| id.get())
            .max()
            .unwrap_or(0)
            + 1;

        self.offsets.sort_by_key(|(id, _)| id.get());

        // Object numbers that were reserved but never written (the Type0 font objects of a font
        // nothing drew with) are free entries. They form the chain the spec asks for: entry 0
        // points at the first free object, each free entry at the next, and the last at 0.
        let mut written = vec![false; size as usize];
        for (id, _) in &self.offsets {
            written[id.get() as usize] = true;
        }
        let free: Vec<usize> = (1..size as usize).filter(|&n| !written[n]).collect();
        let next_free = |n: usize| {
            free.iter()
                .copied()
                .find(|&candidate| candidate > n)
                .unwrap_or(0)
        };

        let mut buf = Vec::new();
        buf.extend_from_slice(format!("xref\n0 {size}\n").as_bytes());
        buf.extend_from_slice(format!("{:010} 65535 f \n", next_free(0)).as_bytes());
        let mut offsets = self.offsets.iter();
        for (n, &is_written) in written.iter().enumerate().skip(1) {
            if is_written {
                let (_, offset) = offsets.next().expect("one offset per written object");
                buf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
            } else {
                buf.extend_from_slice(format!("{:010} 00001 f \n", next_free(n)).as_bytes());
            }
        }
        // `/ID` (the file identifier) hashes the bytes written so far, as the batch writer does
        // with everything before its trailer. We write the trailer ourselves here rather than
        // through `pdf_writer::Pdf`, so it is written directly as hex strings.
        let id = id_entry(&self.id_hasher.digest());
        buf.extend_from_slice(
            format!(
                "trailer\n<< /Size {size} /Root {} 0 R /Info {} 0 R {id} >>\n",
                self.catalog_id.get(),
                info_id.get()
            )
            .as_bytes(),
        );
        buf.extend_from_slice(format!("startxref\n{xref_offset}\n%%EOF").as_bytes());

        self.output_len += buf.len();
        self.sink.write(&buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fonts::Font;
    use crate::html;
    use crate::layout::{paginate_document, paginate_streaming};
    use crate::pdf::{
        Bookmark, DestinationScope, ImagePlane, PlaneColorSpace, PreparedContent, DEFAULT_SCALE,
    };
    use crate::sink::MemorySink;
    use crate::style::{compute_styles, parse_stylesheet, user_agent_stylesheet, Stylesheet};

    const DEJAVU_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");
    const CJK_PATH: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fonts/NotoSansCJK-Regular.ttc"
    );

    fn test_fonts() -> FontCollection {
        FontCollection::new(vec![
            Font::load(DEJAVU_PATH).expect("should load bundled test font")
        ])
    }

    fn test_fonts_with_cjk() -> FontCollection {
        FontCollection::new(vec![
            Font::load(DEJAVU_PATH).expect("should load bundled DejaVu test font"),
            Font::load_indexed(CJK_PATH, 0).expect("should load bundled CJK test font"),
        ])
    }

    fn count_occurrences(haystack: &[u8], needle: &[u8]) -> usize {
        haystack
            .windows(needle.len())
            .filter(|w| *w == needle)
            .count()
    }

    #[test]
    fn deferred_numbering_excludes_covers_and_includes_late_toc_pages() {
        let fonts = test_fonts();
        let mut writer = StreamingPdfWriter::new(
            &fonts,
            PageSettings::default(),
            MemorySink::new(),
            Vec::new(),
            LinkSettings::default(),
        )
        .unwrap();
        let page = Page::default();
        for _ in 0..2 {
            writer.set_next_page_role(PageRole::Cover);
            writer.set_next_page_number(None);
            writer
                .write_page(&page, &HashMap::new(), &HashMap::new(), &fonts, None)
                .unwrap();
        }
        writer.defer_page_overlays(true);
        for number in [11, 12] {
            writer.set_next_page_number(Some(number));
            writer
                .write_page(&page, &HashMap::new(), &HashMap::new(), &fonts, None)
                .unwrap();
        }
        writer.shift_deferred_page_numbers(2).unwrap();
        writer.defer_page_overlays(false);
        for number in [11, 12] {
            writer.set_next_page_role(PageRole::Toc);
            writer.set_next_page_number(Some(number));
            writer
                .write_page(&page, &HashMap::new(), &HashMap::new(), &fonts, Some(4))
                .unwrap();
        }
        let mut seen = Vec::new();
        let mut fonts = fonts;
        writer
            .write_deferred_decorations(&mut fonts, |_, page| {
                seen.push((page.page_number, page.total_pages));
                Ok::<_, std::io::Error>(Vec::new())
            })
            .unwrap();
        assert_eq!(seen, vec![(13, 4), (14, 4)]);
        let bytes = writer.finish(&fonts).unwrap();
        assert!(String::from_utf8_lossy(&bytes)
            .trim_end()
            .ends_with("%%EOF"));
    }

    #[test]
    fn streaming_writer_produces_a_valid_pdf_with_embedded_font() {
        let dom = html::parse(b"<p>Hello, world!</p>");
        let ua = user_agent_stylesheet();
        let author = Stylesheet::default();
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);

        let mut writer = StreamingPdfWriter::new(
            &fonts,
            settings,
            MemorySink::new(),
            Vec::new(),
            LinkSettings::default(),
        )
        .expect("new should not fail");
        for page in &pages {
            writer
                .write_page(page, &styles, &HashMap::new(), &fonts, None)
                .expect("write_page should not fail");
        }
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        assert!(bytes.starts_with(b"%PDF-"));
        assert!(count_occurrences(&bytes, b"%%EOF") > 0);
        assert!(count_occurrences(&bytes, b"/Subtype /Type0") > 0);
        assert!(count_occurrences(&bytes, b"/Subtype /CIDFontType2") > 0);
        assert!(count_occurrences(&bytes, b"/Identity-H") > 0);
        assert!(count_occurrences(&bytes, b"/FontFile2") > 0);
        assert!(
            count_occurrences(&bytes, b"/Type /CMap") > 0,
            "ToUnicode CMap should be embedded"
        );
        assert!(
            count_occurrences(&bytes, b"/CMapName /Custom") > 0,
            "CMap stream dictionary must carry /CMapName (ISO 32000-1 table 120)"
        );
        assert!(
            count_occurrences(&bytes, b"/CIDSystemInfo") >= 2,
            "CMap stream dictionary must carry /CIDSystemInfo (ISO 32000-1 table 120)"
        );
        assert!(
            count_occurrences(&bytes, b"/Ordering (UCS)") > 0,
            "ToUnicode CMap /CIDSystemInfo should be Adobe-UCS-0"
        );
    }

    #[test]
    fn streaming_writer_output_is_readable_by_pdf_parsing_via_pymupdf_equivalent_checks() {
        // Check that even with several pages and several fonts (where the glyph set changes
        // from page to page) the PDF comes out structurally valid.
        let mut html_src = String::from("<div>");
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".item { height: 100px; margin: 0; }");
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert!(pages.len() > 1, "expected multiple pages");

        let mut writer = StreamingPdfWriter::new(
            &fonts,
            settings,
            MemorySink::new(),
            Vec::new(),
            LinkSettings::default(),
        )
        .expect("new should not fail");
        for page in &pages {
            writer
                .write_page(page, &styles, &HashMap::new(), &fonts, None)
                .expect("write_page should not fail");
        }
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        assert_eq!(count_occurrences(&bytes, b"/MediaBox"), pages.len());
        assert_eq!(count_occurrences(&bytes, b"/FontFile2"), 1);
    }

    #[test]
    fn deferred_totals_preserve_alignment_selectors_and_xref_offsets() {
        struct AppendOnlySink(Rc<std::cell::RefCell<Vec<u8>>>);
        impl Sink for AppendOnlySink {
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
        let written = Rc::new(std::cell::RefCell::new(Vec::new()));
        let dom = html::parse(b"<p>body</p>");
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(
            r#"@page { @bottom-right { content: counter(page) " / " counter(pages); } }
               @page :first { @top-center { content: "first " counters(pages, "."); } }
               @page :left { @bottom-right { content: "left " counter(pages); } }"#,
        );
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();
        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        let output = PdfOutputOptions {
            compress: false,
            ..PdfOutputOptions::default()
        };
        let mut writer = StreamingPdfWriter::with_options(
            &fonts,
            settings,
            AppendOnlySink(written.clone()),
            author.page_rules.clone(),
            LinkSettings::default(),
            output,
            HashMap::new(),
        )
        .unwrap();
        for _ in 0..12 {
            writer
                .write_page(&pages[0], &styles, &HashMap::new(), &fonts, None)
                .unwrap();
        }
        let prefix = written.borrow().clone();
        assert_eq!(count_occurrences(&prefix, b"/MediaBox"), 12);
        assert_eq!(count_occurrences(&prefix, b"/Subtype /Form"), 0);
        assert_eq!(writer.deferred_decorations.len(), 12);
        assert_eq!(
            writer
                .offsets
                .iter()
                .filter(|(id, _)| writer.page_ids.contains(id))
                .count(),
            12
        );
        let deferred: Vec<usize> = writer
            .deferred_decorations
            .iter()
            .map(|decoration| decoration.page_number)
            .collect();
        let mut fonts = fonts;
        let mut callbacks = 0;
        writer
            .write_deferred_decorations(&mut fonts, |_, _| {
                callbacks += 1;
                Ok::<_, std::io::Error>(Vec::new())
            })
            .unwrap();
        assert_eq!(callbacks, 12, "CSS-only pages must allow cancellation too");
        let text_fonts = TextFonts {
            any_color: false,
            remaps: None,
            plan: &writer.font_plan,
            usages: &writer.usages,
        };
        let mut expected = Vec::new();
        for number in &deferred {
            let mut content = Content::new();
            render_margin_boxes(
                &mut RenderTarget::new(&mut content, false),
                &settings,
                &settings,
                &fonts,
                &author.page_rules,
                *number,
                DocumentPage::default(),
                Some(12),
                &text_fonts,
            );
            expected.push(content.finish());
        }
        let bytes = writer.finish(&fonts).unwrap();
        assert!(
            bytes.starts_with(&prefix),
            "already-written bytes must never change"
        );
        for content in expected {
            assert!(
                count_occurrences(&bytes, &content) > 0,
                "final form must match known-total rendering"
            );
        }
        let text = String::from_utf8_lossy(&bytes);
        let xref = text
            .rsplit_once("startxref\n")
            .unwrap()
            .1
            .lines()
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap();
        assert_eq!(&bytes[xref..xref + 5], b"xref\n");
        let xref_text = std::str::from_utf8(&bytes[xref..]).unwrap();
        let mut lines = xref_text.lines();
        assert_eq!(lines.next(), Some("xref"));
        let size = lines
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<usize>()
            .unwrap();
        lines.next();
        for id in 1..size {
            let offset = lines.next().unwrap()[..10].parse::<usize>().unwrap();
            assert!(bytes[offset..].starts_with(format!("{id} 0 obj").as_bytes()));
        }
        assert!(bytes.ends_with(b"%%EOF"));
    }

    #[test]
    fn deferred_decorations_stop_immediately_when_callback_fails() {
        let dom = html::parse(b"<p>body</p>");
        let ua = user_agent_stylesheet();
        let author = parse_stylesheet("@page { @bottom-center { content: counter(pages); } }");
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();
        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        let mut fonts = fonts;
        for fail_at in [1, 2] {
            let mut writer = StreamingPdfWriter::new(
                &fonts,
                settings,
                MemorySink::new(),
                author.page_rules.clone(),
                LinkSettings::default(),
            )
            .unwrap();
            for _ in 0..3 {
                writer
                    .write_page(&pages[0], &styles, &HashMap::new(), &fonts, None)
                    .unwrap();
            }
            let before = writer.offsets.len();
            let mut calls = 0;
            let result = writer.write_deferred_decorations(&mut fonts, |_, _| {
                calls += 1;
                if calls == fail_at {
                    Err(crate::engine::EngineError::<std::io::Error>::TimedOut)
                } else {
                    Ok(Vec::new())
                }
            });
            assert!(matches!(result, Err(crate::engine::EngineError::TimedOut)));
            assert_eq!(calls, fail_at);
            assert_eq!(writer.offsets.len() - before, fail_at - 1);
        }
    }

    #[test]
    fn streaming_writer_subsets_a_large_cjk_font() {
        let dom = html::parse("<p>日本語のテスト</p>".as_bytes());
        let ua = user_agent_stylesheet();
        let author = Stylesheet::default();
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts_with_cjk();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);

        let mut writer = StreamingPdfWriter::new(
            &fonts,
            settings,
            MemorySink::new(),
            Vec::new(),
            LinkSettings::default(),
        )
        .expect("new should not fail");
        for page in &pages {
            writer
                .write_page(page, &styles, &HashMap::new(), &fonts, None)
                .expect("write_page should not fail");
        }
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        let cjk_font_size = std::fs::metadata(CJK_PATH).unwrap().len() as usize;
        assert!(
            bytes.len() < cjk_font_size / 10,
            "subsetted output ({} bytes) should be far smaller than the original CJK font ({} bytes)",
            bytes.len(),
            cjk_font_size
        );
        // Only the CJK font draws anything here; DejaVu (which has no glyph for this text) is
        // not embedded (issue #133: a font with no used glyphs is not embedded).
        assert_eq!(count_occurrences(&bytes, b"/FontFile2"), 1);
    }

    /// Stream `src` (with the author stylesheet `css`) through a `StreamingPdfWriter` over
    /// `fonts`, uncompressed so the page dictionaries can be read.
    fn stream_uncompressed(src: &str, css: &str, fonts: &FontCollection) -> Vec<u8> {
        let dom = html::parse(src.as_bytes());
        let author = parse_stylesheet(css);
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &author);
        let settings = PageSettings::default();
        let pages = paginate_document(&dom, &styles, fonts, &settings);
        let output = PdfOutputOptions {
            compress: false,
            ..PdfOutputOptions::default()
        };
        let mut writer = StreamingPdfWriter::with_options(
            fonts,
            settings,
            MemorySink::new(),
            author.page_rules.clone(),
            LinkSettings::default(),
            output,
            HashMap::new(),
        )
        .expect("new should not fail");
        for page in &pages {
            writer
                .write_page(page, &styles, &HashMap::new(), fonts, None)
                .expect("write_page should not fail");
        }
        writer.finish(fonts).expect("finish should not fail")
    }

    /// The font resource names (`F0`, `F1`, ...) listed in each page's `/Resources /Font`.
    fn page_font_names(pdf: &[u8]) -> Vec<Vec<String>> {
        font_names_after(pdf, "/Type /Page\n")
    }

    /// The same for each Form XObject (the forward-referenced decorations), in file order.
    fn form_font_names(pdf: &[u8]) -> Vec<Vec<String>> {
        font_names_after(pdf, "/Subtype /Form")
    }

    /// For each occurrence of `marker`, the font resource names of the dictionary it starts.
    fn font_names_after(pdf: &[u8], marker: &str) -> Vec<Vec<String>> {
        let text = String::from_utf8_lossy(pdf);
        text.split(marker)
            .skip(1)
            .map(|object| {
                // Only this object's dictionary: stop at the next object.
                let object = object.split("endobj").next().unwrap_or("");
                let fonts = object
                    .split_once("/Font <<")
                    .and_then(|(_, rest)| rest.split_once(">>"))
                    .map(|(dict, _)| dict)
                    .unwrap_or("");
                fonts
                    .split_whitespace()
                    .filter_map(|word| word.strip_prefix('/'))
                    .map(str::to_string)
                    .collect()
            })
            .collect()
    }

    /// Assert the cross-reference table is consistent with the objects (ISO 32000-1 7.5.4):
    /// every `n` entry points at `<id> 0 obj`, every other entry is a free entry.
    fn assert_xref_matches_objects(pdf: &[u8]) {
        let text = String::from_utf8_lossy(pdf);
        let xref = text.rfind("xref\n0 ").expect("an xref section");
        let mut lines = text[xref..].lines().skip(1);
        let count: usize = lines
            .next()
            .and_then(|l| l.strip_prefix("0 "))
            .and_then(|n| n.parse().ok())
            .expect("subsection header");
        for id in 0..count {
            let entry = lines.next().expect("one xref line per object");
            let (offset, rest) = entry.split_once(' ').expect("offset field");
            let kind = entry.trim_end().chars().last().expect("entry type");
            match kind {
                'n' => {
                    let offset: usize = offset.parse().expect("numeric offset");
                    let expected = format!("{id} 0 obj");
                    assert!(
                        pdf[offset..].starts_with(expected.as_bytes()),
                        "object {id}: offset {offset} does not point at `{expected}` ({rest})"
                    );
                }
                'f' => {}
                other => panic!("object {id}: unknown xref entry type {other:?}"),
            }
        }
        // Entry 0 and the free entries chain through the free objects, ending at 0.
        let mut free_chain = Vec::new();
        let mut entries = text[xref..].lines().skip(2);
        let entry_lines: Vec<&str> = entries.by_ref().take(count).collect();
        let mut next = entry_lines[0][..10].parse::<usize>().unwrap();
        while next != 0 {
            assert!(
                entry_lines[next].trim_end().ends_with('f'),
                "{next} is not free"
            );
            assert!(!free_chain.contains(&next), "free chain loops at {next}");
            free_chain.push(next);
            next = entry_lines[next][..10].parse::<usize>().unwrap();
        }
        let free_objects: Vec<usize> = (1..count)
            .filter(|&id| entry_lines[id].trim_end().ends_with('f'))
            .collect();
        assert_eq!(
            free_chain, free_objects,
            "the free chain must reach every free object"
        );
    }

    #[test]
    fn streaming_writer_does_not_embed_or_list_a_font_that_draws_nothing() {
        // Issue #133: the CJK font preloaded when no font is given must not end up in a
        // document without CJK text, but must stay available in the collection.
        let fonts = test_fonts_with_cjk();
        let bytes = stream_uncompressed("<p>Hello</p>", "", &fonts);

        assert_eq!(count_occurrences(&bytes, b"/FontFile2"), 1);
        assert_eq!(count_occurrences(&bytes, b"/Subtype /Type0"), 1);
        assert_eq!(page_font_names(&bytes), vec![vec!["F0".to_string()]]);
        assert_xref_matches_objects(&bytes);
    }

    #[test]
    fn streaming_writer_embeds_the_preloaded_font_once_text_needs_it_on_a_later_page() {
        // The fallback is preloaded precisely so CJK text arriving later in the stream can use
        // it: page 1 is Latin only (so lists just F0), the last page has Japanese text.
        let mut src = String::new();
        for _ in 0..20 {
            src.push_str(r#"<p class="item">Hello</p>"#);
        }
        src.push_str(r#"<p class="item">日本語のテスト</p>"#);
        let fonts = test_fonts_with_cjk();
        let bytes = stream_uncompressed(&src, ".item { height: 100px; margin: 0; }", &fonts);

        let pages = page_font_names(&bytes);
        assert!(pages.len() > 1, "expected multiple pages");
        assert_eq!(pages[0], vec!["F0".to_string()]);
        assert!(
            pages.last().unwrap().contains(&"F1".to_string()),
            "the page with Japanese text must list the CJK font: {pages:?}"
        );
        assert_eq!(count_occurrences(&bytes, b"/FontFile2"), 2);
        assert_eq!(count_occurrences(&bytes, b"/Subtype /Type0"), 2);
        assert_xref_matches_objects(&bytes);
    }

    #[test]
    fn streaming_writer_embeds_a_font_appended_to_the_collection_after_it_was_created() {
        // Issue #173: with several documents in one PDF, a later document can bring a font
        // (an `@font-face`) the first did not have. The writer is created before it exists.
        // The font must be usable from the next page on, and the page already written must
        // be left alone.
        let mut fonts = test_fonts();
        let settings = PageSettings::default();
        let output = PdfOutputOptions {
            compress: false,
            ..PdfOutputOptions::default()
        };
        let mut writer = StreamingPdfWriter::with_options(
            &fonts,
            settings,
            MemorySink::new(),
            Vec::new(),
            LinkSettings::default(),
            output,
            HashMap::new(),
        )
        .expect("new should not fail");

        let latin = html::parse(b"<p>Hello</p>");
        let styles = compute_styles(&latin, &user_agent_stylesheet(), &Stylesheet::default());
        for page in &paginate_document(&latin, &styles, &fonts, &settings) {
            writer
                .write_page(page, &styles, &HashMap::new(), &fonts, None)
                .expect("write_page should not fail");
        }

        fonts.push_font_face(
            "Brand".to_string(),
            None,
            None,
            Vec::new(),
            Font::load_indexed(CJK_PATH, 0).expect("should load bundled CJK test font"),
        );
        let japanese = html::parse("<p>日本語</p>".as_bytes());
        let styles = compute_styles(&japanese, &user_agent_stylesheet(), &Stylesheet::default());
        for page in &paginate_document(&japanese, &styles, &fonts, &settings) {
            writer
                .write_page(page, &styles, &HashMap::new(), &fonts, None)
                .expect("write_page should not fail");
        }
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        assert_eq!(
            page_font_names(&bytes),
            vec![vec!["F0".to_string()], vec!["F1".to_string()]],
            "the first page keeps its font, and the appended font is listed from the second"
        );
        assert_eq!(count_occurrences(&bytes, b"/FontFile2"), 2);
        assert_eq!(count_occurrences(&bytes, b"/Subtype /Type0"), 2);
        assert_xref_matches_objects(&bytes);
    }

    /// Write `documents`, each as its own document in scope `index`, to one uncompressed PDF.
    /// Every document is parsed on its own, so the same HTML gives the same `NodeId`s.
    fn stream_documents(documents: &[&str]) -> Vec<u8> {
        let fonts = test_fonts();
        let settings = PageSettings::default();
        let output = PdfOutputOptions {
            compress: false,
            ..PdfOutputOptions::default()
        };
        let mut writer = StreamingPdfWriter::with_options(
            &fonts,
            settings,
            MemorySink::new(),
            Vec::new(),
            LinkSettings::default(),
            output,
            HashMap::new(),
        )
        .expect("new should not fail");
        for (index, src) in documents.iter().enumerate() {
            let scope = DestinationScope::new(index as u32);
            let dom = html::parse(src.as_bytes());
            let styles = compute_styles(&dom, &user_agent_stylesheet(), &Stylesheet::default());
            let ids = crate::html::collect_anchor_targets(&dom)
                .into_iter()
                .collect();
            let setup = Rc::new(DocumentSetup {
                settings,
                unshrunk: settings,
                scale: DEFAULT_SCALE,
                page_rules: Vec::new(),
                base_href: None,
                fonts: fonts.view(),
                values: DocumentValues::default(),
            });
            writer.begin_document(scope, setup, ids, None);
            for page in &paginate_document(&dom, &styles, &fonts, &settings) {
                writer
                    .write_page(page, &styles, &HashMap::new(), &fonts, None)
                    .expect("write_page should not fail");
            }
        }
        writer.finish(&fonts).expect("finish should not fail")
    }

    /// The object ids of the pages, in order.
    fn page_object_ids(pdf: &[u8]) -> Vec<String> {
        let text = String::from_utf8_lossy(pdf);
        let kids = text
            .split("/Kids [")
            .nth(1)
            .and_then(|rest| rest.split(']').next())
            .expect("the page tree lists its pages");
        kids.split_whitespace()
            .step_by(3)
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn documents_that_repeat_an_id_get_a_destination_each() {
        // #173: the same `id` in two documents of one PDF. Each is a destination of its own
        // document, on its own page, rather than the second being dropped as a duplicate of
        // the first.
        let bytes = stream_documents(&[
            r##"<h1 id="x">First</h1><p><a href="#x">up</a></p>"##,
            r##"<h1 id="x">Second</h1><p><a href="#x">up</a></p>"##,
        ]);
        let text = String::from_utf8_lossy(&bytes);
        let pages = page_object_ids(&bytes);
        assert_eq!(pages.len(), 2);

        assert!(
            text.contains(&format!("/a_x [{} 0 R /XYZ", pages[0])),
            "the first document's x is on its page"
        );
        assert!(
            text.contains(&format!("/a1_x [{} 0 R /XYZ", pages[1])),
            "the second document's x is on its page"
        );
    }

    #[test]
    fn a_link_stays_in_its_own_document() {
        // Each document links to its own `#x`, not to the first one that was written.
        let bytes = stream_documents(&[
            r##"<h1 id="x">First</h1><p><a href="#x">up</a></p>"##,
            r##"<h1 id="x">Second</h1><p><a href="#x">up</a></p>"##,
            r##"<h1 id="x">Third</h1><p><a href="#x">up</a></p>"##,
        ]);

        assert_eq!(count_occurrences(&bytes, b"/Dest /a_x\n"), 1);
        assert_eq!(count_occurrences(&bytes, b"/Dest /a1_x\n"), 1);
        assert_eq!(count_occurrences(&bytes, b"/Dest /a2_x\n"), 1);
    }

    /// A document as the engine hands it to the writer: laid out on its own, on pages of the
    /// size its `@page` rules ask for.
    struct TestDocument {
        dom: crate::html::Dom,
        styles: HashMap<NodeId, Rc<ComputedStyle>>,
        pages: Vec<Page>,
        setup: Rc<DocumentSetup>,
    }

    fn test_document(src: &str, css: &str, (width, height): (f32, f32)) -> TestDocument {
        let dom = html::parse(src.as_bytes());
        let author = parse_stylesheet(css);
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &author);
        let mut settings = PageSettings::default();
        settings.size.width = width;
        settings.size.height = height;
        let pages = paginate_document(&dom, &styles, &test_fonts(), &settings);
        let setup = Rc::new(DocumentSetup {
            settings,
            unshrunk: settings,
            scale: DEFAULT_SCALE,
            page_rules: author.page_rules,
            base_href: None,
            fonts: test_fonts().view(),
            values: DocumentValues::default(),
        });
        TestDocument {
            dom,
            styles,
            pages,
            setup,
        }
    }

    /// An uncompressed writer made from its first document, as the engine makes one.
    fn writer_for(
        first: &TestDocument,
        fonts: &FontCollection,
        tag_roles: Option<HashMap<NodeId, TagRole>>,
    ) -> StreamingPdfWriter<MemorySink> {
        let output = PdfOutputOptions {
            compress: false,
            tagged: tag_roles.is_some(),
            ..PdfOutputOptions::default()
        };
        let links = LinkSettings {
            base_href: first.setup.base_href.clone(),
            ..LinkSettings::default()
        };
        StreamingPdfWriter::with_options(
            fonts,
            first.setup.settings,
            MemorySink::new(),
            first.setup.page_rules.clone(),
            links,
            output,
            tag_roles.unwrap_or_default(),
        )
        .expect("new should not fail")
    }

    /// Start `document` as the `index`th of the PDF and write its pages.
    fn write_test_document(
        writer: &mut StreamingPdfWriter<MemorySink>,
        index: u32,
        document: &TestDocument,
        tag_roles: Option<HashMap<NodeId, TagRole>>,
        fonts: &FontCollection,
    ) {
        writer.begin_document(
            DestinationScope::new(index),
            Rc::clone(&document.setup),
            HashMap::new(),
            tag_roles,
        );
        for page in &document.pages {
            writer
                .write_page(page, &document.styles, &HashMap::new(), fonts, None)
                .expect("write_page should not fail");
        }
    }

    /// The content stream `render_margin_boxes` gives for page `number` of `total` of
    /// `document`.
    fn margin_box_content(
        writer: &StreamingPdfWriter<MemorySink>,
        document: &TestDocument,
        number: usize,
        total: Option<usize>,
        fonts: &FontCollection,
    ) -> Vec<u8> {
        let text_fonts = TextFonts {
            any_color: false,
            remaps: None,
            plan: &writer.font_plan,
            usages: &writer.usages,
        };
        let mut content = Content::new();
        render_margin_boxes(
            &mut RenderTarget::new(&mut content, false),
            &document.setup.settings,
            &document.setup.settings,
            fonts,
            &document.setup.page_rules,
            number,
            DocumentPage::default(),
            total,
            &text_fonts,
        );
        content.finish()
    }

    /// The lines of `pdf` with `key` in them, in file order.
    fn lines_with(pdf: &[u8], key: &str) -> Vec<String> {
        String::from_utf8_lossy(pdf)
            .lines()
            .filter(|line| line.contains(key))
            .map(|line| line.trim().to_string())
            .collect()
    }

    #[test]
    fn each_document_has_pages_of_its_own_size() {
        // #173: `@page` is per document. 1 CSS px is 0.75pt.
        let fonts = test_fonts();
        let documents = [
            test_document("<p>a</p>", "", (400.0, 300.0)),
            test_document("<p>b</p>", "", (800.0, 600.0)),
            test_document("<p>c</p>", "", (400.0, 300.0)),
        ];
        let mut writer = writer_for(&documents[0], &fonts, None);
        for (index, document) in documents.iter().enumerate() {
            write_test_document(&mut writer, index as u32, document, None, &fonts);
        }
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        assert_eq!(
            lines_with(&bytes, "/MediaBox"),
            [
                "/MediaBox [0 0 300 225]",
                "/MediaBox [0 0 600 450]",
                "/MediaBox [0 0 300 225]",
            ]
        );
    }

    #[test]
    fn a_documents_margin_boxes_stay_on_its_own_pages() {
        // #173: `@page` is per document, so neither the first document's margin box nor the
        // lack of one reaches the other documents.
        let fonts = test_fonts();
        let plain = test_document("<p>x</p>", "", (800.0, 600.0));
        let headed = test_document(
            "<p>x</p>",
            r#"@page { @top-center { content: "headed"; } }"#,
            (800.0, 600.0),
        );
        let mut writer = writer_for(&plain, &fonts, None);
        write_test_document(&mut writer, 0, &plain, None, &fonts);
        write_test_document(&mut writer, 1, &headed, None, &fonts);
        write_test_document(&mut writer, 2, &plain, None, &fonts);

        // Page numbers run across the PDF, so the headed page is the second.
        let margin_box = margin_box_content(&writer, &headed, 2, None, &fonts);
        assert!(!margin_box.is_empty());
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        assert_eq!(count_occurrences(&bytes, &margin_box), 1);
    }

    #[test]
    fn what_is_drawn_at_the_end_uses_the_setup_of_the_pages_own_document() {
        // #173: `counter(pages)` is only known at the end, after the later documents have
        // brought their own `@page` rules. It runs across the whole PDF.
        let fonts = test_fonts();
        let first = test_document(
            "<p>x</p>",
            r#"@page { @bottom-center { content: "A " counter(page) "/" counter(pages); } }"#,
            (800.0, 600.0),
        );
        let second = test_document(
            "<p>x</p>",
            r#"@page { @top-right { content: "B " counter(page) "/" counter(pages); } }"#,
            (400.0, 300.0),
        );
        let mut writer = writer_for(&first, &fonts, None);
        write_test_document(&mut writer, 0, &first, None, &fonts);
        write_test_document(&mut writer, 1, &second, None, &fonts);

        // The header and footer HTML of each page is laid out against that page's settings.
        let mut asked = Vec::new();
        let mut fonts = fonts;
        writer
            .write_deferred_decorations(&mut fonts, |_, page| {
                asked.push((page.page_number, page.total_pages, page.document.settings));
                Ok::<_, std::io::Error>(Vec::new())
            })
            .unwrap();
        assert_eq!(
            asked,
            [(1, 2, first.setup.settings), (2, 2, second.setup.settings)]
        );

        let expected = [
            margin_box_content(&writer, &first, 1, Some(2), &fonts),
            margin_box_content(&writer, &second, 2, Some(2), &fonts),
        ];
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        assert_eq!(
            lines_with(&bytes, "/BBox"),
            ["/BBox [0 0 800 600]", "/BBox [0 0 400 300]"]
        );
        for content in expected {
            assert_eq!(count_occurrences(&bytes, &content), 1);
        }
    }

    #[test]
    fn a_relative_link_resolves_against_the_base_href_of_its_own_document() {
        let fonts = test_fonts();
        let documents = [
            Some("http://a.example/dir/"),
            Some("http://b.example/"),
            None,
        ]
        .map(|base_href| {
            let mut document =
                test_document(r#"<p><a href="x.html">x</a></p>"#, "", (800.0, 600.0));
            Rc::make_mut(&mut document.setup).base_href = base_href.map(str::to_string);
            document
        });
        let mut writer = writer_for(&documents[0], &fonts, None);
        for (index, document) in documents.iter().enumerate() {
            write_test_document(&mut writer, index as u32, document, None, &fonts);
        }
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        assert_eq!(
            lines_with(&bytes, "/URI ("),
            [
                "/URI (http://a.example/dir/x.html)",
                "/URI (http://b.example/x.html)",
                "/URI (x.html)",
            ]
        );
    }

    /// The node of the first element of `document` with an `id`.
    fn node_with_id(document: &TestDocument) -> NodeId {
        crate::html::collect_anchor_targets(&document.dom)
            .into_iter()
            .map(|(node, _)| node)
            .next()
            .expect("an element with an id")
    }

    #[test]
    fn a_bookmark_no_page_held_is_not_given_to_the_next_document() {
        // The two documents have the same `NodeId`s. A bookmark of the first whose element
        // was never drawn must not turn up on the second's element of that `NodeId`.
        let fonts = test_fonts();
        let document = test_document(r#"<h1 id="x">Title</h1>"#, "", (800.0, 600.0));
        let heading = node_with_id(&document);
        let mut writer = writer_for(&document, &fonts, None);
        writer.add_bookmarks([(
            heading,
            Bookmark {
                level: 1,
                title: "never drawn".to_string(),
                open: true,
                order: 0,
            },
        )]);
        write_test_document(&mut writer, 1, &document, None, &fonts);
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        assert_eq!(count_occurrences(&bytes, b"/Outlines"), 0);
    }

    #[test]
    fn each_document_of_a_tagged_pdf_has_structure_elements_of_its_own() {
        // The two documents have the same `NodeId`s, and their headings and paragraphs are
        // still two of each.
        let fonts = test_fonts();
        let document = test_document("<h1>Title</h1><p>text</p>", "", (800.0, 600.0));
        let roles = || crate::pdf::collect_tag_roles(&document.dom);
        let mut writer = writer_for(&document, &fonts, Some(roles()));
        write_test_document(&mut writer, 0, &document, None, &fonts);
        write_test_document(&mut writer, 1, &document, Some(roles()), &fonts);
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        assert_eq!(count_occurrences(&bytes, b"/S /H1\n"), 2);
        assert_eq!(count_occurrences(&bytes, b"/S /P\n"), 2);
    }

    #[test]
    fn the_images_of_a_finished_document_are_freed_and_not_mistaken_for_later_ones() {
        // #173: each document's memory is freed before the next is read, so a later image can
        // be allocated where an earlier one was. Every image still gets its own XObject.
        let fonts = test_fonts();
        let src = r#"<div id="x" style="height: 10px"></div>"#;
        let document = test_document(src, "", (800.0, 600.0));
        let node = node_with_id(&document);
        let mut writer = writer_for(&document, &fonts, None);
        for width in 1..=50u8 {
            writer.begin_document(
                DestinationScope::new(u32::from(width)),
                Rc::clone(&document.setup),
                HashMap::new(),
                None,
            );
            // The image's width says which document it came from.
            let image = Rc::new(PreparedImage {
                width: f32::from(width),
                height: 1.0,
                content: PreparedContent::Raster {
                    color: ImagePlane {
                        data: vec![0; usize::from(width)],
                        filter: Filter::FlateDecode,
                        color_space: PlaneColorSpace::Gray,
                        bits_per_component: 8,
                    },
                    alpha: None,
                },
            });
            let freed = Rc::downgrade(&image);
            writer
                .write_page(
                    &document.pages[0],
                    &document.styles,
                    &HashMap::from([(node, image)]),
                    &fonts,
                    None,
                )
                .expect("write_page should not fail");
            assert!(freed.upgrade().is_none(), "the writer holds an image");
        }
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        let widths = lines_with(&bytes, "/Width ");
        let expected: Vec<String> = (1..=50).map(|width| format!("/Width {width}")).collect();
        assert_eq!(widths, expected);
    }

    #[test]
    fn a_percent_encoded_link_stays_in_its_own_document() {
        // `%78` is `x`. The second document's link comes before its target is written, so
        // neither what it decodes to nor the first document's `x` may settle it early.
        let bytes = stream_documents(&[
            r##"<h1 id="x">First</h1><p><a href="#%78">up</a></p>"##,
            r##"<p><a href="#%78">down</a></p><h1 style="break-before: page" id="x">Second</h1>"##,
        ]);
        let text = String::from_utf8_lossy(&bytes);
        let pages = page_object_ids(&bytes);
        assert_eq!(pages.len(), 3);

        assert_eq!(count_occurrences(&bytes, b"/Dest /a_x\n"), 1);
        assert_eq!(count_occurrences(&bytes, b"/Dest /a1_x\n"), 1);
        assert!(text.contains(&format!("/a1_x [{} 0 R /XYZ", pages[2])));
    }

    #[test]
    fn anchors_added_later_are_named_in_the_scope_of_their_document() {
        // #173: the streaming engine adds the anchors it parses after the document began.
        // Their destinations are named in the same scope as the links that point at them.
        let fonts = test_fonts();
        let settings = PageSettings::default();
        let mut writer = StreamingPdfWriter::with_options(
            &fonts,
            settings,
            MemorySink::new(),
            Vec::new(),
            LinkSettings::default(),
            PdfOutputOptions {
                compress: false,
                ..PdfOutputOptions::default()
            },
            HashMap::new(),
        )
        .expect("new should not fail");
        let dom = html::parse(r##"<h1 id="x y">Head</h1><p><a href="#x y">up</a></p>"##.as_bytes());
        let styles = compute_styles(&dom, &user_agent_stylesheet(), &Stylesheet::default());

        let setup = Rc::new(DocumentSetup {
            settings,
            unshrunk: settings,
            scale: DEFAULT_SCALE,
            page_rules: Vec::new(),
            base_href: None,
            fonts: fonts.view(),
            values: DocumentValues::default(),
        });
        writer.begin_document(DestinationScope::new(1), setup, HashMap::new(), None);
        writer.extend_anchor_names(
            crate::html::collect_anchor_targets(&dom)
                .into_iter()
                .collect(),
        );
        for page in &paginate_document(&dom, &styles, &fonts, &settings) {
            writer
                .write_page(page, &styles, &HashMap::new(), &fonts, None)
                .expect("write_page should not fail");
        }
        let bytes = writer.finish(&fonts).expect("finish should not fail");
        let page = &page_object_ids(&bytes)[0];

        assert!(String::from_utf8_lossy(&bytes).contains(&format!("/a1_x#20y [{page} 0 R /XYZ")));
        assert_eq!(count_occurrences(&bytes, b"/Dest /a1_x#20y\n"), 1);
    }

    #[test]
    fn streaming_writer_embeds_no_font_for_a_document_without_text() {
        let fonts = test_fonts_with_cjk();
        let bytes = stream_uncompressed("<div></div>", "", &fonts);

        assert_eq!(count_occurrences(&bytes, b"/FontFile2"), 0);
        assert_eq!(count_occurrences(&bytes, b"/Subtype /Type0"), 0);
        assert_eq!(page_font_names(&bytes), vec![Vec::<String>::new()]);
        assert_xref_matches_objects(&bytes);
    }

    #[test]
    fn deferred_decoration_forms_list_only_the_fonts_they_draw_with() {
        // Review of #147: `counter(pages)` in a margin box is drawn by a forward-referenced
        // form written at the end. With Latin-only text and the CJK font preloaded, that form's
        // `/Resources` must not list the CJK font either, since it is not embedded and the
        // reference would point at a free object.
        let fonts = test_fonts_with_cjk();
        let bytes = stream_uncompressed(
            "<p>Hello</p>",
            "@page { @bottom-center { content: counter(pages); } }",
            &fonts,
        );

        assert_eq!(
            count_occurrences(&bytes, b"/Subtype /Form"),
            1,
            "the margin box is drawn by one deferred form"
        );
        assert_eq!(form_font_names(&bytes), vec![vec!["F0".to_string()]]);
        assert_eq!(page_font_names(&bytes), vec![vec!["F0".to_string()]]);
        assert_eq!(count_occurrences(&bytes, b"/FontFile2"), 1);
        assert_eq!(count_occurrences(&bytes, b"/Subtype /Type0"), 1);
        assert_xref_matches_objects(&bytes);
    }

    #[test]
    fn streaming_writer_handles_glyphs_that_only_appear_on_a_later_page() {
        // The case where characters absent from page 1 ("Q"/"z") appear only on page 2.
        // Font embedding (subsetting plus CIDToGIDMap) happens all at once after every page
        // is processed, so the usage of those glyphs is not yet settled when page 1's content
        // stream is built.
        let dom1 = html::parse(b"<p>Hello, world!</p>");
        let dom2 = html::parse(b"<p>Quick zebra jumps.</p>");
        let ua = user_agent_stylesheet();
        let author = Stylesheet::default();
        let styles1 = compute_styles(&dom1, &ua, &author);
        let styles2 = compute_styles(&dom2, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages1 = paginate_document(&dom1, &styles1, &fonts, &settings);
        let pages2 = paginate_document(&dom2, &styles2, &fonts, &settings);

        let mut writer = StreamingPdfWriter::new(
            &fonts,
            settings,
            MemorySink::new(),
            Vec::new(),
            LinkSettings::default(),
        )
        .expect("new should not fail");
        for page in &pages1 {
            writer
                .write_page(page, &styles1, &HashMap::new(), &fonts, None)
                .expect("write_page should not fail");
        }
        for page in &pages2 {
            writer
                .write_page(page, &styles2, &HashMap::new(), &fonts, None)
                .expect("write_page should not fail");
        }
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        assert!(bytes.starts_with(b"%PDF-"));
        assert_eq!(count_occurrences(&bytes, b"/MediaBox"), 2);
        assert_eq!(count_occurrences(&bytes, b"/FontFile2"), 1);
    }

    #[test]
    fn streaming_writer_matches_paginate_streaming_page_count() {
        let mut html_src = String::from("<div>");
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".item { height: 100px; margin: 0; }");
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let tree = crate::layout::build_box_tree(&dom, &styles);
        let laid_out =
            crate::layout::layout_document(&tree, &styles, &fonts, settings.content_width());

        let mut writer = StreamingPdfWriter::new(
            &fonts,
            settings,
            MemorySink::new(),
            Vec::new(),
            LinkSettings::default(),
        )
        .expect("new should not fail");
        let mut page_count = 0usize;
        let mut laid_out = laid_out;
        paginate_streaming(&mut laid_out, settings.content_height(), &mut |page| {
            writer
                .write_page(&page, &styles, &HashMap::new(), &fonts, None)
                .expect("write_page should not fail");
            page_count += 1;
        });
        let bytes = writer.finish(&fonts).expect("finish should not fail");

        assert!(page_count > 1);
        assert_eq!(count_occurrences(&bytes, b"/MediaBox"), page_count);
    }

    #[test]
    fn streaming_writer_works_through_a_buffered_s3_style_sink() {
        // Check that `StreamingPdfWriter` copes correctly with `Sink::write` being called
        // many times in small pieces, even through a `BufferedSink` (as intended for S3
        // multipart uploads). It uses the same `crate::sink::BufferedSink` as the real
        // S3-bound buffering sink, with a small threshold to force splitting into parts.

        use crate::sink::BufferedSink;

        let mut html_src = String::from("<div>");
        for i in 0..20 {
            html_src.push_str(&format!(r#"<p class="item">item {i}</p>"#));
        }
        html_src.push_str("</div>");
        let dom = html::parse(html_src.as_bytes());

        let ua = user_agent_stylesheet();
        let author = parse_stylesheet(".item { height: 100px; margin: 0; }");
        let styles = compute_styles(&dom, &ua, &author);
        let fonts = test_fonts();
        let settings = PageSettings::default();

        let pages = paginate_document(&dom, &styles, &fonts, &settings);
        assert!(pages.len() > 1, "expected multiple pages");

        // Production would use `MULTIPART_MIN_PART_SIZE` (5MB), but the test uses a small
        // threshold to guarantee a split across several parts.
        let mut uploaded_parts: Vec<usize> = Vec::new();
        let sink: BufferedSink<(), std::io::Error, _> = BufferedSink::new(2048, |part| {
            uploaded_parts.push(part.len());
            Ok(())
        });

        let mut writer =
            StreamingPdfWriter::new(&fonts, settings, sink, Vec::new(), LinkSettings::default())
                .expect("new should not fail");
        for page in &pages {
            writer
                .write_page(page, &styles, &HashMap::new(), &fonts, None)
                .expect("write_page should not fail");
        }
        writer.finish(&fonts).expect("finish should not fail");

        assert!(
            uploaded_parts.len() > 1,
            "expected the PDF to be split into multiple upload parts, got {}",
            uploaded_parts.len()
        );
        // Every part but the last should be exactly the threshold size (as S3 requires, only
        // the last part may be under it).
        for &len in &uploaded_parts[..uploaded_parts.len() - 1] {
            assert_eq!(len, 2048);
        }
        assert!(uploaded_parts.last().copied().unwrap_or(0) <= 2048);
    }
}
