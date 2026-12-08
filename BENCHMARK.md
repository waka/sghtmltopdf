# Benchmarking sghtmltopdf

The benchmark suite lives in `core/benches`. It answers two questions:
*did this change make anything slower*, and *did it change what comes out*.
Every case uses the fonts bundled in `core/tests/fonts` and runs with
`--disable-system-fonts`, so results do not depend on what is installed on
your machine: page counts and PDF sizes come out identical on macOS and on a
Linux runner.

## Quick check before opening a PR

```sh
cargo bench -p sghtmltopdf --bench metrics
```

This takes about 30 seconds. It renders every fixture and prints one row per
case with time, peak memory, allocations, page count and PDF size, compared
against `core/benches/baseline.json`. It exits with status 1 when something
regressed, and lists the reasons at the end:

```
FAIL engine/batch/table_pagination: allocs +7.3%
WARN cli/report_toc: time +18.2%
```

Page count and PDF size must not change at all. Allocations may grow by 5%,
peak RSS by 10%. Time warns at 15% and fails at 30%, using the best of
three runs.

## When a change is intentional

A layout fix that moves a page break, or a smaller font subset, will fail the
gate on purpose. Re-record the baseline and commit it with your change so the
diff documents what moved:

```sh
cargo bench -p sghtmltopdf --bench metrics -- --save-baseline
```

## In CI

The `bench` job runs the same gate against the committed `baseline.json` on
every push and pull request. Time is measured but not judged there
(`--no-time`): a shared runner swings by hundreds of percent, while the
deterministic numbers are the same as on the machine that recorded the
baseline. Peak RSS is skipped automatically because the baseline comes from a
different OS and architecture.

So a CI failure means the same thing as a local one, and the fix is the same:
re-record the baseline if the change was intentional, and commit it.

## Finding out where the time went

`metrics` tells you which case moved. Narrow it down with `--filter` and
compare two revisions with `--json`, as described in `core/benches/README.md`:

```sh
cargo bench -p sghtmltopdf --bench metrics -- --filter scale/paragraphs --runs 5 --no-fail
```

To see which stage of the pipeline the time goes to, `phase_bench` prints
the time and RSS of parsing, styles, box tree, layout, pagination and PDF
encoding for a synthetic document:

```sh
cargo run --release --example phase_bench 20000
```

For heap usage by call site, run the release CLI under an external heap
profiler such as heaptrack (`heaptrack target/release/sghtmltopdf -o out.pdf in.html`).

## Adding a fixture

Put an HTML file in `core/benches/fixtures/` and add one line to `FIXTURES`
in `core/benches/support/mod.rs`. Mark it `streaming: false` if it uses
`counter(pages)`, `<body>` backgrounds or borders, or a `<style>` after
`<body>`. Then run `--save-baseline` so the new case has a reference.

## More

`core/benches/README.md` lists every fixture and what it covers, all
options of the metrics gate, and the profiling examples under
`core/examples` for digging into a regression once the benches have pointed
at a stage.
