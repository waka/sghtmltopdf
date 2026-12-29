//! Several input files on the command line, joined into one PDF (#173).

mod common;

use std::cell::RefCell;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use common::{font, Pdf};
use sghtmltopdf::{ConvertError, Converter, Document, MemorySink};

const MODES: [&[&str]; 2] = [&[], &["--streaming"]];

/// A temporary directory holding `files`, removed when dropped.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let dir =
            std::env::temp_dir().join(format!("sghtmltopdf-inputs-{}-{name}", std::process::id()));
        for (file, contents) in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        Self(dir)
    }

    fn output(&self) -> PathBuf {
        self.0.join("out.pdf")
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Run the command in `dir`, giving it `stdin` to read.
fn run(dir: &Dir, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_sghtmltopdf"))
        .current_dir(&dir.0)
        .args(["--disable-system-fonts", "--font"])
        .arg(font("DejaVuSans.ttf"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // The command may end without reading it.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    child.wait_with_output().unwrap()
}

/// The text of each page of the PDF the command writes.
fn page_texts(dir: &Dir, args: &[&str]) -> Vec<String> {
    page_texts_with_stdin(dir, args, "")
}

fn page_texts_with_stdin(dir: &Dir, args: &[&str], stdin: &str) -> Vec<String> {
    let args = [args, &["-o", "out.pdf"]].concat();
    let output = run(dir, &args, stdin);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{args:?}: {stderr}");
    Pdf::parse(&std::fs::read(dir.output()).unwrap()).page_texts()
}

#[test]
fn the_inputs_are_joined_in_order_and_page_numbers_run_across() {
    let dir = Dir::new(
        "order",
        &[
            ("b.html", "<p>b</p><p style='break-before: page'>c</p>"),
            ("a.html", "<p>a</p>"),
        ],
    );
    for mode in MODES {
        let args = [
            mode,
            &["b.html", "a.html", "--footer-center", "|[page]/[topage]"],
        ]
        .concat();
        assert_eq!(page_texts(&dir, &args), ["b|1/3", "c|2/3", "a|3/3"]);
    }
}

#[test]
fn the_cover_and_the_table_of_contents_come_once_and_cover_every_input() {
    let dir = Dir::new(
        "toc",
        &[
            ("cover.html", "cover"),
            ("a.html", "<h1>x</h1>"),
            ("b.html", "<h1>y</h1>"),
        ],
    );
    for mode in MODES {
        let args = [
            mode,
            &["--cover", "cover.html", "--toc", "a.html", "b.html"],
            &["--toc-header-text", "toc"],
        ]
        .concat();
        assert_eq!(page_texts(&dir, &args), ["cover", "tocx2y3", "x", "y"]);
    }
}

/// `--title` is the PDF's title, `[doctitle]`, and `[title]` is each input's own.
#[test]
fn headers_and_footers_know_the_input_the_page_is_of() {
    let dir = Dir::new(
        "placeholders",
        &[
            (
                "one/a.html",
                "<title>A</title>a<p style='break-before: page'>a</p>",
            ),
            ("b.html", "<title>B</title>b"),
        ],
    );
    let text = "|[sitepage]/[sitepages]|[title]|[doctitle]|[webpage]";
    let html = format!("<div>{text}</div>");
    for mode in MODES {
        for footer in [
            ["--footer-center", text],
            ["--footer-html-content", html.as_str()],
        ] {
            let inputs: &[&str] = &["one/a.html", "b.html"];
            let args = [mode, inputs, &footer].concat();
            assert_eq!(
                page_texts(&dir, &args),
                [
                    "a|1/2|A|A|one/a.html",
                    "a|2/2|A|A|one/a.html",
                    "b|1/1|B|A|b.html"
                ],
                "{args:?}"
            );
            let args = [&args[..], &["--title", "All"]].concat();
            assert_eq!(page_texts(&dir, &args)[2], "b|1/1|B|All|b.html", "{args:?}");
        }
    }
}

const STYLED: &str = "<link rel='stylesheet' href='s.css'><p>x</p>";

#[test]
fn each_input_reads_its_references_from_its_own_folder() {
    let dir = Dir::new(
        "folders",
        &[
            ("one/index.html", STYLED),
            ("one/s.css", "p::after { content: '1' }"),
            ("two/index.html", STYLED),
            ("two/s.css", "p::after { content: '2' }"),
            ("base/s.css", "p::after { content: 'b' }"),
        ],
    );
    for mode in MODES {
        let args = [mode, &["one/index.html", "two/index.html"]].concat();
        assert_eq!(page_texts(&dir, &args), ["x1", "x2"]);
        // An explicit base applies to every input.
        let args = [&args[..], &["--base-url", "base"]].concat();
        assert_eq!(page_texts(&dir, &args), ["xb", "xb"]);
    }
}

#[test]
fn an_input_reads_another_folder_only_if_it_is_allowed() {
    let other = "<link rel='stylesheet' href='../one/s.css'><p>x</p>";
    let dir = Dir::new(
        "allowed",
        &[
            ("one/index.html", STYLED),
            ("one/s.css", "p::after { content: '1' }"),
            ("two/index.html", other),
            ("three/index.html", STYLED),
            ("three/s.css", "p::after { content: '3' }"),
        ],
    );
    let inputs: &[&str] = &["one/index.html", "two/index.html", "three/index.html"];
    for mode in MODES {
        let args = [mode, inputs].concat();
        assert_eq!(page_texts(&dir, &args), ["x1", "x", "x3"]);
        // The allowed folders replace each input's own.
        let args = [&args[..], &["--allow-path", "one"]].concat();
        assert_eq!(page_texts(&dir, &args), ["x1", "x1", "x"]);
    }
}

#[test]
fn standard_input_can_be_one_of_the_inputs() {
    let dir = Dir::new("stdin", &[("a.html", "a"), ("b.html", "b")]);
    for mode in MODES {
        let args = [mode, &["a.html", "-", "b.html"]].concat();
        assert_eq!(page_texts_with_stdin(&dir, &args, "in"), ["a", "in", "b"]);
    }
    let output = run(&dir, &["-", "-", "-o", "out2.pdf"], "in");
    assert_eq!(output.status.code(), Some(1));
    assert!(!dir.0.join("out2.pdf").exists());
}

/// No input gives the PDF its name, and wkhtmltopdf's form, with the output last, must not
/// read the output as an input.
#[test]
fn several_inputs_need_an_output() {
    let dir = Dir::new("output", &[("a.html", "a"), ("out.pdf", "old")]);
    let output = run(&dir, &["a.html", "out.pdf"], "");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("--output"), "{stderr}");
    assert!(!dir.0.join("a.pdf").exists());
    assert_eq!(std::fs::read(dir.output()).unwrap(), b"old");
}

#[test]
fn an_input_that_cannot_be_read_fails_the_whole_conversion() {
    let dir = Dir::new("missing", &[("a.html", "a")]);
    for mode in MODES {
        let args = [mode, &["a.html", "missing.html", "-o", "out.pdf"]].concat();
        let output = run(&dir, &args, "");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{stderr}");
        assert!(stderr.contains("missing.html"), "{stderr}");
        assert!(!dir.output().exists());
    }
}

fn converter(args: &[&str]) -> Converter {
    let font = font("DejaVuSans.ttf").display().to_string();
    let shared = ["--disable-system-fonts", "--font", &font];
    // Without a date the PDF carries the current time.
    let date = ["--creation-date", "2026-01-01"];
    Converter::from_args([&shared, &date[..], args].concat()).unwrap()
}

type Item<'a> = Result<Document<'a>, ConvertError>;

fn render(args: &[&str], documents: Vec<Item<'_>>) -> Result<Vec<u8>, ConvertError> {
    converter(args).render_documents(documents, MemorySink::new())
}

/// A document that notes when its reading starts and when it is let go of.
struct Observed<'a> {
    html: &'a [u8],
    name: &'a str,
    log: &'a RefCell<Vec<String>>,
}

impl Read for Observed<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.html.read(buf)
    }
}

impl Drop for Observed<'_> {
    fn drop(&mut self) {
        self.log.borrow_mut().push(format!("close {}", self.name));
    }
}

#[test]
fn a_document_is_taken_only_once_the_one_before_is_done_with() {
    for mode in MODES {
        let log = RefCell::new(Vec::new());
        let documents = ["a", "b"].into_iter().map(|name| {
            log.borrow_mut().push(format!("open {name}"));
            let html = name.as_bytes();
            let log = &log;
            Ok(Document::new(Observed { html, name, log }))
        });
        let pdf = converter(mode)
            .render_documents(documents, MemorySink::new())
            .unwrap();
        assert_eq!(Pdf::parse(&pdf).page_texts(), ["a", "b"]);
        assert_eq!(*log.borrow(), ["open a", "close a", "open b", "close b"]);
    }
}

#[test]
fn an_error_in_place_of_a_document_ends_the_conversion() {
    for mode in MODES {
        let documents = [Some("a"), None, Some("c")].into_iter().map(|html| {
            assert_ne!(html, Some("c"), "nothing is taken after the error");
            html.map(|html| Document::new(html.as_bytes()))
                .ok_or_else(|| ConvertError::Input("gone".to_owned()))
        });
        let result = converter(mode).render_documents(documents, MemorySink::new());
        assert!(matches!(result, Err(ConvertError::Input(message)) if message == "gone"));
    }
}

#[test]
fn no_document_is_a_usage_error() {
    for mode in MODES {
        let result = render(mode, Vec::new());
        assert!(matches!(result, Err(ConvertError::Usage(_))));
    }
}

#[test]
fn a_document_has_its_own_base_directory_and_source() {
    let dir = Dir::new(
        "library",
        &[
            ("one/s.css", "p::after { content: '1' }"),
            ("two/s.css", "p::after { content: '2' }"),
        ],
    );
    let documents = || {
        ["one", "two"]
            .map(|name| {
                Ok(Document::new(STYLED.as_bytes())
                    .with_base_dir(dir.0.join(name))
                    .with_webpage(name))
            })
            .into()
    };
    let base = dir.0.join("one").display().to_string();
    for mode in MODES {
        let args = [mode, &["--footer-center", "|[webpage]"]].concat();
        let pdf = render(&args, documents()).unwrap();
        assert_eq!(Pdf::parse(&pdf).page_texts(), ["x1|one", "x2|two"]);
        // An explicit base applies to every document.
        let args = [&args[..], &["--base-url", &base]].concat();
        let pdf = render(&args, documents()).unwrap();
        assert_eq!(Pdf::parse(&pdf).page_texts(), ["x1|one", "x1|two"]);
    }
}

#[test]
fn one_document_is_what_render_gives() {
    let html = "<title>T</title><h1>x</h1><p>y</p>";
    for mode in MODES {
        let args = [mode, &["--toc", "--footer-center", "[title] [page]"]].concat();
        let document = Ok(Document::new(html.as_bytes()));
        let alone = converter(&args).render_to_vec(html.as_bytes()).unwrap();
        assert!(render(&args, vec![document]).unwrap() == alone);
    }
}
