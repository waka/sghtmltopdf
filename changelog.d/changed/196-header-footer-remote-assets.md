Header and footer HTML now follows `--allow-remote-assets` (#196).
A remote `<img>` or `<link rel="stylesheet">` in a header or footer used to be refused even with
the option on. With it on, those are now fetched like the ones in the body; without it they are
still refused, and local files are still never read there.
