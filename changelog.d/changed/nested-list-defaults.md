A list inside another list now has the default style of browsers. It has no top and bottom
margins, which were 16px each, and the marker of a `<ul>` is `◦` at the second level and `▪`
from the third one on. CSS and the `type` attribute override both. A marker symbol missing from
the fonts of the document is now looked up in the system fonts, and drawn as `•` when no font
has it, instead of as tofu.
