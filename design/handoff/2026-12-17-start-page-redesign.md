# Start page redesign (2026-12-17)

Lead and review: Claude (Opus). Drafts: Gemini 4 Neon (High), two parallel jobs through `agy`.

## Jobs

1. **Wallpapers** — six original abstract SVGs (`crates/sinter-shell/pages/wallpapers/`):
   dunes, tide, meadow, dawn (light), dusk, aurora (dark). Brief: layered wave/dune shapes,
   no reproduction of any existing product wallpaper, resvg-safe elements only, at most 4 KB each.
   Review: element allow-list and size checked by script (2.6 to 3.8 KB, no external references);
   all six rendered headless.
2. **Template** — `crates/sinter-shell/pages/start.html`: material cards over the wallpaper,
   Edit/Done pill, customize panel. Brief listed the CSS subset the engine supports and the exact
   fragments the shell generates. Review changes: thumbnails use flex stretch instead of
   `height: 100%` (the percentage did not resolve inside the link), 4 thumbnail columns, 48 px tall.

## Shell side (Claude)

`settings.rs`: sections (`start-favorites`, `start-privacy`), `background`, `wallpaper`
(`random` or a key), nine search engines with a `needs_javascript` flag, `start_page(customize, seed)`,
wallpapers inlined as `data:image/svg+xml` URLs (thumbnails resized to 240x150 before rasterizing).

## Search engine check (headless, `--js`)

Bing renders results; Google returns an empty page; Ecosia shows a bot check; Yandex timed out
in the debug build. The "may need JavaScript" labels on Google, Yandex and Ecosia stand.
