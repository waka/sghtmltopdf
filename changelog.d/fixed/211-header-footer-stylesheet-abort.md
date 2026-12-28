`--load-media-error-handling abort` now also stops on a stylesheet that fails to load in header or
footer HTML (#211). Only a failed image did; a failed `<link>` logged a warning and the PDF was
written without its styles.
