`opacity` in the header or footer HTML no longer panics (#227). A block, an inline block, an image or
a table cell there with an `opacity` below 1 stopped the conversion and no PDF was written; it is
now drawn.
