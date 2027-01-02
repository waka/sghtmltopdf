//! The room the borders of a table take, and where `border-collapse: collapse` draws them
//! (CSS2.1 17.6.2). The expected values are what Chrome prints.

use std::collections::HashMap;

use sghtmltopdf::fonts::{Font, FontCollection};
use sghtmltopdf::html;
use sghtmltopdf::layout::{
    paginate_document, EdgeSizes, LaidOutBox, LaidOutContent, LaidOutTable, Page, PageSettings,
};
use sghtmltopdf::pdf::encode_pdf;
use sghtmltopdf::style::{compute_styles, parse_stylesheet, user_agent_stylesheet};

const FONT_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts/DejaVuSans.ttf");

/// Every cell is 60px by 20px inside its borders.
const CSS: &str = "body, p { margin: 0 } table { border-collapse: collapse } \
                   td, th { width: 60px; height: 20px; padding: 0 } ";

/// The pages of `html_src` styled with [`CSS`] and `css`, and the PDF made from them.
fn render(html_src: &str, css: &str) -> (Vec<Page>, Vec<u8>) {
    let dom = html::parse(html_src.as_bytes());
    let css = format!("{CSS}{css}");
    let styles = compute_styles(&dom, &user_agent_stylesheet(), &parse_stylesheet(&css));
    let font = Font::load(FONT_PATH).expect("should load bundled test font");
    let fonts = FontCollection::new(vec![font]);
    let settings = PageSettings::default();
    let pages = paginate_document(&dom, &styles, &fonts, &settings);
    let pdf = encode_pdf(&pages, &styles, &HashMap::new(), &fonts, &settings);
    (pages, pdf)
}

/// The first table on `page`.
fn table(page: &Page) -> (&LaidOutBox, &LaidOutTable) {
    fn find(boxes: &[LaidOutBox]) -> Option<(&LaidOutBox, &LaidOutTable)> {
        boxes.iter().find_map(|b| match &b.content {
            LaidOutContent::Table(table) => Some((b, table)),
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => find(children),
            _ => None,
        })
    }
    find(&page.boxes).expect("a table on the page")
}

/// The left, top, width and height of the border box of `b`.
fn border_box(b: &LaidOutBox) -> [f32; 4] {
    let r = b.layout.border_box();
    [r.x, r.y, r.width, r.height]
}

/// The content stream of each page.
fn page_streams(pdf: &[u8]) -> Vec<String> {
    let find = |from: usize, needle: &[u8]| {
        let mut windows = pdf[from..].windows(needle.len());
        windows.position(|w| w == needle).map(|at| from + at)
    };
    let mut streams = Vec::new();
    let mut at = 0;
    while let Some(start) = find(at, b"stream\n").map(|p| p + 7) {
        let end = find(start, b"\nendstream").expect("the stream ends");
        at = end + 10;
        let mut stream = Vec::new();
        let mut decoder = flate2::read::ZlibDecoder::new(&pdf[start..end]);
        if std::io::Read::read_to_end(&mut decoder, &mut stream).is_ok() {
            let stream = String::from_utf8_lossy(&stream).into_owned();
            // A page of these tests always holds text.
            if stream.lines().any(|line| line == "BT") {
                streams.push(stream);
            }
        }
    }
    streams
}

/// A filled area: its colour, and its left, top, right and bottom in px from the top left of the
/// page's content area.
type Band = ([u8; 3], [f32; 4]);

/// The borders drawn on each page. (A background is a `re` in the PDF, which this leaves out.)
fn bands(pdf: &[u8]) -> Vec<Vec<Band>> {
    let settings = PageSettings::default();
    let page_bands = |stream: &String| {
        let (mut bands, mut colour) = (Vec::new(), [0; 3]);
        let (mut xs, mut ys) = (Vec::new(), Vec::new());
        for line in stream.lines() {
            let mut words: Vec<&str> = line.split(' ').collect();
            let operator = words.pop().unwrap_or_default();
            let numbers: Vec<f32> = words.iter().filter_map(|w| w.parse().ok()).collect();
            match operator {
                "rg" => colour = [0, 1, 2].map(|i| (numbers[i] * 255.0).round() as u8),
                "m" | "l" => {
                    xs.push(numbers[0] - settings.margin.left);
                    ys.push(settings.size.height - settings.margin.top - numbers[1]);
                }
                "f" if !xs.is_empty() => {
                    let min = |v: &[f32]| v.iter().copied().fold(f32::MAX, f32::min);
                    let max = |v: &[f32]| v.iter().copied().fold(f32::MIN, f32::max);
                    bands.push((colour, [min(&xs), min(&ys), max(&xs), max(&ys)]));
                    xs.clear();
                    ys.clear();
                }
                _ => {}
            }
        }
        bands
    };
    page_streams(pdf).iter().map(page_bands).collect()
}

const BLACK: [u8; 3] = [0, 0, 0];
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

#[track_caller]
fn assert_close<const N: usize>(actual: &[[f32; N]], expected: &[[f32; N]]) {
    let close = actual.len() == expected.len()
        && actual
            .iter()
            .flatten()
            .zip(expected.iter().flatten())
            .all(|(a, e)| (a - e).abs() < 0.02);
    assert!(close, "{actual:?}\nrather than\n{expected:?}");
}

/// Assert that `bands` are `expected`, in any order.
#[track_caller]
fn assert_bands(bands: &[Band], expected: &[Band]) {
    let sorted = |bands: &[Band]| {
        let mut bands = bands.to_vec();
        let key = |b: &Band| (b.0, b.1.map(|v| (v * 10.0).round() as i32));
        bands.sort_by_key(key);
        bands
    };
    let (bands, expected) = (sorted(bands), sorted(expected));
    let colours = |bands: &[Band]| bands.iter().map(|b| b.0).collect::<Vec<_>>();
    assert_eq!(colours(&bands), colours(&expected), "{bands:?}");
    let areas = |bands: &[Band]| bands.iter().map(|b| b.1).collect::<Vec<_>>();
    assert_close(&areas(&bands), &areas(&expected));
}

const TWO_BY_TWO: &str =
    "<table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>";

#[test]
fn each_row_and_column_has_room_for_one_collapsed_border() {
    let (pages, _) = render(
        &format!("{TWO_BY_TWO}<p>after</p>"),
        "td { border: 4px solid }",
    );
    let (b, laid) = table(&pages[0]);
    assert_close(&[border_box(b)], &[[0.0, 0.0, 132.0, 52.0]]);
    let cells: Vec<_> = laid.rows.iter().flat_map(|row| &row.cells).collect();
    assert_close(
        &cells.iter().map(|c| border_box(c)).collect::<Vec<_>>(),
        &[
            [2.0, 2.0, 64.0, 24.0],
            [66.0, 2.0, 64.0, 24.0],
            [2.0, 26.0, 64.0, 24.0],
            [66.0, 26.0, 64.0, 24.0],
        ],
    );
}

#[test]
fn the_wider_border_of_the_table_leaves_the_cells_half_of_it() {
    let (pages, pdf) = render(
        TWO_BY_TWO,
        "table { border: 10px solid red } td { border: 4px solid }",
    );
    let (b, laid) = table(&pages[0]);
    assert_close(&[border_box(b)], &[[0.0, 0.0, 144.0, 64.0]]);
    let border = |row: usize, cell: usize| laid.rows[row].cells[cell].layout.border;
    let edges = |e: EdgeSizes| [e.top, e.right, e.bottom, e.left];
    assert_close(
        &[edges(border(0, 0)), edges(border(1, 1))],
        &[[5.0, 2.0, 2.0, 5.0], [2.0, 5.0, 5.0, 2.0]],
    );
    assert_bands(
        &bands(&pdf)[0],
        &[
            (RED, [0.0, 0.0, 144.0, 10.0]),
            (RED, [0.0, 54.0, 144.0, 64.0]),
            (RED, [0.0, 0.0, 10.0, 64.0]),
            (RED, [134.0, 0.0, 144.0, 64.0]),
            (BLACK, [10.0, 30.0, 134.0, 34.0]),
            (BLACK, [70.0, 10.0, 74.0, 54.0]),
        ],
    );
}

#[test]
fn the_width_of_a_table_includes_its_borders() {
    for collapse in ["separate", "collapse"] {
        for (width, expected) in [("300px", 300.0), ("50%", 250.0)] {
            let (pages, _) = render(
                &format!("<main>{TWO_BY_TWO}</main>"),
                &format!(
                    "main {{ width: 500px }} table {{ border-collapse: {collapse}; \
                     width: {width}; border: 10px solid; padding: 0 }} td {{ width: auto }}"
                ),
            );
            let (b, _) = table(&pages[0]);
            assert_close(&[[border_box(b)[2]]], &[[expected]]);
        }
    }
    // That is only so for `<table>`: any other element keeps `box-sizing: content-box`.
    let (pages, _) = render(
        "<div class=t><div class=c>a</div></div>",
        ".t { display: table; width: 300px; border: 10px solid } .c { display: table-cell }",
    );
    assert_close(&[[border_box(table(&pages[0]).0)[2]]], &[[320.0]]);
}

#[test]
fn the_strongest_collapsed_border_takes_the_corner() {
    // Red is the widest border at the point where the four cells meet, so it runs on to the far
    // side of the blue one, and the others stop at it.
    let (_, pdf) = render(
        "<table><tr><td class=r>a</td><td>b</td></tr><tr><td>c</td><td class=b>d</td></tr></table>",
        "td.r { border-bottom: 12px solid red } td.b { border-left: 8px solid blue }",
    );
    let bands = &bands(&pdf)[0];
    assert_bands(
        bands,
        &[
            (RED, [0.0, 20.0, 68.0, 32.0]),
            (BLUE, [60.0, 32.0, 68.0, 52.0]),
        ],
    );
}

#[test]
fn a_rowspan_cell_has_no_collapsed_border_through_it() {
    let (_, pdf) = render(
        "<table><tr><td rowspan=2>a</td><td>b</td></tr><tr><td>c</td></tr></table>",
        "td, tr { border: 4px solid }",
    );
    let bands = &bands(&pdf)[0];
    let inner: Vec<[f32; 4]> = bands
        .iter()
        .map(|b| b.1)
        .filter(|[_, top, _, bottom]| *top > 4.0 && *bottom < 48.0)
        .collect();
    assert_eq!(inner.len(), 1, "{bands:?}");
    assert_close(
        &[[inner[0][1], inner[0][2], inner[0][3]]],
        &[[24.0, 132.0, 28.0]],
    );
    assert!(inner[0][0] >= 64.0, "{bands:?}");
}

#[test]
fn collapsed_borders_lie_between_the_backgrounds_and_the_text() {
    let (_, pdf) = render(TWO_BY_TWO, "td { border: 4px solid red; background: blue }");
    let bands = &bands(&pdf)[0];
    assert!(bands.iter().all(|b| b.0 == RED), "{bands:?}");
    let stream = &page_streams(&pdf)[0];
    let lines_with = |operator: &str| {
        let matches = stream.lines().enumerate();
        let matches = matches.filter(|(_, line)| line.split(' ').next_back() == Some(operator));
        matches.map(|(i, _)| i).collect::<Vec<_>>()
    };
    let (backgrounds, borders, text) = (lines_with("re"), lines_with("m"), lines_with("BT"));
    assert!(backgrounds.last() < borders.first(), "{stream}");
    assert!(borders.last() < text.first(), "{stream}");
}

#[test]
fn each_page_draws_its_half_of_a_collapsed_border_at_a_page_break() {
    let rows: String = (0..80).map(|i| format!("<tr><td>{i}</td></tr>")).collect();
    let (pages, pdf) = render(
        &format!("<table>{rows}</table>"),
        "td { border: 4px solid }",
    );
    assert!(pages.len() > 1);
    let bands = bands(&pdf);
    let horizontal = |page: usize| {
        let wide = bands[page]
            .iter()
            .map(|b| b.1)
            .filter(|b| b[2] - b[0] > 10.0);
        wide.map(|b| [b[1], b[3]]).collect::<Vec<_>>()
    };
    let (_, first_page) = table(&pages[0]);
    let end = first_page.rows.last().unwrap().bottom;
    let (first, second) = (horizontal(0), horizontal(1));
    assert_close(
        &[first[0], *first.last().unwrap()],
        &[[0.0, 4.0], [end - 2.0, end]],
    );
    assert_close(&second[..2], &[[0.0, 2.0], [22.0, 26.0]]);
}

#[test]
fn a_repeated_head_has_its_whole_collapsed_borders() {
    let rows: String = (0..80).map(|i| format!("<tr><td>{i}</td></tr>")).collect();
    let (pages, pdf) = render(
        &format!("<table><thead><tr><th>h</th></tr></thead>{rows}</table>"),
        "td, th { border: 4px solid } th { border-bottom: 10px solid red }",
    );
    assert!(pages.len() > 1);
    for (i, page) in bands(&pdf).iter().enumerate() {
        let wide: Vec<_> = page.iter().filter(|b| b.1[2] - b.1[0] > 10.0).collect();
        assert_eq!((wide[0].0, wide[1].0), (BLACK, RED), "page {i}: {wide:?}");
        let rows: Vec<_> = wide[..3].iter().map(|b| [b.1[1], b.1[3]]).collect();
        assert_close(&rows, &[[0.0, 4.0], [24.0, 34.0], [54.0, 58.0]]);
    }
}

#[test]
fn the_collapsed_border_starts_below_a_caption() {
    for (side, table_top, caption_top) in [("top", 20.0, 0.0), ("bottom", 0.0, 32.0)] {
        let (pages, pdf) = render(
            "<table><caption>c</caption><tr><td>a</td></tr></table>",
            &format!(
                "table {{ border: 6px solid }} \
                 caption {{ caption-side: {side}; height: 20px; line-height: 20px }}"
            ),
        );
        let (b, laid) = table(&pages[0]);
        assert_close(&[border_box(b)], &[[0.0, 0.0, 72.0, 52.0]]);
        let caption = laid.caption.as_deref().expect("a caption");
        assert_close(&[[border_box(caption)[1]]], &[[caption_top]]);
        let top = bands(&pdf)[0]
            .iter()
            .map(|b| b.1[1])
            .fold(f32::MAX, f32::min);
        let bottom = bands(&pdf)[0]
            .iter()
            .map(|b| b.1[3])
            .fold(f32::MIN, f32::max);
        assert_close(&[[top, bottom]], &[[table_top, table_top + 32.0]]);
    }
}

#[test]
fn an_empty_table_has_no_collapsed_border() {
    for rows in ["", "<tr></tr>"] {
        let (pages, pdf) = render(
            &format!("<table>{rows}</table><p>after</p>"),
            "table { border: 6px solid }",
        );
        assert_bands(&bands(&pdf)[0], &[]);
        let after = pages[0].boxes.last().expect("the paragraph");
        assert_close(&[[border_box(after)[1]]], &[[0.0]]);
    }
}
