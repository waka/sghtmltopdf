A grid or flex item no longer lets its children's margins escape it, so the content after
the container no longer overlaps the item's last child. The item was measured with the
margins of its first and last children taken out of it but laid out with them inside, so
it came out shorter than its content. The same rule now applies to the other boxes that
establish their own formatting context (floats, absolutely positioned boxes,
`inline-block`, table cells and captions, and `overflow` other than `visible`): their
backgrounds cover their children's margins, and an empty one keeps both of its own margins.
