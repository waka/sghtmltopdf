//! Loading the actual font file named by an `@font-face` rule.
//!
//! `src: url(...)` is resolved and fetched through the same [`ImageFetcher`] as `<img>`,
//! `<link>` and `@import`. So it handles local paths (relative to the HTML file's own
//! directory), `http(s)` and `data:` URIs alike, and the same rules apply for
//! `<base href>` and for local/remote access control. `src: local(...)` is resolved from
//! [`super::system::SystemFonts`] by full name or PostScript name.

use std::hash::{DefaultHasher, Hasher};
use std::path::{Path, PathBuf};

use cssparser::UnicodeRange;

use crate::img::{ImageFetcher, ImgSrc};
use crate::style::{FontFaceRule, FontFaceSource, FontStyle, FontWeight};

use super::collection::FontCollection;
use super::font::{warn_font_cannot_render, Font};
use super::system::SystemFonts;

/// A font loaded from `@font-face`, plus the family name, weight, style and unicode-range declared in the CSS.
pub struct LoadedFontFace {
    pub family: String,
    pub weight: FontWeight,
    pub style: FontStyle,
    pub unicode_range: Vec<UnicodeRange>,
    pub font: Font,
}

/// For each of `font_faces`, try the `url(...)`/`local(...)` entries listed in `src` in
/// order and take the first that loads (`format()` hints are not validated, so an
/// unsupported format such as WOFF/WOFF2 simply fails to parse and we move on to the next
/// candidate). An `@font-face` rule where no `src` loaded is warned about on standard
/// error and ignored (one missing font must not fail the whole conversion).
pub fn load_font_faces(
    font_faces: &[FontFaceRule],
    fetcher: &ImageFetcher,
    system: &SystemFonts,
) -> Vec<LoadedFontFace> {
    font_faces
        .iter()
        .filter_map(|rule| load_one(rule, resolve_sources(rule, fetcher), fetcher, system))
        .collect()
}

/// Like [`load_font_faces`], but adds the faces to `fonts`, and leaves out a rule that an
/// earlier call already loaded a face for.
///
/// Several documents can declare the same `@font-face` (a shared style sheet, say). Loading
/// and registering it again for each would read and parse the font file again and hold a
/// copy of it per document. A rule counts as the same when its family, weight, style and
/// `unicode-range` match and its `src` entries resolve to the same files, URLs or data.
///
/// Only the faces added by earlier calls are looked at, not those of this call: a document
/// that declares the same face twice still gets both, as it always did.
///
/// Every rule's face ends up in the current document's view of `fonts`, in the order of the
/// rules, whether this call loaded it or an earlier one did.
///
/// Returns the first rule with no usable `src`, for `abort_on_media_error`.
#[doc(hidden)]
pub fn load_new_font_faces(
    font_faces: &[FontFaceRule],
    fetcher: &ImageFetcher,
    system: &SystemFonts,
    fonts: &mut FontCollection,
) -> Option<String> {
    let mut error = None;
    let found: Vec<_> = font_faces
        .iter()
        .filter_map(|rule| {
            let sources = resolve_sources(rule, fetcher);
            let key = FontFaceKey::new(rule, &sources, fetcher.base_dir());
            if let Some(index) = fonts.loaded_face(&key) {
                return Some(Found::Earlier(index));
            }
            let Some(face) = load_one(rule, sources, fetcher, system) else {
                error.get_or_insert_with(|| {
                    format!("@font-face \"{}\": no usable src found", rule.family)
                });
                return None;
            };
            Some(Found::New(key, Box::new(face)))
        })
        .collect();
    for face in found {
        match face {
            Found::Earlier(index) => fonts.show(index),
            Found::New(key, face) => fonts.push_loaded_face(key, *face),
        }
    }
    error
}

/// The face of one `@font-face` rule, for [`load_new_font_faces`].
enum Found {
    /// Added to the collection by an earlier call, at this index.
    Earlier(usize),
    /// Loaded now.
    New(FontFaceKey, Box<LoadedFontFace>),
}

/// What makes one `@font-face` the same as another, for [`load_new_font_faces`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct FontFaceKey {
    family: String,
    weight: FontWeight,
    style: FontStyle,
    unicode_range: Vec<(u32, u32)>,
    sources: Vec<SourceKey>,
}

/// Where one `src` entry comes from. A relative path means a different file when the
/// document's base directory differs, so the directory is part of it.
///
/// A `data:` URI is the font itself and can run to megabytes, and the keys live as long as
/// the collection, so only a [`Digest`] of it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SourceKey {
    Local(String),
    Path {
        base_dir: PathBuf,
        path: String,
    },
    Remote(String),
    /// The digest of the decoded bytes.
    Data(Digest),
    /// The digest of the reference as written: one that does not resolve can be a broken
    /// `data:` URI, as large as a good one.
    Unresolved(Digest),
}

/// A 64-bit hash of some bytes, with their length.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Digest {
    hash: u64,
    len: usize,
}

impl Digest {
    fn of(bytes: &[u8]) -> Self {
        let mut hasher = DefaultHasher::new();
        hasher.write(bytes);
        Self {
            hash: hasher.finish(),
            len: bytes.len(),
        }
    }
}

impl FontFaceKey {
    fn new(rule: &FontFaceRule, sources: &[ResolvedSource<'_>], base_dir: &Path) -> Self {
        let sources = sources
            .iter()
            .map(|src| match src {
                ResolvedSource::Local(name) => SourceKey::Local(name.to_string()),
                ResolvedSource::Url { raw, src } => match src {
                    Some(ImgSrc::LocalPath(path)) => SourceKey::Path {
                        base_dir: base_dir.to_path_buf(),
                        path: path.clone(),
                    },
                    Some(ImgSrc::RemoteUrl(url)) => SourceKey::Remote(url.clone()),
                    Some(ImgSrc::DataUri { bytes, .. }) => SourceKey::Data(Digest::of(bytes)),
                    None => SourceKey::Unresolved(Digest::of(raw.as_bytes())),
                },
            })
            .collect();
        Self {
            family: rule.family.clone(),
            weight: rule.weight,
            style: rule.style,
            unicode_range: rule
                .unicode_range
                .iter()
                .map(|r| (r.start, r.end))
                .collect(),
            sources,
        }
    }
}

/// One `src` entry of an `@font-face` rule, with a `url(...)` already resolved.
///
/// Resolving a `data:` URI decodes the whole font, so a rule's entries are resolved once and
/// the result serves both its [`FontFaceKey`] and [`load_one`].
enum ResolvedSource<'a> {
    Local(&'a str),
    Url {
        /// The reference as written, for a key when it does not resolve.
        raw: &'a str,
        src: Option<ImgSrc>,
    },
}

/// Resolve the `src` entries of `rule`, in order.
fn resolve_sources<'a>(rule: &'a FontFaceRule, fetcher: &ImageFetcher) -> Vec<ResolvedSource<'a>> {
    rule.src
        .iter()
        .map(|src| match src {
            FontFaceSource::Local(name) => ResolvedSource::Local(name),
            // Classification is left to the same `resolve` as `<img>`, `<link>` and `@import`
            // (hard-coding `LocalPath` here would treat a `data:` URI as a file path and
            // always fail).
            FontFaceSource::Url(raw) => ResolvedSource::Url {
                raw,
                src: fetcher.resolve(raw),
            },
        })
        .collect()
}

fn load_one(
    rule: &FontFaceRule,
    sources: Vec<ResolvedSource<'_>>,
    fetcher: &ImageFetcher,
    system: &SystemFonts,
) -> Option<LoadedFontFace> {
    for src in sources {
        let font = match src {
            // Loading goes through the same [`ImageFetcher`] as `<img>`, `<link>` and `@import`.
            // Taking the resolved source by value hands a `data:` URI's decoded bytes on to the
            // font without a copy.
            ResolvedSource::Url { src, .. } => src
                .and_then(|src| fetcher.fetch_owned(src).ok())
                .and_then(|bytes| Font::from_bytes(bytes, 0).ok()),
            ResolvedSource::Local(name) => system.load_by_full_name(name),
        };
        if let Some(font) = font {
            // Loaded, but with nothing to draw with (no outlines, no colour
            // glyphs), so decline it and move on to the next src.
            if !font.can_render() {
                warn_font_cannot_render(&format!("the src of @font-face \"{}\"", rule.family));
                continue;
            }
            return Some(LoadedFontFace {
                family: rule.family.clone(),
                weight: rule.weight,
                style: rule.style,
                unicode_range: rule.unicode_range.clone(),
                font,
            });
        }
    }
    eprintln!(
        "warning: failed to load @font-face \"{}\" (no usable src found)",
        rule.family
    );
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{FontStyle, FontWeight};
    use std::path::Path;

    const DEJAVU_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts");

    /// Fetcher for the tests.
    /// The default matches the CLI: local reads allowed, no directory restriction.
    fn fetcher() -> ImageFetcher {
        ImageFetcher::new(Path::new(DEJAVU_PATH).to_path_buf(), false)
    }

    fn rule(family: &str, src: Vec<FontFaceSource>) -> FontFaceRule {
        FontFaceRule {
            family: family.to_string(),
            src,
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            unicode_range: Vec::new(),
        }
    }

    /// Turn a font under `tests/fonts` into a string with it embedded directly in a `data:` URI.
    fn data_uri(file_name: &str) -> String {
        use base64::Engine;

        let bytes = std::fs::read(Path::new(DEJAVU_PATH).join(file_name)).expect("test font");
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        format!("data:font/ttf;base64,{encoded}")
    }

    fn no_system_fonts() -> SystemFonts {
        // Scan an empty local directory to produce a state with no system fonts at all
        // (for tests that are not about local() resolution).
        SystemFonts::from_dir(Path::new(DEJAVU_PATH).join("does-not-exist").as_path())
    }

    #[test]
    fn loads_a_font_from_a_relative_url() {
        let rules = vec![rule(
            "Custom Brand",
            vec![FontFaceSource::Url("DejaVuSans.ttf".to_string())],
        )];
        let loaded = load_font_faces(&rules, &fetcher(), &no_system_fonts());

        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].family, "Custom Brand");
    }

    #[test]
    fn resolves_a_root_relative_url_within_base_dir() {
        let rules = vec![rule(
            "Custom Brand",
            vec![FontFaceSource::Url("/DejaVuSans.ttf".to_string())],
        )];
        let loaded = load_font_faces(&rules, &fetcher(), &no_system_fonts());

        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].family, "Custom Brand");
    }

    /// A `data:` URI with the font body base64-encoded. For string input, or conversion
    /// through the HTTP server, it is the only way to make a font self-contained.
    #[test]
    fn loads_a_font_from_a_data_uri() {
        let rules = vec![rule(
            "Custom Brand",
            vec![FontFaceSource::Url(data_uri("DejaVuSansMono.ttf"))],
        )];
        let loaded = load_font_faces(&rules, &fetcher(), &no_system_fonts());

        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].family, "Custom Brand");
    }

    /// A `data:` URI reads no file, so it still works when local reads are forbidden.
    #[test]
    fn a_data_uri_source_survives_disabled_local_file_access() {
        let rules = vec![rule(
            "Custom Brand",
            vec![FontFaceSource::Url(data_uri("DejaVuSansMono.ttf"))],
        )];
        let blocked = fetcher().with_local_access(false, Vec::new());

        let loaded = load_font_faces(&rules, &blocked, &no_system_fonts());
        assert_eq!(loaded.len(), 1);
    }

    /// `<base href>` applies to `url()` in `@font-face` too.
    #[test]
    fn resolves_a_url_source_against_base_href() {
        // Put base_dir at tests/ and let `<base href>` supply the fonts/ prefix.
        let base = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests")).to_path_buf();
        let based = ImageFetcher::new(base, false).with_base_href(Some("fonts/".to_string()));

        let rules = vec![rule(
            "Custom Brand",
            vec![FontFaceSource::Url("DejaVuSans.ttf".to_string())],
        )];
        let loaded = load_font_faces(&rules, &based, &no_system_fonts());

        assert_eq!(loaded.len(), 1);
    }

    #[test]
    fn falls_through_to_the_next_src_when_the_first_one_is_missing() {
        let rules = vec![rule(
            "Custom Brand",
            vec![
                FontFaceSource::Url("does-not-exist.ttf".to_string()),
                FontFaceSource::Url("DejaVuSans.ttf".to_string()),
            ],
        )];
        let loaded = load_font_faces(&rules, &fetcher(), &no_system_fonts());

        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].family, "Custom Brand");
    }

    #[test]
    fn skips_a_font_face_rule_whose_sources_are_all_unusable() {
        let rules = vec![rule(
            "Missing Brand",
            vec![FontFaceSource::Url("does-not-exist.ttf".to_string())],
        )];
        let loaded = load_font_faces(&rules, &fetcher(), &no_system_fonts());

        assert!(loaded.is_empty());
    }

    #[test]
    fn resolves_local_source_from_the_system_font_database() {
        let system = SystemFonts::from_dir(Path::new(DEJAVU_PATH));
        let rules = vec![rule(
            "Custom Brand",
            vec![FontFaceSource::Local("DejaVu Sans".to_string())],
        )];
        let loaded = load_font_faces(&rules, &fetcher(), &system);

        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].family, "Custom Brand");
    }

    /// `--disable-local-file-access` applies to `url()` in `@font-face` too.
    #[test]
    fn a_url_source_is_refused_when_local_file_access_is_disabled() {
        let rules = vec![rule(
            "Custom Brand",
            vec![FontFaceSource::Url("DejaVuSans.ttf".to_string())],
        )];
        let blocked = ImageFetcher::new(Path::new(DEJAVU_PATH).to_path_buf(), false)
            .with_local_access(false, Vec::new());

        let loaded = load_font_faces(&rules, &blocked, &no_system_fonts());
        assert!(
            loaded.is_empty(),
            "forbidding local reads must also block a url() font"
        );
    }

    /// A font outside the `--allow-path` directories must not be readable, even
    /// by way of `..`.
    #[test]
    fn a_url_source_outside_the_allowed_dirs_is_refused() {
        let base = Path::new(DEJAVU_PATH).to_path_buf();
        // Do not permit base_dir itself, only a non-existent subdirectory under it.
        let allowed = vec![base.join("allowed-subdir")];
        let restricted = ImageFetcher::new(base, false).with_local_access(true, allowed);

        let rules = vec![rule(
            "Custom Brand",
            vec![FontFaceSource::Url("DejaVuSans.ttf".to_string())],
        )];
        let loaded = load_font_faces(&rules, &restricted, &no_system_fonts());
        assert!(
            loaded.is_empty(),
            "a font outside the --allow-path range must not be readable"
        );
    }

    #[test]
    fn falls_through_from_an_unresolvable_local_source_to_a_url() {
        let system = SystemFonts::from_dir(Path::new(DEJAVU_PATH));
        let rules = vec![rule(
            "Custom Brand",
            vec![
                FontFaceSource::Local("Definitely Not Installed".to_string()),
                FontFaceSource::Url("DejaVuSans.ttf".to_string()),
            ],
        )];
        let loaded = load_font_faces(&rules, &fetcher(), &system);

        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].family, "Custom Brand");
    }

    fn brand_rule() -> FontFaceRule {
        rule(
            "Brand",
            vec![FontFaceSource::Url("DejaVuSans.ttf".to_string())],
        )
    }

    /// Load `rules` into `fonts` the way a document does, and return how many faces the
    /// collection holds afterwards.
    fn load_into(
        fonts: &mut FontCollection,
        rules: &[FontFaceRule],
        fetcher: &ImageFetcher,
    ) -> usize {
        load_new_font_faces(rules, fetcher, &no_system_fonts(), fonts);
        fonts.len()
    }

    /// #173: several documents sharing one collection can declare the same `@font-face`.
    /// It is one font, so it is loaded and kept once.
    #[test]
    fn a_face_declared_again_by_a_later_document_is_not_loaded_again() {
        let mut fonts = FontCollection::new(Vec::new());
        assert_eq!(load_into(&mut fonts, &[brand_rule()], &fetcher()), 1);
        assert_eq!(load_into(&mut fonts, &[brand_rule()], &fetcher()), 1);
        assert!(fonts.has_family("Brand"));
    }

    /// Faces of one family that differ in a descriptor are different faces.
    #[test]
    fn faces_that_differ_in_weight_style_or_range_are_all_loaded() {
        let mut fonts = FontCollection::new(Vec::new());
        assert_eq!(load_into(&mut fonts, &[brand_rule()], &fetcher()), 1);

        let mut bold = brand_rule();
        bold.weight = FontWeight::BOLD;
        let mut italic = brand_rule();
        italic.style = FontStyle::Italic;
        let mut latin = brand_rule();
        latin.unicode_range = vec![UnicodeRange {
            start: 0,
            end: 0x7F,
        }];
        let mut other_family = brand_rule();
        other_family.family = "Other".to_string();
        let mut other_file = brand_rule();
        other_file.src = vec![FontFaceSource::Url("DejaVuSansMono.ttf".to_string())];

        assert_eq!(
            load_into(
                &mut fonts,
                &[bold, italic, latin, other_family, other_file],
                &fetcher()
            ),
            6
        );
    }

    /// `url(font.ttf)` names a different file when the document lives in another folder.
    #[test]
    fn the_same_relative_url_in_another_base_directory_is_another_face() {
        let root = std::env::temp_dir().join(format!("sghtmltopdf-face-{}", std::process::id()));
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::copy(
            Path::new(DEJAVU_PATH).join("DejaVuSans.ttf"),
            a.join("f.ttf"),
        )
        .unwrap();
        std::fs::copy(
            Path::new(DEJAVU_PATH).join("DejaVuSansMono.ttf"),
            b.join("f.ttf"),
        )
        .unwrap();
        let rules = [rule(
            "Brand",
            vec![FontFaceSource::Url("f.ttf".to_string())],
        )];

        let mut fonts = FontCollection::new(Vec::new());
        assert_eq!(
            load_into(&mut fonts, &rules, &ImageFetcher::new(a.clone(), false)),
            1
        );
        assert_eq!(
            load_into(&mut fonts, &rules, &ImageFetcher::new(b, false)),
            2
        );
        // The first folder again is the face already loaded.
        assert_eq!(
            load_into(&mut fonts, &rules, &ImageFetcher::new(a, false)),
            2
        );

        std::fs::remove_dir_all(root).unwrap();
    }

    /// #173: the keys stay for the whole conversion, so one must not keep a copy of a
    /// `data:` URI, which holds the whole font. A broken one resolves to nothing but is just
    /// as large, and its rule can still load through a later `src` entry.
    #[test]
    fn the_key_of_a_face_does_not_keep_a_copy_of_its_data_uri() {
        let good = data_uri("DejaVuSans.ttf");
        let broken = format!("data:font/ttf;base64,{}", "!".repeat(good.len()));
        for uri in [good, broken] {
            assert!(uri.len() > 100_000, "premise: a large data URI");
            let rules = rule("Brand", vec![FontFaceSource::Url(uri)]);
            let fetcher = fetcher();
            let sources = resolve_sources(&rules, &fetcher);
            let key = FontFaceKey::new(&rules, &sources, fetcher.base_dir());
            // Everything the key holds shows in its `Debug` output.
            assert!(format!("{key:?}").len() < 500);
        }
    }

    /// Keeping only a digest must still tell the data apart: the same data is one face, and
    /// other data of the same length is another.
    #[test]
    fn data_uri_faces_are_the_same_only_when_their_data_is() {
        use base64::Engine;

        let mut bytes = std::fs::read(Path::new(DEJAVU_PATH).join("DejaVuSans.ttf")).unwrap();
        let face = |bytes: &[u8]| {
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            let url = FontFaceSource::Url(format!("data:font/ttf;base64,{encoded}"));
            [rule("Brand", vec![url])]
        };
        let original = face(&bytes);
        *bytes.last_mut().unwrap() ^= 1;
        let changed = face(&bytes);

        let mut fonts = FontCollection::new(Vec::new());
        assert_eq!(load_into(&mut fonts, &original, &fetcher()), 1);
        assert_eq!(load_into(&mut fonts, &original, &fetcher()), 1);
        assert_eq!(load_into(&mut fonts, &changed, &fetcher()), 2);
    }

    /// Only faces from earlier calls are skipped, so one document's own rules load as they
    /// always did, even a repeated one (keeping the output of a single document unchanged).
    #[test]
    fn a_face_repeated_within_one_document_is_loaded_as_declared() {
        let mut fonts = FontCollection::new(Vec::new());
        assert_eq!(
            load_into(&mut fonts, &[brand_rule(), brand_rule()], &fetcher()),
            2
        );
    }
}
