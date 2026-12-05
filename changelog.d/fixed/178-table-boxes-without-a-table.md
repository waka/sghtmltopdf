Text in `display: table-cell`, `table-row` and `table-caption` elements outside any table is no
longer silently dropped (#178). Consecutive ones are wrapped in an anonymous table, as CSS 2.1
§17.2.1 describes, so neighbouring cells sit side by side. This also draws the rows of a `<table>`
styled `display: block`, which were dropped too.
