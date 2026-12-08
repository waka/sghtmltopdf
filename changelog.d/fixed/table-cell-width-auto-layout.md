A cell's `width` now sizes its column under `table-layout: auto`, as in browsers (CSS Tables 3
section 3.9.3). It used to be ignored there, so a `width: 30%` header or a `width: 100px` cell
got a share of the table in proportion to its text instead. A length becomes the column's
natural width, and the column's other cells without a `width` do not widen it. A percentage
asks for that share of the table, and extra width goes first to the columns without a `width`.
