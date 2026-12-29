//! `--enable-toc-back-links`: each heading of the table of contents links back to its entry
//! there, as in wkhtmltopdf ("Link from section header to toc"; it does not by default).

mod common;

use common::{font, Pdf};
use sghtmltopdf::Converter;

const MODES: [&[&str]; 2] = [&[], &["--streaming"]];

/// Two headings, each on a page of its own.
const HTML: &str = "<h1 id='a'>Alpha</h1><p>text</p>\
                    <h2 style='break-before: page'>Beta</h2><p>text</p>";

fn convert(html: &str, args: &[&str]) -> Vec<u8> {
    let font = font("DejaVuSans.ttf").display().to_string();
    let shared = ["--disable-system-fonts", "--font", &font];
    // Without a date the PDF carries the current time.
    let date = ["--creation-date", "2026-01-01", "--toc"];
    Converter::from_args([&shared, &date[..], args].concat())
        .unwrap()
        .render_to_vec(html.as_bytes())
        .unwrap()
}

fn pdf(html: &str, args: &[&str]) -> Pdf {
    Pdf::parse(&convert(html, args))
}

#[test]
fn each_heading_links_to_its_entry() {
    // Enough headings for a table of contents of several pages.
    let html: String = (100..200)
        .map(|n| format!("<h1 style='break-before: page'>h{n}</h1>"))
        .collect();
    for mode in MODES {
        let args = [mode, &["--enable-toc-back-links"]].concat();
        let pdf = pdf(&html, &args);
        let texts = pdf.page_texts();
        let toc_pages = texts.len() - 100;
        assert!(toc_pages > 1);
        for n in 100..200 {
            let title = format!("h{n}");
            let entry = texts.iter().position(|text| text.contains(&title));
            let heading = toc_pages + n - 100;
            assert_eq!(texts[heading], title);
            assert_eq!(pdf.link_target_pages(heading), [entry], "{mode:?} {title}");
        }
    }
}

#[test]
fn headings_have_no_link_unless_it_is_enabled() {
    let enable = "--enable-toc-back-links";
    let disable = "--disable-toc-back-links";
    for mode in MODES {
        let links = |args: &[&str]| {
            let pdf = pdf(HTML, &[mode, args].concat());
            (pdf.link_target_pages(1), pdf.link_target_pages(2))
        };
        let linked = (vec![Some(0)], vec![Some(0)]);
        assert_eq!(links(&[]), (vec![], vec![]));
        assert_eq!(links(&[disable]), (vec![], vec![]));
        assert_eq!(links(&[enable]), linked);
        // The last one wins.
        assert_eq!(links(&[enable, disable]), (vec![], vec![]));
        assert_eq!(links(&[disable, enable]), linked);
    }
}

#[test]
fn the_links_of_the_entries_are_a_setting_of_their_own() {
    for mode in MODES {
        let args = [mode, &["--enable-toc-back-links"]].concat();
        let both = pdf(HTML, &args);
        assert_eq!(both.link_target_pages(0), [Some(1), Some(2)]);
        let only_back = pdf(HTML, &[&args[..], &["--disable-toc-links"]].concat());
        assert_eq!(only_back.link_target_pages(0), []);
        assert_eq!(only_back.link_target_pages(1), [Some(0)]);
        // They are internal links.
        let none = pdf(HTML, &[&args[..], &["--disable-internal-links"]].concat());
        assert_eq!(none.link_target_pages(1), []);
    }
}

/// Where links overlap, a viewer follows the one that comes last.
#[test]
fn a_link_inside_a_heading_still_works() {
    let html = "<h1>see <a href='#end'>end</a></h1><p id='end' style='break-before: page'>x</p>";
    for mode in MODES {
        let pdf = pdf(html, &[mode, &["--enable-toc-back-links"]].concat());
        assert_eq!(pdf.link_target_pages(1), [Some(0), Some(2)], "{mode:?}");
    }
}

#[test]
fn a_heading_split_across_pages_is_linked_on_each() {
    let html = format!("<h1 style='border: 1px solid'>{}</h1>", "x<br>".repeat(60));
    for mode in MODES {
        let pdf = pdf(&html, &[mode, &["--enable-toc-back-links"]].concat());
        assert!(pdf.page_count() > 2);
        for page in 1..pdf.page_count() {
            assert_eq!(pdf.link_target_pages(page), [Some(0)], "{mode:?} {page}");
        }
    }
}

/// ISO 32000-1 14.8.4.4: in a tagged PDF every link annotation is in a `Link` element.
#[test]
fn a_tagged_pdf_has_the_links_in_its_structure() {
    let args = ["--tagged", "--no-pdf-compression"];
    let plain = pdf(HTML, &args);
    let linked = pdf(HTML, &[&args[..], &["--enable-toc-back-links"]].concat());
    assert_eq!(
        linked.count("/Subtype /Link"),
        plain.count("/Subtype /Link") + 2
    );
    assert_eq!(linked.count("/Type /OBJR"), linked.count("/Subtype /Link"));
}
