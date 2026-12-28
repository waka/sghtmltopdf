Content that overflows a box with a fixed `height` now goes on to the next pages, as in browsers and wkhtmltopdf (#216).
A box that fit on the page was placed there with all its content, so what reached past the bottom of the page was lost: `<body style="height: 50px">` rendered only the first page of a document.
The background and borders still end at the declared height, `overflow: hidden` still clips, and what follows the box comes after the overflow.
