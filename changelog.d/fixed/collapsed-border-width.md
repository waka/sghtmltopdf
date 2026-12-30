A table with `border-collapse: collapse` now shares each border between the two cells beside it, as
CSS 2.1 section 17.6.2 says and browsers do. Each cell kept its whole border before, so with 1px
borders every row was 1px too tall, and a long table took more pages. The collapsed borders are now
drawn above the backgrounds of the cells, and a table without cells has no border.
