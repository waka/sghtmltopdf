An internal link whose fragment is percent-encoded, such as `href="#%E3%81%AF"` for `id="は"`,
now reaches its element. Markdown converters write links to non-ASCII headings this way, and the
link did nothing. As in the HTML Standard, an element whose `id` is the fragment as written still
wins over the decoded one.
