The columns of a table now fill its `width` when each `<col>` has a `width`, as in browsers (CSS Tables 3
section 3.9.3). They kept exactly those widths, so `<col width="40"><col width="60">` left half of a 200px
table empty. A `<col>` and the cells of its column now count together, and a column never gets narrower than its content.
The columns of a `table-layout: fixed` table fill it too, also when the widths are on the cells of the first row.
A cell that spans several columns now shares its width between them in proportion to their content or their
`width`, instead of evenly, and its own `width` is no longer ignored under `table-layout: auto`.
