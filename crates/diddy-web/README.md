# diddy-web

The website at <https://diddy.zip>: the landing page and `/download`, rendered on the server by one
Rust binary with every file compiled in. No JavaScript: the example views switch with radio buttons
and the FAQ uses `<details>`, so the pages work with HTML and CSS alone.

```sh
cargo run -p diddy-web          # serves on :8080 (PORT)
cargo test -p diddy-web
```

- `src/pages.rs` – the pages (maud templates), `src/style.css` – all styles, `src/icons.rs` – inline SVG icons.
- `src/rules.rs` – pure rules of the server (encoding choice, caching, path normalisation, asset names).
- `src/release.rs` – which GitHub release the download page offers: the first complete stable or
  nightly build (all six packages and `SHA256SUMS`) among the ten newest releases. GitHub is asked at
  most once every five minutes; during outages the last complete build stays, and on a cold start
  without one the page links to GitHub Releases. `/api/release` returns the same as JSON.
- `src/site.rs` – everything the server answers, kept in memory with Brotli and gzip variants. Hashed
  assets under `/assets/` are cached for a year; GET and HEAD only, security headers on every
  response, unknown paths get the landing page with 404. `/healthz` answers `ok`.

`assets/` holds the images, the two Manrope subsets (Latin and Latin Extended) and `licenses.txt`,
the third-party notices for the icons and the font.

## Image

```sh
docker build -f crates/diddy-web/Dockerfile -t homelab/diddy-web:<commit> .
```

Runs as non-root on a distroless base; `diddy-web --health` is the health check.
