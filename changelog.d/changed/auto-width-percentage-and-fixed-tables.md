A table without a `width` no longer fills its containing block because it has a percentage `<col>` or
`table-layout: fixed`. As in browsers, it is as wide as its content and those percentages need, and
`table-layout: fixed` applies only to a table with a `width` (CSS 2.1 section 17.5.2.1). Add `width: 100%` to the
table to keep the old look.
