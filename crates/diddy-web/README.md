# diddy-web

The website at <https://diddy.zip>, not the browser client (that is [`crates/diddy-browser`](../diddy-browser)):
the landing page and `/download`, rendered on the server by one Rust binary with every file compiled
in. No JavaScript: the theme picker is a group of radio buttons, and `html:has(#theme-…:checked)` in
the CSS recolours the page and swaps the pictures. Until a theme is picked, the page follows the
device: Diddy in light mode, DAAARK in dark mode.

The pages exist in English and German. `/` and `/download` answer in the language the browser prefers
(`Accept-Language`, English when it prefers neither); `/en…` and `/de…` are fixed, and links there stay
in that language.

```sh
cargo run -p diddy-web          # serves on :8080 (PORT)
cargo test -p diddy-web
```

- `src/texts.rs` – every text in both languages.
- `src/pages.rs` – the pages (maud templates), `src/style.css` – all styles, `src/icons.rs` – inline SVG icons.
- `src/rules.rs` – pure rules of the server (encoding and language choice, caching, path normalisation, asset names).
- `src/release.rs` – which GitHub release the download page offers: the first complete stable or
  nightly build (all eleven required packages and `SHA256SUMS`, plus the Arch Linux x86_64 package when the release has it) among the thirty newest
  releases. The `.ipa` for iPhone and iPad comes from that release or, as a nightly has it only when
  that app changed, from the next older one with it. GitHub is asked at most once every five minutes;
  during outages the last complete build stays, and on a cold start without one the page links to
  GitHub Releases. `/api/release` returns the same as JSON.
- `src/site.rs` – everything the server answers, kept in memory with Brotli and gzip variants. Hashed
  assets under `/assets/` are cached for a year; GET and HEAD only, security headers on every
  response, unknown paths get the landing page with 404. `/healthz` answers `ok`.

`assets/` holds the images, the Latin subsets of Bagel Fat One (headings) and Figtree (text) and
`licenses.txt`, the third-party notices for the icons and the fonts. Keep the older `og*.png` files for links already shared. The current preview is a 1200 × 630
render of [art/share.html](art/share.html) with the site's own fonts and images.

```sh
chromium --headless --window-size=1200,630 --screenshot=assets/og-yours.png "file://$PWD/art/share.html"
```

## Pictures

`assets/img/app-<language>-*` and `call-<language>-*` are screenshots of the real app at twice the size,
in a made-up community on a local homeserver; `poker-<language>` is the page of the games plugin (`diddy-games`).
A new theme on the page needs `app-{en,de}-<id>-{1280,2400}.webp`, `balloon-<id>.webp`, an entry in `THEMES`
(`src/pages.rs`) and its name in `src/texts.rs`, and its colours in `src/style.css`; a test finds a missing one.

The crew image in `assets/brand/crew.webp` at the repository root also welcomes new users in the app.
The balloon letter and the crew are rendered with Blender (Cycles) from the scripts in `art/`:

```sh
cd crates/diddy-web/art
chromium --headless --window-size=1024,1024 --screenshot=letter.png letter.html
python3 letter.py                                         # letter.npz, the inflated logo
blender -b --factory-startup -P hero.py -- diddy 1200 64  # hero-diddy.png
```

## Image

```sh
docker build -f crates/diddy-web/Dockerfile -t homelab/diddy-web:<commit> .
```

Runs as non-root on a distroless base; `diddy-web --health` is the health check.

`.github/workflows/website.yml` builds it for every pull request that changes the website. On main it
also publishes the image as `ghcr.io/diddydevs/diddy-web:main` (and `:<commit>`); the server pulls that
tag every five minutes, so a merged change is on diddy.zip without further steps. To take one back,
revert it on main.
