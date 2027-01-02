# CHANGELOG

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

<!-- New entries go in changelog.d/ as one file per change, not here (see changelog.d/README.md).
     `cargo xtask changelog release <version>` moves them into this file when releasing. -->

## 0.8.2 - 2027-01-02

### Added

- `@font-face` declared in header or footer HTML is now loaded (#196).
  The footer's own fonts, including `data:` URIs and web fonts from a `<link>` stylesheet, used
  to be ignored, so it fell back to a document font. The faces are registered once, before the
  first page, and one the body already declares is not loaded again. A face of the body's family
  still loses to the body's own.
- An opt-in strict mode for the Ruby `sghtmltopdf_stylesheet_link_tag` helper (#203). With `config.raise_on_missing_stylesheet = true`, or `strict: true` on one call, a stylesheet that cannot be found raises `Sghtmltopdf::MissingStylesheetError` instead of being skipped. `strict: false` turns it off for one call.
- `--enable-smart-shrinking` (`enable_smart_shrinking: true` in the Ruby gem, `?enable-smart-shrinking` on the server, `EngineOptions::smart_shrinking`) lays the page out wider and draws it smaller, as wkhtmltopdf's smart shrinking does (#209): always at least 1.25 times wider, and as wide as the content when that is wider, at most twice as wide. Content wider than the page area is then no longer cut, up to that limit. As in wkhtmltopdf, the cover, the table of contents and the header and footer HTML are each shrunk on their own, and text headers and footers are not shrunk. Nor are `@page` margin boxes and the header and footer lines. Off by default, and not available with `--streaming`.
- `sghtmltopdf_asset_src` returns what to write in a `url()` or a `src` for an asset, for a `style`
  attribute or a `<style>` in a template: a path the engine may read (or a `data:` URI) for a PDF,
  and a URL the browser can request under `show_as_html`.

### Changed

- Header and footer HTML now follows `--allow-remote-assets` (#196).
  A remote `<img>` or `<link rel="stylesheet">` in a header or footer used to be refused even with
  the option on. With it on, those are now fetched like the ones in the body; without it they are
  still refused, and local files are still never read there.
- `--disable-smart-shrinking` is accepted (#209). It turns off an earlier `--enable-smart-shrinking`, as in wkhtmltopdf, and otherwise changes nothing, since nothing is shrunk by default. It was refused as an unsupported WebKit option.
- `--dpi` (`dpi:` in the Ruby gem, `?dpi` on the server) changes neither the layout nor the paper, as in wkhtmltopdf (#215). It is still accepted, so wkhtmltopdf command lines and wicked_pdf configs keep working. It read a CSS px at the given dpi, so a config with `dpi: 300` for image quality drew its content and its paper at about 0.32 times the size.
- `--zoom` (`zoom:` in the Ruby gem, `?zoom` on the server, `PdfOutputOptions::zoom`) keeps the paper size and the margins, as in wkhtmltopdf (#215). Only the content is zoomed: the page is laid out `1 / zoom` times larger and drawn at `zoom` times the scale, so more fits on a line when zoomed out. The cover, the table of contents and the header and footer HTML are zoomed too; text headers and footers, `@page` margin boxes and the header and footer lines keep their size. The paper and the margins were scaled with the content.

### Deprecated

- `PdfOutputOptions::scale_from_dpi_and_zoom` (#215). Its `zoom` scales the paper and the margins too: set `PdfOutputOptions::zoom` to zoom the content and keep the paper. To read a CSS px at another dpi, set `scale` to `72.0 / dpi`.

### Removed

- The criterion benchmarks (`phases`, `end_to_end`, `scale`) and the `heap_profile` example are gone, together with the `criterion` and `dhat` dev-dependencies, which pulled in about fifty crates that no release build uses. The `metrics` bench, which CI gates on, covers the same engine, scale and CLI cases, and `phase_bench` still gives the per-stage breakdown. This changes nothing in the published crate, the gem or the Docker image.

### Fixed

- `--header-html` and `--footer-html` are now drawn on the pages of the table of contents (`--toc`)
  too, with those pages' numbers (#173). Before, only margin boxes such as `--footer-center` were.
- A box's bottom margin no longer decides whether it fits on the page (#187). A 150px block with `margin-bottom: 20px` and `break-inside: avoid` below a 900px block on Letter moved to the next page because 1050px plus the margin passed the page; the margin is truncated at the break, so the block now stays, as in Chrome. The same holds when the box is the last of a `break-after: avoid` or `break-before: avoid` pair: the pair stays together on the page when the box's border box fits. A box whose border box does not fit still moves.
- The entries of the table of contents (`--toc`) link to their headings again (#202). Each link named a destination with a doubled prefix (`a_a_<id>` instead of `a_<id>`), so clicking an entry did nothing. In the library API, `TocHeading::anchor` is now the heading's `id` (or `__sgtoc_N`) instead of the destination name, so a custom `TocSettings::build_html` links with `href="#<anchor>"` and must escape the value for HTML. A link whose `href` has a non-ASCII character across its 11th byte, such as `href="#はじめに"`, no longer crashes the conversion.
- The Ruby `sghtmltopdf_stylesheet_link_tag` helper logs a warning to `Rails.logger` for each stylesheet it cannot find (#203). It skipped them without a word, so a broken asset lookup shipped unstyled PDFs with nothing in the log. A missing stylesheet is still skipped and the PDF still renders.
- Links to ids that differ only in characters outside `A-Z`, `a-z`, `0-9`, `-` and `_` now each
  reach their own element (#207). Such characters were all replaced with `_` in the named destination,
  so for example two Japanese ids of the same length, or `sec 3` and `sec_3`, shared one, and links
  and table of contents entries for the second jumped to the first. The destination name now keeps
  the id as it is, so the names in the PDF change for ids with such characters.
- `--load-media-error-handling abort` now also stops on a stylesheet that fails to load in header or
  footer HTML (#211). Only a failed image did; a failed `<link>` logged a warning and the PDF was
  written without its styles.
- Content that overflows a box with a fixed `height` now goes on to the next pages, as in browsers and wkhtmltopdf (#216).
  A box that fit on the page was placed there with all its content, so what reached past the bottom of the page was lost: `<body style="height: 50px">` rendered only the first page of a document.
  The background and borders still end at the declared height, `overflow: hidden` still clips, and what follows the box comes after the overflow.
- A table's `<thead>` is no longer left alone on a page when the first body row has a `rowspan` cell taller than a page (#223). The table moved to the next page, and the page broke again between the head and that row; the head now stays with the row.
- `opacity` in the header or footer HTML no longer panics (#227). A block, an inline block, an image or
  a table cell there with an `opacity` below 1 stopped the conversion and no PDF was written; it is
  now drawn.
- `--load-media-error-handling abort` now also stops on a body stylesheet that fails to load under
  `--streaming`, and in both modes on an `@font-face` with no usable `src`, in the body or in header
  or footer HTML (#230). They only logged a warning and the PDF was written without them. An
  `@font-face` whose first `src` fails but a later one loads still does not stop the conversion.
- Content that overflows a fixed-height box inside a table cell, a grid item or a flex item beside others now goes on to the next pages, as it already did for such a box outside them (#231).
  The row or flex line stays whole on its page, the rows below it come after the overflow, and `overflow: hidden` still clips.
- When a `rowspan` cell is taller than the rows it covers, the rows now share the missing height as in Chrome instead of equally (#235). Rows without a `height` (on the row or its cells) grow first, in proportion to their content, and rows that all have one grow in proportion to how tall they are. A row holding nothing but the `rowspan` cell no longer takes a share when another row has content. Existing tables with such cells can come out with different row heights.
- `height` on a table row, in CSS or as the `<tr height>` attribute, is no longer ignored (#235). It is the least the row can be, as CSS 2.1 section 17.5.3 says and browsers do: cells that need more room still make the row taller. A row without cells, such as a `<tr height="50"></tr>` spacer, takes its height too. A percentage is still treated as `auto`.
  An empty `<tr>` at the start of a table that spans pages no longer makes the whole table disappear, and one at the end no longer loses the content after the table.
- `border-radius` accepts percentages, and radii too large for the box are scaled down together, as in browsers (CSS Backgrounds 3, section 5.5). `border-radius: 50%` was ignored and drew a square. A pill, `border-radius: 9999px` (Tailwind's `rounded-full`), drew an ellipse unless the box was square, because each radius was clamped to half its side on its own. Now one factor scales every radius, so the ends of a wide, short box are semicircles. A percentage resolves against the border box (horizontal radii against its width, vertical against its height) when the box is drawn.
- A caption with `caption-side: bottom` that does not fit below the last row of its table moves to the
  next page, instead of being lost past the foot of the page.
- A `--cover` page now draws its backgrounds and borders, in batch and streaming mode. Its pages were written without their own style map, so only their text was drawn: the borders of a table, and the background and border of a box, were missing from the cover while the same HTML as the document had them.
- A float right after a forced page break, such as `break-after: page` on the block before it, now starts at the top of the new page. It kept the offset it had on the page before the break, so it was painted that far down the new page, over the text below it, while the lines beside it wrapped around the empty space at the top.
- A grid no longer runs past the bottom of the page, where its content was lost without a warning, in three cases.
  The row below a row of empty items did not move to the next page when it did not fit.
  Nor did rows joined by a `grid-row: span` item when the first of them fit but all of them did not, and nor did a grid of several rows in a table row taller than a page.
- An internal link whose fragment is percent-encoded, such as `href="#%E3%81%AF"` for `id="は"`,
  now reaches its element. Markdown converters write links to non-ASCII headings this way, and the
  link did nothing. As in the HTML Standard, an element whose `id` is the fragment as written still
  wins over the decoded one.
- The Ruby extension builds on Ruby 4.1. magnus 0.8 did not compile against the 4.1 headers, so it is updated to 0.9. The gemspec also declares `rb_sys`, so the gem can be installed from git with Bundler. The precompiled gems do not bundle an extension for 4.1 yet.
- The HTTP server keeps its workers when a conversion panics. Each panic ended a worker thread for good, so after as many of them as there are workers the server accepted requests but never answered. Such a request now gets a `500` with the message, and the worker goes on with the next one.
- `show_as_html` now shows the images and fonts that `sghtmltopdf_image_tag` and
  `sghtmltopdf_stylesheet_link_tag` reference. They pointed at file paths, which only the engine
  can read, so the browser showed none of them. Under `show_as_html` they now point at the URLs the
  application serves the files from, and embed the files it serves from none.
- `opacity` and `transform` now apply to the whole of an element that is split across pages. An element without a background or borders lost them once it crossed a page, and one with them faded or moved only its background and borders while its text stayed as it was. Each page's part is transformed around its own origin, as in Chrome.
  A table row taller than a page that starts where the page before it is full no longer leaves a blank page at the end, and a cell with `opacity` in such a row is no longer drawn twice.
- With `--streaming`, an element right under `<body>` that has no background and no border is now
  drawn with its own `opacity`, `transform`, `overflow`, `box-shadow`, `outline`, `visibility` and
  `object-fit`, and the borders of a table there with `border-collapse: collapse` are collapsed. They
  were ignored there without a warning.
- A table cell's `height` is now a minimum, as CSS 2.1 section 17.5.3 says and browsers do. A cell whose content needed more room was cut to its `height`, so the next row started over it: a cell with 8px of padding, a 16px line and `height: 0`, or `box-sizing: border-box` and `height: 16px`, made a 16px row instead of a 32px one. A shorter cell with `vertical-align: middle` or `bottom` in a taller row is now aligned by the height of its content, so its last line no longer runs past the bottom of the row.
- A cell's `width` now sizes its column under `table-layout: auto`, as in browsers (CSS Tables 3
  section 3.9.3). It used to be ignored there, so a `width: 30%` header or a `width: 100px` cell
  got a share of the table in proportion to its text instead. A length becomes the column's
  natural width, and the column's other cells without a `width` do not widen it. A percentage
  asks for that share of the table, and extra width goes first to the columns without a `width`.
- `sghtmltopdf_image_tag`, `sghtmltopdf_stylesheet_link_tag` and `sghtmltopdf_asset_path` find
  the files in `public/` of an application mounted under `relative_url_root`. They looked for
  `public/<relative_url_root>/logo.png`, so the image tag fell back to a URL the engine cannot read
  and the stylesheet was left out.
- `sghtmltopdf_image_tag` and `sghtmltopdf_stylesheet_link_tag` embed a file the engine may not
  read under the options given to `render pdf:` (`allow_path`, `disable_local_file_access`,
  `base_url`), not only under the global configuration. A per-action
  `disable_local_file_access: true` left the image out of the PDF.

### Security

- The HTTP server uses `tiny_http` 0.12.2, which fixes RUSTSEC-2026-0730: a request whose `Transfer-Encoding` was not `chunked` was still read as chunked, so a request could be smuggled past a proxy in front of the server. The update also covers RUSTSEC-2026-0729 (header injection through CR and LF), which did not affect the server: the values of its response headers are fixed.

## 0.8.1 - 2026-12-06

### Added

- The HTTP server accepts a `multipart/form-data` request on `POST /pdf`, so a document can be sent together with the style sheets, images and fonts it refers to, without inlining them or opening local file access. The form follows Gotenberg's: every file is a part named `files` (the folder part of its name is dropped, so the HTML refers to `logo.png`, not `assets/logo.png`), the file named `index.html` is the document, and `header.html`, `footer.html` and `cover.html` are the page header, footer and cover (`--header-html`, `--footer-html`, `--cover`), and `user-style-sheet.css` is the user-origin style sheet (`--user-style-sheet`: stronger than the built-in styles, weaker than the document's own CSS). A part without a file name is an option, with the name and the allow list of the query keys; the query still works beside it, and `?stream=1` too. The files are written into a directory made for the request, which is the base directory and the only place the request may read, plus the server's `--allow-path` directories when local file access is enabled (`../` and absolute paths are refused as on the CLI), and it is removed when the request ends. A file name that is empty, `..`, a Windows device name or contains `<>:"|?*`, a name sent twice (also differing only in case), a file outside a part named `files` and a missing or empty `index.html` are `400`, and a `multipart/*` type other than `form-data` is `415`. When the server cannot store the files (no writable temporary directory, no space left), the response is `500` and the reason is written to standard error. `--max-body-size` applies to the whole request, so raise it when sending images or fonts. A body with another `Content-Type` is still the HTML itself. ZIP archives are not accepted yet.

### Changed

- The official Docker image is now based on Debian 13 (`debian:trixie-slim`) instead of Debian 12
  (bookworm) (#170). The bundled fonts are unchanged. If you build your own image on top of it, install
  packages from the trixie repositories.
- A table without a `width` is now as wide as its content needs, up to the width of its containing block, instead of always filling it (#184, CSS 2.1 §17.5.2.2). This is how browsers lay it out, and it lets `margin-left: auto` right-align the table and `margin: 0 auto` centre it. Existing documents whose tables have no width and used to fill the page now come out narrower: add `width: 100%` to the table to keep the old look. `table-layout: fixed` and tables with a percentage `<col>` width still fill the containing block.
- The HTTP server writes its own failures to standard error: a `500` or a `504` (a render failure, a conversion over `--timeout`, a request that waited in the queue longer than `--timeout`) is one line, `error: <status> <message>`, where the message is the text the client got folded onto a single line, so a request cannot forge a line of the log. Before, a failed request answered the client and left nothing for the operator. A `4xx` is the client's doing and a `503` for a full queue is load shedding, so neither is logged.

### Fixed

- Text in `display: table-cell`, `table-row` and `table-caption` elements outside any table is no
  longer silently dropped (#178). Consecutive ones are wrapped in an anonymous table, as CSS 2.1
  §17.2.1 describes, so neighbouring cells sit side by side. This also draws the rows of a `<table>`
  styled `display: block`, which were dropped too.
- Table cells now have the browsers' default `padding: 1px` on `td` and `th` (HTML Standard, Rendering, 15.3.8). Text no longer touches the cell borders and rows are as tall as in browsers when the page sets no padding itself (#183). `cellpadding` and author CSS still override it.
- A line can now break after a hyphen or a dash, as in Chrome, so a hyphenated code such as
  `PB-GL-0050` wraps as `PB-`/`GL-`/`0050` instead of staying one word. Without that it held
  its table column open at its full width and squeezed the other columns. No break comes
  before closing punctuation, a full stop or a comma, or where a hyphen reads as a minus
  sign (`-5`, `$-1`), and an em dash allows a break on both sides.
- A grid or flex item no longer lets its children's margins escape it, so the content after
  the container no longer overlaps the item's last child. The item was measured with the
  margins of its first and last children taken out of it but laid out with them inside, so
  it came out shorter than its content. The same rule now applies to the other boxes that
  establish their own formatting context (floats, absolutely positioned boxes,
  `inline-block`, table cells and captions, and `overflow` other than `visible`): their
  backgrounds cover their children's margins, and an empty one keeps both of its own margins.
- Rails `show_as_html` responses now declare the rendered HTML's character encoding in `Content-Type`, preventing Japanese and other non-ASCII text from being misdecoded when the HTML has no charset declaration.
- A top margin that meets an unforced page break is truncated, as CSS Fragmentation 3
  section 5.2 says and Chrome does, so a block that did not fit at the bottom of a page starts
  at the very top of the next one instead of its margin below it. A margin after a forced
  break (`break-before`/`break-after: always`) and at the top of the first page is kept. A
  container whose own top margin, border and padding do not fit in what is left of the page
  starts on the next page rather than leaving its top border behind.

## 0.8.0 - 2026-11-15

### Added

- Streaming mode now supports `--toc`, `counter(pages)` in `@page` margin boxes, and `[topage]`
  in HTML headers and footers (#116). Decoration that needs the total page count is written at
  the end as Form XObjects the body pages already refer to, so body pages are still written and
  released as they settle. The table of contents is written last but ordered before the body.
  `--page-offset` now applies to the page numbers in streaming mode as well.
- `::before` and `::after` are boxes of their own (#152). Declarations on the pseudo-element
  now apply to its generated content: `font-size`, `color`, `font-family`, `display`, `margin`,
  `padding`, `background`, `position`, `transform` and the rest, with anything not set inherited
  from the element, as for a first or last child. Before, the content was drawn with the
  element's own style, glued to its text. They are also generated on an element with block
  children, which used to get none, and `display: none` on them generates nothing.

### Changed

- Footer content (`--footer-html`) that reaches above the bottom margin is now drawn over the
  content area instead of being clipped (#139). The footer is still laid out in the bottom margin,
  but it is clipped to everything below the header's margin, never over the header's margin.
  Normal-flow footer content never goes above the margin, so only what already reached above it
  (a negative margin, a tall `position: absolute; bottom: 0` box, an upward `box-shadow` or
  `outline`) newly shows. With `[page]`/`[topage]`, a footer can show a block such as signatures
  above the margin on the last page only, while the body reserves that room only where it ends.
- The `Mode::Streaming` pipeline moved out of `engine.rs` and `layout/paginate.rs` into the
  `engine::streaming` and `layout::paginate::streaming` submodules (#144). This is internal
  only: `Engine`'s public API and the output are unchanged.
- Streaming PDF output reuses one zlib compressor for page and decoration streams instead of
  starting a fresh one per page. Compressed bytes are unchanged; documents with many pages
  allocate substantially fewer bytes in total (peak live memory is unchanged).

### Fixed

- With `--toc` or `--cover`, internal links to headings and other anchors could point at a page
  of the table of contents or the cover instead of the body (#116). Those pages are separate
  documents whose element IDs collided with the body's anchors. In streaming mode, anchors in
  the part of the document read after the first top-level element now get link destinations too.
- A font that draws no text is no longer embedded in the PDF or listed in its page resources (#133).
  In `--streaming` mode with no `--font` or `@font-face`, the CJK fallback font that is loaded up
  front for CJK text arriving later in the stream was embedded even when the document had none, and
  a document without text embedded the default font. Each page now lists only the fonts it draws
  with. The same applies without `--streaming`: a `--font` that draws nothing (DejaVu Sans on a page
  of only Japanese text, say) is no longer embedded either.
- A table's head is no longer left alone at the bottom of a page, and `break-after: avoid` /
  `break-before: avoid` on table rows are now honored (#138). When the head fit in what was left
  of the page but the first body row did not, the head stayed alone at the foot of the page; now
  the whole table starts on the next page. At a break inside a table, rows the page should not
  break between move to the next page together, so a group header row is no longer separated
  from the row below it.
- `border-radius` now clips images, not just the background colour (#150). An `<img>` is
  trimmed to its content edge curve (the radius less its border and padding), a box with
  `overflow: hidden` clips its children to its padding edge curve, and a `background-image`
  is clipped to the border edge curve, as CSS Backgrounds 3 § 5.3 asks. A round avatar
  (`rounded-full border-2`) used to print as a square whose corners covered the border ring.
- `@font-face` faces of one family are now chosen by weight as in CSS Fonts 4 (§ 5.2), not by
  the order the rules are declared in (#151). `font-weight` keeps its number instead of being
  reduced to normal or bold, so a 500 face is used for `font-weight: 500` even after a 400 one,
  and a 300 face declared first no longer turns body text Light. A bold weight with no face of
  600 or more is still drawn with synthetic bold. System fonts are still looked up as Regular or
  Bold.
- An opaque background on a parent no longer hides a float that continues onto the next page
  (#159). The parent's background and borders on that page were drawn after the float and
  covered it, leaving its text in the PDF but invisible. They are now drawn underneath.
- A table row taller than a page now starts where it is and splits through the content of its cells (#163).
  Before, the row was moved to a fresh page, leaving the page before it nearly empty, and whatever its cell held past one page was lost. This is the usual shape of an HTML email, whose whole body sits in one `<table><tr><td>`.
- The Ruby `sghtmltopdf_stylesheet_link_tag` helper uses Sprockets' compiled CSS
  instead of rereading the SCSS source, so Sass imports, variables and nesting work
  without precompiling assets. Digested URLs in the compiled CSS are resolved back
  to local assets in development too.
  CSS imports are expanded even when compression removes the whitespace after
  `@import`.

## 0.7.0 - 2026-11-01

### Added

- `--tagged` (`tagged: true` in the Ruby gem, `?tagged` on the server) writes a tagged PDF
  (#132). It adds a structure tree for screen readers and other assistive technology:
  headings (`H1` to `H6`), paragraphs, lists (`L`, `LI`, `Lbl`, `LBody`), tables (`Table`,
  `THead`/`TBody`/`TFoot`, `TR`, `TH` with `Scope`, `TD`, spans, `Caption`), links (each with its
  annotation) and images with an `alt` as `Figure`s carrying it. Backgrounds, borders, headers,
  footers, a `<thead>` repeated on a later page and an `<img>` without `alt` are marked as
  artifacts. `--streaming` does not support it.

  Two known limitations of the structure tree: it follows paint order, not DOM order, so floats
  and `z-index` can reorder it (an `H2` before the `Div > H1` it follows in the HTML); and a link
  around an image gets a `Link` element of its own at the end of the document, as a sibling of the
  `Figure`, instead of one that wraps it.

- The PDF gets a document outline (bookmarks) from the CSS `bookmark-level`, `bookmark-label`
  and `bookmark-state` properties. An element with a `bookmark-level` becomes an entry,
  nested by level in document order, labelled with its `bookmark-label` (strings, `attr()` and
  `content()`; the element's text by default) and jumping to where the element starts. A
  document without such elements gets no `/Outlines`. It works in both batch and streaming mode.
- The PDF catalog gets a `/Lang` entry from the document's `<html lang>`, so viewers, screen
  readers and PDF/A validators know the document language. A region tag such as `en-GB` is
  kept as written, and an empty or missing `lang` writes no entry. A value that can't be a
  language tag writes no entry either, with a warning. Both the batch and the streaming writer
  do this. Only the main document counts, not the header and footer HTML. In the Rust API, an
  explicit `DocumentMetadata::language` wins over `<html lang>` and is written as given.
- `--creator` and `--creation-date` set the PDF's `/Creator` and its creation date, and every PDF
  now carries an XMP metadata stream. The creation date is an ISO 8601 date or date-time
  (`2026-10-22T10:30:00+02:00`, converted to UTC) written as `/CreationDate` and `/ModDate` in
  place of the current time; with it, the same input renders to the same bytes in both the batch
  and the streaming writer. Without it the output is as before, apart from `/ModDate`, which is
  now always written and equals the creation date. The XMP stream in the catalog's `/Metadata`
  mirrors the Info fields (`dc:title`, `dc:creator`, `dc:description`, `pdf:Keywords`,
  `xmp:CreatorTool`, `pdf:Producer`, `xmp:CreateDate`, `xmp:ModifyDate`) and the catalog's
  `/Lang` (`dc:language`) as UTF-8; it carries no
  PDF/A identification yet. Both options are available in the Rust API
  (`DocumentMetadata::creator` and `creation_date`), the HTTP server's query and the Ruby
  binding (`creator:`, and `creation_date:` taking a `Time`, `DateTime`, `Date` or ISO 8601 string).
- Precompiled Windows `x64-mingw-ucrt` gems support RubyInstaller UCRT Ruby 3.2,
  3.3, 3.4, and 4.0. The native extension renders PDFs in-process without a Rust
  toolchain or a separate `sghtmltopdf server`. Each bundled Ruby ABI is checked
  by installing the gem and rendering PDFs on Windows before publishing.

### Fixed

- Embedded fonts are named after the font, with a subset tag, instead of `EmbeddedFont`.
  `/BaseFont` and `/FontName` are now `ABCDEF+DMSans-Regular`: six uppercase letters derived
  from the subset (so two subsets of one font differ, and the same input gives the same
  names), a `+`, and the font's PostScript name, or its family and subfamily when it has none.
  Preflight tools flagged the old names and PDF/A validators rejected them.
- Under `border-collapse: collapse`, borders set on `<tr>` and on `<thead>`/`<tbody>`/`<tfoot>` are
  now drawn, merged with the cell borders by the same conflict rule, and take their width between
  the rows as in browsers. A row with fewer cells than the table has columns still gets them across
  the whole table width. Previously only cell borders were drawn, so these borders were missing.
- `@supports` blocks are evaluated instead of always being dropped (#89).
  `(property: value)` is true when the declaration parses (a `var()` value counts), `selector(...)`
  when the selector parses, and `not`, `and`, `or` and parentheses combine them. Anything else,
  such as `font-tech()` or an unknown function, is false. `@supports` nests with `@media` and
  `@layer` in either direction.
- A run raised or lowered with `vertical-align` (`middle`, `sub`, a length and so on) now grows
  the line only as far as its `line-height` tall box sticks out, as browsers do. Under a
  `line-height` smaller than the font's ascent plus descent (Bootstrap sets 16px on 14px table
  cells) every such line came out about 2px taller than in Chrome, and under a larger
  `line-height` the run did not grow the line at all.

## 0.6.1 - 2026-10-21

### Fixed

- An `<img>` sized by its `width`/`height` attributes keeps its aspect ratio under
  `max-width`/`max-height` (#86), so `img { max-width: 100%; height: auto }` no longer squashes
  it. The attributes are now presentational hints, as in browsers: author CSS overrides them,
  and `width="50%"` means 50% instead of 50px. An image with a set height and `width: auto` also
  keeps its ratio under `max-height`.
  An image in a column flex container keeps its ratio under `max-width` too.
- A float, `inline-block` or flex item with `width: auto` now takes a block-level child's
  `min-width`/`max-width` into account when it shrinks to fit its content (#87). The child no
  longer sticks out of its parent, and the parent is no longer wider than the child. A percentage
  `min-width`/`max-width` on the child is still ignored there, since it has nothing to resolve
  against while the parent's width is being found.
  A `calc()` with no percentage in it, such as `max-width: calc(100px - 1em)`, now counts there
  like a plain length, for a block child's and a block image's `width` too.
- `render_to_string(pdf: ...)` now returns PDF bytes without setting the controller
  response, allowing a subsequent `send_data` call without a DoubleRenderError (#122).

## 0.6.0 - 2026-10-18

### Added

- `@property` registrations now provide custom-property initial values and control inheritance
  (#88). This supports Tailwind v4's registered `--tw-*` properties, including its border
  utilities without a separate `:root` value. `syntax` is required and accepted, but typed
  syntax validation and typed computed-value conversion are not implemented; registrations
  currently treat every syntax as `"*"`. Registrations also apply inside matching `@media`
  and `@layer` blocks, in `@page`, and in streaming mode.
- The CSS-wide keywords `inherit`, `initial` and `unset` are supported on every property,
  shorthands included (#65). They used to be invalid values, so the declaration was dropped
  and an earlier declaration (or the default) stayed in effect. The common reset `html {
  box-sizing: border-box } *, *::before, *::after { box-sizing: inherit }` (Bootstrap's
  reboot) left every box at `content-box`, and `a { color: inherit }` or `button { font-family:
  inherit }` did nothing. `inherit` takes the parent's computed value, also for properties
  that are not inherited by default (`width`, `background`, `border`, ...), and a `var()`
  fallback can supply a keyword (`var(--x, inherit)`). `revert` and `revert-layer` are still
  unsupported and ignored.
- `display: inline-flex` is supported. The element is an inline-level box on the line, like
  `inline-block` (shrink-to-fit width, padding, border and background), and its children are
  laid out as a flex container. It used to fall back to plain `inline`, so badges and pills
  lost their shape (#73). Its text lines up with the surrounding text on the first item's
  baseline. `inline-grid` is still unsupported.
- Inline `<svg>` elements are now drawn as vector graphics instead of being dropped with a
  warning (#76). The element and its subtree are serialised into an SVG document (adding
  `xmlns` and `xmlns:xlink` when the HTML left them out) and laid out as a replaced element
  through the same path as `<img src="*.svg">`, in batch and streaming mode. The size comes
  from CSS `width`/`height`, then the `width`/`height` attributes, then the `viewBox` (a
  missing side follows its aspect ratio), then the CSS default of 300x150. `currentColor`
  is the element's computed `color`, so Heroicons/Lucide style icons take the colour of
  their text. They sit on the baseline in a line of text, work with `display: block`, and
  the same icon repeated is embedded once. A `<style>` inside an `<svg>` applies to that SVG
  only, so it no longer counts as a late page stylesheet in streaming mode. Not covered:
  `<use href="#id">` pointing at a different `<svg>` in the page, and page CSS that sets
  `fill`/`stroke` on SVG elements.

### Changed

- Custom properties follow the cascade and inheritance (#75). `var()` used to be replaced
  by text before parsing, with the last `--foo` declaration anywhere in the document
  winning, so a property redefined on one element changed every other element and one
  `border-none` in a Tailwind v4 page removed every border. Each element now gets its own
  values: custom properties are cascaded by specificity, source order, `!important` and the
  `style` attribute, inherited by descendants, and `var()` is substituted per element at
  computed-value time, then parsed. A `var()` that cannot be resolved makes the declaration
  invalid at computed-value time (the property takes its inherited or initial value).
  `var()` fallbacks nest, `--a: var(--b)` references resolve whatever the order, reference
  cycles are invalid, and `initial`/`inherit` work on custom properties. This works in
  streaming mode as well. `@page` rules have no element, so `var()` there is resolved
  against `:root`; custom properties declared inside an `@page` rule are not visible.

### Removed

- The "inline <svg> element(s), which are not drawn" warning.

### Fixed

- A `<br>` at the end of a block no longer adds an empty line after it. `text<br>` took two
  lines and `<div><br></div>` was twice as tall as in browsers, where a trailing `<br>` only
  ends its line (`text<br><br>` is two lines). A trailing `<br clear>` that moves below a float
  (the old `<br clear="all">` clearfix) still ends the block at the float's bottom. The same
  holds under `white-space: pre`, where a trailing newline or `<br>` (`<pre>text\n</pre>`)
  added an empty line too.
- Table cells are vertically centred by default, as in browsers. The UA stylesheet now has
  the HTML spec's `thead, tbody, tfoot, table > tr { vertical-align: middle }` and
  `tr, td, th { vertical-align: inherit }`, so a cell without its own `vertical-align` no
  longer sits at the top of a row made taller by another cell. Set
  `td { vertical-align: baseline }` to keep the previous alignment.
- Text directly inside a table cell or `inline-block` with `vertical-align: middle`, `top` or
  `bottom` is no longer shifted within its own line, and neither is the box's own
  `::before`/`::after` content or an inside list marker. The text took on the box's
  `vertical-align`, which applies to the box itself, so each line grew taller than in
  browsers (a table row of 14px text by about 2px). Generated content of an inline element
  still moves with that element.
- An `<a href>` that generates a box of its own is now a clickable link (#113). Only text
  inside an inline `<a>` was linked, so an anchor with `display: block`, `flex`,
  `inline-block` or `inline-flex`, or one that is a flex or grid item (Tailwind's
  `<a class="flex ...">`, a link in a flex banner), was drawn without a link annotation. Such
  an anchor is linked over its border box, on every page it is split across. An `<img>` or
  `inline-block` box inside an inline `<a>` (`<a href><img></a>`) is linked too, merged with
  the link's text on the same line. In streaming mode, an inline `<a>` directly under
  `<body>` gets a link as well.
- `break-after: avoid` and `break-before: avoid` are honoured between block siblings. They
  were parsed but never consulted, so a heading could still end a page with its content
  starting on the next, although the pagination docs suggest exactly this rule for it. When a
  box with `break-after: avoid` (or followed by one with `break-before: avoid`) fits on the
  page but the start of the next sibling does not, the page now breaks before the box. The
  start of the next sibling is its first line (`orphans` lines), table row or grid row, its
  first child's start, or the whole box when it is not split, and runs on through further
  siblings that avoid a break, so a heading followed by a nested heading moves with both.
  The break is kept when the two do not fit on a page together, or when the box is already
  at the top of a page. Not covered: the elements directly under `<body>` in streaming mode,
  which are paginated one at a time.
- A `background-color` on `<thead>`, `<tbody>` or `<tfoot>` (or their `bgcolor` attribute) is
  painted (#106). The row groups were not boxes of their own, so nothing drew them, and
  Tailwind's `<tbody class="bg-white">` and `<thead class="bg-gray-50">` showed the colour
  behind the table instead. The row group is painted behind its rows and cells (CSS2.1
  17.5.1), over each of its cells, so `border-spacing` gaps show the table's background. When
  a table splits across pages, each page's fragment covers only its own rows. A
  `background-image` on a row group and backgrounds on `<colgroup>`/`<col>` are still not
  painted.
- An outer `box-shadow` is drawn outside the border box only, so a box with no background
  no longer shows the shadow's colour across its interior (#105). The shadow used to be
  painted as filled rectangles under the whole box, and its blur rings were filled on top of
  each other, so `0 4px 6px 0 rgb(0 0 0 / 0.1)` turned the middle of a transparent box
  `rgb(167,167,167)` and the edge outside it was also two to three times darker than the
  colour. The shadow is now clipped inside the border box, following its `border-radius`,
  and the blur is a ramp of non-overlapping bands from `blur-radius` inside the shadow's
  edge to `blur-radius` outside it. `spread-radius` grows the corner radii, and a shadow
  whose colour rounds to transparent (Tailwind's `0 0 #0000` layers) draws nothing.
- `:host` and `:host()` parse as pseudo-classes that never match, so a selector list that names
  one is no longer dropped (#102). Tailwind v4 declares its whole theme on `:root, :host` and
  its preflight on `html, :host`; since custom properties cascade (#75), the theme rule never
  applied and every utility built on a theme variable (spacing, colours, font sizes and
  weights, line heights) fell back. A document has no shadow trees, so they never match.
  `:host-context()` is still a parse error, as in Firefox and Safari.
- A box with `border-radius` that breaks across pages now keeps its border on every page
  (#101). The rounded border was stroked as one closed path whose width came from the top
  edge. Pagination zeroes the top width on later fragments, so they lost the border entirely,
  and the first fragment got an edge along the break. The border is now left open at a break,
  as with square corners: the sides continue onto every fragment, the first fragment rounds
  only its top corners and the last only its bottom ones. Grid and table containers did not
  slice at all: every fragment kept its top and bottom border and padding, and the first
  fragment's border sat lower than the box by its top margin, border and padding. They now
  slice like block containers.
- Text after an `inline-block` (or `inline-flex`) box taller than the text no longer overlaps
  the box (#91). When a line holding such a box ended by wrapping or at a `<br>`, the next
  line started one text line-height lower instead of below the box, so the trailing text was
  drawn over it. It now starts below the settled line's full height, as it already did when
  the box itself wrapped.
- A word that exactly fits its line no longer wraps or, under `overflow-wrap: break-word`,
  loses its last character to the next line. A table column at a single word's min-content
  width (`460.00` became `460.0` / `0`) and a shrink-to-fit float holding a few words (two
  lines instead of one) were laid out a few millionths of a pixel narrower than the measured
  content through f32 arithmetic, and the exact fit check counted that as not fitting. The
  check now allows 0.01 of slack, as `FIT_EPSILON` does for floats (#64).
- A block `<img>` with a CSS `width` smaller than the image file no longer counts at its
  natural width when its container is sized (#77). A flex item holding a 160px-wide `<img
  style="display: block">` of a 600px PNG was measured as 600px wide, so its flex siblings
  were squeezed below their max-content width and wrapped. The same measurement feeds table
  column widths and the shrink-to-fit width of floats and inline-blocks. It now uses the
  used width (`width`, or the one derived from `height` and the aspect ratio, clamped by
  `min-width`/`max-width`). A percentage `width` counts as `auto` and a percentage
  `max-width` as `none`, so Tailwind's `img { max-width: 100% }` no longer changes the result.
- A percentage `height`, `min-height` or `max-height` now resolves against the containing
  block's height when that height is specified explicitly (#74), as CSS 2.1 section 10.5
  describes. They were ignored even inside a box with a `height` in `px`, so
  `height: 100%` or `calc(100% - 20px)` collapsed to nothing, and an `<img>` with
  `height: 100%; width: 100%; object-fit: contain` overflowed its `height: 192px` box. The
  value resolves against the content box, so it follows `box-sizing`, and it chains through
  nested percentages. An absolutely positioned box resolves against the padding box of its
  containing block. With a content-dependent containing block height the percentage still
  behaves as `auto` (`0` for `min-height`, `none` for `max-height`). That also holds for the
  page root (`html, body { height: 100% }`), table cells and flex or grid items.
- `::backdrop`, `::file-selector-button`, `::placeholder`, `::selection` and `::marker` now parse and never match, instead of being parse errors that dropped the whole selector list. Tailwind v4's preflight reset (`*, ::after, ::before, ::backdrop, ::file-selector-button { ... }`) was being discarded entirely. (#72)
- A flex item's declared `width` and its horizontal margins now count towards the container's
  shrink-to-fit width. An empty `width: 10px` icon box in an `inline-block`, float or nested
  flex container used to contribute 0, so the container came out too narrow (#73).
- Two floats whose percentage widths add up to exactly 100% in decimal (e.g. Bootstrap 3's
  `66.66667%` + `33.33333%`) now sit side by side instead of stacking (#64). Resolving the
  percentages in `f32` could make their sum overshoot the containing width by a few
  thousandths of a point, which failed the "does it fit" check. Float placement now allows
  0.01pt of slack.
- An image whose `width` and `height` are both `auto` keeps its aspect ratio under
  `min-width`/`max-width`/`min-height`/`max-height` (#68). Each axis used to be clamped on
  its own, distorting the image; the four limits are now resolved together with the
  CSS2.2 §10.4 table, in block, inline, flex and grid layout alike. Under
  `box-sizing: border-box`, padding and border no longer eat into the intrinsic size.
- An image grid item with `justify-self`/`align-self` left at `auto` is placed at the start
  of its grid area instead of being stretched to it, as `normal` alignment does for
  replaced elements.
- Under `table-layout: auto`, a column is no longer shrunk below its min-content width (#70).
  When the table was wider than the space available, every column was scaled down in
  proportion to its natural width, so a short column holding an unbreakable word (an amount
  such as `$3,480.00`) came out narrower than the word and the text ran past the cell and
  the table. The shrinking now comes out of each column's slack (natural width minus
  min-content width), so a long wrappable column gives up the space first. If even the
  min-content widths do not fit, the table overflows rather than the columns overlapping.
- A percentage `height`, `min-height` or `max-height` now resolves against the containing
  block's height when that height is specified explicitly (#74), as CSS 2.1 section 10.5
  describes. They were ignored even inside a box with a `height` in `px`, so
  `height: 100%` or `calc(100% - 20px)` collapsed to nothing, and an `<img>` with
  `height: 100%; width: 100%; object-fit: contain` overflowed its `height: 192px` box. The
  value resolves against the content box, so it follows `box-sizing`, and it chains through
  nested percentages. An absolutely positioned box resolves against the padding box of its
  containing block. With a content-dependent containing block height the percentage still
  behaves as `auto` (`0` for `min-height`, `none` for `max-height`). That also holds for the
  page root (`html, body { height: 100% }`), table cells and flex or grid items.
- `::backdrop`, `::file-selector-button`, `::placeholder`, `::selection` and `::marker` now parse and never match, instead of being parse errors that dropped the whole selector list. Tailwind v4's preflight reset (`*, ::after, ::before, ::backdrop, ::file-selector-button { ... }`) was being discarded entirely. (#72)
- A flex item's declared `width` and its horizontal margins now count towards the container's
  shrink-to-fit width. An empty `width: 10px` icon box in an `inline-block`, float or nested
  flex container used to contribute 0, so the container came out too narrow (#73).
- Two floats whose percentage widths add up to exactly 100% in decimal (e.g. Bootstrap 3's
  `66.66667%` + `33.33333%`) now sit side by side instead of stacking (#64). Resolving the
  percentages in `f32` could make their sum overshoot the containing width by a few
  thousandths of a point, which failed the "does it fit" check. Float placement now allows
  0.01pt of slack.
- An image whose `width` and `height` are both `auto` keeps its aspect ratio under
  `min-width`/`max-width`/`min-height`/`max-height` (#68). Each axis used to be clamped on
  its own, distorting the image; the four limits are now resolved together with the
  CSS2.2 §10.4 table, in block, inline, flex and grid layout alike. Under
  `box-sizing: border-box`, padding and border no longer eat into the intrinsic size.
- An image grid item with `justify-self`/`align-self` left at `auto` is placed at the start
  of its grid area instead of being stretched to it, as `normal` alignment does for
  replaced elements.
- `vertical-align: middle` on an inline image or `inline-block` box centres it on the
  surrounding text's x-height, as it already did for text. It used to be treated as
  `baseline`, so a label next to a signature or logo image sat at the image's bottom edge
  instead of its middle. A box on a line with no text stays on the baseline.
- An inline image or `inline-block` box with `vertical-align: top` or `bottom` no longer
  pushes the line's baseline down to its own height. A `top` box used to leave the text at
  the bottom of the line, and both made the line taller than the box by the text's descent.
  A taller box now stretches the side away from the edge it is aligned to, as Chrome does.

- `white-space: nowrap` in a table cell no longer leaves the table's own box behind its
  columns (#71). The columns already hold the whole line (see above), but the table box kept
  its specified width, so its background and border stopped short of the overflowing
  columns; it now grows with them. A float or `inline-block` with `width: auto` likewise no
  longer shrinks below its min-content width, so a nowrap line is not wider than its box.

## 0.5.1 - 2026-09-23

### Added

- The Rust core is published on crates.io as `sghtmltopdf` (`cargo install sghtmltopdf`, or
  `sghtmltopdf = "0.5"` as a library). It was `sghtmltopdf-core` inside this repository,
  and the rename covers the package, the library and the binary alike.

  The public API is what the crate root re-exports: `Engine`, `EngineOptions`, the `Sink`
  trait and its implementations, `PageSettings`, `PdfOutputOptions` and
  `with_render_stack`. The modules are hidden and may change in any release. Option structs
  and error enums are `#[non_exhaustive]`, so they are built from `Default` and assigned
  field by field.

  `Converter` is the entry point for language bindings: it takes the same options as the
  command, as a list of strings, and renders from a reader into a sink, so a binding gets
  every option without assembling `EngineOptions` itself. It replaces
  `cli::parse_convert_argv` and `CliError` (now `ConvertError`), which bindings built
  against the git repository have to move off. The minimum supported Rust version is 1.89.

- `--header-html-content` and `--footer-html-content` (`header_html_content:` and
  `footer_html_content:` in Ruby) take the header and footer markup directly, so a caller
  no longer has to write it to a temporary file first (#60). Placeholders and embedded
  images work as they do with `--header-html`, and giving both the path and the content for
  the same side is an error.

### Changed

- Error messages and warnings are in English (#46).

- Passing `output:` to the Ruby API raises `Sghtmltopdf::UsageError`. It used to be
  ignored: the destination is decided by the method called (`render`, `render_to_file`,
  `render_each`), never by that option.

### Fixed

- In HTTP server mode, an option that takes a value no longer has the value dropped when it
  looks like a boolean (#60). `header-center=` (empty), `title=true` or `title=0` was treated
  as a bare flag or as the option being absent, so the request failed or the value was lost;
  only on/off options read those values that way now.

## 0.5.0 - 2026-09-20

### Added

- Render colour emoji in colour (#12). Embedded bitmaps (`CBDT`/`CBLC`, `sbix`) and
  `COLR`/`CPAL` v0 layered fills are both drawn; a font carrying either is now accepted by
  font selection, by `@font-face` and by the system font search, so Apple Color Emoji and
  Noto Color Emoji work whether they are named through `--font` or found automatically.
  Before this, such a font was declined outright (#9) and the emoji fell back to tofu.

  Colour glyphs go into the PDF as a Type 3 font, one glyph procedure per glyph: a bitmap
  draws an image XObject with its alpha channel as an `/SMask`, and a `COLR` v0 glyph fills
  its layers as paths in the palette's colours. The glyphs stay text, so `/ToUnicode`,
  extraction, search and copy work exactly as they do for ordinary characters, and line
  breaking, justification, `letter-spacing` and `--grayscale` all apply to them. The
  original font program is never embedded, so the 9.9MB pass-through of a bitmap-only font
  cannot happen: only the glyphs the document actually uses are written.

  COLRv1 (gradients, transforms, compositing) and OpenType SVG remain out of scope. A
  COLRv1 font carries `glyf`, so it still renders as its monochrome base outlines. Palette
  selection through `font-palette` is not supported; palette 0 is always used.

  Routing every glyph to either the Type0 font or the Type 3 font is a hash lookup per
  glyph, which on its own cost about 40% of the encoding phase on a document of around a
  million glyphs (64.7ms to 91.3ms over 337 pages) and 13.5% on a 200-page receipt. A
  document with no colour glyph in it therefore resolves its font once per text run rather
  than once per glyph, the per-glyph loop is left with the subset lookup alone, and
  `code_bytes()` allocates no `Vec<u8>` per glyph, which keeps both within 3% of the
  encoding time before this feature.

- `data:` URL images in `--header-html`/`--footer-html`, as `<img>` and as
  `background-image` (#54). The overlay had no image cache passed to it, so an `<img>` laid
  out as an empty box and a logo in a header simply did not appear. PNG, JPEG, WebP and SVG
  (with the `svg` feature) all work, through the same layout and drawing path as a body
  image, and a decoded image is kept across pages so a logo repeated on every page is
  embedded once. External resources stay unavailable — local files and remote URLs are still
  refused, as is an external stylesheet — and `--no-images` and the existing image error
  handling apply to an overlay as they do to the body.

- Precompiled gems for `x86_64-darwin`, so an Intel Mac installs a binary gem instead of
  building the extension or falling back to server mode (#55). The platform is in the
  `rake-compiler` cross target list and the cross-gem CI matrix, and the resulting gem is
  smoke-installed on a real Intel runner (`macos-15-intel`). The platform lists and the
  notes that called Intel Macs out of scope are updated across both READMEs, the
  `extconf.rb` abort message and the documentation sources.

- A benchmark suite under `core/benches`, with a regression gate CI runs on every push and
  pull request (#53). Four `cargo bench` targets share one fixture corpus and the fonts in
  `core/tests/fonts`, and run with `--disable-system-fonts` so a result does not depend on
  the machine: `phases` times each pipeline stage in isolation, `end_to_end` the `Engine`
  API, the CLI binary and an HTTP round trip, `scale` documents from 1k to 60k elements in
  both batch and streaming mode, and `metrics` records allocations, peak heap and RSS, page
  count and PDF size against a committed `baseline.json`. Wall-clock time on a shared runner
  is too noisy to gate on, so only the metrics target fails a build: page count and PDF size
  may not move at all, allocations may grow 5% and peak RSS 10%. A change that moves them on
  purpose is re-recorded with `--save-baseline` and the new baseline ships in the same pull
  request. `BENCHMARK.md` covers day-to-day use and `core/benches/README.md` documents every
  fixture and every option of the gate.

- `--disable-system-fonts` (`EngineOptions::disable_system_fonts`) turns the system font
  search off, so a document is built only from `--font`, `--gothic-font`/`--serif-font`/
  `--mono-font` and `@font-face`. Passing fonts explicitly was not enough on its own:
  a combination with no matching face — `font-family: serif` in italic, say — was still
  filled in from whatever the machine had installed, so the same HTML produced a PDF
  embedding Times New Roman on macOS and DejaVu Serif on a Linux container. With the
  flag the output is identical on either. Characters that no given font can draw are
  warned about and left undrawn, as before.

### Changed

- Updated `rustls` (0.23.42 to 0.23.45) and `rustls-webpki` (0.103.13 to 0.103.15).

### Fixed

- Measure a word space with the text font rather than with a fallback colour font. Noto
  Color Emoji is monospaced at about 1.25em, so the gap following an emoji came out roughly
  four times too wide.

- `[topage]` in `--header-html`/`--footer-html` now expands to the real total instead of an
  empty string (#56). The total was only counted when the document's own `@page` rules used
  `counter(pages)`, so a header or footer that asked for it and nothing else printed
  "Page 1 of " on every page. The counting rules are unchanged: the cover is excluded and
  the TOC is included. Streaming mode still cannot know the total, and rejects `[topage]` as
  before.

## 0.4.0 - 2026-09-05

### Added

- Hoist the rules inside `@layer` blocks to the top level, in source order, instead of
  dropping the whole block (#20). Tailwind v4 wraps its entire output in cascade layers,
  so a stock v4 bundle rendered a completely unstyled document. Layer precedence is not
  implemented: a print stylesheet is normally a single bundle with nothing to arbitrate
  against, so plain source order gives the same result, and where it differs the usual
  specificity contest decides. The bare `@layer a, b;` ordering statement is still ignored.

### Changed

- `--allow` is now spelled `--allow-path`, with `--allow` kept as an alias, so nothing
  has to change. On its own `--allow` says nothing about what it allows, and it sat next
  to `--allow-remote-assets`, which allows something else entirely. The Ruby key follows:
  `allow_path:`, with `allow:` normalized to it — the two are folded into one key rather
  than passed through as two, since repeating the flag means "add another directory", so
  a default under one spelling and a call-site value under the other would have been
  merged instead of replaced.

- The Rails defaults now let the engine read under `public/` and the asset pipeline load
  paths (`config.assets.paths`) rather than the whole of `Rails.root`. `config/`, `db/` and
  `storage/` are no longer reachable through an `<img src>` or a `url()` in a template,
  while the assets a gem or an engine provides — which live outside `Rails.root` and so
  were never covered — now are. An app that references a file elsewhere, say
  `Rails.root.join("tmp/chart.png")`, has to name that directory itself with
  `Sghtmltopdf.configure { |c| c.allow_path += ["…"] }`. The defaults are computed in
  `after_initialize` because the pipeline fills `config.assets.paths` in an initializer of
  its own, which runs after the one this gem adds.

### Fixed

- Read a `src` (or `url()`, or `href`) written as a filesystem path instead of joining it
  onto the base directory and looking for something that cannot be there. A reference
  starting with `/` is still resolved relative to the site root first, which is what the
  Rails asset pipeline emits and what every document that works today relies on; only when
  no file is there is the same string read again as an absolute path. Whether it may be
  read is decided by the existing rules, so one inside the base directory is read as it is
  and one outside it needs `--allow-path`. `<img src="/var/www/app/public/logo.png">` used to
  look for `<base directory>/var/www/app/public/logo.png` and could not be made to work by
  any flag; when neither reading finds a file, the error now names both paths.
- `sghtmltopdf_image_tag` no longer hands a filesystem path to `image_tag` (#44). Rails
  turned that path into a URL — with `default_url_options[:host]` set, an `http://` one the
  engine refused to fetch, and without it an absolute path that was resolved against
  `base_url` and missed — so the helper documented for local images could not load one. It
  now looks the file up in the asset pipeline and references it by path: relative to
  `base_url` when it sits under it, and the absolute filesystem path otherwise, which the
  engine reads as a filesystem path once it fails to resolve under `base_url`. A file that
  `allow_path` does not cover, or a run delegated to a server that may not share this
  filesystem, is embedded as a `data:` URI instead, so a path the engine cannot read
  cannot silently vanish from the PDF; `inline: true` embeds unconditionally. The `size:`
  shorthand is expanded into `width`/`height`, as `image_tag` does. `sghtmltopdf_asset_path`
  also stops mapping a source that is already a URL onto a same-named file under `public/`,
  and no longer gives up on a `public/`-only file in a Propshaft app, where `asset_path`
  raises `MissingAssetError` rather than returning a path.
- `sghtmltopdf_stylesheet_link_tag` now points the `url()`s of the CSS it inlines at files
  the engine can read, instead of copying the file verbatim (#45). The asset pipeline
  rewrites every `url()` through `asset_path` while precompiling, so a `@font-face` source
  became a digested `/assets/…` path, or an absolute `https://…` URL once `asset_host` was
  set; rendering never goes through the HTTP server, so neither could be fetched and the
  family fell back to the engine default rather than to the next `font-family` — silently,
  since a `@font-face` that cannot be loaded only warns. Each reference is now mapped back
  onto its file — the path part of an absolute URL, a site-root-relative path under
  `public/` or the pipeline load path, a relative one against the stylesheet's own
  directory as CSS says it means — and written the way `sghtmltopdf_image_tag` writes an
  image: relative to `base_url`, the absolute path when it sits elsewhere the engine may
  read, a `data:` URI when it may not. A reference that names no file of the application,
  such as a font served by a CDN, is left alone. `@import` is spliced in rather than left
  for the engine, which resolves every `url()` against the document's base whatever
  stylesheet it came from, so the same problem would reappear one level down.
- `position: relative` now moves the content of the element together with its background
  and border (#29). The offset was applied to the box's own rectangle after its lines and
  child boxes had been placed, so text, images, nested blocks and list markers were left
  at the unoffset position. A `position: relative` inline element (`<span>`) now shifts
  its own text too, and an absolutely positioned descendant of a relative element uses the
  offset padding box as its containing block.
- Keep the spacing that margin collapsing produced when a document is split across pages.
  The pagination rebuilt each page by stacking margin boxes at a running cursor, which
  reopened every margin the layout had collapsed: adjacent siblings were pushed apart by
  the smaller of the two margins (paragraphs 50.6px apart instead of 34.7px with the
  default stylesheet), and a `margin-top` hoisted out of a first child was added once per
  ancestor, so the top of the first page was pushed down by a multiple of it (85.8px
  instead of 21.4px for `<h1>` under `<html><body>`). Boxes are now placed at the offsets
  the layout gave them, so a document that spans several pages has the same geometry as
  the same content on a single page, and pages hold as much as they should.
- Start a `display: grid` or `display: table` on the next page when its first row does not
  fit in what is left of the current one. The row-splitting rule only broke once a fragment
  already held a row, so the first row was laid down at the bottom of the page whatever the
  space left and was cut off by the page edge, where blocks and flex containers move on.
- Place the row bands of a `display: grid` container the same way as everything else when
  its subtree is moved vertically. `shift_box_y_in_place` and `shift_content_vertical`
  added the delta to `LaidOutGridRow`'s `top`/`bottom` while subtracting it from every
  other coordinate, so a paginated grid under collapsing margins started its second page
  above the top of the page and lost the rows there.
- Paint the rows of a `display: grid` container on the pages it was split across (#18).
  The pagination allocated the right number of pages and moved each row band into page
  coordinates, but shifted the items inside the band the opposite way, so every page after
  the first came out blank and the paragraphs on them were missing from the PDF.
- Split a `display: flex` container that is taller than a page instead of silently losing
  everything past the first page (#18). A flex container that fits on a page is still
  moved to the next page whole; one that cannot fit anywhere is now split between bands
  of items that do not overlap vertically (each item of a column flex, each line of a
  wrapped row flex), and a band holding a single item is split inside like a block, so a
  long document body laid out with `flex-direction: column` flows across pages. The space
  `gap` (or `justify-content`) leaves between the bands is carried across the split, so a
  container that grows past one page keeps the spacing it had.
- `text-align` now moves inline images and `inline-block` boxes along with the text (#19).
  A line box keeps its text runs and its atomic inline boxes (`<img>`, `display: inline-block`,
  form controls) in separate lists, and the alignment step only shifted the runs, so a
  right-aligned header rendered its title on the right and its logo flush left. `justify`
  counts the space before a box as a justification opportunity and shifts the box together
  with the words around it, rather than pushing the words into it.
- `text-align` is now read from the block container that establishes the inline formatting
  context, rather than from the first text span in it. `text-align` applies to block
  containers and is only inherited by inline boxes, so a value set on an inline one was
  never meant to win: `<div style="text-align: right"><span style="text-align: left">WORD</span></div>`
  left the word at x=0. A line holding nothing but boxes (`<div style="text-align: right"><img></div>`)
  had no text span to read at all and was therefore always aligned left.

## 0.3.0 - 2026-08-30

### Added

- Map the logical box properties to their physical sides (#21). `margin-inline-start`
  becomes `margin-left`, `padding-block` becomes `padding-top` and `padding-bottom`, and so
  on for `margin-*`, `padding-*`, `inset-*` and `border-*` (including the `-width`, `-style`
  and `-color` longhands), plus the `inset` shorthand and the logical corner radii
  (`border-start-start-radius` and its three siblings). The engine only supports
  `horizontal-tb` LTR, so the mapping is fixed rather than driven by `writing-mode`.
  Tailwind v4 emits these for `px-*`, `py-*`, `mx-auto` and `space-y-*`, and until now a
  document built with it silently lost its horizontal padding and every centred block.

- Render SVG referenced from `<img src>` and `background-image: url()`, as vector graphics
  rather than by rasterising. Parsing goes through [usvg] and the translation to PDF
  drawing operators through [svg2pdf], both from typst. An SVG becomes a form XObject
  normalised to the unit square, so the existing drawing, `object-fit`, background tiling
  and per-`src` caching all apply unchanged. `.svgz` (gzipped) is accepted too.
  Behind the `svg` feature, on by default.
- The `svg-text` feature (off by default) renders `<text>` inside an SVG as embedded,
  selectable glyphs, using **the document's own fonts**. Whatever is available to the HTML
  is available inside the SVG, resolved the same way: by the font's internal family name, by
  the name it is declared under in CSS (`@font-face`), or through the generic families —
  `serif` / `sans-serif` / `monospace` in an SVG land on `--serif-font` / `--gothic-font` /
  `--mono-font`. Text with no `font-family`, and text naming a family the document does not
  have, both fall back to the document's default font. No separate system-font scan happens
  for SVG, so an SVG can never come out in a font the document never had.

  It is off by default because enabling it adds 25 crates (rustybuzz, resvg and friends,
  pulled in by svg2pdf's `text` feature). Without it, text inside an SVG is **not drawn at
  all** — not even converted to paths, since svg2pdf discards text nodes outright. That is
  now reported: an SVG containing `<text>` warns once per document. usvg and svg2pdf do log
  it themselves, but through the `log` crate, and this crate installs no logger, so it never
  reached anyone.

- Accept non-base64 `data:` URIs. A payload without `;base64` is now percent-decoded per
  RFC 2397 instead of rejected. This is how SVG data URIs are normally written
  (`data:image/svg+xml,%3Csvg...%3E`), in `<img src>` and CSS `url()` alike; requiring
  base64 made the common form fail. Tabs and newlines are dropped from the payload (as the
  URL standard does) but spaces are kept, since they separate tokens in an unencoded SVG.

### Changed

- Pinned `pdf-writer` to 0.12 so that svg2pdf's `Chunk` is the same type as the one used to
  write the document, which is what lets an SVG be spliced in without going through bytes.
  No API of ours changed as a result.
- `PreparedImage`'s intrinsic size is now `f32` rather than `u32`. An SVG's intrinsic size
  can be fractional (`width="40.6"`, a fractional `viewBox`), and rounding it changed the
  aspect ratio — 40.6×10.4 became 41×10, a 5% error that visibly skewed `object-fit`
  (`contain` gave a height of 24.4 instead of 25.6) and the height derived from a
  `width`-only rule. Raster sizes are unaffected: they are whole pixels either way.
- An inline `<svg>` in the HTML now warns once per document instead of silently rendering
  nothing. It is still not drawn — only `<img>` and `background-image` references are — but
  saying "SVG is supported" and then dropping inline SVG without a word was misleading.
- `line-height: normal` is now the font's own recommended line spacing (ascent + descent +
  line gap), as CSS defines it, rather than a fixed 1.2em (#33). The fixed ratio only worked
  for fonts whose content area fits inside it: DejaVu Sans needs 1.164em and Liberation Sans
  1.150em, but Noto Sans CJK needs 1.448em, and CJK fonts around 1.4em are common. Where the
  ratio was too small the half-leading went negative and the glyphs spilled out of their line
  box, so the last line of a block overlapped whatever came next — a table cell's
  `border-bottom` drawn through the text, for instance. The overflow scales with `font-size`,
  which is why it appeared when a larger font followed a smaller one and stayed invisible in
  the other order.

  Line spacing therefore changes in any document that leaves `line-height` unset. Latin text
  tightens slightly (1.2em to 1.164em with DejaVu Sans); Japanese text loosens by roughly a
  fifth (1.2em to 1.448em with Noto Sans CJK), so some documents will gain pages. A document
  that sets `line-height` explicitly, as a number or a length, is unaffected and its output is
  unchanged byte for byte. An explicit value smaller than the font's content area still
  overflows its line box, exactly as it does in a browser; that is the specified behaviour and
  is deliberately left alone.

- Write a file identifier (`/ID`) into the PDF trailer. PDF/A requires one, and tooling that
  tracks a file across revisions expects it. The value is 16 bytes of a hash over the same
  metadata, creation date and page count that go into the `/Info` dictionary, so it is stable
  for a given document; batch and streaming output produce it the same way. No incremental
  update is ever written, so the two array elements are equal.
- Reject a `calc()` or a parenthesised group nested deeper than 32 levels, dropping the
  declaration as an invalid value. The value parser is recursive descent, so nesting depth is
  stack depth, and untrusted CSS could overflow the stack (even the 16 MB rendering stack goes
  at around twenty thousand levels). Real stylesheets stay within a handful of levels.

### Fixed

- Parse nested style rules (CSS Nesting) instead of silently dropping them (#25).
  `.wrap { & .probe { } }`, `.wrap { .probe { } }`, `.wrap { &.probe { } }` and
  `.list { > li { } }` now reach the cascade with the meaning the spec gives them; `&`
  takes the parent's specificity, and declarations written after a nested rule keep
  their source position instead of being hoisted above it. Nested at-rules such as
  `@media` inside a style rule are still ignored.
- Accept `calc()` as a term inside another `calc()` (#17). CSS Values 4 treats a nested
  `calc()` the same as a parenthesised group, but the parser only handled the parentheses,
  so `calc(calc(45px * 2) * calc(1 - 0))` was rejected as invalid and the declaration was
  dropped while `calc((45px * 2) * (1 - 0))` resolved to 90px. Tailwind v4 emits the nested
  form for every `space-y-*` and `divide-*` utility, so a Tailwind bundle lost all of its
  vertical rhythm and divider gaps.
- Stop rounding flex and grid item sizes to whole pixels (#15). taffy rounds its final
  layout to integers so that a rasteriser does not leave gaps or overlaps between boxes;
  the output here is PDF, which has no such constraint, and the rounding truncated the
  measured max-content width so that text which fit was wrapped onto a second line. Which
  way the fraction rounded depended on the exact string, so the same row wrapped for one
  value and not for another (`1 USD = 0.9143 EUR` wrapped, `1 USD 0.9143 EUR` did not).
- Write the required `/CMapName` and `/CIDSystemInfo` entries into the `/ToUnicode`
  CMap stream dictionary. ISO 32000-1 table 120 lists both as required for a CMap
  stream dictionary; the values were already declared inside the embedded CMap
  program but not lifted into the dictionary. Strict PDF tooling (e.g. HexaPDF,
  veraPDF) rejects the file without them, which blocks PDF/A-3 validation and
  therefore Factur-X / ZUGFeRD hybrid e-invoice embedding.
- Keep the outside marker on a list item that is split across pages (#31). An item that did
  not fit in what was left of a page kept its marker gutter but lost the marker itself, so an
  ordered list that paginated silently skipped numbers (7., 14. and 21. in the reported
  document); the numbers were missing from the text layer too, not merely clipped. Pagination
  moves the marker onto the item's first fragment, but fragments were only produced for a
  container that actually paints a background or border. A plain `li` paints neither, so the
  marker was taken off the container with nowhere to put it back. On a decorated item the
  marker survived but carried its pre-pagination coordinates, which placed it at a position
  belonging to another page; that is corrected as well.
- Count a table's columns with the occupancy of `rowspan` taken into account (#32). The column
  count was the largest per-row sum of `colspan`, while cell placement skips the columns still
  held by a `rowspan` from an earlier row. When the first row held nothing but a `rowspan="2"`
  cell, both rows summed to one column, so the second row's cell was placed in a column the
  table did not have, given zero width, and dropped from the output with no error or warning —
  a logo beside a label that appears on the following row, a common invoice-table shape. The
  count now falls out of the placement walk itself, so the two can no longer disagree.
- Generate the anonymous table boxes that CSS 2.1 §17.2.1 calls for (#34). Content inside a
  `display: table` was laid out only when every cell sat inside an explicit `display: table-row`
  box; a stray `table-cell`, or a plain block child, was dropped from the output with no text,
  no ink and no warning. Consecutive cells without a row now get an anonymous row (rule 2.1),
  and consecutive children of a table or a row that are not cells get an anonymous cell
  (rule 2.2). Whitespace between proper table children, and `<colgroup>` / `<col>`, still
  generate nothing. `display: table` with `display: table-cell` and no row in between is a
  common pre-flexbox column idiom, so a document using it lost whole columns silently.
- Drop a negative `padding` declaration instead of honouring it. CSS defines a padding of less
  than zero as invalid, and a negative value shrank the content box in a way no browser
  reproduces. A `calc()` is still accepted, since its sign is not known until it is resolved.

### Known limitations

- SVG filters (`<filter>`) and raster images inside an SVG (`<image>`) are not drawn.
  Filters would require rasterising, which this deliberately avoids.
- Inline `<svg>` written directly in the HTML is not rendered; reference the SVG from
  `<img>` or `background-image` instead. Supporting it means rebuilding SVG XML out of the
  HTML DOM and deciding how attribute case (`viewBox`), CSS inheritance and `currentColor`
  carry across — a different problem from referencing a file, so this phase covers only
  references.
- `--grayscale` does not apply to SVG. It warns and leaves the SVG in colour.
- External references from inside an SVG (`<image href="...">`) are refused with a warning
  rather than resolved. usvg's default resolver reads such an href straight off disk, which
  would bypass the containment that applies to `<img>` (base directory, `--allow`,
  `--disable-local-file-access`), so the path is closed off entirely. `data:` URIs are
  unaffected, being self-contained.

[usvg]: https://github.com/linebender/resvg
[svg2pdf]: https://github.com/typst/svg2pdf

## 0.2.0 - 2026-08-16

### Added

- Support the `:has()`, `:is()` and `:where()` selectors (#10). Specificity follows the
  spec: `:is()` and `:has()` count as their most specific argument and `:where()` counts as
  zero, and the argument list of `:is()` / `:where()` is forgiving. In streaming mode
  `:has(~ ...)` cannot be decided and warns.
- Support `color-mix()` (#11), in the `srgb`, `srgb-linear`, `lab`, `oklab`, `xyz`, `hsl`,
  `hwb`, `lch` and `oklch` colour spaces with all four hue interpolation methods. Weight
  normalisation and premultiplied alpha follow the spec. Wide-gamut spaces and
  `currentcolor` operands are rejected; see the docs for why.
- Accept `data:` URIs and `http(s)` URLs in the `src: url()` of `@font-face` (#5). They are
  resolved through the same fetcher, `<base href>` handling and access control as `<img>`,
  `<link>` and `@import`.
- Support `<wbr>`, and U+200B ZERO WIDTH SPACE, as a line break opportunity. Neither
  adds width nor leaves a character in the PDF text layer.

### Changed

- Decline a font that has no glyph outlines, with a warning naming the font, instead of
  selecting it (#9). Colour emoji fonts such as Noto Color Emoji are bitmap-only: font
  selection consulted `cmap` alone, so such a font was chosen as one that could draw the
  character, and the result was text that vanished entirely rather than showing tofu, with
  no warning, a PDF inflated to the size of the source font because subsetting had nothing
  to strip, and an embedded font some readers refused to parse. Emoji now fall back to tofu
  with a warning naming the characters. Colour emoji rendering itself is tracked in #12; a
  monochrome outline font such as Noto Emoji works today through `--font`.
- Report only the selectors that actually behave differently in streaming mode. The warning
  used to name `:last-child` and `:empty`, which are correct there, while staying silent
  about `+`, `~` and `:first-child`, which were not.

### Fixed

- Measure the natural width of a nested table, flex or grid box instead of treating it as
  zero (#5). A grid or flex container nested inside another one collapsed to zero width,
  so its content overflowed one word per line. This was never specific to grid-in-grid:
  flex-in-flex, flex-in-grid, grid-in-flex and any of those inside a table cell took the
  same path.
- Let `auto` grid tracks absorb the leftover width. `justify-content` had `flex-start` as
  its initial value internally, which is not the same as the initial `normal` and stopped
  the tracks from stretching.
- Collect absolutely positioned descendants of a flex item, a grid item, a table cell and
  an `inline-block` (#5). They were laid out through helpers that discarded them, so the
  element was silently dropped.
- Keep the preceding siblings of a processed top-level element visible in streaming mode.
  The subtree was released as soon as it had been laid out, so every later element looked
  like the first child: `+` and `~` stopped matching and `:first-child` matched everything.
  The nodes are now kept when the stylesheet needs them, which costs about 19 bytes per
  top-level element and nothing at all otherwise.
- Memoise the natural width and the measured height of each box. Deeply nested flex and
  grid re-measured the same subtree once per ancestor level, growing exponentially with
  depth; a five-level structure repeated 200 times went from 0.15 s to 0.04 s.
- Keep the whitespace between two inline elements, so `<span>one</span> <span>two</span>`
  renders as `one two` instead of `onetwo` (#3).
- Collapse only the whitespace CSS Text 3 says is collapsible (space, tab, newline).
  `&nbsp;` and the other Unicode spaces are no longer collapsed into a single space
  and keep their own advance width, so `&nbsp;&nbsp;&nbsp;` is three spaces wide and
  thin/hair/em spaces are no longer all rendered as one plain space.
- Do not wrap around `&nbsp;`, narrow no-break space, figure space or word joiner
  (UAX #14 glue), including under `word-break: break-all`. Thin space and friends
  offer a wrap opportunity after them, and U+200B ZERO WIDTH SPACE now provides a
  zero-width break opportunity inside a word.
- Treat a cell holding only `&nbsp;` as non-empty, so `empty-cells: hide` no longer
  strips the borders of a `<td>&nbsp;</td>`.
- Do not let a glyph shared by several characters lose its `/ToUnicode` mapping to
  whichever character happened to come first in the document. A font without its own
  `&nbsp;` glyph made every space in the document extract as U+00A0, breaking
  copy-paste and text search in the PDF.
- Draw glyphs at the advance width the layout used. A PDF advances a glyph by its
  single `/W` entry, which cannot express the two cases where the shaper reports a
  different advance for the same glyph: the stretched word gaps of a justified line,
  and a fixed-width space (`&thinsp;` and friends) that the font has no glyph for.
  A `text-align: justify` line was drawn short of the right edge by the whole stretch
  amount, and text following a substituted fixed-width space was drawn off its laid
  out position. The difference is now made up with `TJ` adjustments.
- Keep the leading whitespace of a `white-space: pre` element when it comes from a
  whitespace-only text node, so `<pre>   <b>x</b>y</pre>` keeps its indentation
  instead of rendering as `xy`.

## 0.1.1

### Changed

- Change gemspec from Japanese to English.
- Change required Ruby version for precompiled gem.

## 0.1.0

### Added

- 1st release on 2026-08-08
