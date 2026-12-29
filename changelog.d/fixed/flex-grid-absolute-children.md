A `position: absolute` or `fixed` child directly in a `display: flex` or `display: grid`
container is no longer laid out as an item: it takes no room, no gap and no grid cell, and
its offsets place it in the padding box of its nearest positioned ancestor (`fixed`: the page
area). With `auto` offsets, an `absolute` child is aligned as the container's only item would
be.
