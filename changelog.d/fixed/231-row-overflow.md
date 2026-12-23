Content that overflows a fixed-height box inside a table cell, a grid item or a flex item beside others now goes on to the next pages, as it already did for such a box outside them (#231).
The row or flex line stays whole on its page, the rows below it come after the overflow, and `overflow: hidden` still clips.
