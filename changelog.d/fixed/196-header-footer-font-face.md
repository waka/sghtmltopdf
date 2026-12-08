`@font-face` declared in header or footer HTML is now loaded (#196).
The footer's own fonts, including `data:` URIs and web fonts from a `<link>` stylesheet, used
to be ignored, so it fell back to a document font. The families are registered once, before
the first page.
