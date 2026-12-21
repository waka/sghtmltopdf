`show_as_html` now shows the images and fonts that `sghtmltopdf_image_tag` and
`sghtmltopdf_stylesheet_link_tag` reference. They pointed at file paths, which only the engine
can read, so the browser showed none of them. Under `show_as_html` they now point at the URLs the
application serves the files from, and embed the files it serves from none.
