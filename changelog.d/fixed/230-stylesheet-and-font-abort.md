`--load-media-error-handling abort` now also stops on a body stylesheet that fails to load under
`--streaming`, and in both modes on an `@font-face` with no usable `src`, in the body or in header
or footer HTML (#230). They only logged a warning and the PDF was written without them. An
`@font-face` whose first `src` fails but a later one loads still does not stop the conversion.
