//! Encoding of layout results into PDF objects.

mod backgrounds;
mod borders;
mod canvas;
mod color_font;
mod corner_radius;
mod decoration;
mod document;
mod file_id;
mod font;
mod img;
mod links;
mod margin_boxes;
mod options;
mod outline;
mod replaced;
mod streaming;
mod svg;
mod table_borders;
mod tagging;
mod text;
mod xmp;

pub(crate) use canvas::{propagate_body_background, CanvasBackground};
pub use document::{
    encode_pdf, encode_pdf_with_anchors, encode_pdf_with_options, write_document,
    write_document_with_options,
};
pub use font::{embed_font, FontIds};
pub use img::{ImageAssetCache, ImagePlane, PlaneColorSpace, PreparedContent, PreparedImage};
pub(crate) use links::DestinationScope;
pub use links::{anchor_destination_name, LinkSettings};
pub use margin_boxes::PageOverlay;
pub use options::{
    current_datetime, current_pdf_date, pdf_date_from_unix, producer_string, unix_from_iso8601,
    DocumentMetadata, PdfOutputOptions, DEFAULT_SCALE,
};
pub use outline::Bookmark;
pub(crate) use streaming::{DocumentSetup, DocumentValues};
pub use streaming::{PageRole, StreamingPdfWriter};
pub use svg::SvgFontDb;
pub use tagging::{collect_tag_roles, TagRole};
