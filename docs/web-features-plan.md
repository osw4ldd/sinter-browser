# Plan: missing web features and the speed of YouTube's watch page

Status: first steps started. Written 24 December 2026.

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
| A6 Streaming video | Steps S1 to S5 of the [MSE plan](mse-plan.md) | As written there | Large |
| A7 WebGL | Shader translator: ANGLE's Rust part plus a front end of our own, or all our own; drawing through `wgpu`. Limits on memory and time, because sites send programs to the graphics card | Decision written down, then the Khronos conformance tests | Very large |

## Part B: speed of the watch page

| Step | Work | Done when | Size |
|---|---|---|---|
| B1 Find the cost | Native profile of the 13.7 s timer, the bundle and the DOM calls; count the function calls behind them | A list with seconds per cause | Small |
| B2 DOM calls | The most expensive ones from B1; `importNode` and `appendChild` are the candidates | DOM time halved | Medium |
| B3 Engine | What B1 shows. Known gaps to V8 without its JIT: classes and getters 24×, `JSON` 26×, allocation 13× | At least 25 % fewer cycles on the watch page | Large, uncertain |
| B4 Bundle | Keep prepared scripts for the next page of the same site, in memory | A second visit skips the preparation | Medium |

Aim: the check ends within 30 s, before the first minute of video data runs out. Today: 55 s.
Interpreters have limits; without a JIT YouTube will stay slower than in other browsers.

## Found on 24 December

- **WebGL shaders.** ANGLE, the usual library, now has a large part of its shader translator in
  Rust, with output for `wgpu`'s language (BSD-3-Clause). The part that reads WebGL's shader
  language still appears to be C++. A7 is therefore smaller than thought, if that code builds on
  its own, which is not tried yet.
- **Another JavaScript engine.** [jsc-rs](https://github.com/project-oxreact/jsc-rs) ports Safari's
  engine to Rust and reports speeds close to the original. It is no candidate today: its authors
  allow only trusted scripts, its compiler to machine code runs on Linux only, it is eleven days
  old, and parts taken from WebKit keep their own licences, which have to be checked against
  MIT/Apache-2.0. Its interpreter's speed on Windows is worth one measurement, because it tells
  how much an interpreter can still gain over boa.

## YouTube

Playing YouTube videos needs three things, and only the first two are in our hands:

1. The check has to end in time: part B.
2. Streaming video has to work: A6, useful for other sites in any case.
3. YouTube has to accept the answer. This is unknown until it is tried.

| Result of the test after steps 1, 3 and 4 below | What follows |
|---|---|
| YouTube keeps sending video after the first minute | A6 next, then V4 to V6 of the video plan |
| Refused, but the answer changed | Compare which step changed it, continue in the order below |
| Refused as today | Videos get a button that opens them in the default browser; A6 for other sites |

## Order

1. **A1** `Intl`, **A2** the canvas core and **B1** the profile, at the same time: they touch
   different files.
2. **B2**, with the numbers from B1.
3. **A3, A4**: canvas in pages.
4. **B3**, **B4**.
5. Then a new decision: A5, A6 or A7.

Every step ends with clippy, all tests, `cargo deny`, a comparison of six sites pixel by pixel, and
a commit.

## Who does what

Each piece of work is done on a branch of its own. The lead reviews it, runs all checks again on
the merged result and only then puts it on `main`.

| Work | Branch may change |
|---|---|
| Lead: plan, review, merging, sites and YouTube tests | everything |
| `Intl` (A1) | `sinter-js/Cargo.toml`, `vendor/boa_engine/src/builtins/intl`, tests |
| Canvas core (A2) | the new crate `sinter-canvas` only |
| Speed (B1, B2, later B3) | `sinter-js` DOM code, `sinter-dom`, `vendor/boa_engine` outside `intl` |
