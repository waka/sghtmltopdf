`sghtmltopdf_image_tag` and `sghtmltopdf_stylesheet_link_tag` embed a file the engine may not
read under the options given to `render pdf:` (`allow_path`, `disable_local_file_access`,
`base_url`), not only under the global configuration. A per-action
`disable_local_file_access: true` left the image out of the PDF.
