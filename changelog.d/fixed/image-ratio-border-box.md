An image with `box-sizing: border-box`, padding or a border, and only a `width` or only a
`height` keeps its aspect ratio. The ratio was that of the whole box, so the image was too
low, or too narrow, by its padding and border. `* { box-sizing: border-box }` is common in CSS
frameworks. The ratio in `aspect-ratio: auto <ratio>` also is that of the content box now.
