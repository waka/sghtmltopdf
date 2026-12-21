# Benchmark suite

The `metrics` bench target renders a fixture corpus with one bundled font set
(`tests/fonts`). Every case also turns the engine's system font search off
(`--disable-system-fonts`), without which a family that has no matching face
in the bundled set — `font-family: serif` in italic, say — is filled in from
whatever the machine has installed, and the PDFs stop being comparable between
machines. With it, page counts and PDF sizes are identical on macOS aarch64
and Linux x86_64.

It covers the `Engine` API in batch and streaming mode for every fixture,
synthetic documents of 1k to 60k elements (the scale series), and the CLI
binary with its option variants (TOC, cover, header/footer, streaming, ...).
For each case it records allocation count and bytes, peak live heap, page
count, PDF size, peak RSS, and best-of-N time.

## Running

```sh
cargo bench -p sghtmltopdf --bench metrics
```

For a local before/after allocation comparison, run the same filtered cases on
both revisions and save separate JSON files (absolute output paths avoid Cargo's
package working-directory differences). For example:

```sh
cargo bench -p sghtmltopdf --bench metrics -- --filter scale/paragraphs --runs 3 --no-time --no-fail --json <absolute-output-path>
```

Compare the two runs' `cases` by `name`, especially `alloc_count`, `alloc_bytes`,
`peak_live_bytes`, `pages`, and `pdf_bytes`. These are fresh measurements; the
printed baseline verdict is separate. `--no-fail` allows results to be saved even
when the committed baseline differs. Small timing/RSS differences can be noise.

## The deterministic gate (`metrics`)

Wall-clock time on a shared runner is noisy. The `metrics` target records the
numbers that are not, runs every case in a fresh child process, and compares
the result with `benches/baseline.json`:

```sh
cargo bench -p sghtmltopdf --bench metrics                    # compare, exit 1 on regression
cargo bench -p sghtmltopdf --bench metrics -- --save-baseline # rewrite the baseline
cargo bench -p sghtmltopdf --bench metrics -- --filter scale/ # subset (a filtered --save-baseline only replaces those cases)
cargo bench -p sghtmltopdf --bench metrics -- --json out.json # keep this run
cargo bench -p sghtmltopdf --bench metrics -- --markdown      # pipe table, for a PR comment
cargo bench -p sghtmltopdf --bench metrics -- --no-time       # time measured but not judged
cargo bench -p sghtmltopdf --bench metrics -- --runs 5 --list --no-fail
```

| Metric | Gate |
|---|---|
| Page count | fail on any change |
| PDF size | fail on any change |
| Allocation count, allocation bytes, peak live heap | fail above 5% growth |
| Peak RSS | fail above 10% growth, only when the baseline is from the same OS and architecture |
| Time (best of 3) | warn above 15%, fail above 30%; dropped by `--no-time` |

When a change is intentional (a layout fix that moves a page break, a smaller
font subset), re-run with `--save-baseline` and commit the new
`baseline.json` in the same PR so the diff documents the change.

Peak RSS uses `getrusage` on Unix and `GetProcessMemoryInfo`'s peak working set on
Windows. CLI child measurements retain the process handle until after the child
exits. A failed or unsupported RSS query reports zero; allocation, page-count,
PDF-size, and timing measurements remain available. RSS is compared only against
a baseline from the same OS and architecture.

CI (`.github/workflows/ci.yml`, job `bench`) runs this same gate against the
committed baseline with `--no-time`, since a shared runner's clock is not
comparable but its deterministic numbers are.

## Corpus

`fixtures/*.html`, one document per feature area. Each is a few pages long so
every stage has measurable work. The `streaming` flag in `support/mod.rs`
marks the fixtures with no `<body>` decorations or trailing `<style>`, which
can run in streaming mode.

| Fixture | Covers |
|---|---|
| `text_inline` | line breaking, inline styling, text-decoration, `white-space`, `text-overflow`, `pre`, links |
| `text_cjk` | Japanese shaping, mixed scripts, kinsoku, `text-emphasis` |
| `block_layout` | box model, logical properties, floats and clear, inline-block, absolute/fixed/relative, `box-shadow`, `border-radius`, `opacity`, `transform`, `aspect-ratio`, `overflow` |
| `flexbox` | direction, wrap, gap, grow/shrink/basis, justify/align, nesting |
| `grid` | templates, areas, spans, auto placement, `repeat()` |
| `table_basic` | collapsed and separate borders, colgroup, caption, rowspan/colspan, vertical-align, fixed layout, presentational attributes |
| `table_pagination` | a 400-row table across pages with repeating header, footer, `break-inside: avoid` rows |
| `paged_media` | `@page` size and margins, margin boxes, `counter(page)`, `break-*`, `orphans`/`widows` |
| `paged_media_total` | `counter(pages)`, `<html>`/`<body>` decorations, `:last-of-type` (batch only) |
| `generated_content` | `::before`/`::after`, `attr()`, `counter()`/`counters()`, quotes, every list-style type, `::first-letter` |
| `style_engine` | 800+ rules over 300 elements: level 4 selectors, `:has()`, nesting, custom properties, `calc()`, `color-mix()`, modern color spaces, attribute selectors, `@media` |
| `images` | PNG, JPEG, WebP, SVG file and data URI, `object-fit`, background images with repeat/position/size |
| `fonts` | `@font-face` with weights and `unicode-range`, family fallback, unknown families, wide glyph coverage, synthetic italic |
| `real_receipt` | the `examples/receipt.html` document |
| `real_invoice` | flex header, address blocks, 130-line table, totals, positioned stamp |
| `real_report` | 20 pages of headings, figures, tables, code, lists, internal and external links, `<base href>`; also the input for the CLI variants (TOC, cover, header/footer) |

## Investigating a regression

The gate tells you *that* something got slower or bigger, and in which case.
To see *why*, the examples under `core/examples` are the next step:
`phase_bench` prints the time and RSS of each stage for a synthetic document,
and `compare_engines` puts the numbers side by side with wkhtmltopdf and
Chrome. For heap usage by call site, run the release CLI under an external
heap profiler such as heaptrack.
