//! Encoding of layout results into PDF objects.

mod color_font;
mod document;
mod file_id;
mod font;
mod img;
mod options;
mod outline;
mod streaming;
mod svg;
mod tagging;
mod xmp;

pub(crate) use document::DestinationScope;
pub use document::{
    anchor_destination_name, encode_pdf, encode_pdf_with_anchors, encode_pdf_with_options,
    write_document, write_document_with_options, LinkSettings, PageOverlay,
};
pub use font::{embed_font, FontIds};
pub use img::{ImageAssetCache, ImagePlane, PlaneColorSpace, PreparedContent, PreparedImage};
pub use options::{
    current_datetime, current_pdf_date, pdf_date_from_unix, producer_string, unix_from_iso8601,
    DocumentMetadata, PdfOutputOptions, DEFAULT_SCALE,
};
pub use outline::Bookmark;
pub(crate) use streaming::{DocumentSetup, DocumentValues};
pub use streaming::{PageRole, StreamingPdfWriter};
pub use svg::SvgFontDb;
pub use tagging::{collect_tag_roles, TagRole};
