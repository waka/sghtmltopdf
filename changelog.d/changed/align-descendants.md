`<center>` and `align="center"` or `align="right"` on a `<div>`, `<p>` or a part of a table
now also move the tables and the blocks in the element, as browsers do. Until now, they
aligned only its text, and a table in a `<center>` stayed at the left. The CSS values
`text-align: -webkit-left`, `-webkit-right` and `-webkit-center` do the same.
A table also no longer hands down such an alignment to the text in its cells.
