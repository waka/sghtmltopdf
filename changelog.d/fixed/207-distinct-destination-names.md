Links to ids that differ only in characters outside `A-Z`, `a-z`, `0-9`, `-` and `_` now each
reach their own element (#207). Such characters were all replaced with `_` in the named destination,
so for example two Japanese ids of the same length, or `sec 3` and `sec_3`, shared one, and links
and table of contents entries for the second jumped to the first. The destination name now keeps
the id as it is, so the names in the PDF change for ids with such characters.
