//! The pages a document is laid out on: its `@page` rules, `--zoom` and smart shrinking.

use std::collections::HashMap;
use std::rc::Rc;

use crate::html::{Dom, NodeData, NodeId};
use crate::layout::{EdgeSizes, LaidOutBox, LaidOutContent, Page, PageSettings};
use crate::pdf::{DocumentSetup, DocumentValues};
use crate::style::{
    resolve_page_rule_variables, resolve_page_rules, ComputedStyle, ContentPart, CustomProperties,
    LengthPercentageOrAuto, PageRule, Position, PropertyDeclaration,
};

use super::check_deadline;
use super::error::EngineError;
use super::options::EngineOptions;
use super::overlays::{replace_tokens, HeaderFooterPlaceholders};

/// The setup the cover and the table of contents are written with: the first document's,
/// with the PDF's title for a title and no source.
pub(super) fn front_setup(
    first: &DocumentSetup,
    options: &EngineOptions,
    author: &[PageRule],
    root_properties: &CustomProperties,
) -> Rc<DocumentSetup> {
    let values = DocumentValues {
        title: first.values.doctitle.clone(),
        doctitle: first.values.doctitle.clone(),
        webpage: String::new(),
    };
    Rc::new(DocumentSetup {
        page_rules: page_rules_with_extra(
            options.extra_page_css.as_deref(),
            author,
            root_properties,
            &options.header_footer_html.placeholders,
            &values,
        ),
        values,
        settings: first.unshrunk,
        scale: options.output.scale,
        ..first.clone()
    })
}

/// `front`, the setup of the cover and the table of contents before smart shrinking, for pages
/// made `factor` times larger.
pub(super) fn shrunk_setup(front: &DocumentSetup, factor: f32) -> Rc<DocumentSetup> {
    Rc::new(DocumentSetup {
        settings: scaled_page_settings(&front.unshrunk, factor),
        scale: front.scale / factor,
        ..front.clone()
    })
}

/// Replace tokens in the strings of the margin boxes' `content`.
fn replace_in_margin_boxes(rules: &mut [PageRule], replacements: &[(&str, &str)]) {
    let boxes = rules
        .iter_mut()
        .flat_map(|rule| rule.margin_boxes.values_mut());
    for declaration in boxes.flatten() {
        let PropertyDeclaration::Content(Some(parts)) = declaration else {
            continue;
        };
        for part in parts {
            if let ContentPart::String(text) = part {
                *text = replace_tokens(text, replacements);
            }
        }
    }
}

/// Return the `@page` rules of `EngineOptions::extra_page_css` placed before the author's rules.
///
/// `var()` inside `@page` is resolved against the custom properties of the root element
/// (`:root`), since a page has no element of its own.
pub(super) fn page_rules_with_extra(
    extra_css: Option<&str>,
    author: &[PageRule],
    root_properties: &CustomProperties,
    placeholders: &HeaderFooterPlaceholders,
    values: &DocumentValues,
) -> Vec<PageRule> {
    let mut rules = extra_css
        .map(|css| crate::style::parse_stylesheet(css).page_rules)
        .unwrap_or_default();
    // The shared header and footer say what each document's are. The documents' own rules
    // are left as written.
    replace_in_margin_boxes(
        &mut rules,
        &[
            (&placeholders.title_token, &values.title),
            (&placeholders.doctitle_token, &values.doctitle),
            (&placeholders.webpage_token, &values.webpage),
        ],
    );
    rules.extend_from_slice(author);
    resolve_page_rule_variables(&rules, root_properties)
}

/// The least factor by which smart shrinking widens the page: WebKit's minimum shrink factor
/// for printing, which wkhtmltopdf uses.
const SMART_SHRINKING_MIN_FACTOR: f32 = 1.25;

/// The greatest factor by which smart shrinking widens the page: WebKit's maximum shrink factor
/// for printing.
const SMART_SHRINKING_MAX_FACTOR: f32 = 2.0;

/// The tolerance (px) used when deciding whether the content is wider than the page area, so that
/// a rounding error does not cost a second layout.
const SMART_SHRINKING_EPSILON: f32 = 0.01;

/// Lay `dom` out on pages with `paginate`, and return them with the factor the page and its
/// margins were made larger by: `1 / zoom` without `smart_shrinking`. `deadline` is checked
/// before each layout.
///
/// As in wkhtmltopdf, `--zoom` changes the size of the content and keeps the paper and the
/// margins: a page made `1 / zoom` times larger is drawn at `zoom` times the scale.
///
/// Smart shrinking lays the document out as wkhtmltopdf does (WebKit's printing): always on a
/// page at least 1.25 times wider, drawn smaller to keep the paper size, then once more on a
/// page as wide as its content when that is wider, at most twice as wide in all, whatever
/// `--zoom`. Content that is still wider, such as a box wider than the page area, is cut:
/// measuring again would shrink it on every pass.
pub(super) fn paginate_shrunk<E>(
    dom: &mut Dom,
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
    settings: &PageSettings,
    zoom: f32,
    smart_shrinking: bool,
    deadline: Option<std::time::Instant>,
    paginate: impl Fn(&mut Dom, &PageSettings) -> Vec<Page>,
) -> Result<(Vec<Page>, f32), EngineError<E>> {
    check_deadline(deadline)?;
    if !smart_shrinking {
        let factor = 1.0 / zoom;
        let pages = paginate(dom, &scaled_page_settings(settings, factor));
        return Ok((pages, factor));
    }
    let factor = SMART_SHRINKING_MIN_FACTOR / zoom;
    let larger = scaled_page_settings(settings, factor);
    let pages = paginate(dom, &larger);
    let right_edge = content_right_edge(dom, &pages, styles);
    let overflow = right_edge / larger.content_width();
    if overflow <= 1.0 || right_edge <= larger.content_width() + SMART_SHRINKING_EPSILON {
        return Ok((pages, factor));
    }
    // The first layout's pages are let go of before the second one is made, so the two are
    // never held at once.
    drop(pages);
    check_deadline(deadline)?;
    let factor = (SMART_SHRINKING_MIN_FACTOR * overflow).min(SMART_SHRINKING_MAX_FACTOR) / zoom;
    let pages = paginate(dom, &scaled_page_settings(settings, factor));
    Ok((pages, factor))
}

/// The right edge of the laid-out content furthest to the right on any page, relative to the
/// left edge of the page area: boxes, table cells, grid and flex items, the inline-blocks and
/// images of lines, and the text of lines, which can run past their box (`white-space: nowrap`,
/// an unbreakable word). What a box with `overflow` other than `visible` clips is not drawn
/// past it, so only that box counts. The root element's `overflow` applies to the viewport, and
/// so does the body's when the root's is `visible` (CSS Overflow 3, section 3.3): printing does
/// not clip the viewport. A fixed box does not count.
fn content_right_edge(
    dom: &Dom,
    pages: &[Page],
    styles: &HashMap<NodeId, Rc<ComputedStyle>>,
) -> f32 {
    fn walk(
        dom: &Dom,
        b: &LaidOutBox,
        styles: &HashMap<NodeId, Rc<ComputedStyle>>,
        edge: &mut f32,
    ) {
        let style = b.node.and_then(|node| styles.get(&node));
        // A fixed box is placed against each page, not in the flow, so it does not count, as in
        // wkhtmltopdf.
        if style.is_some_and(|style| style.position == Position::Fixed) {
            return;
        }
        let border_box = b.layout.border_box();
        if border_box.width > 0.0 {
            *edge = edge.max(border_box.x + border_box.width);
        }
        let applies_to_viewport = b
            .node
            .filter(|node| node.pseudo_element_of().is_none())
            .is_some_and(|node| match &dom.node(node).data {
                NodeData::Element { name, .. } if &*name.local == "html" => true,
                NodeData::Element { name, .. } if &*name.local == "body" => dom
                    .parent(node)
                    .and_then(|root| styles.get(&root))
                    .is_none_or(|root| !root.overflow.clips()),
                _ => false,
            });
        if style.is_some_and(|style| style.overflow.clips()) && !applies_to_viewport {
            return;
        }
        match &b.content {
            LaidOutContent::Blocks(children) | LaidOutContent::Flex(children) => {
                for child in children {
                    walk(dom, child, styles, edge);
                }
            }
            LaidOutContent::Grid(grid) => {
                for item in grid.rows.iter().flat_map(|row| &row.items) {
                    walk(dom, item, styles, edge);
                }
            }
            LaidOutContent::Table(table) => {
                if let Some(caption) = &table.caption {
                    walk(dom, caption, styles, edge);
                }
                for row in &table.rows {
                    for cell in &row.cells {
                        walk(dom, cell, styles, edge);
                    }
                }
            }
            LaidOutContent::Inline(lines) => {
                for line in lines {
                    for run in &line.runs {
                        *edge = edge.max(line.rect.x + run.x_offset + run.width);
                    }
                    for atomic in &line.atomics {
                        walk(dom, &atomic.content, styles, edge);
                    }
                }
            }
            LaidOutContent::Image(_) => {}
        }
    }

    let mut edge = 0.0;
    for page in pages {
        for b in &page.boxes {
            walk(dom, b, styles, &mut edge);
        }
    }
    edge
}

/// `settings` with the page and its margins `factor` times larger, so that drawn at `1 / factor`
/// of the scale the page keeps its paper size.
pub(super) fn scaled_page_settings(settings: &PageSettings, factor: f32) -> PageSettings {
    let mut scaled = *settings;
    scaled.size.width *= factor;
    scaled.size.height *= factor;
    scaled.margin = EdgeSizes {
        top: settings.margin.top * factor,
        right: settings.margin.right * factor,
        bottom: settings.margin.bottom * factor,
        left: settings.margin.left * factor,
    };
    scaled
}

/// Return the `PageSettings` with the `size`/`margin` declarations of the `@page` rules
/// (unconditional `@page{}` rules only) applied to `base` (the CLI options or the defaults).
/// `:first`/`:left`/`:right` are used only to vary the margin boxes (the header/footer
/// content), so only the unconditional rules matter here (the `size_px`/`margin_*` that
/// `resolve_page_rules` returns are unaffected by either value of `is_first`/`is_left`).
pub(super) fn apply_page_rule_settings_override(
    base: PageSettings,
    page_rules: &[PageRule],
) -> PageSettings {
    let resolved = resolve_page_rules(page_rules, false, false);
    let mut settings = base;
    if let Some((width, height)) = resolved.size_px {
        settings.size.width = width;
        settings.size.height = height;
    }
    let resolve_edge = |value: Option<LengthPercentageOrAuto>, base: f32, basis: f32| match value {
        None | Some(LengthPercentageOrAuto::Auto) => base,
        Some(LengthPercentageOrAuto::LengthPercentage(lp)) => match lp {
            crate::style::LengthPercentage::Length(px) => px,
            crate::style::LengthPercentage::Percentage(p) => basis * p,
            crate::style::LengthPercentage::Calc { px, percent } => px + basis * percent,
        },
    };
    settings.margin.top = resolve_edge(
        resolved.margin_top,
        settings.margin.top,
        settings.size.height,
    );
    settings.margin.bottom = resolve_edge(
        resolved.margin_bottom,
        settings.margin.bottom,
        settings.size.height,
    );
    settings.margin.left = resolve_edge(
        resolved.margin_left,
        settings.margin.left,
        settings.size.width,
    );
    settings.margin.right = resolve_edge(
        resolved.margin_right,
        settings.margin.right,
        settings.size.width,
    );
    settings
}
