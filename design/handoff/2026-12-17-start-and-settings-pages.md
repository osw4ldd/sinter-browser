# Handoff: start and settings page design (2026-12-17)

Model: Gemini 4 Neon (High) via agy, headless, sandboxed, file tools only.

## Request

Design two built-in pages for "Sinter", a small independent web browser for Windows 11 (Safari-inspired calm design, Fluent-native feel). Write exactly two files in the current directory with file-writing tools only: `start.html` and `settings.html`. Do not run shell commands. Then write `reply.md` explaining the design choices in 10 lines or fewer.

The pages are rendered by Sinter's own engine, which supports ONLY this CSS: type/class/id/attribute/descendant/child selectors (no :hover, :focus, ::before/::after, @media, @font-face, var(), calc(), transitions, animations, transforms, shadows, gradients, filters, opacity, background-image); properties: display (block, inline, inline-block, flex, inline-flex, grid, none), position, top/right/bottom/left, float, margin, padding, border, border-width/color/style, border-radius (ONE value applied to all corners), width/height/min-/max-, box-sizing, color, background-color, font-family (use `system-ui`), font-size (px/em/rem), font-weight, font-style, line-height, text-align, text-decoration, white-space, visibility, flex-direction/wrap/grow/shrink/basis/flex, justify-content, align-items, align-self, gap/row-gap/column-gap, grid-template-columns with repeat(auto-fill, minmax(...)), grid-column/row spans.
Colors: ONLY CSS system colors, never hex/rgb/hsl/named colors: Canvas, CanvasText, LinkText, AccentColor, AccentColorText, GrayText, ButtonFace (subtle tile/control fill), ButtonBorder (hairline), transparent. Include `<meta name="color-scheme" content="light dark">`. Spacing on an 8 px grid (4 px allowed for tight gaps). No images, no scripts, no external resources, no emoji.

Rust code generates the dynamic markup and substitutes it for placeholders. Keep these exact class names and placeholders; style them.

start.html (title "Start Page"): a centered column (max-width ~880px). Heading "Favorites". Placeholder `{{FAVORITES}}` stands for either
  `<div class="favorites">` + N × `<a class="tile" href="URL"><span class="monogram">L</span><span class="name">Title</span></a>` + `</div>`
  (monogram = one uppercase letter in a 48px circle using AccentColor/AccentColorText; name below, one line, GrayText-ish small text; tiles in a responsive grid ~ 96px wide), or
  `<p class="empty">No favorites yet. Press Ctrl+D on any page to add it here.</p>`.
Below, a quiet second section "Privacy" with placeholder `{{PRIVACY}}` standing for `<ul class="facts"><li><b>Encrypted DNS</b><span>…</span></li>…</ul>` (style as a ButtonFace card with rows). Footer link `<a href="sinter://settings">Settings</a>` and `<a href="sinter://welcome">About Sinter</a>`.

settings.html (title "Settings"): a centered column (max-width ~640px), heading "Settings". Placeholder `{{SECTIONS}}` stands for N ×
  `<section class="group"><h2>Group title</h2>` + M × `<div class="row"><div class="label"><span class="title">Row title</span><span class="hint">Explanation</span></div><div class="control">CONTROL</div></div>` + `</section>`,
  where CONTROL is either a segmented control `<span class="segmented"><a class="seg on" href="…">Auto</a><a class="seg" href="…">Always</a></span>` (selected = class "seg on": AccentColor fill, AccentColorText) or a plain action link `<a class="action" href="…">Remove</a>`.
Groups are ButtonFace cards with rounded corners, rows separated by ButtonBorder hairlines, label left, control right (flex). After the sections, `<p class="note">{{NOTE}}</p>` in GrayText.

## Response

- **Shared calm hierarchy**: Both pages center generous `Canvas` whitespace (`880px` on Start Page, `640px` on Settings) with Windows 11 `system-ui` typography (`20px`/`24px` page headings, `13px` quiet `GrayText` section labels, `14px` primary rows) and strict `8px` spacing (`4px` for tight inner gaps).
- **System-color surface depth**: Without shadows or opacity, elevation comes from `ButtonFace` cards bordered by `1px solid ButtonBorder` hairlines over `Canvas`, while recessed `.segmented` tracks step back to `Canvas` so active `.on` pills pop cleanly in `AccentColor`/`AccentColorText` across light and dark modes.
- **Fluent-native radii & geometry**: Cards and segmented tracks share `8px` single-value corner radii, while inner `.seg` items use `4px` inside `4px` track padding for concentric corners; `48px` favorite monograms use `border-radius: 24px` for a guaranteed circle.
- **Pseudo-class-free dividers**: Placing `<h2>` headers inside `.privacy` and `.group` cards lets every `.facts li` and `.row` use `border-top: 1px solid ButtonBorder`—producing crisp separators with no stray bottom border and no `:first-child`/`:last-child` or `+` selectors.
- **Responsive & engine-safe CSS**: `.favorites` flows via `repeat(auto-fill, minmax(96px, 1fr))`, `.facts li` turns list items into `flex` rows (suppressing markers without `list-style`), `.label` flexes with `min-width: 0` beside `flex-shrink: 0` controls, and `.segmented .on` avoids compound class selectors.
- **Quiet visual balance**: Favorite names stay single-line in `GrayText` below centered accent monograms, empty state sits in a matching `ButtonFace` card, action links align flush-right in `LinkText`, and footer links rest quietly below a single hairline.

## Claude Code review

- Templates used unchanged as `crates/sinter-shell/pages/start.html` and `settings.html`; Rust (`settings.rs`) generates and escapes the dynamic markup.
- Checked: only system colors, no unsupported CSS, no scripts or external resources.
- Exposed an engine bug: percentage `max-width` collapsed flex items' intrinsic width to 0 (favorite names were off-centre). Fixed in layout (percentages count as none for intrinsic sizes), with a regression test.
- Engine additions made for these pages: `border-radius` (single value) and the system colors AccentColor, AccentColorText, GrayText, ButtonFace, ButtonBorder.
- Screenshots: `design/screenshots/m4b-start-page-dark.jpg`, `m4b-settings-dark.jpg`.
