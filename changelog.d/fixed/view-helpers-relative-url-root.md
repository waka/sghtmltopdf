`sghtmltopdf_image_tag`, `sghtmltopdf_stylesheet_link_tag` and `sghtmltopdf_asset_path` find
the files in `public/` of an application mounted under `relative_url_root`. They looked for
`public/<relative_url_root>/logo.png`, so the image tag fell back to a URL the engine cannot read
and the stylesheet was left out.
