# Sinter

**A lightweight web browser written in Rust: its own engine, Bloomery, a privacy-focused
network layer and a native Windows 11 shell.**

> [!WARNING]
> **Sinter is in early development (pre-alpha).** There is no release yet and nothing is
> ready for daily use. Many websites, in particular large web applications (video sites,
> webmail, office suites, banking), do not work. The code is published so that people can
> follow the work, try it from source and give feedback. Expect breaking changes, missing
> features and bugs.

![Sinter start page](design/screenshots/m5s-start-page.png)

## Contents

- [Why Sinter](#why-sinter)
- [The Bloomery engine](#the-bloomery-engine)
- [Status](#status)
- [What works today](#what-works-today)
- [What does not work yet](#what-does-not-work-yet)
- [Roadmap](#roadmap)
- [Building from source](#building-from-source)
- [Using Sinter](#using-sinter)
- [Architecture](#architecture)
- [Privacy and responsible use](#privacy-and-responsible-use)
- [Contributing](#contributing)
- [License](#license)
- [Trademarks](#trademarks)

## Why Sinter

Most browsers today share one of three large engines. Sinter has its own, written from the web
standards (WHATWG, W3C, IETF) in Rust, with three goals:

1. **Light on the system.** A single-process design, a small memory footprint and no
   background services, so that reading the web does not slow the computer down. Memory use
   will be measured against mainstream browsers on every milestone.
2. **Private by default.** Encrypted DNS, Encrypted Client Hello, no telemetry, no account,
   search engines that work without tracking.
3. **Safe code.** Written entirely in Rust; the engine crates forbid `unsafe`, and the few `unsafe`
   blocks in the Windows shell (Win32/COM calls) each carry a `// SAFETY:` explanation.

Sinter does not aim to replace mainstream browsers for every site soon. The first target is
the reading web: articles, news, Wikipedia, documentation, forums and search.

## The Bloomery engine

**Sinter** is the browser: the window, tabs, settings and network layer. **Bloomery** is the
engine inside it, the part that turns HTML and CSS into the page you see. A bloomery is the
furnace in which iron was first smelted, and sintering is how metal powder becomes a solid part.

Bloomery is not based on Blink, WebKit or Gecko. It has its own style cascade, block and inline
layout, positioning, display list, hit testing and text selection. It builds on these Rust
libraries for well-defined parts:

| Part | Done by |
|---|---|
| HTML parsing | html5ever |
| CSS tokenizing | cssparser |
| Flexbox and grid algorithms | taffy |
| SVG drawing | resvg |
| JavaScript language | [boa](https://github.com/boa-dev/boa); the web APIs around it (DOM, events, `fetch`, ...) are Sinter's |
| Drawing text and shapes on screen | Direct2D and DirectWrite, in the Windows shell |

The engine is the `sinter-dom`, `sinter-style`, `sinter-layout`, `sinter-image` and
`sinter-render` crates. They contain no `unsafe` code and nothing specific to Windows.

**What it can and cannot do, in short**

| Can | Cannot yet |
|---|---|
| Articles, news, documentation and other pages made mostly of text and images | Large web applications: webmail, office suites, banking |
| Modern CSS layout: flexbox, grid, sticky, media queries, web fonts | Transforms, transitions, animations, shadows, filters, `opacity` |
| PNG, JPEG, GIF (first frame), WebP, SVG and ICO images; video and audio files | Streaming video (YouTube and similar sites), Canvas, WebGL |
| Scripts and ES modules, single-page navigation, some React sites | Workers, IndexedDB, WebSocket, `Intl`; fast execution of heavy scripts (no JIT) |
| Forms, selection, find on page, zoom, light and dark mode | Screen readers, extensions |

How some real sites did in December 2026, rendered headless with scripts on:

| Site | Result |
|---|---|
| Wikipedia, docs.rs | Render |
| BBC News, react.dev | Render, with their scripts running; loading is slow |
| GitHub | Loads and shows icons, but the layout is mostly unstyled |
| YouTube | Only the page skeleton; no video |
| The Verge | Did not finish loading |

Details are in [What works today](#what-works-today) and
[What does not work yet](#what-does-not-work-yet).

## Status

| Area | State |
|---|---|
| Platform | Windows 10/11 x64 only (the engine crates are platform-neutral; other shells may follow) |
| Releases | None yet; build from source |
| Daily use | Not recommended yet |
| Tests | 258 unit tests; `cargo clippy` and `cargo deny` clean |

Progress is tracked milestone by milestone in [docs/architecture.md](docs/architecture.md),
with screenshots in [design/screenshots](design/screenshots).

## What works today

**Network**
- Encrypted DNS only (DNS over HTTPS / TLS), HTTPS only (plain `http:` is upgraded).
- HTTP/1.1 and HTTP/2 with connection reuse, Encrypted Client Hello, an HTTP cache (in
  memory) and cookies (persistent ones saved to disk).
- Automatic fallback routes when a connection looks blocked (TLS ClientHello fragmentation,
  optional user-configured SOCKS5/HTTP proxy), and a shield popover that shows how each page
  was reached.

**Rendering**
- HTML parsing with html5ever; CSS cascade with most selectors (`:is`, `:where`, `:has`,
  `:not`, `:nth-*`, attribute selectors, `::before`/`::after`), and `:hover`, `:active` and
  `:focus` states.
- Block and inline layout, floats, `position` (including `fixed` and `sticky`), flexbox and
  grid (via taffy), tables, `overflow` clipping and scroll containers, `z-index`.
- Media queries, web fonts (`@font-face` with WOFF2/WOFF/TTF/OTF) and installed fonts,
  backgrounds (colors, images, linear gradients), rounded corners.
- Images: PNG, JPEG, GIF, WebP, ICO and SVG, including inline `<svg>` with CSS `fill` and `stroke`.

**Scripting** (boa, a JavaScript engine written in Rust)
- Classic scripts and ES modules (`import`/`export`).
- Common web APIs: `URL`, `URLSearchParams`, `TextEncoder`/`TextDecoder`, `atob`/`btoa`,
  `crypto.getRandomValues`, `AbortController`, `structuredClone`, `dataset`, `FormData`,
  `Headers`/`Request`/`Response`, `Blob`/`File` with `URL.createObjectURL`, `DOMParser`,
  `MessageChannel`, `EventTarget`, `DOMException`, event constructors
  (`MouseEvent`, `KeyboardEvent`, ...) and `customElements`, all implemented natively in Rust.
- Scripts a page inserts later (`<script src>` and inline), with `document.currentScript`,
  so bundles that load their chunks on demand (webpack, Turbopack) keep going.
- DOM reading and mutation, events, timers, `requestAnimationFrame`, `localStorage`,
  `fetch()` and `XMLHttpRequest` with request bodies and custom headers, and cross-origin
  requests under CORS (preflights, credentials modes, `no-cors` opaque responses).
- `MutationObserver`, and `history.pushState`/`replaceState` with `popstate` on back and
  forward, so single-page apps can change the URL without a reload.
- Layout geometry (`getBoundingClientRect`, `offset*`, scrolling APIs), `matchMedia`.

**Browser**
- Tabs, history, smooth scrolling, zoom remembered per site, find on page (Ctrl+F),
  text selection and copy.
- Form controls: typing, checkboxes, radio buttons, selects, GET and POST submission
  (URL-encoded, multipart without files, plain text), cookies kept across restarts, with
  `input`/`change`/`submit` events for scripts.
- A customizable start page: favorites with site logos, privacy report, six built-in wallpapers (or a random
  one each time), and a choice of search engine (DuckDuckGo by default, plus Google, Bing,
  Yandex, Brave Search, Startpage, Ecosia, Mojeek and Wikipedia).
- Light and dark mode, following Windows or set in settings, Mica window material.

**Video and audio**
- `<video>` and `<audio>` with their script API: MP4, MP3, AAC, WAV, FLAC and WebM files, with
  the decoders Windows has installed (H.264, AAC and MP3; AV1, VP9 and HEVC when present).
- HTTP files are fetched in ranges by Sinter's own network layer; Windows opens no connection.
- Controls with play/pause, scrubber, times, volume and full screen, also by keyboard.
- Autoplay with sound waits for a click on the page; videos in background tabs wait.

## What does not work yet

Being honest about the gaps matters more than a long feature list:

- **Modern web applications.** Many browser APIs that frameworks rely on
  (a live `IntersectionObserver` and `ResizeObserver`, `FileReader`, Web Workers, IndexedDB,
  WebSocket, Canvas, WebGL) are missing, so sites built on
  large JavaScript frameworks usually fail or show an empty page.
- **Speed of heavy scripts.** boa is an interpreter without a JIT, and it compiles every function
  of a script up front; script-heavy pages are slow. Measurements and plans are in
  [docs/js-performance.md](docs/js-performance.md).
- **Streaming video.** Video and audio files play, but YouTube and similar sites need Media
  Source Extensions, which are missing. Files are decoded inside the browser process, not in a
  sandbox yet. The plan is in the [media roadmap](#video-and-audio). Protected streaming (DRM)
  is not planned.
- **Logins on modern sites.** POST forms and saved cookies work, but many sign-in pages are
  built with JavaScript Sinter cannot run yet, or need captchas or file uploads.
- **Some search engines.** Google and Yandex result pages need more JavaScript than Sinter
  runs today, and some sites show bot checks; they are marked "may need JavaScript".
- **CSS gaps.** Transforms, transitions and animations, shadows,
  filters, `opacity`, multiple backgrounds and more.
- **Accessibility.** No screen reader (UI Automation) support yet.
- **Extensions, sync, password manager, downloads manager:** not available.

The full list of known gaps is kept in [docs/architecture.md](docs/architecture.md#known-gaps-after-m5).

## Roadmap

Done (pre-alpha milestones): engine foundations (M1–M3), layout and images (M4), page
fidelity, forms, selection and find, fixed/sticky/scrolling, web fonts, script APIs and the
new start page (M5–M5g), video and audio files with controls (M6a–M6d).

Next, roughly in this order:

1. **Network:** a disk cache, cookie controls in settings (clear, block third-party),
   the Public Suffix List.
2. **Interactivity:** incremental restyling, `outline`, keyboard focus for links and buttons.
3. **Script compatibility:** the browser APIs frameworks need most, import maps, elements
   with an `id` as global variables.
4. **Memory benchmarks:** a published comparison with mainstream browsers on a fixed set of
   sites, tracked per release.
5. **Accessibility:** UI Automation provider (Narrator), high-contrast themes.
6. **First preview release** for the reading web, with an "open in your default browser"
   button for sites Sinter cannot show yet.

### Video and audio

What is missing after M6d, in the planned order. Each step ends working and tested.

| Step | What it adds | Done when |
|---|---|---|
| **M6e Everyday use** | `waiting` event and a buffering indicator, sound that follows a change of the default output device, controls reachable with Tab, rotated phone videos | A slow connection shows that it is loading; plugging in headphones moves the sound |
| **M6f Sandboxed decoding** | The decoder runs in its own process with few rights, behind the existing `Decoder` trait. Needed before the first preview release: media files are untrusted input | A crash in the decoder stops one video, not the browser |
| **M6g Missing media APIs** | Script Fullscreen API, `playbackRate`, `played`, `object-fit` and `crossorigin` for videos, WebVTT captions | Sites with their own player controls work |
| **M6h Streaming** | Media Source Extensions (`MediaSource`, `SourceBuffer`) with adaptive quality chosen by the site. The largest step; it also depends on faster scripts | A YouTube video plays from start to end |
| **M6i Speed and formats** | Hardware decoding (Direct3D 11), HDR tone mapping, Ogg, and pure-Rust decoders for formats Windows lacks where their licenses fit | 4K at 60 frames per second plays smoothly on a PC with hardware decoding |

Screen reader support for the controls comes with the UI Automation provider (item 5 above).
DRM (Encrypted Media Extensions) is not planned.

## Building from source

Requirements:

- Windows 10 or 11, x64.
- [Rust](https://rustup.rs/) 1.91 or newer (stable, MSVC toolchain).
- Visual Studio Build Tools with the "Desktop development with C++" workload (for the MSVC
  linker and Windows SDK).

```powershell
git clone https://github.com/osw4ldd/sinter-browser.git
cd sinter-browser
cargo run --release -p sinter-shell
```

A debug build (`cargo run -p sinter-shell`) builds faster but runs scripts much more slowly.

Checks:

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets
cargo deny check        # licenses and RustSec advisories (cargo install cargo-deny)
```

## Using Sinter

```powershell
sinter                                   # start page
sinter https://en.wikipedia.org/         # open a page
sinter C:\path\to\page.html              # open a local file
```

Network options:

| Option | Effect |
|---|---|
| `--proxy socks5://host:port` / `--proxy http://host:port` | Last-resort route when direct attempts look blocked (also `SINTER_PROXY`) |
| `--fragment auto\|always\|never` | Split the TLS ClientHello: only after a block (default), always, or never |
| `--no-ech` | Do not use Encrypted Client Hello even when the site publishes a key |

Click the shield in the address field to see how the current page was reached.
Settings are kept in `%APPDATA%\Sinter\settings.txt` and can be changed at `sinter://settings`:
the gear button in the toolbar, Ctrl+, or `://settings` in the address field. The start page's
Edit button has its own options. The theme can follow Windows or stay light or dark.

Shortcuts:

| Keys | Action |
|---|---|
| Ctrl+L | Focus the address field (type an address or search words) |
| Ctrl+T / Ctrl+W | New tab / close tab |
| Ctrl+F | Find on page (Enter next, Shift+Enter previous, Esc closes) |
| Ctrl+A / Ctrl+C | Select all page text / copy the selection |
| Ctrl+plus / Ctrl+minus / Ctrl+0 | Zoom in / out / reset (also Ctrl+wheel and touchpad pinch) |
| Ctrl+D | Add the page to the start page's favorites |
| Ctrl+, | Settings |

Headless rendering, for testing without a window:

```powershell
sinter --screenshot page.png --width 1200 [--js] [--find TEXT] [--scroll Y] https://example.com/
```

`--js` runs the page's scripts first (load events, script requests and timers due in the
first second); `--scroll` renders one 800 px tall viewport at that scroll position.

Default favorites ship with their logos. Other favorites get theirs from the site itself while you
are visiting it, saved in `%APPDATA%\Sinter\icons`; opening the start page contacts no site.

## Architecture

| Crate | Role |
|---|---|
| `sinter-net` | Encrypted DNS (DoH/DoT), HTTP/1.1 + HTTP/2, cookies, cache, ECH, fragmentation, proxies, block fallback |
| `sinter-dom` | html5ever parsing into an arena DOM |
| `sinter-style` | CSS parsing, selectors, cascade, computed values, media queries, `@font-face` |
| `sinter-layout` | Block and inline formatting, floats, positioning, flexbox/grid via taffy |
| `sinter-image` | PNG/JPEG/GIF/WebP/ICO decoding, SVG via resvg |
| `sinter-render` | Display list, hit testing, text index, forms, web font unpacking |
| `sinter-media` | Media decoding (Windows Media Foundation) and the playback clock |
| `sinter-js` | JavaScript realm on boa_engine: ES modules, DOM, events, timers, `fetch`, XHR, geometry, storage |
| `sinter-shell` | Windows shell: Win32, Direct2D/DirectWrite, Mica, tabs, built-in pages |

Pipeline: network → HTML parser → DOM → style → layout → display list → Direct2D. The crates from
`sinter-dom` to `sinter-render` together are Bloomery.
Design decisions and the milestone log are in [docs/architecture.md](docs/architecture.md);
design notes in [design/handoff](design/handoff).

Development is assisted by AI coding tools (Claude Code for architecture, code and review;
Gemini for some self-contained drafts such as decoders, page templates and wallpapers, which
are reviewed before they are merged). The design notes record which parts were drafted that way.

## Privacy and responsible use

Sinter sends no telemetry and has no accounts. Its network layer uses published, standard
privacy technologies: encrypted DNS (RFC 8484, RFC 7858), Encrypted Client Hello, standard TLS
record framing and ordinary SOCKS5/HTTP proxies that you configure yourself. It does not hide
that you are using it, does not ship or recommend proxy servers, and does not defeat
authentication or access controls of any site. Laws about network tools differ between
countries; you are responsible for using Sinter in line with the laws and network policies
that apply to you. The software is provided "as is", without warranty (see the licenses).

## Contributing

Sinter is at an early stage, so the most useful contributions right now are:

- **Bug reports:** a page that renders wrong or fails to load, with the URL and a screenshot
  (or a headless `--screenshot` of it).
- **Small, focused pull requests** with tests.

Ground rules: Rust only (build scripts included); `unsafe` only where unavoidable, with a
`// SAFETY:` comment; `cargo test`, `cargo clippy` and `cargo deny check` must pass;
documentation and code comments in English. Please open an issue before large changes.

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option.
Unless you state otherwise, any contribution you submit for inclusion is dual-licensed the
same way, without additional terms.

Third-party dependencies keep their own licenses; see
[THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md). `vendor/boa_ast` is a patched copy of boa's
syntax tree crate ([what changed](vendor/boa_ast/SINTER.md)). The user-agent stylesheet follows the
WHATWG HTML Living Standard's rendering section, available under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The Rust logo is by the Rust
Foundation, also under CC BY 4.0. The site logos in `crates/sinter-shell/pages/icons` belong to
their owners and are not covered by this project's licenses.

## Trademarks

"Sinter" and "Bloomery" are the project's names, not registered trademarks. Safari, WebKit and Apple are
trademarks of Apple Inc.; Rust and Cargo are trademarks of the Rust Foundation; Wikipedia is
a trademark of the Wikimedia Foundation; Cloudflare is a trademark of Cloudflare, Inc.; Google, Bing,
Yandex and other search engine names are trademarks of their owners. Sinter is not affiliated
with or endorsed by any of them.
