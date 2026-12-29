//! An element split over pages is still found where it starts, whatever its style: the table
//! of contents is made from every `h1` to `h6`, and a link to an `id` leads to its element
//! (HTML Standard, "the indicated part of the document").

mod common;

use common::{font, Pdf};
use sghtmltopdf::Converter;

const MODES: [&[&str]; 2] = [&[], &["--streaming"]];

/// The first ones paint nothing of the element itself.
const STYLES: [&str; 6] = [
    "",
    "padding: 10px",
    "display: flex",
    "opacity: 0.5",
    "position: relative",
    "border: 1px solid",
];

fn pdf(html: &str, args: &[&str]) -> Pdf {
    let font = font("DejaVuSans.ttf").display().to_string();
    let shared = ["--disable-system-fonts", "--font", &font];
    let bytes = Converter::from_args([&shared, args].concat())
        .unwrap()
        .render_to_vec(html.as_bytes())
        .unwrap();
    Pdf::parse(&bytes)
}

/// More lines than a page holds.
fn lines() -> String {
    // In an element, as text on its own in a flex container is not split.
    format!(
        "<span style='display: block'>{}</span>",
        "x<br>".repeat(100)
    )
}

fn page_of(pdf: &Pdf, text: &str) -> Option<usize> {
    pdf.page_texts().iter().position(|page| page.contains(text))
}

#[test]
fn a_split_heading_is_in_the_table_of_contents_at_the_page_it_starts_on() {
    for mode in MODES {
        for style in STYLES {
            let html = format!(
                "<p>intro</p><h1 style='break-before: page; {style}'>{}</h1>\
                 <h2 style='break-before: page'>next</h2><p>end</p>",
                lines()
            );
            let pdf = pdf(&html, &[mode, &["--toc"]].concat());
            // The table of contents, the introduction, then the heading.
            let next = page_of(&pdf, "nextend");
            assert!(next > Some(3), "the heading is split");
            assert_eq!(
                pdf.link_target_pages(0),
                [Some(2), next],
                "{mode:?} {style:?}"
            );
        }
    }
}

#[test]
fn a_heading_in_a_split_container_is_listed_once() {
    let html = format!(
        "<div id='all'><h1>one</h1><p>{}</p><h1>two</h1><p>end</p></div>",
        lines()
    );
    for mode in MODES {
        let pdf = pdf(&html, &[mode, &["--toc"]].concat());
        let two = page_of(&pdf, "twoend");
        assert_eq!(pdf.link_target_pages(0), [Some(1), two], "{mode:?}");
    }
}

#[test]
fn a_link_reaches_a_split_element_at_the_page_it_starts_on() {
    let lines = lines();
    let elements = [
        (
            "section",
            format!("<section id='t' STYLE>{lines}</section>"),
        ),
        (
            "nested",
            format!("<div><div id='t' STYLE><p>{lines}</p></div></div>"),
        ),
        (
            "list item",
            format!("<ol><li id='t' STYLE>{lines}</li></ol>"),
        ),
        (
            "table cell",
            format!("<table><tr><td id='t'>{lines}</td></tr></table>"),
        ),
        ("a name", format!("<a name='t' STYLE>{lines}</a>")),
    ];
    for mode in MODES {
        for (name, element) in &elements {
            for style in STYLES {
                // An `<a>` has a box of its own only when it is not inline.
                let element = element.replace("STYLE", &format!("style='display: block; {style}'"));
                let html = format!(
                    "<a href='#t'>go</a><div style='break-before: page'>{element}</div>\
                     <p style='break-before: page'>end</p>"
                );
                let pdf = pdf(&html, mode);
                assert!(page_of(&pdf, "end") > Some(2), "{name} is split");
                assert_eq!(
                    pdf.link_target_pages(0),
                    [Some(1)],
                    "{mode:?} {name} {style:?}"
                );
            }
        }
    }
}

/// The page that "ZQ" is on and where it is drawn. It is absolutely positioned, so it comes
/// after everything else of its page.
fn place_of_overlay(html: &str, mode: &[&str]) -> (usize, String) {
    let pdf = pdf(html, &[mode, &["--no-pdf-compression"]].concat());
    let pages: Vec<usize> = (0..pdf.page_count())
        .filter(|&page| pdf.page_texts()[page].contains("ZQ"))
        .collect();
    assert_eq!(pages.len(), 1, "{mode:?} {html}");
    (pages[0], pdf.page_placements(pages[0]).pop().unwrap())
}

/// CSS 2.1, 10.1: an absolutely positioned box is placed in the padding box of its nearest
/// positioned ancestor. So where it is does not depend on how much content follows.
#[test]
fn an_absolute_box_is_placed_in_a_split_ancestor_as_in_a_whole_one() {
    let overlay = "<b style='position: absolute; top: 0; left: 0'>ZQ</b>";
    // The overlay is in an element, as a flex container lays its own children out as items.
    let documents = [
        format!("<div style='position: relative; STYLE'><div>{overlay}TEXT</div></div>"),
        // The ancestor has the padding of a box inside it below its own top.
        format!(
            "<div style='position: relative; STYLE'><div style='padding-top: 60px'>\
             {overlay}<div style='padding-top: 10px'>TEXT</div></div></div>"
        ),
        // Inside other boxes, and with the overlay after the page break.
        format!(
            "<div style='padding: 7px'><div style='position: relative; STYLE'>\
             <div><p>TEXT</p>{overlay}</div></div></div>"
        ),
        format!(
            "<table><tr><td><div style='position: relative; STYLE'>\
             <div>{overlay}<p>TEXT</p></div></div></td></tr></table>"
        ),
    ];
    for mode in MODES {
        for document in &documents {
            for style in STYLES {
                let document = format!("<p>intro</p>{}", document.replace("STYLE", style));
                let whole = place_of_overlay(&document.replace("TEXT", "x"), mode);
                let split = place_of_overlay(&document.replace("TEXT", &lines()), mode);
                assert_eq!(split, whole, "{mode:?} {document}");
            }
        }
    }
}
