A `<table>` has 2px around and between its cells by default, as in browsers and wkhtmltopdf
(HTML Standard, Rendering, 15.3.8). A nested table no longer takes `border-spacing`,
`border-collapse` or `text-indent` from what is around it. `cellspacing` and author CSS still
override the default; `table { border-spacing: 0 }` gives the look of before.
