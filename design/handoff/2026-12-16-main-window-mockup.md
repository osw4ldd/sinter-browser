# Handoff 2026-12-16 — Main window mockup (Safari Compact layout)

- **External model:** gemini-4-neon-high via Antigravity CLI (`agy -p ... --model gemini-4-neon-high`)
- **Connection test:** OK (exit 0, ~32 KB response)
- **Requested by:** DESIGNER

## Prompt (summary)
Native macOS main window for safarust, Safari "Compact" tab layout, strict Apple HIG:
unified titlebar+toolbar, tabs in toolbar, centered expanding address field, privacy
shield indicator with anti-censorship popover (DoH / ECH / fragmentation / proxy),
vibrancy sidebar (Tab Groups, Bookmarks, Reading List), favorites start page.
Constraints: semantic system colors only, system font, SF Symbols, 8pt grid,
continuous corners. Deliverables: ASCII wireframe (Light), Dark notes, element
table, toolbar identifiers, accessibility notes. No code.

## Decision (Claude Code)
- **Layout accepted** as the reference: 40pt unified toolbar, 240pt sidebar, 8pt grid,
  centered address field, shield indicator, favorites grid.
- **Platform pivot (same day):** the project owner asked to retarget the shell to
  **Windows** (Rust). The macOS-specific parts of this spec (NSVisualEffectView
  materials, SF Symbols, NSToolbar identifiers) are kept for a future
  `safarust-shell-macos`; the Windows shell maps them to Fluent equivalents:
  - `.sidebar` / `.headerView` vibrancy → Mica (`DWMSBT_MAINWINDOW`) + Mica Alt for tabs
  - SF Symbols → Segoe Fluent Icons (`shield.lefthalf.filled` → U+E83D-family shield glyph, TBD)
  - SF Pro → Segoe UI Variable via DirectWrite (system font, not embedded)
  - semantic NSColor → `GetSysColor` / `UISettings` theme colors + DWM immersive dark mode
  - traffic lights (left) → Windows caption buttons (right), per Windows guidelines
- **Rejected:** none of the layout; platform-specific items deferred as above.

## Raw output
Below is the native macOS UI design mockup and AppKit component specification for **safarust** in Safari-style **Compact** tab layout, adhering strictly to Apple Human Interface Guidelines (8pt spatial grid, continuous superellipse corners, system San Francisco typography, SF Symbols, and semantic `NSColor` / `NSVisualEffectView` materials with no hardcoded colors).

---

## 1) ASCII Wireframe — Light Mode

### 1A. Main Window (Resting State — Start Page, Sidebar Open)

Reference canvas: **1280 × 800 pt** (`160×8` by `100×8`). Unified compact toolbar height: **40 pt** (`5×8`). Sidebar width: **240 pt** (`30×8`). All rounded surfaces use `CALayerCornerCurve.continuous`.

```text
╭──────────────────────────┬───────────────────────────────────────────────────────────────────────────╮
│  ●  ●  ●            [|]  │ ‹ ›   [G GitHub ]  ╭─[◐]──── Search or enter website ───↻─╮  [R Rust] + ❐ │
├──────────────────────────┼───────────────────────────────────────────────────────────────────────────┤
│                          │░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░ ░│
│  [≡]  Start Page         │░                                                                         ░│
│  ──────────────────────  │░                                                                         ░│
│                          │░       Favorites                                                         ░│
│  TAB GROUPS              │░                                                                         ░│
│  ╭────────────────────╮  │░       ╭──────╮   ╭──────╮   ╭──────╮   ╭──────╮   ╭──────╮   ╭──────╮   ░│
│  │ ⊞  Personal      3 │  │░       │  R   │   │  G   │   │  W   │   │  A   │   │  M   │   │  C   │   ░│
│  ╰────────────────────╯  │░       │      │   │      │   │      │   │      │   │      │   │      │   ░│
│    ⊞  Research      8    │░       ╰──────╯   ╰──────╯   ╰──────╯   ╰──────╯   ╰──────╯   ╰──────╯   ░│
│    ⊞  Privacy Lab   4    │░       Rust Lang   GitHub    Wikipedia   Apple      MDN Docs  Crates.io  ░│
│                          │░                                                                         ░│
│  BOOKMARKS               │░       ╭──────╮   ╭──────╮   ╭──────╮   ╭──────╮   ╭──────╮   ╭──────╮   ░│
│  ▾ ▭  Favorites          │░       │  O   │   │  T   │   │  E   │   │  L   │   │  H   │   │  +   │   ░│
│      ○  Rust Docs        │░       │      │   │      │   │      │   │      │   │      │   │      │   ░│
│      ○  Apple HIG        │░       ╰──────╯   ╰──────╯   ╰──────╯   ╰──────╯   ╰──────╯   ╰──────╯   ░│
│  ▸ ▭  Systems Dev        │░       OONI Test  Tor Proj    EFF.org    Lobsters  HN News    Add Site   ░│
│  ▸ ▭  Anti-Censorship    │░                                                                         ░│
│                          │░                                                                         ░│
│  READING LIST            │░                                                                         ░│
│    oo Unread        5    │░                                                                         ░│
│    oo All Saved    19    │░                                                                         ░│
│                          │░                                                                         ░│
│                          │░                                                                         ░│
│                          │░                                                                         ░│
│  (.sidebar material)     │░                                                                  [≡≡≡]  ░│
╰──────────────────────────┴───────────────────────────────────────────────────────────────────────────╯
 <-- 240 pt (30×8 grid) --> <------------------------ 1040 pt (130×8 grid) --------------------------->
```

**Wireframe Legend (SF Symbols & Chrome):**
- `● ● ●` — System window controls (Close, Minimize, Zoom), inset 16pt from leading edge
- `[|]` — `sidebar.leading` (Sidebar toggle, positioned in sidebar half of unified toolbar)
- `│` (top bar) — `NSToolbarItem.Identifier.sidebarTrackingSeparator` aligned with split divider
- `‹ ›` — `chevron.backward`, `chevron.forward`
- `[G GitHub ]`, `[R Rust]` — Inactive compact tabs (32pt tall, 8pt continuous corners; hover reveals leading `xmark`)
- `╭─[◐]── ... ──↻─╮` — Active compact tab hosting centered address/search field (32pt tall, 8pt continuous corners); `[◐]` = `shield.lefthalf.filled`, `↻` = `arrow.clockwise` (hidden on blank Start Page, shown on active pages; swaps to `xmark` while loading)
- `+` — `plus` (New Tab), `❐` — `square.on.square` (Tab Overview); Share (`square.and.arrow.up`) sits immediately left of `+` (omitted in narrow viewport or shown at full 1280pt — see Section 4)
- `░` — Blurred Start Page wallpaper backdrop with semantic vibrancy scrim
- `[≡≡≡]` — `slider.horizontal.3` (Customize Start Page button, 16pt inset from bottom-trailing edges)
- Sidebar glyphs: `⊞` = `square.grid.2x2`, `▭` = `folder`, `○` = `globe`, `oo` = `eyeglasses`

---

### 1B. Active Tab — Expanded Focus State (On Click / `⌘L`)

Clicking the active tab's address area (or pressing `⌘L`) widens the active tab capsule smoothly from ~280–360pt to **440–520pt**, compresses sibling inactive tabs down to favicon + short label (minimum 40pt), left-aligns the full URL/query text with accent focus ring (`controlAccentColor`), and opens a translucent suggestions popover 8pt below the field:

```text
│  ●  ●  ●            [|]  │ ‹ ›  [G] ╔═[◐] Q https://doc.rust-lang.org/std/              (×) ╗ [R] ⬆ + ❐ │
├──────────────────────────┼──────────╨───────────────────────────────────────────────────────╨───────────┤
                                      ╭───────────────────────────────────────────────────────╮  <- 8pt gap
                                      │  TOP HIT                                              │
                                      │  ╭─────────────────────────────────────────────────╮  │
                                      │  │ ○  doc.rust-lang.org/std/ — Rust Standard Lib   │  │
                                      │  ╰─────────────────────────────────────────────────╯  │
                                      │  SEARCH SUGGESTIONS                                   │
                                      │    Q  rust std net tcpstream                          │
                                      │    Q  rust async tls clienthello                      │
                                      │  BOOKMARKS & HISTORY                                  │
                                      │    ▭  Rust Docs — std::net                            │
                                      ╰───────────────────────────────────────────────────────╯
                                       <--------- 440–520 pt (.popover material, 12pt r) ---->
```

---

### 1C. Anti-Censorship Privacy Popover (Anchored to `shield.lefthalf.filled`)

Clicking `[◐]` (`shield.lefthalf.filled`) inside the active tab opens an `NSPopover` (`.transient` behavior, `preferredEdge = .maxY`, width **320 pt** = `40×8`, padding **16 pt** = `2×8`, 12pt continuous corners):

```text
                                       ▲
                      ╭────────────────┴────────────────╮
                      │  [◐]  Connection Protected      │  <- Headline (13pt Bold) + domain Caption 1
                      │       example.org               │
                      ├─────────────────────────────────┤  <- 1pt separatorColor hairline
                      │  ◉  DNS over HTTPS (DoH)   (● ) │  <- network | Active (systemGreen) | NSSwitch
                      │     Encrypted DNS · Active      │
                      │                                 │
                      │  ◉  Encrypted Client Hello (● ) │  <- lock.fill | Active (systemGreen) | NSSwitch
                      │     ECH Verified · Active       │
                      │                                 │
                      │  ◉  ClientHello Fragment   (● ) │  <- square.split.2x1 | Active | NSSwitch
                      │     TLS Split · Active          │
                      │                                 │
                      │  ○  Proxy Routing          ( ○) │  <- server.rack | Off (secondaryLabel) | NSSwitch
                      │     Direct Connection · Off     │
                      ├─────────────────────────────────┤
                      │  Per-Site Bypass Rules…       › │  <- Body (13pt), controlAccentColor / labelColor
                      ╰─────────────────────────────────╯
                       <------- 320 pt (40×8 grid) ---->
```

---

## 2) Dark Mode Differences (`NSAppearance.Name.darkAqua`)

All colors resolve dynamically through AppKit semantic tokens and `NSVisualEffectView` vibrancy; no manual palette switching is used, but the visual hierarchy shifts in specific HIG-defined ways:

1. **Toolbar & Compact Tab Elevation Inversion:**
   - **Light mode:** The active compact tab stands out as a brighter elevated capsule (`controlBackgroundColor`) with a soft downward ambient shadow over the translucent `.titlebar` toolbar.
   - **Dark mode:** Drop shadows recede against dark chrome; separation relies instead on **surface luminance elevation** (the active tab capsule resolves brighter than the dark `.titlebar` backdrop using `quaternarySystemFill` / `controlBackgroundColor`) paired with a crisp **0.5pt–1pt inner top rim highlight** (`separatorColor` / `quaternaryLabelColor` specular edge) matching native macOS Dark Mode controls.
   - Inactive compact tabs use subtle `clear` resting fill and shift to `quaternarySystemFill` on hover rather than darkening.

2. **Sidebar Material & Desktop Tinting (`.sidebar`):**
   - In Light mode, `.sidebar` blends softly with light desktop wallpaper tinting and dark `labelColor` text.
   - In Dark mode, `.sidebar` drops to deep translucent charcoal with muted wallpaper tinting; the selected Tab Group row (`selectedContentBackgroundColor` when key, `unemphasizedSelectedContentBackgroundColor` when unfocused) uses vibrant white text (`alternateSelectedControlTextColor`) to maintain crisp legibility.

3. **Address Field Focus & Privacy Indicator (`shield.lefthalf.filled`):**
   - When active protection is on, `NSColor.systemGreen` and `NSColor.controlAccentColor` automatically brighten and slightly desaturate in Dark Aqua so glyphs do not bloom against dark chrome.
   - The expanded active-tab focus ring (`keyboardFocusIndicatorColor`) gains higher perceptual glow against the dark toolbar, ensuring unmistakable focus state.

4. **Anti-Censorship Privacy Popover (`.popover`):**
   - Gains macOS's native Dark Mode double-border treatment (subtle bright inner specular hairline + dark outer drop shadow) automatically via `NSPopover` + `.popover` material, preventing the popover from merging visually into a dark web page or Start Page behind it.
   - Inactive method glyphs (`Proxy Routing: Off`) step down cleanly to `tertiaryLabelColor` while active method status dots/badges use Dark Aqua `systemGreen`.

5. **Start Page Blurred Background & Favorites Tiles:**
   - The blurred Start Page wallpaper adds a subtle dark semantic dimming veil (`underPageBackgroundColor` at translucent vibrancy / `.underWindowBackground` material) in Dark Mode so white `labelColor` favorite titles and the "Favorites" header stay comfortably readable without harsh glare.
   - Favorite icon tiles shift from bright translucent frosted light glass (`controlBackgroundColor` / `.headerView`) to dark frosted glass with a 0.5pt `separatorColor` border so dark favicons remain legible against the tile surface.

6. **Inactive / Unfocused Window State:**
   - All `NSVisualEffectView` surfaces use `.followsWindowActiveState`, flattening vibrancy smoothly to opaque `windowBackgroundColor` (dark neutral in Dark Mode, light neutral in Light Mode) while traffic lights desaturate to `tertiaryLabelColor`.

---

## 3) Complete Component Specification Table

*Typography rule: San Francisco system font (`NSFont.preferredFont(forTextStyle:)`) exclusively. Corner rule: every rounded radius uses `CALayerCornerCurve.continuous`.*

| Element | AppKit Class | Material (`NSVisualEffectView.Material`) | SF Symbol Name | Size (pt) | Semantic Color (`NSColor`) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Main Browser Window** | `NSWindow` (`.fullSizeContentView`, `.unifiedCompact`) | None (delegated to child visual effect views) | — | Default `1280 × 800` (min `640 × 480`); system continuous corners (`10pt`–`12pt`) | `windowBackgroundColor` |
| **Window Traffic Lights** | System `NSWindow.standardWindowButton(_:)` | Inherits `.sidebar` / `.titlebar` | System close / miniaturize / zoom | `12 × 12` each; `8pt` gap; `16pt` leading inset | System traffic-light tokens (inactive: `tertiaryLabelColor`) |
| **Unified Titlebar + Toolbar** | `NSToolbar` (`.unifiedCompact`, `titleVisibility = .hidden`) | `.titlebar` (content side) / `.sidebar` (sidebar side) | — | Height `40` (`5×8`); horizontal padding `16` | `windowBackgroundColor` (backing), `separatorColor` (bottom 1pt hairline) |
| **Sidebar Tracking Separator** | `NSToolbarItem` (`.sidebarTrackingSeparator`) | None | — | `1 × 40` hairline | `separatorColor` |
| **Sidebar Toggle Button** | `NSButton` inside `NSToolbarItem` | None (toolbar hover capsule) | `sidebar.leading` | Target `32 × 28`; glyph `15pt` Regular; `8pt` corner | `secondaryLabelColor` (hover/active: `labelColor`) |
| **Back / Forward Buttons** | `NSSegmentedControl` / paired `NSButton` in `NSToolbarItemGroup` | None | `chevron.backward`, `chevron.forward` | Each `28 × 28`; glyph `13pt` Medium; `8pt` corner | `labelColor` (disabled: `quaternaryLabelColor`) |
| **Compact Tab Strip Container** | `NSView` (`NSStackView` / custom layout in `NSToolbarItem`) | None | — | Flex width; height `32` (`4×8`); `8pt` item spacing | `clear` |
| **Inactive Compact Tab** | Custom `NSView` (`NSControl` / tab cell) | None (translucent fill) | `globe` (fallback favicon), `xmark` (hover close) | Width `120`–`184` (min `40`); height `32`; `8pt` continuous corner; `12pt` Callout title; `16 × 16` favicon | Fill: `clear` (hover: `quaternarySystemFill`); border: `separatorColor` (hover); text: `secondaryLabelColor` |
| **Active Compact Tab (Resting)** | Custom `NSView` hosting `NSTextField` (centered) | `.headerView` or elevated control layer | `shield.lefthalf.filled`, `arrow.clockwise` / `xmark` | Width `280`–`360`; height `32` (`4×8`); `8pt` continuous corner; `13pt` Body centered text | Fill: `controlBackgroundColor`; border: `separatorColor`; text: `labelColor` (placeholder: `secondaryLabelColor`) |
| **Active Compact Tab (Expanded / Focused)** | Same container animated + `NSTextField` (leading-aligned) | `.headerView` | `shield.lefthalf.filled`, `magnifyingglass`, `xmark` | Width `440`–`520`; height `32`; `8pt` continuous corner; `13pt` Body text | Fill: `textBackgroundColor`; focus ring: `keyboardFocusIndicatorColor` (`controlAccentColor`); text: `labelColor` |
| **Search / URL Suggestions Popover** | `NSPopover` / child borderless `NSWindow` with `NSVisualEffectView` + `NSTableView` | `.popover` | `globe`, `magnifyingglass`, `folder` | Width matches expanded tab (`440`–`520`); row height `32` (`4×8`); padding `8`; `12pt` continuous corner | Header: `secondaryLabelColor` (`10pt` Caption 1); rows: `labelColor`; highlight: `selectedContentBackgroundColor` |
| **Privacy Indicator Button** | `NSButton` (borderless, inside leading edge of active tab) | None | `shield.lefthalf.filled` | Hit target `24 × 24`; glyph `13pt` Medium; `4pt` leading inset inside tab | Active protection: `controlAccentColor` (or `systemGreen` when all methods verified); degraded/off: `secondaryLabelColor`; warning: `systemOrange` |
| **Reload / Stop Button** | `NSButton` (borderless, inside trailing edge of active tab) | None | `arrow.clockwise` (idle) / `xmark` (loading) | Hit target `24 × 24`; glyph `12pt` Medium | `secondaryLabelColor` (hover: `labelColor`) |
| **Share Toolbar Button** | `NSButton` in `NSToolbarItem` | None | `square.and.arrow.up` | Target `32 × 28`; glyph `14pt` Regular | `secondaryLabelColor` (disabled on Start Page: `quaternaryLabelColor`) |
| **New Tab Toolbar Button** | `NSButton` in `NSToolbarItem` | None | `plus` | Target `32 × 28`; glyph `14pt` Regular | `secondaryLabelColor` (hover: `labelColor`) |
| **Tab Overview Button** | `NSButton` in `NSToolbarItem` | None | `square.on.square` | Target `32 × 28`; glyph `14pt` Regular | `secondaryLabelColor` (hover: `labelColor`) |
| **Anti-Censorship Popover** | `NSPopover` (`.transient`) + `NSVisualEffectView` | `.popover` | — | Width `320` (`40×8`); padding `16` (`2×8`); `12pt` continuous corner | Background via `.popover`; dividers: `separatorColor` |
| **Popover Header (Status + Host)** | `NSStackView` (`NSImageView` + 2 `NSTextField`) | Inherits `.popover` | `shield.lefthalf.filled` | Icon `24 × 24` (`20pt` glyph); title `13pt` Headline; host `11pt` Subheadline | Icon: `systemGreen` / `controlAccentColor`; title: `labelColor`; host: `secondaryLabelColor` |
| **Method Row: DoH** | `NSStackView` (icon, 2-line labels, `NSSwitch`) | Inherits `.popover` | `network` | Row height `40` (`5×8`); icon `16 × 16`; title `13pt` Body; subtitle `11pt` Subheadline; `NSSwitch` `.small` | Icon & status: `systemGreen` (active) / `tertiaryLabelColor` (off); title: `labelColor`; subtitle: `secondaryLabelColor` |
| **Method Row: ECH** | `NSStackView` (icon, 2-line labels, `NSSwitch`) | Inherits `.popover` | `lock.fill` | Row height `40` (`5×8`); icon `16 × 16`; `NSSwitch` `.small` | Same semantic tokens as DoH row |
| **Method Row: ClientHello Fragmentation** | `NSStackView` (icon, 2-line labels, `NSSwitch`) | Inherits `.popover` | `square.split.2x1` | Row height `40` (`5×8`); icon `16 × 16`; `NSSwitch` `.small` | Same semantic tokens as DoH row |
| **Method Row: Proxy Routing** | `NSStackView` (icon, 2-line labels, `NSSwitch`) | Inherits `.popover` | `server.rack` | Row height `40` (`5×8`); icon `16 × 16`; `NSSwitch` `.small` | Active: `controlAccentColor` / `systemGreen`; Off: `tertiaryLabelColor` |
| **Popover Footer Action Row** | `NSButton` (full-width borderless row) | Inherits `.popover` | `chevron.forward` | Height `32` (`4×8`); `13pt` Body; `8pt` corner on hover | Text: `labelColor`; chevron: `tertiaryLabelColor`; hover fill: `quaternarySystemFill` |
| **Collapsible Left Sidebar** | `NSSplitViewItem` (`.sidebar`) + `NSVisualEffectView` | `.sidebar` | — | Default width `240` (`30×8`), min `200`, max `320` | Vibrant `.sidebar` backdrop; trailing divider: `separatorColor` |
| **Sidebar Source List** | `NSOutlineView` (`style = .sourceList`) inside `NSScrollView` | Inherits `.sidebar` | — | Row height `32` (`4×8`); horizontal inset `8`; `8pt` continuous selection highlight | Selected fill: `selectedContentBackgroundColor` (unfocused: `unemphasizedSelectedContentBackgroundColor`) |
| **Sidebar Section Headers** | `NSTextField` (header cell: Tab Groups, Bookmarks, Reading List) | Inherits `.sidebar` | — | Height `24` (`3×8`); top gap `16` (`2×8`); `11pt` Subheadline Semibold | `secondaryLabelColor` |
| **Tab Groups Rows** | `NSTableCellView` (icon, title, count badge) | Inherits `.sidebar` | `square.grid.2x2` | Row height `32`; icon `16 × 16`; title `13pt` Body; badge `11pt` Subheadline tabular | Icon: `controlAccentColor`; title: `labelColor`; count: `secondaryLabelColor` (selected: `alternateSelectedControlTextColor`) |
| **Bookmarks Tree Rows** | `NSTableCellView` (disclosure, icon, title) | Inherits `.sidebar` | `folder`, `book`, `globe` | Row height `32`; icon `16 × 16`; indent `16pt` per level; `13pt` Body | Folder icon: `controlAccentColor`; bookmark icon: `secondaryLabelColor`; title: `labelColor` |
| **Reading List Rows** | `NSTableCellView` (icon, title, unread count) | Inherits `.sidebar` | `eyeglasses` | Row height `32`; icon `16 × 16`; title `13pt` Body; count `11pt` Subheadline | Icon: `controlAccentColor`; title: `labelColor`; count: `secondaryLabelColor` |
| **Start Page Backdrop** | `NSImageView` (blurred wallpaper) + `NSVisualEffectView` scrim | `.underWindowBackground` (blended `.withinWindow`) | — | Full content pane (`1040 × 760` at default) | `underPageBackgroundColor` (fallback when no wallpaper) |
| **Start Page Section Header** | `NSTextField` ("Favorites") | None (over blurred backdrop) | — | Top margin `64` (`8×8`), bottom gap `16` (`2×8`); `22pt` Title 1 Bold | `labelColor` |
| **Favorites Grid** | `NSCollectionView` (`NSCollectionViewGridLayout` / compositional) | None | — | Max width `720` (`90×8`), centered; 6 columns (adapts to 4); `24pt` (`3×8`) horizontal & vertical gutters | `clear` |
| **Favorite Site Tile** | `NSCollectionViewItem` (`NSVisualEffectView` tile + `NSImageView` + `NSTextField`) | `.headerView` (frosted tile) | `globe` (fallback), `plus` ("Add Site" tile) | Tile `64 × 64` (`8×8`), `16pt` continuous corner; favicon `32 × 32` (`4×8`); label gap `8pt`; label `11pt` Subheadline (1-line middle/tail truncation) | Tile fill: `controlBackgroundColor` translucent; border: `separatorColor` (0.5pt); title: `labelColor`; hover: subtle elevation + `quaternarySystemFill` overlay |
| **Customize Start Page Button** | `NSButton` (bezel-less frosted pill) | `.hudWindow` / `.popover` | `slider.horizontal.3` | `32 × 32` (`4×8`) circle/capsule; `16pt` (`2×8`) bottom & trailing inset; `14pt` glyph | `secondaryLabelColor` (hover: `labelColor`); border: `separatorColor` |

---

## 4) Toolbar Item Order & `NSToolbarItem` Identifiers

The `NSToolbar` uses `displayMode = .iconOnly`, `allowsUserCustomization = true`, and `autosavesConfiguration = true`. Items appear strictly in the following **left-to-right order**:

| Order | Item | `NSToolbarItem.Identifier` | Placement & Behavior |
| :---: | :--- | :--- | :--- |
| **1** | **Sidebar Toggle** | `NSToolbarItem.Identifier.toggleSidebar` (system) | Anchored on the trailing edge of the sidebar titlebar area (`isNavigational = true`, priority `.high`). Remains visible when sidebar collapses, positioned right of traffic lights. |
| **2** | **Sidebar Tracking Separator** | `NSToolbarItem.Identifier.sidebarTrackingSeparator` (system) | Automatically tracks the `NSSplitView` divider between the `.sidebar` pane and the web content pane; collapses seamlessly when the sidebar is hidden. |
| **3** | **Back / Forward Group** | `org.safarust.toolbar.navigation` (grouping `org.safarust.toolbar.back` & `org.safarust.toolbar.forward`) | Leading content-area navigation controls (`isNavigational = true`, priority `.high`). Long-press opens tab history menu. |
| **4** | **Compact Tab Strip (with Embedded Active Address Field & Privacy Shield)** | `org.safarust.toolbar.compactTabStrip` | Primary flexible center item (`minWidth = 280pt`, stretches to fill all available horizontal space, priority `.high`). Hosts inactive tabs plus the active tab capsule (which embeds `shield.lefthalf.filled`, address/search field, and reload/stop). |
| **5** | **Share** | `org.safarust.toolbar.share` (or system `NSSharingServicePickerToolbarItem`) | Trailing action group (`priority = .standard`). Disabled on Start Page; moves to toolbar overflow menu first on very narrow windows (`< 720pt`). |
| **6** | **New Tab** | `org.safarust.toolbar.newTab` | Trailing action group (`priority = .high`). Always stays accessible beside the tab strip (`⌘T`). |
| **7** | **Tab Overview** | `org.safarust.toolbar.tabOverview` | Trailing-most item (`priority = .standard`). Toggles visual grid of open tabs (`⇧⌘\`). |

**Optional Customizable Palette Items** (available in *Customize Toolbar…*, not in `defaultItems`):
- `org.safarust.toolbar.downloads` (`arrow.down.circle`)
- `org.safarust.toolbar.privacyDashboard` (`shield.lefthalf.filled` — standalone shortcut for users who prefer a toolbar-level button in addition to the in-field indicator)
- `org.safarust.toolbar.newTabGroup` (`folder.badge.plus`)
- `NSToolbarItem.Identifier.flexibleSpace`, `NSToolbarItem.Identifier.space`

**Overflow & Responsive Rules:**
- Window width `≥ 960pt`: All 7 default items visible; inactive tabs display favicon + title.
- Window width `720–959pt`: Inactive tabs compact down to favicon-only (`40pt` width) so the active tab maintains at least `280pt` for legible URL/search text.
- Window width `< 720pt`: `org.safarust.toolbar.share` and `org.safarust.toolbar.tabOverview` fold into the system `»` overflow menu while `toggleSidebar`, `navigation`, `compactTabStrip`, and `newTab` remain pinned.

---

## 5) Accessibility Notes

### VoiceOver & Keyboard Navigation
- **Focus & Reading Order:** Follows logical macOS visual flow: Sidebar Toggle → Back / Forward → Compact Tab Strip (roving `Tab Group` container; `←`/`→` moves across tabs, `⌘L` jumps directly into and expands the active address field) → Share → New Tab → Tab Overview → Sidebar Outline View (`Tab Groups`, `Bookmarks`, `Reading List`) → Web Content / Start Page Favorites Grid → Customize Start Page.
- **Key VoiceOver Attributes:**
  - **Sidebar Toggle:** Label `"Sidebar"`, Role `button`, Value `"Expanded"` / `"Collapsed"`, Hint `"Shows or hides the sidebar with Tab Groups, Bookmarks, and Reading List."`
  - **Active Compact Tab / Address Field:** Label `"Address and Search"`, Role `comboBox` (when expanded) / `textField`, Value `"example.org"` or `"Empty — Start Page"`, Hint `"Click or press Command-L to search or enter a website address."`
  - **Privacy Indicator (`shield.lefthalf.filled`):** Label `"Anti-censorship protection"`, Role `popUpButton` / `button`, Value `"Protected, 3 of 4 methods active"` (or `"Unprotected, all methods off"`), Hint `"Opens connection protection controls for DoH, ECH, ClientHello fragmentation, and proxy."`
  - **Popover Method Toggles:** Each `NSSwitch` exposes an explicit combined label and status, e.g., Label `"DNS over HTTPS"`, Role `switch`, Value `"On"` / `"Off"`, Help/Hint `"Encrypts DNS queries for this connection."` (same pattern for `"Encrypted Client Hello"`, `"ClientHello Fragmentation"`, and `"Proxy Routing"`).
  - **Inactive Compact Tabs:** Label `"[Page Title], tab [N] of [Total]"`, Role `radioButton` inside `tabGroup`; close button exposed as a custom VoiceOver action (`"Close Tab"`) rather than an extra tab stop.
  - **Favorites Grid Tiles:** Label `"[Site Name], Favorite"`, Role `button` inside `collectionView` group `"Favorites"`, Hint `"Opens [Site Name] in the current tab."`
- **Live Announcements:** Post `NSAccessibility.post(element:notification:.announcementRequested)` when toggling any anti-censorship method inside the popover (e.g., `"ClientHello fragmentation enabled. Reloading connection."`) and when the sidebar collapses/expands.
- **Full Keyboard Access:** Every interactive control responds to `Tab` / `Shift-Tab`, `Space` / `Return`, and `Esc` (dismisses privacy popover or exits expanded address field and restores the resting compact tab).

### Reduce Transparency (`accessibilityDisplayShouldReduceTransparency`)
- Replace all `NSVisualEffectView` translucent materials with solid semantic fills:
  - Sidebar `.sidebar` → opaque `windowBackgroundColor` (slightly differentiated from content via `controlBackgroundColor` or solid `1pt` `separatorColor` divider).
  - Unified toolbar `.titlebar` → opaque `windowBackgroundColor` with a solid `1pt` bottom `separatorColor` border.
  - Anti-censorship `.popover` and Search Suggestions popover → opaque `windowBackgroundColor` (Light) / `controlBackgroundColor` (Dark) with solid `1pt` `separatorColor` outline.
  - Start Page blurred wallpaper → replaced with solid `underPageBackgroundColor` (or heavily dimmed opaque scrim) and opaque `controlBackgroundColor` favorite tiles so text contrast always exceeds **7:1 (WCAG AAA)**.

### Increase Contrast (`accessibilityDisplayShouldIncreaseContrast`)
- Add explicit `1pt` strokes using `separatorColor` (which AppKit automatically intensifies in Increase Contrast mode) around:
  - Active and inactive compact tab capsules (active tab adds a `1.5pt` `controlAccentColor` or high-contrast `labelColor` outline so active vs. inactive never relies on subtle fill differences alone).
  - Every Favorite tile (`64 × 64pt`) and the Customize Start Page button.
  - The Privacy Popover perimeter and internal section dividers.
- **Never rely on color alone for anti-censorship state:** Active methods pair `systemGreen` with a filled indicator glyph (`checkmark.circle.fill`) and explicit `"Active"` text, while inactive methods pair `secondaryLabelColor` with an outlined glyph (`minus.circle`) and `"Off"` text, plus `NSSwitch` state labels (`On`/`Off` shown when system setting *Differentiate without color* is enabled).

### Reduce Motion (`accessibilityDisplayShouldReduceMotion`)
- **Active Tab Expansion (`⌘L` / Click):** Replace horizontal spring width interpolation with an instant layout swap or a brief `120ms` opacity crossfade on the text alignment change.
- **Sidebar Collapse / Expand:** Disable sliding split-view animation; snap the sidebar open/closed immediately (or crossfade content at `150ms`).
- **Privacy & Autocomplete Popovers:** Disable scale/bounce entrance; appear/dismiss via instant presentation or subtle opacity fade (`120ms`).
- **Tab Reordering & Closing:** Disable spring-rebound reflow animations; update tab slots directly.
- **Start Page:** Disable any subtle wallpaper blur transition or hover scale-up on favorite tiles (use border/fill highlight instead of scale transform).
