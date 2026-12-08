Header and footer HTML now follows `--allow-remote-assets` (#196).
A remote `<img>` or `<link rel="stylesheet">` in a header or footer was refused even with the
option on; it is still refused without it, and local files are still never read there.
