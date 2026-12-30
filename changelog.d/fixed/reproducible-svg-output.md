Converting the same document again with the same `--creation-date` now gives the same PDF, byte
for byte, when it has SVG images. The resources of an SVG with several gradients or opacities,
and the fonts of its text, were written in another order each time.
