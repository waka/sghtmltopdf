//! A reader of the PDFs this crate writes, enough to check what is on each page.

#![allow(dead_code)]

use std::collections::HashMap;
use std::path::PathBuf;

/// A file of `tests/fonts`; `font("")` is the directory.
pub fn font(name: &str) -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fonts")).join(name)
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|p| p + from)
}

/// One char per byte, so that offsets are the same as in the bytes.
fn latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

/// The object numbers of the references (`12 0 R`) at the start of `text`, which is either
/// one reference or an array of them.
fn refs(text: &str) -> Vec<u32> {
    let text = text.trim_start();
    let list = match text.strip_prefix('[') {
        Some(rest) => &rest[..rest.find(']').unwrap()],
        None => &text[..text.find('R').map_or(0, |end| end + 1)],
    };
    let tokens: Vec<&str> = list.split_whitespace().collect();
    tokens
        .chunks(3)
        .filter(|c| c.len() == 3 && c[2] == "R")
        .filter_map(|c| c[0].parse().ok())
        .collect()
}

/// What follows `key` in a dictionary.
fn after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(at) = text[from..].find(key) {
        let rest = &text[from + at + key.len()..];
        // `/Font` is not `/FontDescriptor`.
        if !rest.starts_with(|c: char| c.is_ascii_alphanumeric()) {
            return Some(rest.trim_start());
        }
        from += at + key.len();
    }
    None
}

/// The width and height of the rectangle (`[0 0 width height]`) at the start of `text`.
fn rect_size(text: &str) -> (f32, f32) {
    let numbers: Vec<f32> = text[1..text.find(']').unwrap()]
        .split_whitespace()
        .map(|n| n.parse().unwrap())
        .collect();
    (numbers[2], numbers[3])
}

/// The `name ref` pairs of the dictionary under `key`.
fn named_refs(text: &str, key: &str) -> HashMap<String, u32> {
    let Some(dict) = after(text, key).and_then(|rest| rest.strip_prefix("<<")) else {
        return HashMap::new();
    };
    let tokens: Vec<&str> = dict[..dict.find(">>").unwrap()]
        .split_whitespace()
        .collect();
    tokens
        .chunks(4)
        .filter(|c| c.len() == 4 && c[3] == "R")
        .map(|c| (c[0][1..].to_owned(), c[1].parse().unwrap()))
        .collect()
}

enum Token {
    Name(String),
    Text(Vec<u8>),
    Operator(String),
    Other,
}

fn tokens(content: &[u8]) -> Vec<Token> {
    let mut out = Vec::new();
    let mut i = 0;
    let is_regular = |b: u8| !b.is_ascii_whitespace() && !b"()<>[]/".contains(&b);
    while i < content.len() {
        match content[i] {
            b'(' => {
                let mut text = Vec::new();
                let mut depth = 1;
                i += 1;
                while i < content.len() {
                    match content[i] {
                        b'\\' => {
                            i += 1;
                            match content[i] {
                                b'n' => text.push(b'\n'),
                                b'r' => text.push(b'\r'),
                                b't' => text.push(b'\t'),
                                b'b' => text.push(8),
                                b'f' => text.push(12),
                                d @ b'0'..=b'7' => {
                                    let mut value = u32::from(d - b'0');
                                    for _ in 0..2 {
                                        match content.get(i + 1) {
                                            Some(&d @ b'0'..=b'7') => {
                                                value = value * 8 + u32::from(d - b'0');
                                                i += 1;
                                            }
                                            _ => break,
                                        }
                                    }
                                    text.push(value as u8);
                                }
                                other => text.push(other),
                            }
                        }
                        b'(' => {
                            depth += 1;
                            text.push(b'(');
                        }
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                            text.push(b')');
                        }
                        other => text.push(other),
                    }
                    i += 1;
                }
                i += 1;
                out.push(Token::Text(text));
            }
            b'<' if content.get(i + 1) == Some(&b'<') => i += 2,
            b'>' if content.get(i + 1) == Some(&b'>') => i += 2,
            b'<' => {
                let end = find(content, b">", i).unwrap();
                let digits: Vec<u8> = content[i + 1..end]
                    .iter()
                    .filter_map(|&b| (b as char).to_digit(16).map(|d| d as u8))
                    .collect();
                out.push(Token::Text(
                    digits
                        .chunks(2)
                        .map(|d| d[0] * 16 + d.get(1).unwrap_or(&0))
                        .collect(),
                ));
                i = end + 1;
            }
            b'/' => {
                let start = i + 1;
                i = start;
                while i < content.len() && is_regular(content[i]) {
                    i += 1;
                }
                out.push(Token::Name(latin1(&content[start..i])));
            }
            b if is_regular(b) => {
                let start = i;
                while i < content.len() && is_regular(content[i]) {
                    i += 1;
                }
                let word = latin1(&content[start..i]);
                if word.parse::<f32>().is_ok() {
                    out.push(Token::Other);
                } else {
                    out.push(Token::Operator(word));
                }
            }
            _ => i += 1,
        }
    }
    out
}

/// The `bfchar` pairs of a `/ToUnicode` CMap.
fn cmap(stream: &[u8]) -> HashMap<u32, String> {
    let mut map = HashMap::new();
    let text = latin1(stream);
    for block in text.split("beginbfchar").skip(1) {
        let block = &block[..block.find("endbfchar").unwrap()];
        let mut values = block
            .split('<')
            .skip(1)
            .map(|v| v[..v.find('>').unwrap()].to_owned());
        while let (Some(code), Some(unicode)) = (values.next(), values.next()) {
            let units: Vec<u16> = (0..unicode.len())
                .step_by(4)
                .map(|i| u16::from_str_radix(&unicode[i..i + 4], 16).unwrap())
                .collect();
            map.insert(
                u32::from_str_radix(&code, 16).unwrap(),
                String::from_utf16_lossy(&units),
            );
        }
    }
    map
}

/// What a page and the forms it draws put on paper.
#[derive(Default)]
struct Drawn {
    images: Vec<u32>,
    text: String,
    fonts: Vec<String>,
    forms: Vec<Vec<u8>>,
}

pub struct Pdf {
    bytes: Vec<u8>,
    objects: HashMap<u32, Vec<u8>>,
    pages: Vec<u32>,
}

impl Pdf {
    pub fn parse(bytes: &[u8]) -> Self {
        assert!(bytes.starts_with(b"%PDF-"));
        let mut objects = HashMap::new();
        let mut at = 0;
        while let Some(end) = find(bytes, b" 0 obj", at) {
            let start = bytes[..end]
                .iter()
                .rposition(|b| !b.is_ascii_digit())
                .map_or(0, |p| p + 1);
            let close = find(bytes, b"endobj", end).unwrap_or(bytes.len());
            if let Ok(number) = latin1(&bytes[start..end]).parse() {
                objects.insert(number, bytes[end + 6..close].to_vec());
            }
            at = close;
        }
        let mut pdf = Self {
            bytes: bytes.to_vec(),
            objects,
            pages: Vec::new(),
        };
        let tree = pdf
            .objects
            .keys()
            .map(|&n| pdf.text(n))
            .find(|t| t.contains("/Type /Pages"))
            .expect("a page tree");
        pdf.pages = refs(after(&tree, "/Kids").unwrap());
        pdf
    }

    /// An object's dictionary, without its stream.
    fn text(&self, number: u32) -> String {
        let object = &self.objects[&number];
        let end = find(object, b"stream\n", 0).unwrap_or(object.len());
        latin1(&object[..end])
    }

    fn stream(&self, number: u32) -> Vec<u8> {
        let object = &self.objects[&number];
        let start = find(object, b"stream\n", 0).expect("a stream") + 7;
        let length: usize = after(&self.text(number), "/Length")
            .and_then(|rest| rest.split_whitespace().next()?.parse().ok())
            .expect("a length");
        let raw = &object[start..start + length];
        if !self.text(number).contains("/FlateDecode") {
            return raw.to_vec();
        }
        let mut out = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(raw), &mut out).unwrap();
        out
    }

    pub fn contains(&self, needle: &str) -> bool {
        find(&self.bytes, needle.as_bytes(), 0).is_some()
    }

    pub fn count(&self, needle: &str) -> usize {
        self.bytes
            .windows(needle.len())
            .filter(|w| *w == needle.as_bytes())
            .count()
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// In pt.
    pub fn page_size(&self, page: usize) -> (f32, f32) {
        let text = self.text(self.pages[page]);
        rect_size(after(&text, "/MediaBox").expect("a media box"))
    }

    /// The scale the page's content starts with, from CSS px to pt.
    pub fn page_scale(&self, page: usize) -> f32 {
        let text = self.text(self.pages[page]);
        let content = self.stream(refs(after(&text, "/Contents").expect("page contents"))[0]);
        let content = latin1(&content);
        content.split_whitespace().next().unwrap().parse().unwrap()
    }

    /// Where the page's own content puts what it draws: its transforms and text positions.
    pub fn page_placements(&self, page: usize) -> Vec<String> {
        let text = self.text(self.pages[page]);
        refs(after(&text, "/Contents").expect("page contents"))
            .into_iter()
            .flat_map(|content| {
                latin1(&self.stream(content))
                    .lines()
                    .filter(|line| line.ends_with(" cm") || line.ends_with(" Tm"))
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The width and height of the `/BBox` of the only form of the page, in its own units.
    pub fn form_size(&self, page: usize) -> (f32, f32) {
        let text = self.text(self.pages[page]);
        let forms: Vec<String> = named_refs(&text, "/XObject")
            .into_values()
            .map(|number| self.text(number))
            .filter(|text| text.contains("/Subtype /Form"))
            .collect();
        assert_eq!(forms.len(), 1, "the forms of the page");
        rect_size(after(&forms[0], "/BBox").expect("a bounding box"))
    }

    /// The `/Rect` of each link of the page.
    pub fn link_rects(&self, page: usize) -> Vec<String> {
        let text = self.text(self.pages[page]);
        refs(after(&text, "/Annots").unwrap_or_default())
            .into_iter()
            .map(|link| {
                let text = self.text(link);
                let rect = after(&text, "/Rect").expect("a rectangle");
                rect[..=rect.find(']').unwrap()].to_owned()
            })
            .collect()
    }

    fn base_font(&self, font: u32) -> String {
        let text = self.text(font);
        let name = after(&text, "/BaseFont").expect("a base font");
        let name = name[1..].split_whitespace().next().unwrap();
        name.split_once('+')
            .map_or(name, |(_, name)| name)
            .to_owned()
    }

    fn draw(&self, content: &[u8], resources: &str, drawn: &mut Drawn) {
        let fonts = named_refs(resources, "/Font");
        let xobjects = named_refs(resources, "/XObject");
        let mut font = None;
        let mut name = String::new();
        let mut strings = Vec::new();
        for token in tokens(content) {
            match token {
                Token::Name(n) => name = n,
                Token::Text(t) => strings.push(t),
                Token::Other => {}
                Token::Operator(operator) => {
                    match operator.as_str() {
                        "Tf" => font = Some(fonts[&name]),
                        "Tj" | "TJ" => {
                            let font = font.expect("a font is selected");
                            let to_unicode = refs(after(&self.text(font), "/ToUnicode").unwrap());
                            let map = cmap(&self.stream(to_unicode[0]));
                            for code in strings.iter().flat_map(|s| s.chunks(2)) {
                                let code = code.iter().fold(0, |n, &b| n * 256 + u32::from(b));
                                drawn
                                    .text
                                    .push_str(map.get(&code).map_or("\u{fffd}", |t| t));
                            }
                            drawn.fonts.push(self.base_font(font));
                        }
                        "Do" => {
                            let number = xobjects[&name];
                            let text = self.text(number);
                            if text.contains("/Subtype /Image") {
                                drawn.images.push(number);
                            }
                            if text.contains("/Subtype /Form") {
                                let content = self.stream(number);
                                drawn.forms.push(content.clone());
                                // A form is itself an `/XObject`.
                                let resources = after(&text, "/Resources").unwrap_or_default();
                                self.draw(&content, resources, drawn);
                            }
                        }
                        _ => {}
                    }
                    strings.clear();
                }
            }
        }
    }

    fn drawn(&self, page: usize) -> Drawn {
        let text = self.text(self.pages[page]);
        let mut drawn = Drawn::default();
        for content in refs(after(&text, "/Contents").expect("page contents")) {
            self.draw(&self.stream(content), &text, &mut drawn);
        }
        drawn
    }

    /// The text of each page, without white space.
    pub fn page_texts(&self) -> Vec<String> {
        (0..self.page_count())
            .map(|page| self.drawn(page).text.split_whitespace().collect::<String>())
            .collect()
    }

    /// The fonts the page's text is drawn with, by name.
    pub fn page_fonts(&self, page: usize) -> Vec<String> {
        let mut fonts = self.drawn(page).fonts;
        fonts.sort();
        fonts.dedup();
        fonts
    }

    /// The object numbers of the image XObjects the page draws.
    pub fn page_images(&self, page: usize) -> Vec<u32> {
        self.drawn(page).images
    }

    /// The operators of the page's content, then those of each form it draws.
    pub fn page_operators(&self, page: usize) -> Vec<String> {
        let text = self.text(self.pages[page]);
        refs(after(&text, "/Contents").expect("page contents"))
            .into_iter()
            .map(|content| self.stream(content))
            .chain(self.page_forms(page))
            .flat_map(|content| tokens(&content))
            .filter_map(|token| match token {
                Token::Operator(operator) => Some(operator),
                _ => None,
            })
            .collect()
    }

    /// The fills (`f`), strokes (`S`) and texts (`Tj` or `TJ`) of the page's own content, each
    /// with the name of the `ExtGState` it is drawn with (empty when there is none).
    pub fn page_paints(&self, page: usize) -> Vec<(String, String)> {
        let text = self.text(self.pages[page]);
        let mut paints = Vec::new();
        let (mut state, mut saved, mut name) = (String::new(), Vec::new(), String::new());
        for token in refs(after(&text, "/Contents").expect("page contents"))
            .into_iter()
            .flat_map(|content| tokens(&self.stream(content)))
        {
            match token {
                Token::Name(token) => name = token,
                Token::Operator(operator) => match operator.as_str() {
                    "q" => saved.push(state.clone()),
                    "Q" => state = saved.pop().expect("a saved state"),
                    "gs" => state = name.clone(),
                    "f" | "S" | "Tj" | "TJ" => paints.push((operator, state.clone())),
                    _ => {}
                },
                _ => {}
            }
        }
        paints
    }

    /// The operators of the page's own content, without those of the forms it draws.
    pub fn page_operators_outside_forms(&self, page: usize) -> Vec<String> {
        let text = self.text(self.pages[page]);
        refs(after(&text, "/Contents").expect("page contents"))
            .into_iter()
            .flat_map(|content| tokens(&self.stream(content)))
            .filter_map(|token| match token {
                Token::Operator(operator) => Some(operator),
                _ => None,
            })
            .collect()
    }

    /// The content of the form XObjects the page draws, such as its SVG images.
    pub fn page_forms(&self, page: usize) -> Vec<Vec<u8>> {
        self.drawn(page).forms
    }

    /// For each opacity group of the PDF, how many XObjects its form lists.
    pub fn forms_listed_by_opacity_groups(&self) -> Vec<usize> {
        let mut listed: Vec<usize> = self
            .objects
            .keys()
            .map(|&n| self.text(n))
            .filter(|text| text.contains("/S /Transparency"))
            .map(|text| named_refs(after(&text, "/Resources").unwrap(), "/XObject").len())
            .collect();
        listed.sort();
        listed
    }

    /// The names of the embedded fonts, once for each time one is embedded.
    pub fn embedded_fonts(&self) -> Vec<String> {
        let mut fonts: Vec<String> = self
            .objects
            .keys()
            .filter(|&&n| self.text(n).contains("/Subtype /Type0"))
            .map(|&n| self.base_font(n))
            .collect();
        fonts.sort();
        fonts
    }

    fn page_index(&self, number: u32) -> usize {
        self.pages
            .iter()
            .position(|&p| p == number)
            .expect("a page")
    }

    /// For each link of the page, the page its named destination is on, or `None` if the
    /// PDF has no destination of that name.
    pub fn link_target_pages(&self, page: usize) -> Vec<Option<usize>> {
        let text = self.text(self.pages[page]);
        let annotations = after(&text, "/Annots").map(refs).unwrap_or_default();
        annotations
            .into_iter()
            .map(|annotation| {
                let text = self.text(annotation);
                let name = after(&text, "/Dest").expect("an internal link");
                let name = name.split_whitespace().next().unwrap();
                let definition = format!("{name} [");
                self.objects.keys().find_map(|&n| {
                    let text = self.text(n);
                    let target = &text[text.find(&definition)? + definition.len()..];
                    let number = target.split_whitespace().next()?.parse().ok()?;
                    Some(self.page_index(number))
                })
            })
            .collect()
    }

    /// The outline items in outline order, as title, depth and page.
    pub fn outline(&self) -> Vec<(String, usize, usize)> {
        let root = self
            .objects
            .keys()
            .copied()
            .find(|&n| self.text(n).contains("/Type /Outlines"))
            .expect("an outline");
        let mut items = Vec::new();
        self.walk_outline(root, 0, &mut items);
        items
    }

    fn walk_outline(&self, parent: u32, depth: usize, items: &mut Vec<(String, usize, usize)>) {
        let first = after(&self.text(parent), "/First").map(refs);
        let mut current = first.and_then(|r| r.first().copied());
        while let Some(number) = current {
            let text = self.text(number);
            let title = after(&text, "/Title").expect("a title");
            let title = title[1..title.find(')').unwrap()].to_owned();
            // `[12 0 R /XYZ …]`
            let destination = &after(&text, "/Dest").expect("a destination")[1..];
            let target = refs(&destination[..=destination.find('R').unwrap()]);
            items.push((title, depth, self.page_index(target[0])));
            self.walk_outline(number, depth + 1, items);
            current = after(&text, "/Next").and_then(|r| refs(r).first().copied());
        }
    }
}
