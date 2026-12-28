With `--streaming`, an element right under `<body>` that has no background and no border is now
drawn with its own `opacity`, `transform`, `overflow`, `box-shadow`, `outline`, `visibility` and
`object-fit`, and the borders of a table there with `border-collapse: collapse` are collapsed. They
were ignored there without a warning.
