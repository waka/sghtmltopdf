The command takes several input files and joins them in order into one PDF (#173):
`sghtmltopdf a.html b.html -o out.pdf`. Each starts on a new page and keeps its own CSS,
`@page` rules, ids and base directory. The page numbers and the table of contents cover all
of them. In Rust, use `Converter::render_documents` with `Document`, or
`Engine::begin_document`.
