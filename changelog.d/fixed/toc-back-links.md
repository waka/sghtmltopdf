`--enable-toc-back-links` did nothing. Each heading now links back to its entry in the table of
contents, and `--disable-toc-back-links` (the default) is accepted. An HTML builder of your own
(`TocSettings::build_html`) has to give each entry the `id` in `TocHeading::back_anchor`.
