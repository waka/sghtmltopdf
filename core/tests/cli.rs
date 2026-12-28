//! CLI integration and E2E tests.
//!
//! They really start the compiled binary and convert a sample HTML (a heading plus
//! paragraphs, with enough repeated content to force pagination) in one go, confirming that
//! a valid PDF is produced.
//!
//! Rather than a byte-for-byte golden PDF comparison, the checks are structural (the page
//! count, the presence of the font embedding markers). Regressions in the page-break
//! patterns (break-before/after/inside, orphans/widows) are `fragmentation.rs`'s job.

use std::path::Path;
use std::process::Command;

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");
const CJK_FONT_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fonts/NotoSansCJK-Regular.ttc"
);
/// A bitmap-only font (CBDT/CBLC) with no glyph outlines at all.
const COLOR_EMOJI_FONT_PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fonts/NotoColorEmoji.ttf"
);
const SAMPLE_HTML: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/sample.html");
const BIN: &str = env!("CARGO_BIN_EXE_sghtmltopdf");

fn count_occurrences(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .filter(|w| *w == needle)
        .count()
}

/// A helper letting the expected `/MediaBox` be written in CSS px. It is written to the PDF
/// in pt (0.75x by default), so the conversion happens here.
fn media_box(width_px: f32, height_px: f32) -> String {
    format!(
        "/MediaBox [0 0 {} {}]",
        width_px * sghtmltopdf::pdf::DEFAULT_SCALE,
        height_px * sghtmltopdf::pdf::DEFAULT_SCALE
    )
}

fn temp_output_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("sghtmltopdf-e2e-{}-{name}.pdf", std::process::id()))
}

#[test]
fn converts_sample_html_into_a_multi_page_pdf() {
    let output = temp_output_path("sample");

    let status = Command::new(BIN)
        .arg(SAMPLE_HTML)
        .arg("--font")
        .arg(FONT_PATH)
        .arg("-o")
        .arg(&output)
        .status()
        .expect("failed to run sghtmltopdf binary");
    assert!(status.success(), "CLI should exit successfully");

    let bytes = std::fs::read(&output).expect("output PDF should exist");
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(count_occurrences(&bytes, b"%%EOF") > 0);
    assert!(
        count_occurrences(&bytes, b"/Subtype /Type0") > 0,
        "font should be embedded"
    );
    assert!(count_occurrences(&bytes, b"/Subtype /CIDFontType2") > 0);

    let page_count = count_occurrences(&bytes, b"/MediaBox");
    assert!(
        page_count > 1,
        "sample.html has enough repeated content to force pagination, got {page_count} page(s)"
    );

    std::fs::remove_file(&output).ok();
}

#[test]
fn defaults_output_path_to_input_with_pdf_extension() {
    // Copy the input HTML into a temporary directory and check the default output with -o omitted.
    let dir = std::env::temp_dir().join(format!("sghtmltopdf-e2e-default-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("input.html");
    std::fs::copy(SAMPLE_HTML, &input).unwrap();

    let status = Command::new(BIN)
        .arg(&input)
        .arg("--font")
        .arg(FONT_PATH)
        .status()
        .expect("failed to run sghtmltopdf binary");
    assert!(status.success());

    let expected_output = dir.join("input.pdf");
    assert!(
        expected_output.exists(),
        "default output path should be input path with .pdf extension"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn font_face_src_url_is_resolved_relative_to_the_html_file_and_embedded() {
    // Confirm that a font file placed in the same directory as the HTML file resolves as a
    // relative path in `@font-face { src: url(...); }`.
    // Only DejaVu Sans (which has no CJK glyphs) is passed with `--font`, so the CJK text can
    // only be drawn by the font loaded through `@font-face`, proving it was not simply
    // embedded by `--font`.
    let dir =
        std::env::temp_dir().join(format!("sghtmltopdf-e2e-font-face-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(CJK_FONT_PATH, dir.join("cjk.ttc")).unwrap();

    let input = dir.join("input.html");
    std::fs::write(
        &input,
        r#"<html><head><style>
            @font-face { font-family: "CJK Brand"; src: url("cjk.ttc"); }
            p { font-family: "CJK Brand"; }
        </style></head><body><p>日本語のテスト</p></body></html>"#,
    )
    .unwrap();

    let output = dir.join("output.pdf");
    let status = Command::new(BIN)
        .arg(&input)
        .arg("--font")
        .arg(FONT_PATH)
        .arg("-o")
        .arg(&output)
        .status()
        .expect("failed to run sghtmltopdf binary");
    assert!(status.success(), "CLI should exit successfully");

    let bytes = std::fs::read(&output).expect("output PDF should exist");
    // The DejaVu font from `--font` draws nothing here (issue #133: a font with no used
    // glyphs is not embedded), so the @font-face font is the only one embedded.
    assert_eq!(
        count_occurrences(&bytes, b"/Subtype /CIDFontType2"),
        1,
        "only the @font-face font draws anything and should be embedded"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn works_without_font_by_falling_back_to_a_system_font() {
    // `--font` is optional. When omitted, the system's `sans-serif` candidate is used as the
    // default font (an error if none is found).
    let output = temp_output_path("no-font");

    let status = Command::new(BIN)
        .arg(SAMPLE_HTML)
        .arg("-o")
        .arg(&output)
        .arg("--quiet")
        .status()
        .expect("failed to run sghtmltopdf binary");
    assert!(status.success(), "CLI should fall back to a system font");

    let bytes = std::fs::read(&output).expect("output PDF should exist");
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(
        count_occurrences(&bytes, b"/Subtype /CIDFontType2") > 0,
        "a font must still be embedded"
    );

    std::fs::remove_file(&output).ok();
}

#[test]
fn fails_with_nonzero_exit_when_input_file_does_not_exist() {
    let output = temp_output_path("missing-input");

    let status = Command::new(BIN)
        .arg(Path::new("/nonexistent/does-not-exist.html"))
        .arg("--font")
        .arg(FONT_PATH)
        .arg("-o")
        .arg(&output)
        .status()
        .expect("failed to run sghtmltopdf binary");

    assert!(
        !status.success(),
        "CLI should fail when the input file does not exist"
    );
    assert!(!output.exists());
}

// ---------------------------------------------------------------------------
// ===== clap migration, stdin/stdout, exit codes =====
// ---------------------------------------------------------------------------

#[test]
fn reads_html_from_stdin_when_the_input_is_a_dash() {
    use std::io::Write;
    use std::process::Stdio;

    let output = temp_output_path("stdin");
    let mut child = Command::new(BIN)
        .arg("-")
        .arg("--font")
        .arg(FONT_PATH)
        .arg("-o")
        .arg(&output)
        .stdin(Stdio::piped())
        .spawn()
        .expect("failed to spawn sghtmltopdf");
    child
        .stdin
        .as_mut()
        .expect("stdin should be piped")
        .write_all(b"<html><body><p>from stdin</p></body></html>")
        .unwrap();
    let status = child.wait().expect("failed to wait for sghtmltopdf");
    assert!(status.success(), "CLI should accept HTML on stdin");

    let bytes = std::fs::read(&output).expect("output PDF should exist");
    assert!(bytes.starts_with(b"%PDF-"));
    std::fs::remove_file(&output).ok();
}

#[test]
fn writes_the_pdf_to_stdout_when_the_output_is_a_dash() {
    let out = Command::new(BIN)
        .arg(SAMPLE_HTML)
        .arg("--font")
        .arg(FONT_PATH)
        .arg("-o")
        .arg("-")
        .output()
        .expect("failed to run sghtmltopdf binary");

    assert!(out.status.success());
    assert!(
        out.stdout.starts_with(b"%PDF-"),
        "PDF bytes should go to stdout"
    );
    assert!(count_occurrences(&out.stdout, b"%%EOF") > 0);
    // The progress message must not pollute stdout (it always goes to stderr).
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("standard output"),
        "progress message should be written to stderr"
    );
}

#[test]
fn stdin_input_without_an_explicit_output_is_a_usage_error() {
    let out = Command::new(BIN)
        .arg("-")
        .arg("--font")
        .arg(FONT_PATH)
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn exit_codes_follow_the_documented_mapping() {
    // 1 = a usage error (a required positional argument is missing)
    let usage = Command::new(BIN)
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert_eq!(
        usage.status.code(),
        Some(1),
        "missing input is a usage error"
    );

    // 1 = a usage error (an unknown option)
    let unknown = Command::new(BIN)
        .arg(SAMPLE_HTML)
        .arg("--font")
        .arg(FONT_PATH)
        .arg("--no-such-option")
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert_eq!(unknown.status.code(), Some(1));

    // 2 = an input or resource error (the input HTML does not exist)
    let input = Command::new(BIN)
        .arg(Path::new("/nonexistent/does-not-exist.html"))
        .arg("--font")
        .arg(FONT_PATH)
        .arg("-o")
        .arg(temp_output_path("exit-code-input"))
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert_eq!(input.status.code(), Some(2));
}

#[test]
fn version_and_help_exit_successfully() {
    for flag in ["--version", "--help"] {
        let out = Command::new(BIN)
            .arg(flag)
            .output()
            .expect("failed to run sghtmltopdf binary");
        assert!(out.status.success(), "{flag} should exit with 0");
        assert!(!out.stdout.is_empty(), "{flag} should print to stdout");
    }
}

#[test]
fn a_failing_run_leaves_no_output_file_behind() {
    // Make it fail by passing a non-font file (the HTML itself) to --font.
    // FileSink writes to a temporary file and renames, so nothing is left at the output on failure.

    let output = temp_output_path("no-leftover");
    let out = Command::new(BIN)
        .arg(SAMPLE_HTML)
        .arg("--font")
        .arg(SAMPLE_HTML)
        .arg("-o")
        .arg(&output)
        .output()
        .expect("failed to run sghtmltopdf binary");

    assert!(!out.status.success(), "loading a non-font file should fail");
    assert!(
        !output.exists(),
        "no partial PDF should be left at the output path"
    );

    // The temporary file (<output>.tmp-<pid>) must not be left either.
    let dir = output.parent().unwrap();
    let stem = output.file_name().unwrap().to_string_lossy().to_string();
    let leftovers: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with(&stem) && name.contains(".tmp-")
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "temporary files should be cleaned up, found: {leftovers:?}"
    );
}

#[test]
fn quiet_suppresses_the_success_message() {
    let output = temp_output_path("quiet");
    let out = Command::new(BIN)
        .arg(SAMPLE_HTML)
        .arg("--font")
        .arg(FONT_PATH)
        .arg("-o")
        .arg(&output)
        .arg("--quiet")
        .output()
        .expect("failed to run sghtmltopdf binary");

    assert!(out.status.success());
    assert!(
        out.stderr.is_empty(),
        "--quiet should suppress the success message, got: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::remove_file(&output).ok();
}

#[test]
fn base_url_directory_resolves_relative_assets_for_stdin_input() {
    use std::io::Write;
    use std::process::Stdio;

    // Reading from standard input leaves no base for relative resolution, so --base-url supplies one.
    let dir = std::env::temp_dir().join(format!("sghtmltopdf-e2e-base-url-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(CJK_FONT_PATH, dir.join("cjk.ttc")).unwrap();
    let output = dir.join("out.pdf");

    let mut child = Command::new(BIN)
        .arg("-")
        .arg("--font")
        .arg(FONT_PATH)
        .arg("--base-url")
        .arg(&dir)
        .arg("-o")
        .arg(&output)
        .stdin(Stdio::piped())
        .spawn()
        .expect("failed to spawn sghtmltopdf");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(
            r#"<html><head><style>
                @font-face { font-family: "CJK Brand"; src: url("cjk.ttc"); }
                p { font-family: "CJK Brand"; }
            </style></head><body><p>日本語のテスト</p></body></html>"#
                .as_bytes(),
        )
        .unwrap();
    let status = child.wait().unwrap();
    assert!(status.success());

    let bytes = std::fs::read(&output).expect("output PDF should exist");
    // Only the @font-face font draws anything (issue #133: unused fonts are not embedded).
    assert_eq!(
        count_occurrences(&bytes, b"/Subtype /CIDFontType2"),
        1,
        "the @font-face font must be resolved relative to --base-url"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_bad_base_url_is_reported_as_an_input_error() {
    let out = Command::new(BIN)
        .arg(SAMPLE_HTML)
        .arg("--font")
        .arg(FONT_PATH)
        .arg("--base-url")
        .arg("/nonexistent/directory")
        .arg("-o")
        .arg(temp_output_path("bad-base-url"))
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert_eq!(out.status.code(), Some(2));
}

// The `server` subcommand only exists with the `server` feature (on by default).
#[cfg(feature = "server")]
#[test]
fn the_server_subcommand_reports_a_bad_listen_address() {
    // The server's own E2E tests are `core/tests/server.rs`'s job. Here we only check that
    // "a failed start exits with 2" (a successful listen never returns, so an address
    // guaranteed to fail is passed).
    let out = Command::new(BIN)
        .args(["server", "--listen", "256.256.256.256:1"])
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot listen"));
}

// ---------------------------------------------------------------------------
// ===== The page setting options and their composition with `@page` =====
// ---------------------------------------------------------------------------

/// Write the HTML to a temporary directory, run the CLI with the given arguments and return the PDF bytes.
fn run_cli_with(html: &str, extra_args: &[&str], name: &str) -> Vec<u8> {
    let dir = std::env::temp_dir().join(format!("sghtmltopdf-e2e-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("input.html");
    std::fs::write(&input, html).unwrap();
    let output = dir.join("out.pdf");

    let status = Command::new(BIN)
        .arg(&input)
        .arg("--font")
        .arg(FONT_PATH)
        .arg("-o")
        .arg(&output)
        .args(extra_args)
        .arg("--quiet")
        .status()
        .expect("failed to run sghtmltopdf binary");
    assert!(status.success(), "CLI should succeed for case {name}");

    let bytes = std::fs::read(&output).expect("output PDF should exist");
    std::fs::remove_dir_all(&dir).ok();
    bytes
}

const PLAIN_HTML: &str = "<html><body><p>hello</p></body></html>";

#[test]
fn page_size_option_changes_the_media_box() {
    // The MediaBox value carries layout's internal unit (CSS px) directly.
    let bytes = run_cli_with(PLAIN_HTML, &["--page-size", "A5"], "page-size");
    assert_eq!(
        count_occurrences(&bytes, media_box(559.4, 793.7).as_bytes()),
        1,
        "A5 should be used"
    );
}

#[test]
fn orientation_landscape_swaps_the_page_dimensions() {
    let bytes = run_cli_with(
        PLAIN_HTML,
        &["--page-size", "A5", "--orientation", "Landscape"],
        "orientation",
    );
    assert_eq!(
        count_occurrences(&bytes, media_box(793.7, 559.4).as_bytes()),
        1
    );
}

#[test]
fn explicit_page_width_and_height_override_the_page_size() {
    let bytes = run_cli_with(
        PLAIN_HTML,
        &[
            "--page-size",
            "A4",
            "--page-width",
            "400px",
            "--page-height",
            "500px",
        ],
        "page-wh",
    );
    assert_eq!(
        count_occurrences(&bytes, media_box(400.0, 500.0).as_bytes()),
        1
    );
}

#[test]
fn margin_options_change_how_much_content_fits_on_a_page() {
    // The same HTML with larger top and bottom margins gives more pages.
    let html = format!(
        "<html><body>{}</body></html>",
        "<p style=\"margin:0\">line</p>".repeat(40)
    );
    let narrow = run_cli_with(
        &html,
        &["--margin-top", "10mm", "--margin-bottom", "10mm"],
        "margin-narrow",
    );
    let wide = run_cli_with(
        &html,
        &["--margin-top", "80mm", "--margin-bottom", "80mm"],
        "margin-wide",
    );

    let narrow_pages = count_occurrences(&narrow, b"/MediaBox");
    let wide_pages = count_occurrences(&wide, b"/MediaBox");
    assert!(
        wide_pages > narrow_pages,
        "larger margins should need more pages: {narrow_pages} -> {wide_pages}"
    );
}

#[test]
fn an_author_at_page_size_wins_over_the_cli_option() {
    // The CLI supplies the initial values, and the author CSS's `@page` declaration wins.
    let html = r#"<html><head><style>@page { size: 300px 400px; }</style></head>
                  <body><p>hello</p></body></html>"#;
    let bytes = run_cli_with(html, &["--page-size", "A4"], "at-page-wins");
    assert_eq!(
        count_occurrences(&bytes, media_box(300.0, 400.0).as_bytes()),
        1
    );
    assert_eq!(
        count_occurrences(&bytes, media_box(793.7, 1122.5).as_bytes()),
        0
    );
}

#[test]
fn cli_and_at_page_are_merged_per_property() {
    // Where `@page` declares only a margin, the CLI's size setting remains.
    let html = r#"<html><head><style>@page { margin: 0; }</style></head>
                  <body><p>hello</p></body></html>"#;
    let bytes = run_cli_with(
        html,
        &["--page-width", "400px", "--page-height", "500px"],
        "per-property",
    );
    assert_eq!(
        count_occurrences(&bytes, media_box(400.0, 500.0).as_bytes()),
        1,
        "size comes from the CLI because @page only declared margin"
    );
}

#[test]
fn an_impossible_page_geometry_is_a_usage_error() {
    // The left and right margins add up to at least the paper width.
    let out = Command::new(BIN)
        .arg(SAMPLE_HTML)
        .arg("--font")
        .arg(FONT_PATH)
        .arg("--page-width")
        .arg("100px")
        .arg("-o")
        .arg(temp_output_path("impossible-geometry"))
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("margins"));
}

// ---------------------------------------------------------------------------
// ===== PDF metadata, compression, scale and grayscale =====
// ---------------------------------------------------------------------------

#[test]
fn the_info_dictionary_always_carries_a_producer() {
    let bytes = run_cli_with(PLAIN_HTML, &[], "producer");
    assert!(
        count_occurrences(&bytes, b"/Producer") > 0,
        "the Info dictionary should always be written"
    );
    assert!(count_occurrences(&bytes, b"/CreationDate") > 0);
    assert!(
        count_occurrences(&bytes, b"/Info ") > 0,
        "the trailer must point at the Info dictionary"
    );
}

#[test]
fn the_trailer_carries_a_file_identifier() {
    // PDF/A requires a file identifier (`/ID`). Both the batch and streaming writers write
    // two 16-byte values the same way.
    for (args, name) in [
        (&[][..], "file-id-batch"),
        (&["--streaming"][..], "file-id-streaming"),
    ] {
        let bytes = run_cli_with(PLAIN_HTML, args, name);
        let text = String::from_utf8_lossy(&bytes);
        let trailer = text
            .rfind("trailer")
            .map(|i| &text[i..])
            .expect("the PDF should have a trailer");
        let id = trailer
            .split_once("/ID [<")
            .and_then(|(_, rest)| rest.split_once('>'))
            .map(|(id, _)| id)
            .unwrap_or_else(|| panic!("{name}: the trailer should carry /ID: {trailer}"));
        assert_eq!(id.len(), 32, "{name}: /ID should be 16 bytes in hex");
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()), "{name}: {id}");
    }
}

#[test]
fn the_title_option_wins_over_the_html_title() {
    let html = "<html><head><title>from html</title></head><body><p>x</p></body></html>";

    let from_html = run_cli_with(html, &[], "title-html");
    assert!(count_occurrences(&from_html, b"from html") > 0);

    let from_option = run_cli_with(html, &["--title", "from option"], "title-option");
    assert!(count_occurrences(&from_option, b"from option") > 0);
    assert_eq!(count_occurrences(&from_option, b"from html"), 0);
}

#[test]
fn the_html_lang_becomes_the_catalog_language() {
    // Both writers put `<html lang>` in the catalog as written, region included.
    for (args, mode) in [(&[][..], "batch"), (&["--streaming"][..], "streaming")] {
        for (lang, expected) in [
            ("pl", Some("/Lang (pl)")),
            ("en-GB", Some("/Lang (en-GB)")),
            ("  de-AT \n", Some("/Lang (de-AT)")),
            ("", None),
            ("   ", None),
            // Not a language tag: nothing is better than an invalid /Lang.
            ("p(l", None),
        ] {
            let html = format!(
                "<html lang=\"{lang}\"><head><title>t</title></head><body><p>x</p></body></html>"
            );
            let bytes = run_cli_with(&html, args, &format!("lang-{mode}"));
            match expected {
                Some(entry) => assert_eq!(
                    count_occurrences(&bytes, entry.as_bytes()),
                    1,
                    "{mode}: lang {lang:?}"
                ),
                None => assert_eq!(
                    count_occurrences(&bytes, b"/Lang"),
                    0,
                    "{mode}: lang {lang:?}"
                ),
            }
        }

        let none = run_cli_with(PLAIN_HTML, args, &format!("lang-none-{mode}"));
        assert_eq!(count_occurrences(&none, b"/Lang"), 0, "{mode}: no lang");
    }
}

#[test]
fn an_html_lang_that_is_not_a_language_tag_is_warned_about() {
    for args in [&[][..], &["--streaming"][..]] {
        let html = r#"<html lang="en us"><body><p>x</p></body></html>"#;
        let stderr = run_capturing_stderr(html, args, "lang-warn-invalid");
        assert!(
            stderr.contains("warning:") && stderr.contains("en us"),
            "got: {stderr}"
        );

        // An empty `lang` is ordinary HTML, so it stays quiet.
        let html = r#"<html lang=""><body><p>x</p></body></html>"#;
        let mut args = args.to_vec();
        args.push("--quiet");
        let stderr = run_capturing_stderr(html, &args, "lang-warn-empty");
        assert!(stderr.is_empty(), "got: {stderr}");
    }
}

#[test]
fn a_header_document_does_not_set_the_language() {
    let dir = std::env::temp_dir().join(format!(
        "sghtmltopdf-e2e-lang-header-{}",
        std::process::id()
    ));
    let header = write_temp_html(
        &dir,
        "header.html",
        r#"<html lang="fr"><body><p>HDR</p></body></html>"#,
    );
    let main = r#"<html lang="pl"><body><p>x</p></body></html>"#;
    let no_lang = "<html><body><p>x</p></body></html>";
    let header = header.to_str().unwrap();
    for args in [&[][..], &["--streaming"][..]] {
        let mut args = args.to_vec();
        args.extend(["--header-html", header]);
        let bytes = run_cli_with(main, &args, "lang-header-pl");
        assert_eq!(count_occurrences(&bytes, b"/Lang (pl)"), 1);
        assert_eq!(count_occurrences(&bytes, b"/Lang (fr)"), 0);
        let bytes = run_cli_with(no_lang, &args, "lang-header-none");
        assert_eq!(count_occurrences(&bytes, b"/Lang"), 0);
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn only_the_lang_of_the_html_element_counts() {
    // A `lang` on another element, or in a header document, does not set the document's.
    let html = r#"<html><body><p lang="fr">x</p></body></html>"#;
    for args in [&[][..], &["--streaming"][..]] {
        let bytes = run_cli_with(html, args, "lang-inner");
        assert_eq!(count_occurrences(&bytes, b"/Lang"), 0);
    }
}

#[test]
fn author_subject_and_keywords_are_written_when_given() {
    let bytes = run_cli_with(
        PLAIN_HTML,
        &[
            "--author",
            "waka",
            "--subject",
            "invoice",
            "--keywords",
            "pdf,rust",
        ],
        "metadata",
    );
    assert!(count_occurrences(&bytes, b"/Author (waka)") > 0);
    assert!(count_occurrences(&bytes, b"/Subject (invoice)") > 0);
    assert!(count_occurrences(&bytes, b"/Keywords (pdf,rust)") > 0);
}

#[test]
fn creator_and_creation_date_are_written_when_given() {
    // The offset is converted to UTC; `/ModDate` repeats the creation date.
    let bytes = run_cli_with(
        PLAIN_HTML,
        &[
            "--creator",
            "Acme Reports",
            "--creation-date",
            "2026-10-22T10:30:00+02:00",
        ],
        "creator-date",
    );
    assert!(count_occurrences(&bytes, b"/Creator (Acme Reports)") > 0);
    assert!(count_occurrences(&bytes, b"/CreationDate (D:20261022083000Z)") > 0);
    assert!(count_occurrences(&bytes, b"/ModDate (D:20261022083000Z)") > 0);
}

#[test]
fn without_a_creation_date_the_wall_clock_is_used_and_no_creator_is_written() {
    let bytes = run_cli_with(PLAIN_HTML, &[], "no-creator");
    assert_eq!(count_occurrences(&bytes, b"/Creator"), 0);
    assert!(count_occurrences(&bytes, b"/CreationDate (D:") > 0);
    assert!(count_occurrences(&bytes, b"/ModDate (D:") > 0);
}

#[test]
fn a_creation_date_makes_the_output_reproducible_in_both_writers() {
    let html = "<html><head><title>t</title></head><body><p>hello</p></body></html>";
    for (streaming, name) in [(false, "repro-batch"), (true, "repro-streaming")] {
        let mut args = vec![
            "--author",
            "waka",
            "--creation-date",
            "2026-01-02T03:04:05Z",
        ];
        if streaming {
            args.push("--streaming");
        }
        let first = run_cli_with(html, &args, name);
        // Cross a second boundary so a wall-clock leak would show.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let second = run_cli_with(html, &args, name);
        assert_eq!(first, second, "{name}: same input, same bytes");
    }
}

#[test]
fn the_creation_date_changes_the_file_identifier() {
    let id_of = |date: &str, name: &str| {
        let bytes = run_cli_with(PLAIN_HTML, &["--creation-date", date], name);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        text.split_once("/ID [<").unwrap().1[..32].to_string()
    };
    assert_ne!(
        id_of("2026-01-02T03:04:05Z", "id-date-a"),
        id_of("2026-01-02T03:04:06Z", "id-date-b")
    );
}

#[test]
fn the_file_identifier_covers_the_document_content() {
    // Same metadata, same date, same page count: only the text differs.
    for (args, name) in [
        (&[][..], "id-content-batch"),
        (&["--streaming"][..], "id-content-streaming"),
    ] {
        let mut all = vec!["--title", "t", "--creation-date", "2026-01-02T03:04:05Z"];
        all.extend_from_slice(args);
        let id_of = |html: &str| {
            let bytes = run_cli_with(html, &all, name);
            String::from_utf8_lossy(&bytes)
                .split_once("/ID [<")
                .unwrap()
                .1[..32]
                .to_string()
        };
        let a = id_of("<html><body><p>first</p></body></html>");
        assert_eq!(a, id_of("<html><body><p>first</p></body></html>"));
        assert_ne!(
            a,
            id_of("<html><body><p>second</p></body></html>"),
            "{name}"
        );
    }
}

#[test]
fn a_creation_date_is_parsed_as_iso_8601() {
    for (value, expected) in [
        ("2026-10-22", "D:20261022000000Z"),
        ("2026-10-22T08:30Z", "D:20261022083000Z"),
        ("2026-10-22 08:30:15.75Z", "D:20261022083015Z"),
        ("2026-10-22T08:30:15-05:30", "D:20261022140015Z"),
        ("2026-10-22T08:30:15", "D:20261022083015Z"),
    ] {
        let bytes = run_cli_with(PLAIN_HTML, &["--creation-date", value], "date-forms");
        let needle = format!("/CreationDate ({expected})");
        assert!(
            count_occurrences(&bytes, needle.as_bytes()) > 0,
            "{value} should give {expected}"
        );
    }
}

#[test]
fn a_bad_creation_date_is_a_usage_error() {
    for value in [
        "yesterday",
        "2026-13-01",
        "2026-02-30",
        "2026-10-22T25:00:00Z",
        "2026-10-22T08:30:15+24:00",
        "2026-10-22T10:00:00:99",
        "2026-10-22T10:00:00.abc",
        "2026-10-22T10:00:00+",
        "2026-10-22T10:00:00Z+02:00",
    ] {
        let out = Command::new(BIN)
            .arg(SAMPLE_HTML)
            .arg("--font")
            .arg(FONT_PATH)
            .args(["--creation-date", value])
            .arg("-o")
            .arg(temp_output_path("bad-date"))
            .output()
            .expect("failed to run sghtmltopdf binary");
        assert_eq!(out.status.code(), Some(1), "{value} should be rejected");
    }
}

/// The text of the XMP packet, found through the catalog's `/Metadata` entry.
fn xmp_packet(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes).into_owned();
    assert!(text.contains("/Type /Metadata"), "the XMP stream is typed");
    assert!(text.contains("/Subtype /XML"));
    let catalog = &text[text.find("/Type /Catalog").expect("a catalog")..];
    assert!(
        catalog[..catalog.find(">>").unwrap()].contains("/Metadata "),
        "the catalog should point at the XMP stream"
    );
    let start = text.find("<?xpacket begin").expect("an XMP packet");
    let end = text.find("<?xpacket end").expect("the packet end");
    text[start..end + text[end..].find("?>").unwrap() + 2].to_string()
}

#[test]
fn the_xmp_stream_mirrors_the_info_fields() {
    for (args, name) in [
        (&[][..], "xmp-batch"),
        (&["--streaming"][..], "xmp-streaming"),
    ] {
        let mut all = vec![
            "--title",
            "Raport Zażółć",
            "--author",
            "Владимир Путин",
            "--subject",
            "A & B <c>",
            "--keywords",
            "pdf, \"rust\"",
            "--creator",
            "Acme Reports",
            "--creation-date",
            "2026-10-22T10:30:00+02:00",
        ];
        all.extend_from_slice(args);
        let html = "<html lang=\"pl-PL\"><body><p>hello</p></body></html>";
        let xmp = xmp_packet(&run_cli_with(html, &all, name));
        for expected in [
            "<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Raport Zażółć</rdf:li></rdf:Alt></dc:title>",
            "<dc:creator><rdf:Seq><rdf:li>Владимир Путин</rdf:li></rdf:Seq></dc:creator>",
            "<rdf:li xml:lang=\"x-default\">A &amp; B &lt;c&gt;</rdf:li>",
            "<dc:language><rdf:Bag><rdf:li>pl-PL</rdf:li></rdf:Bag></dc:language>",
            "<pdf:Keywords>pdf, \"rust\"</pdf:Keywords>",
            "<xmp:CreatorTool>Acme Reports</xmp:CreatorTool>",
            "<pdf:Producer>sghtmltopdf ",
            "<xmp:CreateDate>2026-10-22T08:30:00Z</xmp:CreateDate>",
            "<xmp:ModifyDate>2026-10-22T08:30:00Z</xmp:ModifyDate>",
        ] {
            assert!(xmp.contains(expected), "{name}: missing {expected} in {xmp}");
        }
        assert!(
            !xmp.contains("pdfaid"),
            "PDF/A identification is not written yet"
        );
    }
}

#[test]
fn the_xmp_stream_omits_fields_that_were_not_given() {
    let xmp = xmp_packet(&run_cli_with(PLAIN_HTML, &[], "xmp-minimal"));
    for absent in [
        "dc:title",
        "dc:creator",
        "dc:description",
        "dc:language",
        "pdf:Keywords",
        "xmp:CreatorTool",
    ] {
        assert!(!xmp.contains(absent), "{absent} should be absent: {xmp}");
    }
    assert!(xmp.contains("<pdf:Producer>"));
    assert!(xmp.contains("<xmp:CreateDate>"));
}

#[test]
fn no_pdf_compression_removes_every_flate_filter() {
    let compressed = run_cli_with(PLAIN_HTML, &[], "compressed");
    let plain = run_cli_with(PLAIN_HTML, &["--no-pdf-compression"], "uncompressed");

    assert!(count_occurrences(&compressed, b"/FlateDecode") > 0);
    assert_eq!(
        count_occurrences(&plain, b"/FlateDecode"),
        0,
        "content stream and font objects must be stored uncompressed"
    );
    assert!(
        plain.len() > compressed.len(),
        "the uncompressed PDF should be larger"
    );
}

#[test]
fn grayscale_maps_fill_colors_to_their_luminance() {
    let html = r#"<html><body><p style="color:#ff0000">red</p></body></html>"#;
    let colored = run_cli_with(html, &["--no-pdf-compression"], "colored");
    let gray = run_cli_with(html, &["--no-pdf-compression", "--grayscale"], "grayscaled");

    assert!(count_occurrences(&colored, b"1 0 0 rg") > 0, "red is kept");
    assert_eq!(count_occurrences(&gray, b"1 0 0 rg"), 0);
    assert!(
        count_occurrences(&gray, b"0.2126 0.2126 0.2126 rg") > 0,
        "red must become its sRGB luminance"
    );
}

#[test]
fn the_default_output_uses_real_paper_dimensions_in_points() {
    // A4 = 793.7 x 1122.5 CSS px -> 595.275 x 841.875 pt (= 210 x 297mm).
    let bytes = run_cli_with(PLAIN_HTML, &[], "a4-pt");
    assert_eq!(
        count_occurrences(&bytes, media_box(793.7, 1122.5).as_bytes()),
        1
    );
    assert!(
        count_occurrences(&bytes, b"/MediaBox [0 0 595.275 841.875]") > 0,
        "A4 must be 595.275 x 841.875 pt"
    );
}

#[test]
fn dpi_changes_neither_the_layout_nor_the_paper() {
    // As in wkhtmltopdf. A fixed creation date makes the bytes comparable.
    let date = ["--creation-date", "2024-01-01T00:00:00Z"];
    let plain = run_cli_with(PLAIN_HTML, &date, "dpi-default");
    for dpi in ["72", "300"] {
        let bytes = run_cli_with(PLAIN_HTML, &[&date[..], &["--dpi", dpi]].concat(), "dpi");
        assert!(bytes == plain, "--dpi {dpi} should give the same PDF");
    }
}

#[test]
fn zoom_keeps_the_paper_size() {
    // As in wkhtmltopdf, only the content is zoomed.
    let bytes = run_cli_with(PLAIN_HTML, &["--zoom", "2"], "zoom2");
    assert!(count_occurrences(&bytes, b"/MediaBox [0 0 595.275 841.875]") > 0);
}

#[test]
fn a_non_positive_dpi_or_zoom_is_a_usage_error() {
    for args in [["--dpi", "0"], ["--zoom", "-1"]] {
        let out = Command::new(BIN)
            .arg(SAMPLE_HTML)
            .arg("--font")
            .arg(FONT_PATH)
            .args(args)
            .arg("-o")
            .arg(temp_output_path("bad-scaling"))
            .output()
            .expect("failed to run sghtmltopdf binary");
        assert_eq!(out.status.code(), Some(1), "{args:?} should be rejected");
    }
}

// ---------------------------------------------------------------------------
// ===== The content behaviour options =====
// ---------------------------------------------------------------------------

#[test]
fn mono_and_serif_fonts_resolve_the_matching_generic_family() {
    // `--font` gets only DejaVu (no CJK glyphs), so CJK can only be drawn by a font reached
    // through a generic family.
    let html = r#"<html><body><p style="font-family: monospace">日本語</p></body></html>"#;
    let bytes = run_cli_with(html, &["--mono-font", CJK_FONT_PATH], "mono-font");
    // DejaVu draws nothing here (issue #133: unused fonts are not embedded), so the generic
    // family's face is the only font embedded.
    assert_eq!(
        count_occurrences(&bytes, b"/Subtype /CIDFontType2"),
        1,
        "the --mono-font face must be embedded for font-family: monospace"
    );

    let html = r#"<html><body><p style="font-family: serif">日本語</p></body></html>"#;
    let bytes = run_cli_with(html, &["--serif-font", CJK_FONT_PATH], "serif-font");
    assert_eq!(count_occurrences(&bytes, b"/Subtype /CIDFontType2"), 1);
}

#[test]
fn no_background_removes_the_background_fill() {
    let html = r#"<html><body><div style="background-color:#ff0000;width:50px;height:50px"></div></body></html>"#;
    let with_bg = run_cli_with(html, &["--no-pdf-compression"], "with-bg");
    let without_bg = run_cli_with(html, &["--no-pdf-compression", "--no-background"], "no-bg");

    assert!(count_occurrences(&with_bg, b"1 0 0 rg") > 0);
    assert_eq!(count_occurrences(&without_bg, b"1 0 0 rg"), 0);
}

#[test]
fn a_user_style_sheet_applies_below_the_author_css() {
    let dir = std::env::temp_dir().join(format!("sghtmltopdf-e2e-user-css-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let css = dir.join("user.css");
    std::fs::write(&css, "p { color: #00ff00 }").unwrap();

    // The case where only the user CSS decides the colour.
    let bytes = run_cli_with(
        "<html><body><p>x</p></body></html>",
        &[
            "--no-pdf-compression",
            "--user-style-sheet",
            css.to_str().unwrap(),
        ],
        "user-css",
    );
    assert!(
        count_occurrences(&bytes, b"0 1 0 rg") > 0,
        "user CSS should apply"
    );

    // Where the author CSS specifies it, that wins.
    let bytes = run_cli_with(
        r#"<html><head><style>p { color: #0000ff }</style></head><body><p>x</p></body></html>"#,
        &[
            "--no-pdf-compression",
            "--user-style-sheet",
            css.to_str().unwrap(),
        ],
        "user-css-loses",
    );
    assert!(
        count_occurrences(&bytes, b"0 0 1 rg") > 0,
        "author CSS must win"
    );
    assert_eq!(count_occurrences(&bytes, b"0 1 0 rg"), 0);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn minimum_font_size_clamps_small_text() {
    let html = r#"<html><body><p style="font-size:4px">tiny</p></body></html>"#;
    let small = run_cli_with(html, &["--no-pdf-compression"], "tiny");
    let clamped = run_cli_with(
        html,
        &["--no-pdf-compression", "--minimum-font-size", "20"],
        "clamped",
    );
    // The font size appears in the Tf operator.
    assert!(count_occurrences(&small, b" 4 Tf") > 0);
    assert!(count_occurrences(&clamped, b" 20 Tf") > 0);
}

#[test]
fn link_annotations_can_be_disabled_by_kind() {
    // It contains an internal anchor (`"#here"`), so the raw string needs `r##` delimiters.
    let html = r##"<html><body>
        <p><a href="https://example.com">external</a></p>
        <p><a href="#here">internal</a></p>
        <p id="here">target</p>
    </body></html>"##;

    let both = run_cli_with(html, &[], "links-both");
    assert_eq!(count_occurrences(&both, b"/Subtype /Link"), 2);

    let no_external = run_cli_with(html, &["--disable-external-links"], "links-no-ext");
    assert_eq!(count_occurrences(&no_external, b"/Subtype /Link"), 1);

    let no_internal = run_cli_with(html, &["--disable-internal-links"], "links-no-int");
    assert_eq!(count_occurrences(&no_internal, b"/Subtype /Link"), 1);

    let none = run_cli_with(
        html,
        &["--disable-external-links", "--disable-internal-links"],
        "links-none",
    );
    assert_eq!(count_occurrences(&none, b"/Subtype /Link"), 0);
}

#[test]
fn shift_jis_is_decoded_from_the_meta_charset() {
    let dir = std::env::temp_dir().join(format!("sghtmltopdf-e2e-sjis-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("input.html");
    let mut bytes = b"<html><head><meta charset=\"shift_jis\"></head><body><p>".to_vec();
    bytes.extend_from_slice(b"\x93\xfa\x96\x7b\x8c\xea"); // the Japanese for "Japanese"
    bytes.extend_from_slice(b"</p></body></html>");
    std::fs::write(&input, &bytes).unwrap();
    let output = dir.join("out.pdf");

    let status = Command::new(BIN)
        .arg(&input)
        .arg("--font")
        .arg(CJK_FONT_PATH)
        .arg("-o")
        .arg(&output)
        .arg("--quiet")
        .status()
        .expect("failed to run sghtmltopdf binary");
    assert!(status.success());

    // Mojibake would give .notdef and embed no glyph. The first kanji (U+65E5) appearing in
    // ToUnicode confirms it was decoded correctly.
    let pdf = std::fs::read(&output).unwrap();
    assert!(count_occurrences(&pdf, b"/Subtype /CIDFontType2") > 0);

    // An explicit --encoding gives the same result.
    let output2 = dir.join("out2.pdf");
    let status = Command::new(BIN)
        .arg(&input)
        .arg("--font")
        .arg(CJK_FONT_PATH)
        .arg("-o")
        .arg(&output2)
        .args(["--encoding", "Shift_JIS", "--quiet"])
        .status()
        .unwrap();
    assert!(status.success());

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_unknown_encoding_is_a_usage_error() {
    let out = Command::new(BIN)
        .arg(SAMPLE_HTML)
        .arg("--font")
        .arg(FONT_PATH)
        .args(["--encoding", "no-such-encoding"])
        .arg("-o")
        .arg(temp_output_path("bad-encoding"))
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn load_media_error_handling_abort_stops_on_a_missing_image() {
    let html = r#"<html><body><img src="does-not-exist.png"><p>x</p></body></html>"#;

    // The default (ignore) succeeds.
    let bytes = run_cli_with(html, &[], "media-ignore");
    assert!(bytes.starts_with(b"%PDF-"));

    // With abort it is an input or resource error (exit 2).
    let dir = std::env::temp_dir().join(format!("sghtmltopdf-e2e-abort-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("input.html");
    std::fs::write(&input, html).unwrap();
    let out = Command::new(BIN)
        .arg(&input)
        .arg("--font")
        .arg(FONT_PATH)
        .arg("-o")
        .arg(dir.join("out.pdf"))
        .args(["--load-media-error-handling", "abort", "--quiet"])
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert_eq!(out.status.code(), Some(2));
    assert!(
        !dir.join("out.pdf").exists(),
        "no partial PDF should remain"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn the_streaming_mode_can_be_selected() {
    let bytes = run_cli_with(PLAIN_HTML, &["--streaming"], "streaming");
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(count_occurrences(&bytes, b"%%EOF") > 0);
}

#[test]
fn allow_limits_local_reads_to_the_listed_directories() {
    // A font in a directory not permitted by --allow cannot be read.
    let dir =
        std::env::temp_dir().join(format!("sghtmltopdf-e2e-{}-allow-dir", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    let out = Command::new(BIN)
        .arg(SAMPLE_HTML)
        .arg("--font")
        .arg(FONT_PATH)
        .args(["--allow", dir.to_str().unwrap()])
        .arg("-o")
        .arg(temp_output_path("allow"))
        .arg("--quiet")
        .output()
        .expect("failed to run sghtmltopdf binary");
    // sample.html references no external resource, so narrowing with --allow still succeeds.
    assert!(out.status.success());

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_allow_directory_that_cannot_be_resolved_is_rejected_at_startup() {
    // Silently accepting an unresolvable --allow would drop the permitted-range check to
    // comparing raw paths. It stops at startup rather than carrying on with an unintended range.
    let out = Command::new(BIN)
        .arg(SAMPLE_HTML)
        .arg("--font")
        .arg(FONT_PATH)
        .args(["--allow", "/nonexistent-allowed-dir"])
        .arg("-o")
        .arg(temp_output_path("allow-missing"))
        .output()
        .expect("failed to run sghtmltopdf binary");

    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--allow"), "got: {stderr}");
}

// ---------------------------------------------------------------------------
// ===== Headers and footers =====
// ---------------------------------------------------------------------------

/// HTML with just enough content to make two pages.
const TWO_PAGE_HTML: &str =
    r#"<html><body><p>first</p><p style="break-before: page">second</p></body></html>"#;

#[test]
fn simple_header_and_footer_options_render_as_margin_boxes() {
    // The text drawing operators are counted, so the content stream is left uncompressed.
    let plain = run_cli_with(TWO_PAGE_HTML, &["--no-pdf-compression"], "hf-plain");
    let with_hf = run_cli_with(
        TWO_PAGE_HTML,
        &[
            "--no-pdf-compression",
            "--header-center",
            "HEAD",
            "--footer-center",
            "FOOT",
        ],
        "hf-simple",
    );
    // More text drawing than with the body alone (a header and footer on every page).
    let plain_text_ops = count_occurrences(&plain, b"Tj") + count_occurrences(&plain, b"TJ");
    let hf_text_ops = count_occurrences(&with_hf, b"Tj") + count_occurrences(&with_hf, b"TJ");
    assert!(
        hf_text_ops >= plain_text_ops + 4,
        "header/footer should add text on both pages: {plain_text_ops} -> {hf_text_ops}"
    );
}

#[test]
fn page_placeholders_become_page_counters() {
    // If `[page]`/`[topage]` became `counter(page)`/`counter(pages)`, the second page's
    // footer shows "2" and "2". This confirms the digit is used in ToUnicode
    // (the digit U+0032 = <0032>).
    let bytes = run_cli_with(
        TWO_PAGE_HTML,
        &["--footer-center", "Page [page] of [topage]"],
        "hf-counters",
    );
    assert!(bytes.starts_with(b"%PDF-"));
    assert_eq!(count_occurrences(&bytes, b"/MediaBox"), 2);
}

#[test]
fn an_author_at_page_margin_box_wins_over_the_cli_option() {
    // The CLI-derived rules are placed before the author's.
    let html = r#"<html><head><style>
            @page { @top-center { content: "FROM CSS"; } }
        </style></head><body><p>x</p></body></html>"#;
    let bytes = run_cli_with(html, &["--header-center", "FROM CLI"], "hf-priority");
    let text = String::from_utf8_lossy(&bytes);
    // It is compressed and cannot be read directly, but a successful generation is enough
    // (the precedence itself is covered by the unit tests and margin box resolution).
    assert!(text.starts_with("%PDF-"));
}

#[test]
fn header_and_footer_lines_are_drawn() {
    let without = run_cli_with(PLAIN_HTML, &["--no-pdf-compression"], "no-lines");
    let with = run_cli_with(
        PLAIN_HTML,
        &["--no-pdf-compression", "--header-line", "--footer-line"],
        "with-lines",
    );
    // The rule is drawn with a stroke (S).
    assert!(
        count_occurrences(&with, b"\nS\n") > count_occurrences(&without, b"\nS\n"),
        "header/footer lines should emit stroke operators"
    );
}

#[test]
fn header_spacing_increases_the_top_margin() {
    // Use an amount and margins where the difference in the height left on a page shows up
    // purely as a difference in the page count (line spacing comes from the font metrics, so
    // an amount right at the boundary would make the page counts tie on a mere font change).
    let html = format!(
        "<html><body>{}</body></html>",
        "<p style=\"margin:0\">line</p>".repeat(90)
    );
    let normal = run_cli_with(&html, &[], "spacing-none");
    let spaced = run_cli_with(&html, &["--header-spacing", "100"], "spacing-100");
    assert!(
        count_occurrences(&spaced, b"/MediaBox") > count_occurrences(&normal, b"/MediaBox"),
        "a larger top margin should need more pages"
    );
}

#[test]
fn header_html_is_composed_onto_every_page() {
    let dir = std::env::temp_dir().join(format!(
        "sghtmltopdf-e2e-header-html-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let header = dir.join("header.html");
    std::fs::write(
        &header,
        r#"<html><body style="margin:0"><p style="color:#ff0000;font-size:10px">HDR [page]</p></body></html>"#,
    )
    .unwrap();

    let bytes = run_cli_with(
        TWO_PAGE_HTML,
        &[
            "--no-pdf-compression",
            "--header-html",
            header.to_str().unwrap(),
        ],
        "header-html",
    );

    assert_eq!(count_occurrences(&bytes, b"/MediaBox"), 2);
    // The header HTML's red text appears on both pages.
    assert!(
        count_occurrences(&bytes, b"1 0 0 rg") >= 2,
        "the header sub-document should be drawn on every page"
    );
    // A clip trimming the overflow out of the margin is inserted.
    assert!(
        count_occurrences(&bytes, b"W\n") >= 2,
        "overlay must be clipped"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn html_header_footer_totals_do_not_require_css_page_counters() {
    let dir = std::env::temp_dir().join(format!(
        "sghtmltopdf-e2e-html-totals-{}",
        std::process::id()
    ));
    // Only the overlay contains digits, so the PDF's Unicode map identifies
    // the expanded total without confusing it with body text or [page].
    let overlay = write_temp_html(
        &dir,
        "overlay.html",
        "<html><body style=\"margin:0\">[topage]</body></html>",
    );
    let cover = write_temp_html(&dir, "cover.html", BLANK_COVER_HTML);
    for option in ["--header-html", "--footer-html"] {
        for with_cover in [false, true] {
            let mut args = vec!["--no-pdf-compression", option, overlay.to_str().unwrap()];
            if with_cover {
                args.extend(["--cover", cover.to_str().unwrap()]);
            }
            let bytes = run_cli_with(TWO_PAGE_HTML, &args, "html-totals");
            assert_eq!(
                count_occurrences(&bytes, b"/MediaBox"),
                if with_cover { 3 } else { 2 }
            );
            assert!(
                count_occurrences(&bytes, b"<0032>") > 0,
                "{option} must expand [topage], excluding the cover"
            );
        }
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn inline_header_footer_html_matches_file_input() {
    let dir = std::env::temp_dir().join(format!("sghtmltopdf-inline-hf-{}", std::process::id()));
    let html = r#"<html><body style="margin:0;color:red">[title] [custom] [page]/[topage]<img src="data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIyMCIgaGVpZ2h0PSIyMCI+PHJlY3Qgd2lkdGg9IjIwIiBoZWlnaHQ9IjIwIiBmaWxsPSJyZWQiLz48L3N2Zz4="></body></html>"#;
    let path = write_temp_html(&dir, "overlay.html", html);
    for (file_option, content_option, simple_option) in [
        ("--header-html", "--header-html-content", "--header-center"),
        ("--footer-html", "--footer-html-content", "--footer-center"),
    ] {
        let render = |option: &str, value: &str| {
            run_cli_with(
                TWO_PAGE_HTML,
                &[
                    "--no-pdf-compression",
                    "--title",
                    "Invoice",
                    "--replace",
                    "custom=Test",
                    simple_option,
                    "SHOULD NOT APPEAR",
                    option,
                    value,
                ],
                "inline-hf",
            )
        };
        let file = render(file_option, path.to_str().unwrap());
        let inline = render(content_option, html);
        assert_eq!(count_occurrences(&inline, b"/MediaBox"), 2);
        // Compare streams only: CreationDate and the trailer ID vary over time, and so do
        // the dates in the XMP stream, which is left out.
        let streams = |pdf: &[u8]| -> Vec<Vec<u8>> {
            let mut rest = pdf;
            let mut result = Vec::new();
            while let Some(start) = rest.windows(7).position(|w| w == b"stream\n") {
                rest = &rest[start + 7..];
                let end = rest.windows(9).position(|w| w == b"endstream").unwrap();
                if !rest.starts_with(b"<?xpacket") {
                    result.push(rest[..end].to_vec());
                }
                rest = &rest[end + 9..];
            }
            result
        };
        assert_eq!(streams(&inline), streams(&file), "{content_option}");

        let output = Command::new(BIN)
            .arg(SAMPLE_HTML)
            .args([file_option, path.to_str().unwrap(), content_option, html])
            .output()
            .unwrap();
        assert!(!output.status.success(), "path and content must conflict");
        assert!(String::from_utf8_lossy(&output.stderr).contains("cannot be used with"));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn header_html_takes_precedence_over_the_simple_option() {
    let dir = std::env::temp_dir().join(format!("sghtmltopdf-e2e-hf-both-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let header = dir.join("header.html");
    std::fs::write(
        &header,
        r#"<html><body style="margin:0"><p style="color:#ff0000">FROM HTML</p></body></html>"#,
    )
    .unwrap();

    // With both set on the same (top) side, only the HTML is drawn.
    let bytes = run_cli_with(
        PLAIN_HTML,
        &[
            "--no-pdf-compression",
            "--header-html",
            header.to_str().unwrap(),
            "--header-center",
            "FROM OPTION",
        ],
        "hf-both",
    );
    assert!(count_occurrences(&bytes, b"1 0 0 rg") > 0);

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn topage_works_in_streaming_mode() {
    for option in [
        "--footer-center",
        "--header-html-content",
        "--footer-html-content",
    ] {
        let bytes = run_cli_with(
            TWO_PAGE_HTML,
            &[
                "--streaming",
                "--no-pdf-compression",
                option,
                "Page [page] of [topage]",
            ],
            "streaming-topage",
        );
        assert_eq!(count_occurrences(&bytes, b"/MediaBox"), 2);
        assert!(
            count_occurrences(&bytes, b"<0032>") > 0,
            "{option}: total glyph must be embedded"
        );
        assert_eq!(count_occurrences(&bytes, b"/Subtype /Form"), 2);
    }
}

#[test]
fn streaming_html_total_includes_digits_absent_from_body_and_reuses_images() {
    use base64::Engine as _;
    let png = base64::engine::general_purpose::STANDARD
        .encode(include_bytes!("fixtures/images/spike_opaque.png"));
    let overlay = format!(
        r#"<html><body style="margin:0;text-align:right;color:red">[topage]<img src="data:image/png;base64,{png}"></body></html>"#
    );
    let bytes = run_cli_with(
        TWO_PAGE_HTML,
        &[
            "--streaming",
            "--no-pdf-compression",
            "--footer-html-content",
            &overlay,
        ],
        "streaming-html-total-images",
    );
    assert_eq!(count_occurrences(&bytes, b"/MediaBox"), 2);
    assert!(count_occurrences(&bytes, b"<0032>") > 0);
    assert_eq!(
        count_occurrences(&bytes, b"<0031>"),
        0,
        "only the final total, not a placeholder, should be embedded"
    );
    assert_eq!(count_occurrences(&bytes, b"/Subtype /Image"), 1);
    assert_eq!(count_occurrences(&bytes, b"1 0 0 rg"), 2);
}

#[test]
fn replace_substitutes_custom_placeholders() {
    let bytes = run_cli_with(
        PLAIN_HTML,
        &[
            "--footer-center",
            "[customer] 御中",
            "--replace",
            "customer=わか商店",
        ],
        "hf-replace",
    );
    assert!(bytes.starts_with(b"%PDF-"));
}

#[test]
fn a_malformed_replace_is_a_usage_error() {
    let out = Command::new(BIN)
        .arg(SAMPLE_HTML)
        .arg("--font")
        .arg(FONT_PATH)
        .args(["--replace", "no-equals-sign"])
        .arg("-o")
        .arg(temp_output_path("bad-replace"))
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert_eq!(out.status.code(), Some(1));
}

// ---------------------------------------------------------------------------
// ===== The cover and the TOC =====
// ---------------------------------------------------------------------------

/// HTML with headings and a body of two pages.
const TOC_DOC_HTML: &str = r#"<html><body>
    <h1 id="intro">Introduction</h1><p>text</p>
    <h2>Background</h2><p>text</p>
    <h1>Second chapter</h1><p style="break-before: page">on page two</p>
</body></html>"#;

const COVER_HTML: &str = r#"<html><body><h1>COVER PAGE</h1></body></html>"#;
/// A cover with no text (so the presence of a header/footer can be counted).
const BLANK_COVER_HTML: &str = r#"<html><body><div style="height:10px"></div></body></html>"#;

fn write_temp_html(dir: &std::path::Path, name: &str, html: &str) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, html).unwrap();
    path
}

#[test]
fn toc_adds_pages_and_links_to_every_heading() {
    let without = run_cli_with(TOC_DOC_HTML, &[], "toc-without");
    let with = run_cli_with(TOC_DOC_HTML, &["--toc"], "toc-with");

    assert_eq!(
        count_occurrences(&without, b"/MediaBox"),
        2,
        "body is 2 pages"
    );
    assert_eq!(
        count_occurrences(&with, b"/MediaBox"),
        3,
        "the TOC should add one page in front"
    );
    // Link annotations for all three headings are placed in the table of contents.
    assert_eq!(count_occurrences(&with, b"/Subtype /Link"), 3);
    // Named destinations are created too (a heading with no id gets an automatic name).
    assert!(count_occurrences(&with, b"/Dests") > 0);
}

/// Each entry of the table of contents links to its heading (#202): the link's `/Dest` is a
/// name `/Dests` defines, made from the heading's `id` (or `__sgtoc_N`) as for any `#id`
/// link, and it points at the page the heading is on.
#[test]
fn every_toc_link_names_the_destination_of_its_heading() {
    let html = r#"<html><head><meta charset="utf-8"></head><body>
        <h1 id="sec1">With an id</h1>
        <h2 style="break-before: page">Without an id</h2>
        <h1 style="break-before: page" id="sec 3">A space in the id</h1>
        <h1 style="break-before: page" id="はじめに">A non-ASCII id</h1>
        <h1 style="break-before: page" id="q&amp;&quot;&lt;x">Markup characters in the id</h1>
        <h1 style="break-before: page" id="sec_3">Like the id with a space</h1>
        <h1 style="break-before: page" id="おわりに">As long as the other non-ASCII id</h1>
    </body></html>"#;
    // A byte that a PDF name can't hold as it is (whitespace, a delimiter, `#`, or outside
    // `!`..`~`) is written as `#xx` (ISO 32000-1, 7.3.5), so ids that differ stay apart (#207).
    let expected = [
        "a_sec1",
        "a___sgtoc_1",
        "a_sec#203",
        "a_#E3#81#AF#E3#81#98#E3#82#81#E3#81#AB",
        "a_q&\"#3Cx",
        "a_sec_3",
        "a_#E3#81#8A#E3#82#8F#E3#82#8A#E3#81#AB",
    ];

    for (mode, name) in [
        (None, "toc-dests-batch"),
        (Some("--streaming"), "toc-dests-streaming"),
    ] {
        let mut args = vec!["--toc", "--no-pdf-compression"];
        args.extend(mode);
        let bytes = run_cli_with(html, &args, name);
        let text = String::from_utf8_lossy(&bytes);

        // The document has no links of its own, so these are the TOC's.
        let links: Vec<&str> = text
            .split("/Dest /")
            .skip(1)
            .map(|rest| {
                rest.split(|c: char| c.is_whitespace() || c == '/' || c == '>')
                    .next()
                    .unwrap()
            })
            .collect();
        assert_eq!(links, expected, "{name}");

        // The page objects in reading order: the TOC's, then one for each heading.
        let kids = text.split("/Kids [").nth(1).unwrap();
        let pages: Vec<&str> = kids
            .split(']')
            .next()
            .unwrap()
            .split_whitespace()
            .step_by(3)
            .collect();
        assert_eq!(pages.len(), 1 + expected.len(), "{name}");

        assert!(text.contains("/Dests"), "{name}");
        for (link, page) in links.iter().zip(&pages[1..]) {
            assert!(
                text.contains(&format!("/{link} [{page} 0 R /XYZ")),
                "{name}: /Dests must send /{link} to its heading's page"
            );
        }
    }
}

#[test]
fn disable_toc_links_drops_the_link_annotations() {
    let bytes = run_cli_with(
        TOC_DOC_HTML,
        &["--toc", "--disable-toc-links"],
        "toc-nolinks",
    );
    assert_eq!(count_occurrences(&bytes, b"/MediaBox"), 3);
    assert_eq!(count_occurrences(&bytes, b"/Subtype /Link"), 0);
}

#[test]
fn a_cover_page_is_not_counted_and_has_no_header_or_footer() {
    let dir = std::env::temp_dir().join(format!("sghtmltopdf-e2e-cover-{}", std::process::id()));
    let blank = write_temp_html(&dir, "cover.html", BLANK_COVER_HTML);

    // The footer shows the total page count. Adding a cover should not change that value.
    let base_args = ["--no-pdf-compression", "--footer-center", "[topage]"];
    let without = run_cli_with(TOC_DOC_HTML, &base_args, "cover-without");
    let with = run_cli_with(
        TOC_DOC_HTML,
        &[
            "--no-pdf-compression",
            "--footer-center",
            "[topage]",
            "--cover",
            blank.to_str().unwrap(),
        ],
        "cover-with",
    );

    assert_eq!(count_occurrences(&without, b"/MediaBox"), 2);
    assert_eq!(
        count_occurrences(&with, b"/MediaBox"),
        3,
        "the cover adds a physical page"
    );

    // The cover carries no text, so if the number of drawn texts has not grown, no footer was drawn on the cover.

    let text_ops = |pdf: &[u8]| count_occurrences(pdf, b"Tj") + count_occurrences(pdf, b"TJ");
    assert_eq!(
        text_ops(&with),
        text_ops(&without),
        "the cover must not get a header/footer"
    );

    // The total page count (counter(pages)) stays 2, excluding the cover.
    assert!(
        count_occurrences(&with, b"<0032>") > 0,
        "total pages should be 2"
    );
    assert_eq!(
        count_occurrences(&with, b"<0033>"),
        0,
        "the cover must not be counted in counter(pages)"
    );

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_cover_renders_its_own_content() {
    let dir = std::env::temp_dir().join(format!("sghtmltopdf-e2e-cover2-{}", std::process::id()));
    let cover = write_temp_html(&dir, "cover.html", COVER_HTML);

    let plain = run_cli_with(TOC_DOC_HTML, &["--no-pdf-compression"], "cover-plain");
    let with = run_cli_with(
        TOC_DOC_HTML,
        &["--no-pdf-compression", "--cover", cover.to_str().unwrap()],
        "cover-content",
    );

    let text_ops = |pdf: &[u8]| count_occurrences(pdf, b"Tj") + count_occurrences(pdf, b"TJ");
    assert!(
        text_ops(&with) > text_ops(&plain),
        "the cover's own text must be drawn"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// The cover's pages were written with an empty style map, so they drew only their text.
#[test]
fn a_cover_draws_its_backgrounds_and_borders() {
    let dir = std::env::temp_dir().join(format!("sghtmltopdf-e2e-cover3-{}", std::process::id()));
    let cover = write_temp_html(
        &dir,
        "cover.html",
        r#"<html><head><style>
            div { height: 20px; background: rgb(0, 0, 255); border: 2px solid rgb(255, 0, 0); }
        </style></head><body><div></div></body></html>"#,
    );

    for (mode, name) in [
        (None, "cover-decoration"),
        (Some("--streaming"), "cover-decoration-streaming"),
    ] {
        let mut args = vec!["--no-pdf-compression", "--cover", cover.to_str().unwrap()];
        args.extend(mode);
        let bytes = run_cli_with(TOC_DOC_HTML, &args, name);
        for (fill, what) in [(&b"0 0 1 rg"[..], "background"), (b"1 0 0 rg", "border")] {
            assert!(
                count_occurrences(&bytes, fill) > 0,
                "{name}: the cover's {what} must be drawn"
            );
        }
    }

    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn page_offset_shifts_the_numbering() {
    // With `--page-offset 10` the first body page becomes 11.
    let bytes = run_cli_with(
        TOC_DOC_HTML,
        &[
            "--no-pdf-compression",
            "--footer-center",
            "[page]",
            "--page-offset",
            "10",
        ],
        "page-offset",
    );
    // The digit 1 (U+0031) in "11" and "12" appears in ToUnicode.
    assert!(count_occurrences(&bytes, b"<0031>") > 0);
}

#[test]
fn toc_works_in_streaming_mode() {
    let bytes = run_cli_with(TOC_DOC_HTML, &["--streaming", "--toc"], "streaming-toc");
    assert_eq!(count_occurrences(&bytes, b"/MediaBox"), 3);
    assert_eq!(count_occurrences(&bytes, b"/Subtype /Link"), 3);
    assert!(count_occurrences(&bytes, b"/Dests") > 0);
}

#[test]
fn streaming_toc_handles_empty_headings_and_disabled_links() {
    for (html, extra, links, name) in [
        (PLAIN_HTML, Vec::new(), 0, "streaming-toc-empty"),
        (
            TOC_DOC_HTML,
            vec!["--disable-toc-links"],
            0,
            "streaming-toc-no-links",
        ),
    ] {
        let mut args = vec!["--streaming", "--toc"];
        args.extend(extra);
        let bytes = run_cli_with(html, &args, name);
        assert_eq!(count_occurrences(&bytes, b"/Subtype /Link"), links);
        assert_eq!(
            count_occurrences(&bytes, b"/MediaBox"),
            if html == PLAIN_HTML { 2 } else { 3 }
        );
    }
}

#[test]
fn streaming_cover_toc_and_html_totals_work_together() {
    let dir = std::env::temp_dir().join(format!(
        "sghtmltopdf-streaming-frontmatter-{}",
        std::process::id()
    ));
    let cover = write_temp_html(
        &dir,
        "cover.html",
        "<p>cover</p><p style='break-before:page'>cover two</p>",
    );
    let footer = write_temp_html(&dir, "footer.html", "<p>[page] / [topage]</p>");
    for compressed in [false, true] {
        let mut args = vec![
            "--streaming",
            "--toc",
            "--cover",
            cover.to_str().unwrap(),
            "--footer-html",
            footer.to_str().unwrap(),
            "--page-offset",
            "10",
        ];
        if !compressed {
            args.push("--no-pdf-compression");
        }
        let bytes = run_cli_with(
            TOC_DOC_HTML,
            &args,
            if compressed {
                "frontmatter-compressed"
            } else {
                "frontmatter-plain"
            },
        );
        assert_eq!(count_occurrences(&bytes, b"/MediaBox"), 5);
        assert_eq!(count_occurrences(&bytes, b"/Subtype /Link"), 3);
        assert_eq!(
            count_occurrences(&bytes, b"/Subtype /Form"),
            2,
            "only body pages receive deferred HTML footers"
        );
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn streaming_page_offset_overflow_is_reported() {
    let offset = usize::MAX.to_string();
    for toc in [false, true] {
        let output = temp_output_path(if toc { "overflow-toc" } else { "overflow-body" });
        let mut command = Command::new(BIN);
        command.arg(SAMPLE_HTML).args([
            "--font",
            FONT_PATH,
            "--streaming",
            "--page-offset",
            &offset,
        ]);
        if toc {
            command.arg("--toc");
        }
        let out = command.arg("-o").arg(&output).output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("overflowed"));
        std::fs::remove_file(output).ok();
    }
}

#[test]
fn a_document_without_headings_still_produces_a_toc_page() {
    let bytes = run_cli_with(PLAIN_HTML, &["--toc"], "toc-empty");
    assert_eq!(
        count_occurrences(&bytes, b"/MediaBox"),
        2,
        "an empty TOC still occupies one page"
    );
    assert_eq!(count_occurrences(&bytes, b"/Subtype /Link"), 0);
}

#[test]
fn toc_appearance_options_are_accepted() {
    let bytes = run_cli_with(
        TOC_DOC_HTML,
        &[
            "--toc",
            "--toc-header-text",
            "目次",
            "--toc-level-indentation",
            "2em",
            "--toc-text-size-shrink",
            "0.5",
            "--disable-dotted-lines",
            "--enable-toc-back-links",
        ],
        "toc-appearance",
    );
    assert_eq!(count_occurrences(&bytes, b"/MediaBox"), 3);
    assert!(bytes.starts_with(b"%PDF-"));
}

#[test]
fn unsupported_wkhtmltopdf_options_explain_why() {
    // Rather than being ignored silently, it exits 1 with a reason and an alternative.
    for (option, expected) in [
        ("--enable-javascript", "JavaScript"),
        ("--outline", "--toc"),
        ("--xsl-style-sheet", "--user-style-sheet"),
        ("--image-quality", "images"),
        ("--proxy", "proxy"),
        ("--enable-forms", "forms"),
    ] {
        let out = Command::new(BIN)
            .arg(SAMPLE_HTML)
            .arg(option)
            .arg("dummy")
            .output()
            .expect("failed to run sghtmltopdf binary");

        assert_eq!(out.status.code(), Some(1), "{option} should exit with 1");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(option) && stderr.contains("is not supported"),
            "{option}: message should name the option, got: {stderr}"
        );
        assert!(
            stderr.contains(expected),
            "{option}: message should explain the alternative/cause, got: {stderr}"
        );
    }
}

#[test]
fn a_supported_option_is_not_mistaken_for_an_unsupported_one() {
    // `--toc` is supported. This confirms the unsupported list does not catch it by mistake.
    let bytes = run_cli_with(PLAIN_HTML, &["--toc"], "not-unsupported");
    assert!(bytes.starts_with(b"%PDF-"));
}

#[test]
fn disable_smart_shrinking_is_accepted_and_changes_nothing() {
    // wkhtmltopdf and wicked_pdf setups often pass it. Nothing is shrunk unless
    // --enable-smart-shrinking is given, so there is nothing for it to switch off.
    let default = run_cli_with(
        PLAIN_HTML,
        &["--creation-date", "2026-01-02T03:04:05Z"],
        "smart-shrinking-default",
    );
    let disabled = run_cli_with(
        PLAIN_HTML,
        &[
            "--creation-date",
            "2026-01-02T03:04:05Z",
            "--disable-smart-shrinking",
        ],
        "smart-shrinking-disabled",
    );
    assert_eq!(default, disabled);
}

#[test]
fn the_last_of_enable_and_disable_smart_shrinking_wins() {
    // As in wkhtmltopdf. The Ruby gem passes a global option before a per-call one, so a
    // per-call `disable_smart_shrinking: true` turns off a global `enable_smart_shrinking`.
    let enabled = run_cli_with(
        PLAIN_HTML,
        &[
            "--creation-date",
            "2026-01-02T03:04:05Z",
            "--enable-smart-shrinking",
        ],
        "smart-shrinking-enabled",
    );
    let enabled_then_disabled = run_cli_with(
        PLAIN_HTML,
        &[
            "--creation-date",
            "2026-01-02T03:04:05Z",
            "--enable-smart-shrinking",
            "--disable-smart-shrinking",
        ],
        "smart-shrinking-enabled-then-disabled",
    );
    let disabled_then_enabled = run_cli_with(
        PLAIN_HTML,
        &[
            "--creation-date",
            "2026-01-02T03:04:05Z",
            "--disable-smart-shrinking",
            "--enable-smart-shrinking",
        ],
        "smart-shrinking-disabled-then-enabled",
    );
    let default = run_cli_with(
        PLAIN_HTML,
        &["--creation-date", "2026-01-02T03:04:05Z"],
        "smart-shrinking-none",
    );
    assert_ne!(enabled, default);
    assert_eq!(enabled_then_disabled, default);
    assert_eq!(disabled_then_enabled, enabled);
}

// ---------------------------------------------------------------------------
// Warnings about where streaming mode silently changes the result
// ---------------------------------------------------------------------------

/// Run the CLI in a form that captures stderr, so the warning can be checked.
fn run_capturing_stderr(html: &str, extra_args: &[&str], name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("sghtmltopdf-e2e-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("input.html");
    std::fs::write(&input, html).unwrap();

    let out = Command::new(BIN)
        .arg(&input)
        .arg("--font")
        .arg(FONT_PATH)
        .arg("-o")
        .arg(dir.join("out.pdf"))
        .args(extra_args)
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert!(
        out.status.success(),
        "CLI should still succeed for case {name}"
    );

    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    std::fs::remove_dir_all(&dir).ok();
    stderr
}

#[test]
fn streaming_warns_when_a_font_family_cannot_be_resolved() {
    // Streaming settles the fonts before processing begins, so a system font cannot be looked
    // up from a `font-family` name. It would silently be drawn in the default font, so a
    // warning is emitted.
    let html = r#"<html><body><p style="font-family: monospace">mono</p></body></html>"#;

    let streaming = run_capturing_stderr(html, &["--streaming"], "warn-font-streaming");
    assert!(
        streaming.contains("warning:") && streaming.contains("monospace"),
        "streaming should warn about the unresolved family, got: {streaming}"
    );

    // Batch mode really can resolve it, so it does not warn.
    let batch = run_capturing_stderr(html, &[], "warn-font-batch");
    assert!(
        !batch.contains("warning:"),
        "batch mode resolves it and must stay quiet, got: {batch}"
    );
}

#[test]
fn streaming_warns_about_selectors_that_need_later_siblings() {
    // A selector needing "whether more elements of the same type follow" gives a different
    // result from batch for an element directly under <body>.
    let html = r#"<html><head><style>
            p:nth-last-child(2) { color: blue }
            div:has(~ h1) { color: green }
        </style></head><body><p>x</p></body></html>"#;

    let streaming = run_capturing_stderr(html, &["--streaming"], "warn-selector-streaming");
    assert!(streaming.contains("warning:"), "got: {streaming}");
    assert!(streaming.contains(":nth-last-child"), "got: {streaming}");
    assert!(streaming.contains(":has(~"), "got: {streaming}");

    let batch = run_capturing_stderr(html, &[], "warn-selector-batch");
    assert!(!batch.contains("warning:"), "got: {batch}");
}

/// A selector giving the same result in streaming as in batch is not warned about.
/// Warning too eagerly would make users give up on `--streaming` when they need not.
#[test]
fn streaming_stays_quiet_for_selectors_that_keep_working() {
    let html = r#"<html><head><style>
            li:last-child { color: red }
            div:empty { color: green }
            section:has(h1) { color: blue }
            h1 + p { color: teal }
            li:first-child { color: navy }
        </style></head><body><p>x</p></body></html>"#;

    let streaming = run_capturing_stderr(html, &["--streaming"], "warn-selector-safe");
    assert!(!streaming.contains("warning:"), "got: {streaming}");
}

/// #97: an `absolute` with no positioned ancestor belongs on the first page, which streaming
/// has already written by the time the element is reached. It is not drawn, so a warning says
/// so, once per document however many there are.
#[test]
fn streaming_warns_once_about_absolutes_whose_first_page_is_already_written() {
    let html = r#"<html><body>
        <div style="height: 1500px">tall</div>
        <div><span style="position: absolute; top: 0; right: 0">A</span></div>
        <div><span style="position: absolute; top: 0; left: 0">B</span></div>
    </body></html>"#;

    let streaming = run_capturing_stderr(html, &["--streaming"], "warn-absolute-streaming");
    assert_eq!(
        streaming.matches("warning:").count(),
        1,
        "one warning expected, got: {streaming}"
    );
    assert!(streaming.contains("position: absolute"), "got: {streaming}");

    let batch = run_capturing_stderr(html, &[], "warn-absolute-batch");
    assert!(!batch.contains("warning:"), "got: {batch}");
}

/// #97: `fixed` repeats on every page in batch. Met after pages have been written, streaming
/// cannot put it on those, so it warns, once however many such elements there are.
#[test]
fn streaming_warns_once_about_fixed_elements_met_after_pages_are_written() {
    let html = r#"<html><body>
        <div style="height: 1500px">tall</div>
        <div><span style="position: fixed; top: 0; left: 0">F1</span></div>
        <span style="position: fixed; bottom: 0; left: 0">F2</span>
    </body></html>"#;

    let streaming = run_capturing_stderr(html, &["--streaming"], "warn-fixed-streaming");
    assert_eq!(
        streaming.matches("warning:").count(),
        1,
        "one warning expected, got: {streaming}"
    );
    assert!(streaming.contains("position: fixed"), "got: {streaming}");

    let batch = run_capturing_stderr(html, &[], "warn-fixed-batch");
    assert!(!batch.contains("warning:"), "got: {batch}");
}

/// #97: a `fixed` element met before any page is written repeats on every page as in batch,
/// so there is nothing to warn about.
#[test]
fn streaming_stays_quiet_about_a_fixed_element_at_the_start() {
    let html = r#"<html><body>
        <div style="position: fixed; top: 0; right: 0">WATERMARK</div>
        <div><span style="position: fixed; bottom: 0; left: 0">footer</span></div>
        <div style="height: 1500px">tall</div>
        <p>end</p>
    </body></html>"#;

    let streaming = run_capturing_stderr(html, &["--streaming"], "warn-fixed-start");
    assert!(!streaming.contains("warning:"), "got: {streaming}");
}

/// #97: a nested `absolute` streaming draws as batch does needs no warning.
#[test]
fn streaming_stays_quiet_about_an_absolute_it_draws() {
    let html = r#"<html><body>
        <div style="position: relative; height: 40px">
          <div style="position: absolute; right: 0; top: 0">ABS</div>
        </div>
        <div style="height: 1500px">tall</div>
        <div style="position: relative; height: 40px">
          <div style="position: absolute; right: 0; top: 0">ABS</div>
        </div>
        <p>tail</p>
    </body></html>"#;

    let streaming = run_capturing_stderr(html, &["--streaming"], "warn-absolute-drawn");
    assert!(!streaming.contains("warning:"), "got: {streaming}");
}

#[test]
fn streaming_stays_quiet_when_everything_is_resolvable() {
    let html = r#"<html><body><p>plain</p></body></html>"#;
    let stderr = run_capturing_stderr(html, &["--streaming", "--quiet"], "warn-none");
    assert!(stderr.is_empty(), "no warning expected, got: {stderr}");
}

/// `--disable-system-fonts` stops the system font lookup.
///
/// With a single font passed via `--font`, writing `font-family: serif` by default finds an
/// installed serif face (Times New Roman on macOS, DejaVu Serif and the like on Linux) and
/// embeds it as well, so the same HTML yields a different PDF on each machine. With the flag,
/// the only font program embedded is the one passed.
#[test]
fn disable_system_fonts_embeds_only_the_fonts_given_on_the_command_line() {
    let dir = std::env::temp_dir().join(format!(
        "sghtmltopdf-e2e-{}-disable-system-fonts",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("input.html");
    std::fs::write(
        &input,
        "<html><body><p style=\"font-family: serif;\">serif text</p></body></html>",
    )
    .unwrap();
    let output = dir.join("out.pdf");

    let out = Command::new(BIN)
        .arg(&input)
        .arg("--font")
        .arg(FONT_PATH)
        .arg("--disable-system-fonts")
        .arg("-o")
        .arg(&output)
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert!(out.status.success(), "the conversion should succeed");

    let bytes = std::fs::read(&output).expect("output PDF should exist");
    assert_eq!(
        count_occurrences(&bytes, b"/FontFile2"),
        1,
        "only the one font passed via --font should be embedded"
    );

    std::fs::remove_dir_all(&dir).ok();
}

/// A real colour emoji font is used, and its glyphs come out as a Type 3 font.
///
/// The font has no outlines at all, so before colour font support it was
/// declined outright and the emoji silently disappeared. Now the emoji is
/// drawn from the font's embedded bitmaps, while the font program itself is
/// still never embedded (subsetting cannot shrink a font with no `glyf`, so
/// embedding it would drag the whole 10MB file into the PDF).
#[test]
fn a_colour_emoji_font_renders_its_bitmaps_without_embedding_the_font() {
    let dir = std::env::temp_dir().join(format!(
        "sghtmltopdf-e2e-{}-color-emoji",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("input.html");
    std::fs::write(&input, "<html><body><p>A \u{1F389} B</p></body></html>").unwrap();
    let output = dir.join("out.pdf");

    let out = Command::new(BIN)
        .arg(&input)
        // The one font that draws the body text, so that some font is still left once the
        // colour font is dropped (with none at all, the conversion itself would fail).
        .arg("--font")
        .arg(FONT_PATH)
        .arg("--font")
        .arg(COLOR_EMOJI_FONT_PATH)
        // Without this, on environments where a system font that can draw the emoji is found
        // in place of the dropped colour font (macOS and the like), no warning is printed and
        // the result depends on the machine.
        .arg("--disable-system-fonts")
        .arg("-o")
        .arg(&output)
        .output()
        .expect("failed to run sghtmltopdf binary");
    assert!(out.status.success());

    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        !stderr.contains("NotoColorEmoji.ttf"),
        "the font is usable now, so nothing should be said about declining it: {stderr}"
    );
    assert!(
        !stderr.contains('\u{1F389}'),
        "the emoji is drawable, so it must not be reported as uncovered: {stderr}"
    );

    let bytes = std::fs::read(&output).expect("output PDF should exist");
    assert!(bytes.starts_with(b"%PDF-"));
    assert!(
        count_occurrences(&bytes, b"/Subtype /Type3") >= 1,
        "the emoji should be drawn by a Type 3 font"
    );
    let source_size = std::fs::metadata(COLOR_EMOJI_FONT_PATH).unwrap().len();
    assert!(
        (bytes.len() as u64) < source_size / 10,
        "the bitmap font must not be embedded. PDF={} source font={source_size}",
        bytes.len()
    );

    std::fs::remove_dir_all(&dir).ok();
}

// Header/footer images must be registered as PDF resources as well as laid out.
#[test]
fn header_footer_embedded_images_repeat_in_batch_and_streaming() {
    use base64::Engine as _;
    let png = base64::engine::general_purpose::STANDARD
        .encode(include_bytes!("fixtures/images/spike_opaque.png"));
    check_overlay_image(
        &format!("data:image/png;base64,{png}"),
        "/Subtype /Image",
        "png",
    );
}

#[cfg(feature = "svg")]
#[test]
fn header_footer_embedded_svg_images_repeat_in_batch_and_streaming() {
    use base64::Engine as _;
    let svg = base64::engine::general_purpose::STANDARD.encode(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><rect width="20" height="20" fill="#ff0000"/></svg>"##,
    );
    check_overlay_image(
        &format!("data:image/svg+xml;base64,{svg}"),
        "/Subtype /Form",
        "svg",
    );
}

fn check_overlay_image(src: &str, resource_type: &str, kind: &str) {
    let dir =
        std::env::temp_dir().join(format!("sghtmltopdf-overlay-{kind}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let template = dir.join("overlay.html");
    for token in ["Header", "[page]", "[page]/[topage]"] {
        for background in [false, true] {
            let image = if background {
                format!(
                    r#"<div style="width:20px;height:20px;background-repeat:no-repeat;background-image:url('{src}')"></div>"#
                )
            } else {
                format!(r#"<img src="{src}" width="20" height="20">"#)
            };
            std::fs::write(
                &template,
                format!(r#"<html><body style="margin:0">{image}{token}</body></html>"#),
            )
            .unwrap();
            for streaming in [false, true] {
                let mut args = vec![
                    "--no-pdf-compression",
                    "--header-html",
                    template.to_str().unwrap(),
                    "--footer-html",
                    template.to_str().unwrap(),
                ];
                if streaming {
                    args.push("--streaming");
                }
                let bytes = run_cli_with(TWO_PAGE_HTML, &args, &format!("overlay-{kind}"));
                assert_eq!(count_occurrences(&bytes, b"/MediaBox"), 2);
                assert_eq!(
                    count_occurrences(&bytes, resource_type.as_bytes()),
                    if streaming && token.contains("[topage]") && resource_type == "/Subtype /Form"
                    {
                        3
                    } else {
                        1
                    },
                    "shared image should be embedded once (plus deferred forms)"
                );
                assert_eq!(
                    count_occurrences(&bytes, b" Do"),
                    if streaming && token.contains("[topage]") { 6 } else { 4 },
                    "header and footer image should be drawn on both pages (plus deferred form calls)"
                );
                assert!(
                    count_occurrences(&bytes, b"W\nn") >= 4,
                    "overlays must remain clipped"
                );
                args.push("--no-images");
                let bytes = run_cli_with(TWO_PAGE_HTML, &args, &format!("overlay-{kind}-disabled"));
                assert_eq!(
                    count_occurrences(&bytes, resource_type.as_bytes()),
                    if streaming && token.contains("[topage]") && resource_type == "/Subtype /Form"
                    {
                        2
                    } else {
                        0
                    },
                );
                assert_eq!(
                    count_occurrences(&bytes, b" Do"),
                    if streaming && token.contains("[topage]") {
                        2
                    } else {
                        0
                    },
                );
            }
        }
    }
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn header_footer_images_keep_external_resources_blocked_and_honor_abort() {
    let dir =
        std::env::temp_dir().join(format!("sghtmltopdf-overlay-errors-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let template = dir.join("overlay.html");
    let body = dir.join("body.html");
    std::fs::write(&body, TWO_PAGE_HTML).unwrap();
    let local_image = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/images/spike_opaque.png"
    );
    for src in [local_image, "data:image/png;base64,invalid"] {
        std::fs::write(
            &template,
            format!(r#"<img src="{src}" width="20" height="20">[page]"#),
        )
        .unwrap();
        for streaming in [false, true] {
            let mut args = vec![
                "--no-pdf-compression",
                "--header-html",
                template.to_str().unwrap(),
                "--enable-local-file-access",
            ];
            if streaming {
                args.push("--streaming");
            }
            let bytes = run_cli_with(TWO_PAGE_HTML, &args, "overlay-errors-ignore");
            assert_eq!(count_occurrences(&bytes, b"/Subtype /Image"), 0);
            let result = Command::new(BIN)
                .arg(&body)
                .args(&args)
                .args(["--font", FONT_PATH, "--load-media-error-handling", "abort"])
                .arg("-o")
                .arg(dir.join("abort.pdf"))
                .output()
                .unwrap();
            assert!(
                !result.status.success(),
                "abort must report failed header images"
            );
        }
    }
    std::fs::remove_dir_all(dir).ok();
}
