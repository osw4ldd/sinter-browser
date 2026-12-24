# Plan: missing web features and the speed of YouTube's watch page

Status: plan, nothing built yet. Written 24 December 2026.

## Why

YouTube's check of its clients ends in Sinter with a second-rate answer
([youtube-video-plan.md](youtube-video-plan.md)). What it looks at is not known, and this plan does
not try to find out. It makes Sinter a more complete and faster browser, which every site gains
from, and repeats the same test along the way. **YouTube may still refuse at the end.**

Rules: features follow their specifications and return what Sinter really does. No values made up
to look like another browser, no work on the check itself.

## What was measured

Uses in YouTube's four large scripts (player, two parts of the application, animations):

| Feature | Uses | In Sinter |
|---|---:|---|
| Canvas, `getContext("2d")` | 19 | returns `null`; one script fails because of it |
| `Intl` (`DateTimeFormat`, `NumberFormat`, `Segmenter`) | 12 | missing; also stops The Verge |
| `element.animate()` | 22 | missing |
| WebGL | 3 | missing |

Watch page, one run of 85 s: 69 s of script.

- 60 s of it are in single tasks longer than 200 ms. YouTube's check, about 0.6 s of work in 49
  slices, has to wait for its turn between them and ends after about 55 s.
- One timer takes 10.1 s, and the promise callbacks it leaves behind 3.6 s.
- The application's bundle takes 10.7 s, the player's script 4.3 s.
- DOM calls take 10.8 s, among them `appendChild` 5.5 s (4,484 calls), `createElement` 1.5 s,
  `importNode` 1.5 s (227 calls) and `removeAttribute` 0.8 s. Whether these times include scripts
  that the calls start is to be checked first.

## Part A: features

| Step | Work | Done when | Size |
|---|---|---|---|
| A1 `Intl` | The vendored boa has it behind a feature flag, with data from ICU4X (Rust, Unicode licence, already allowed). Switch it on, check what is incomplete, measure the size of the exe and the start time | Dates and numbers in Turkish and English match expected texts; The Verge gets past its error | Small |
| A2 Canvas: drawing core | New crate `sinter-canvas` on `tiny-skia` (Rust, already used for SVG): paths, fill, stroke, transforms, clip, gradients, patterns, blend modes, images, pixel access, state stack. Limits on size and memory | Pixel tests for each operation; huge or invalid sizes give errors, not crashes | Medium |
| A3 Canvas: pages | `CanvasRenderingContext2D`, `Path2D`, `ImageData`, `toDataURL`, `toBlob`, `drawImage` from images, canvases and video; layout as a replaced element; painting in the window. Pixels from another site's image make the canvas unreadable, as the standard asks | Own test page; `lottie-light.js` runs; a chart library draws | Large |
| A4 Canvas: text | `fillText`, `strokeText`, `measureText` with the page's fonts, using glyph outlines from DirectWrite | Text matches the page's own text in size and position | Medium |
| A5 Transforms and animations | CSS `transform`, transitions, `@keyframes`, `element.animate()` | Moves and fades run at the display's rate without a new layout per frame | Large |
| A6 Streaming video | Steps V1 to V3 of the video plan | As written there | Large |
| A7 WebGL | Needs a decision first: the usual library (ANGLE) is C++, and the Rust way (`wgpu`) does not accept WebGL 1 shaders as they are | Decision written down | Very large |

## Part B: speed of the watch page

| Step | Work | Done when | Size |
|---|---|---|---|
| B1 Find the cost | Native profile of the 13.7 s timer, the bundle and the DOM calls; count the function calls behind them | A list with seconds per cause | Small |
| B2 DOM calls | The most expensive ones from B1; `importNode` and `appendChild` are the candidates | DOM time halved | Medium |
| B3 Engine | What B1 shows. Known gaps to V8 without its JIT: classes and getters 24×, `JSON` 26×, allocation 13× | At least 25 % fewer cycles on the watch page | Large, uncertain |
| B4 Bundle | Keep prepared scripts for the next page of the same site, in memory | A second visit skips the preparation | Medium |

Aim: the check ends within 30 s, before the first minute of video data runs out. Today: 55 s.
Interpreters have limits; without a JIT YouTube will stay slower than in other browsers.

## Order

1. **A1**, the smallest step with a certain gain.
2. **B1**, so that the work on speed rests on numbers.
3. **A2, A3, A4**: canvas. The drawing core has no ties to the rest and can be written at the same
   time as B2.
4. **B2, B3**.
5. Then a new decision: A5, A6 or A7.

**YouTube is tried again after steps 1, 3 and 4** with the test that leaves the page alone. If the
answer changes, streaming video (A6) comes next. If it does not, A6 is still useful for other
sites, and YouTube videos get a button that opens them in the default browser.

Every step ends with clippy, all tests, `cargo deny`, a comparison of six sites pixel by pixel, and
a commit.
