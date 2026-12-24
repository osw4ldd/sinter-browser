# JavaScript performance: first measurement (2026-12-18)

Where script time goes in Sinter, and what to fix first. Measured with the headless
profiler (`sinter --js --js-profile out.json --screenshot out.png <url>`, commit f5c0c72),
release builds, on one Windows 11 desktop. Numbers are indicative, not a benchmark suite:
one machine, live sites, and some runs overlapped with a parallel build.

## 1. Microbenchmarks: boa against V8

The same JavaScript ran in Sinter (boa 0.22, interpreter), `node --jitless` (V8's
interpreter only) and `node` (V8 with its JIT). Median of 3 runs, in ms. All 11 shared
benchmarks produced the same checksum in all three engines.

| Benchmark | Sinter | node --jitless | node | Sinter / jitless | Sinter / node |
|---|---:|---:|---:|---:|---:|
| Property access, one shape | 124 | 17 | 2.9 | 7.2× | 43× |
| Property access, 4 shapes | 359 | 34 | 6.6 | 10.5× | 54× |
| Function and method calls | 412 | 62 | 7.6 | 6.7× | 54× |
| Arrays (push, index, map/filter/reduce) | 406 | 48 | 24 | 8.5× | 17× |
| Strings | 915 | 221 | 212 | 4.1× | 4.3× |
| `JSON.parse` / `stringify` (50 KB) | 415 | 16 | 15 | 25.9× | 28× |
| Regex | 649 | 47 | 12 | 13.7× | 56× |
| Allocation churn (GC) | 1256 | 95 | 14 | 13.2× | 90× |
| `Map` / `Set` | 792 | 115 | 71 | 6.9× | 11× |
| Classes and getters | 749 | 31 | 6.1 | 24.2× | 123× |
| Exceptions | 75 | 117 | 266 | 0.6× | 0.3× |
| DOM (2,000 nodes, queries, `innerHTML`) | 291 | – | – | – | – |

The fair target is `node --jitless`: a well-built interpreter without a JIT. boa is 7–13×
behind it on the core paths (properties, calls, arrays, regex, allocation) and 24–26×
behind on classes/getters and JSON. JSON is native code in both engines, so that gap is
in boa's JSON implementation, not in its interpreter loop.

## 2. Real sites

Better of two runs. "Wall" is the whole process: network, parse, style, layout, scripts
and the screenshot.

| Site | Wall s | Script ms | DOM binding ms | Largest entry | Errors | Result |
|---|---:|---:|---:|---|---:|---|
| Wikipedia article | 17.5 | 72 | 0 | script #3, 63 ms | 0 | usable |
| GitHub repository | 10.5 | 2,267 | 0 | microtasks after `code-view.js`, 870 ms | 5 | partial |
| BBC News | 7.3 | 2,965 | 0 | script #8, 778 ms | 15 | partial, mostly unstyled |
| docs.rs | 1.7 | 26 | 0 | script #4, 16 ms | 2 | crashed before the screenshot |
| MDN | 2.2 | 63 | 0 | module, 26 ms | 1 | partial |
| old.reddit.com | 3.1 | 12 | 0 | script #7, 4 ms | 0 | blank |
| react.dev | 10.8 | 2,616 | 1 | script #1, 1,684 ms | 1 | usable |
| YouTube | 11.9 | 5,794 | 1 | script #30, 5,358 ms | 5 | skeleton placeholders only |
| The Verge | 23.4–45.4 | 7,879 | 16 | script #11, 1,778 ms | 13 | partial |
| Stack Overflow | 0.8 | 1 | 0 | – | 0 | blank (22 nodes) |

## 3. Findings

1. **Script time is boa executing large bundles.** One or two scripts account for most of
   each site's script time (YouTube: one script is 5.4 of 5.8 s; react.dev: 1.7 of 2.6 s).
2. **DOM bindings are not a cost.** At most 16 ms per page in Node/Element/Document
   bindings. Optimizing our binding layer first would not pay off. (Window, fetch and event
   APIs are not timed yet.)
3. **Microtasks matter on module-based pages**: GitHub spends 1.6 s in microtask drains
   against 0.6 s in module bodies. Timers are negligible (at most 40 ms).
4. **Much of the wall time is not script.** Wikipedia takes 17.5 s with 72 ms of script;
   The Verge's wall time varies 23–45 s. Network, style, layout and painting need their own
   profile before any JS work is judged by page load time.
5. **Blank and partial pages are mostly not about speed.** old.reddit and Stack Overflow
   are blank with almost no script time; several partial pages fail on missing APIs (below)
   or render unstyled.

## 4. Failing APIs and errors

| Error | Sites | Count | Likely cause |
|---|---|---:|---|
| `not a callable function` (no name) | BBC, MDN, YouTube, The Verge | 8 | unknown; needs a stack trace per site |
| `chunk path empty but not in a worker` | BBC, The Verge | 24 | the Next.js/Turbopack chunk loader finds no script URL; probably `document.currentScript` is missing or null |
| `Failed to resolve module specifier "react"` | GitHub | 5 | import maps are not supported |
| `HTMLLinkElement is not defined` | docs.rs | 1 | missing interface object |
| `settingsDataset is not defined` | docs.rs | 1 | follows from the error above |
| `MessageChannel is not defined` | YouTube | 1 | missing API (also used by React's scheduler) |
| `instanceof` with an undefined right-hand side | react.dev | 1 | a missing constructor |
| `cannot convert null or undefined to object` | YouTube | 1 | unknown |

## 5. Bugs found

- **boa: a throw that crosses a call frame leaks stack depth.** After about 1,500–2,000
  such throws, the script dies with an uncatchable `RuntimeLimitError: reached the maximum
  stack size`. Minimal reproduction:
  `function f() { throw 1 } for (let i = 0; i < 2000; i++) { try { f() } catch (e) {} }`.
  A throw caught in the same function is fine. To check against boa's latest release and
  report upstream.
- **docs.rs: the headless run exits with code 1** ("The parameter is incorrect",
  0x80070057) after scripts ran, so no screenshot is written; all 18 WOFF2 fonts also
  logged "not loaded". To investigate in the shell.

## 6. Plan, in order

1. **Missing APIs that block whole sites** (small, high value): `document.currentScript`
   (check first: it may fix the Turbopack chunk loader on BBC and The Verge),
   `MessageChannel`, interface objects such as `HTMLLinkElement`, then import maps.
   Diagnose `not a callable function` with per-site stack traces.
2. **Non-script page load time**: profile network, style, layout and paint on Wikipedia
   and The Verge; this is the largest share of wall time on most sites.
3. **boa performance, upstream first**: JSON (26×), classes and getters (24×), regex and
   allocation (13×), then property access and calls (7–10×). Report the throw bug.
4. **Decision on the engine**: add QuickJS(-ng) to the microbenchmarks. If it is at least
   3× faster than boa on the bundles above, weigh a verified port (rust-anything) against
   upstream boa work; otherwise invest in boa.
5. A JIT stays out of scope until the interpreter gap to `node --jitless` is closed.

## 7. After the first fixes (same day)

Added `document.currentScript`, execution of scripts inserted by scripts, `MessageChannel`,
reflected attribute properties and more interface objects. Same sites, one run each:

| Site | Errors before | Errors after | Inserted scripts run | Remaining errors |
|---|---:|---:|---:|---|
| BBC News | 15 | 2 | 8 | CSS-in-JS: "Couldn't find a style target"; one `not a callable function` |
| The Verge | 13 | 2 | 4 | two `not a callable function` |
| react.dev | 1 | 0 | 8 | – |
| YouTube | 5 | 5 | 0 | `MessageChannel` gone; `not a callable function` ×4, null-to-object ×1 |
| docs.rs | 2 | 0 | 0 | still exits with 0x80070057 before the screenshot |
| GitHub | 5 | 5 | 0 | import maps |

The Turbopack chunk-loader error is gone. BBC now loads its chunks but still renders without
its styles: the next step is the style insertion its CSS-in-JS library expects. Inserted
module scripts and import maps are still missing.

## 8. BBC styles

BBC News stayed unstyled after the fixes above, with or without scripts. Three causes, in order
of impact:

1. **CSS lowercased class selectors.** Every identifier in a selector was lowercased, so
   `.gUOgcu` looked for `guogcu`. All generated class names with capitals
   (styled-components, CSS Modules, emotion) failed on every site. Fixed; quirks-mode pages
   keep case-insensitive class and id matching, as browsers do.
2. **Shared interface prototypes.** webpack's style-loader asks `target instanceof
   HTMLIFrameElement`; with one shared prototype `<head>` answered yes and the loader gave up
   ("Couldn't find a style target"). `instanceof` now checks the node.
3. **`performance.getEntriesByType`** was missing (BBC's bootstrap measures its load).

After these, BBC renders with its layout: horizontal navigation, the story grid and its
fonts. Still open: story images show as grey boxes, the logo is missing, `Intl` is not
available (boa is built without ICU), and Piano's `tinypass.min.js` fails with
`not a callable function`.

**Story images stay grey.** Each story has an absolutely positioned
`grey-placeholder.png` over the real image; BBC's React code removes it once the image has
loaded. Images now fire `load` (before the window's `load`, and as a task when a script sets
`src`/`srcset`) and report `complete`, `naturalWidth`/`naturalHeight` and `currentSrc`, but the
placeholder stays because Next.js's hydration still fails with `TypeError: cannot convert
'null' or 'undefined' to object` before that code runs. A real browser would show the same
grey boxes after that error.

The throw was found by wrapping `Object.*` on a local copy (errors created with `new Error()`
carry a stack in boa; engine-thrown ones do not): styled-components reads
`document.styleSheets` to find its `<style>` element's sheet. A minimal CSSOM
(`style.sheet`, `document.styleSheets`, `CSSStyleSheet` with `cssRules`, `insertRule`,
`deleteRule`, rules written back into the element's text) lets BBC hydrate with no errors.
The placeholder is removed by a `useEffect` in BBC's image component
(`ref.current.complete && setShowPlaceholder(false)`), so the effect has to run. Finding why
it did not turned up four engine gaps:

1. The headless runner ran timers only until a fixed deadline 1 s after `load`. Network
   time and slow (debug-build) scripts used it up, so React's scheduler tasks never ran.
   Each settle round now runs timers due within 250 ms of its own start, for up to 64 rounds.
2. boa's value stack limit (10 240 values) was too small for React's commit phase:
   `RuntimeLimitError: reached the maximum stack size`. It is now 2^20 values; the stack is
   a heap vector, and the recursion limit is unchanged.
3. `document.createElementNS` and `namespaceURI` were missing. React reads the container's
   `namespaceURI` and creates SVG through `createElementNS`. Added, with the `*AttributeNS`
   methods; an element is SVG when it is or sits inside `<svg>`.
4. boa was built without Annex B, so `String.prototype.substr`, `escape` and friends were
   missing (BBC's URL parser uses `substr`). The `annex-b` feature is now on.

With these BBC hydrates and shows its story images. (A blank page with `Cannot destructure
'undefined' value`, noted here earlier, came from the test setup: BBC looks up its page data by
URL, and the local copy ran from a `file:` address. The live site was not affected.)

Settling is also capped at 30 s, and `Realm::run_timers` starts no further timer after 1 s, so
pages with slow or endless timers finish. Dependencies are now optimized in debug builds.

**Logo and icons.** Inline `<svg>` was laid out but never painted. Each outermost element is
now serialized with the page's computed `fill`, `stroke` and `color` and drawn as an image.
BBC's logo also needed the CSS-wide keywords `unset` and `initial` (`a { color: unset }`).

**GitHub and docs.rs** ended with 0x80070057 because DirectWrite rejects `font-size: 0`; such
text is now skipped, and both render.

Still open: a debug build does not finish The Verge with scripts within 100 s. Its hydration
fails on the missing `Intl`, and Next.js then renders its error path. What takes the time after
that has not been measured.

Running inserted scripts also exposed a regression on react.dev: its Next.js chunks now
loaded, hydration called `Node.isEqualNode`, which was missing, and Next.js replaced the page
with its (empty) error page. With `isEqualNode`, `compareDocumentPosition`, `isSameNode` and
`getRootNode`, react.dev hydrates with no errors. The Verge no longer panics: a
connection-pool index underflowed in `sinter-net` when a host had no idle connection.

Raw data from this run (benchmark sources, per-run JSON and screenshots) stays outside the
repository.

## 9. Loading a bundle: preparation, not execution (2026-12-22)

A JIT speeds up code that runs for a long time. To see what it could give page loads, YouTube's
bundles were timed in three phases with boa 0.22 (release build without LTO, one run each):

| File | Parse + scopes | Compile to bytecode | Run (stops at the first missing DOM global) |
|---|---:|---:|---:|
| YouTube base module, 8.64 MB | 21,602 ms | 13,351 ms | 1 ms |
| YouTube second module, 1.07 MB | 952 ms | 747 ms | 10 ms |

V8 without its JIT prepares the same files in 202 ms and 32 ms, because it compiles functions
only when they are first called. The run column does not include the work a complete DOM would
allow, but preparation alone was 35 s. A JIT would not have changed it.

Sampling showed the cause: `boa_ast::Scope` searched its bindings linearly, comparing strings.
Bundles declare thousands of names in one function, so the cost was quadratic: 42 % of parsing
and 71 % of compiling the second module. `vendor/boa_ast` adds a hash index to scopes with more
than 8 bindings:

| File | Parse + scopes | Compile | Total before → after |
|---|---:|---:|---:|
| 8.64 MB | 3,159 ms | 2,173 ms | 35.0 s → 5.3 s |
| 1.07 MB | 417 ms | 168 ms | 1.70 s → 0.59 s |

On the live site (debug build with optimized dependencies, one run each, a build running at the
same time), script time on youtube.com fell from 48.8 s to 2.8 s and the whole headless run from
80 s to 17 s. The page still shows only its skeleton: the errors in section 4 remain.

A faster allocator (mimalloc, tried outside the repository) made no difference.

Next, in this order:

1. **Lazy compilation** (done, see the last section): compile a function's bytecode on its first call. Parsing and early
   errors stay eager. Removes most of the remaining compile time. Also discussed upstream in
   boa issue 5522.
2. **Parser allocations and character classification**, the top entries of the new profile.
3. **Object allocation and classes**, the slowest part of execution in the microbenchmarks.
4. **A baseline JIT** only after that, and only if profiles show time in hot loops. It needs
   generated machine code, which means `unsafe` and a larger attack surface.

## Restyling (December 2026)

On the YouTube start page (18,383 rules, 3.2 MB of CSS) a restyle took 94 to 148 ms, of
which 64 to 106 ms was parsing the same style sheets again; a layout took 2 to 3 ms.
Parsed sheets are now cached, so a script that asks for an element's size can have the
page restyled and laid out on the spot.

## Loading pages (23 December 2026)

YouTube's start page was still busy when headless runs gave up after 45 s. Its profile showed
157,157 timers and hundreds of restyles, not only script preparation:

- Headless runs fired timers up to 250 ms early, so a polling page ran as fast as it could.
  Timers now fire when due, and a chain of `setTimeout` waits 4 ms from the sixth on.
- YouTube animates an element with `display: none` on every frame, and each change restyled the
  page: 436 restyles, now 39. Changes that cannot show no longer count (hidden or detached
  nodes, comments, attributes that no rule looks at).
- Every restyle filed 18,383 rules again (now kept) and tried each rule that names an ancestor
  the element does not have (now skipped by a Bloom filter).
- The width of every word was measured by DirectWrite for every layout. With a cache, one layout
  of a long Wikipedia article takes about 60 ms instead of 1,470 ms.
- `vendor/boa_engine` compiles a function when it is first called: YouTube's 9.8 MB bundle takes
  2.1 s instead of 3.0 s and 452 MB instead of 795 MB at its peak.
- `vendor/boa_gc` collects garbage less often: 10 to 15 % fewer cycles on YouTube.

Before and after, one headless run each on performance cores. Cycles are more reliable than
seconds here, because other programs were running. The pictures of the first six sites are
identical pixel by pixel.

| Page | Billion cycles | Seconds, whole run | Peak memory |
|---|---:|---:|---:|
| Wikipedia, "Rust" | 20.5 → 6.9 | 12.3 → 5.6 | 178 → 201 MB |
| MDN, HTML | 1.8 → 1.9 | 2.5 → 3.1 | 49 → 57 MB |
| GitHub, rust-lang/rust | 10.3 → 10.0 | 5.8 → 6.1 | 262 → 252 MB |
| react.dev | 34.5 → 13.5 | 16.6 → 10.2 | 133 → 173 MB |
| BBC | 119.4 → 20.5 | 54.4 → 13.2 | 442 → 548 MB |
| Rust book, ownership | 1.9 → 1.2 | 4.0 → 2.4 | 136 → 150 MB |
| YouTube, start page | 99.3 → 31.9 | 49.9 (gave up) → 16.0 | 924 → 944 MB |
| YouTube, search | 114.5 → 126.3 | 52.6 → 50.5 (both gave up) | 931 → 1,452 MB |

YouTube's search results did not get faster: their scripts are busy for longer than the 45 s
limit, now mostly in timers.

### YouTube's search results

Their 40 s of script are spread over many small Polymer functions, so only the engine itself can
make them faster. A native profile showed what `vendor/boa_engine` spent on looking up properties
along the prototype chain, on compiling the same regular expressions and on allocating registers:

- Its inline caches reach only the direct prototype. A second cache now remembers where the chain
  holds a property, or that it does not, until any object used as a prototype changes.
- Compiled regular expressions are shared by all literals with the same pattern and flags.
- The register allocator no longer starts every search at the first register, and `vendor/boa_gc`
  checks less when a pointer is dropped.

| Page | Billion cycles |
|---|---:|
| Benchmark: inherited methods and getters, absent names, regular expressions | 6.6 → 3.0 |
| YouTube's bundle alone | 6.1 → 5.8 |
| YouTube, search (two runs each, 20 videos shown) | 118, 123 → 105, 111 |

The search page now comes to rest within the 45 s limit, after 38 to 40 s. It is still far too
slow for daily use. What remains is mostly plain interpretation, about 3 s of `importNode`, 2.7 s
of garbage collection and 1.5 s of forced layout.

## Where script-heavy pages spend their time (B1, 24 December 2026)

### DOM calls are not the cost

The profile used to charge a DOM call with the scripts it starts. `appendChild`, `createElement`
and `importNode` run the reactions of custom elements, which are page code. `--js-profile` now
gives both: `ms` with these scripts and `own_ms` without. On YouTube's watch page:

| Call | Calls | With scripts it starts | Own time |
|---|---:|---:|---:|
| `appendChild` | 4,420 | 3,120 ms | 15.5 ms |
| `createElement` | | 1,608 ms | 12.3 ms |
| `importNode` | | 1,159 ms | 3.6 ms |
| `removeAttribute` | | 630 ms | 4.2 ms |
| `insertBefore` | | 106 ms | 1.1 ms |
| All DOM calls | | | 224 to 280 ms |

(One run with the first, slower sampler; the last line has both runs.)

### Seconds per cause

Native stacks of the page's thread, sampled every 2 ms and weighted by CPU cycles; each sample
counts for the innermost cause. One run of the watch page: 85.6 billion cycles, 38 s, of which
26.4 s script. Seconds are cycles divided by 2.9 GHz. They come from one run and samples are
uneven, so read small rows as "about".

| Cause | Billion cycles | Seconds | Where |
|---|---:|---:|---|
| Style and layout | 18.7 | 6.4 | `sinter-layout`, `sinter-style`; about a quarter of it forced by scripts that ask for sizes (some 40 times, 0.1 s each), the rest after each round of timers |
| Parsing scripts | 12.4 | 4.3 | `boa_parser` |
| Calls | 4.8 | 1.7 | engine; the environment made for a call is the largest part |
| Garbage collection | 4.6 | 1.6 | `boa_gc` |
| Reading properties by name | 3.9 | 1.3 | engine |
| Instruction loop | 3.3 | 1.1 | engine |
| Reading outer variables | 2.1 | 0.7 | engine |
| `Object` functions, `for`-`in` | 1.9 | 0.7 | engine |
| Writing properties by name | 1.8 | 0.6 | engine |
| Bindings, with syntax tree optimizer (about 0.6) | 1.8 | 0.6 | `sinter-js`, engine |
| Compiling | 1.7 | 0.6 | engine |
| Reading properties by value | 1.5 | 0.5 | engine |
| Scopes | 1.4 | 0.5 | `boa_ast` |
| Dropping syntax trees | 1.2 | 0.4 | `boa_ast` |
| Defining properties of literals | 1.0 | 0.3 | engine |
| DOM calls | 1.0 | 0.3 | `sinter-js` |
| All others, each below 1.6 | 22 | 8 | |

Other sites, one run each: parsing is 66 % of GitHub's cycles, 34 % of the BBC's, 30 % of MDN's
and 11 % of react.dev's, where style and layout take 35 %.

The DOM code did have one large cost, which this table shows as reading properties: every wrapper
had a shape of its own, so that no cache could work on it, and each `element.name` searched the
whole prototype chain.

## Cheaper wrappers and calls (B2, 24 December 2026)

- Wrappers of one interface share a shape, and hold their node as native data instead of a
  hidden property. This also follows the standards: `Object.create(element)` is not a node.
- The engine remembers which shape an object gets when a property is added.
- The engine's inline caches could use a slot of the direct prototype after the prototype had
  changed, and panic or read the wrong value. This is fixed.
- Calls allocate less, outer variables are read without copying their description, and `for`-`in`
  builds no hash set. boa's syntax tree optimizer is off: it walked every function of a script.

`vendor/boa_engine/SINTER.md` has the details. Before and after were run side by side on separate
performance cores, swapped every round, because other programs were busy; the median of the ratios
counts.

| Page | Rounds | Cycles | Script time |
|---|---:|---:|---:|
| Local DOM benchmark | 6 | −37 % | −39 % |
| Local engine benchmark | 6 | −27 % | −28 % |
| YouTube, watch page | 4 | −11 % | −13 % |
| react.dev | 6 | −7 % | −12 % |
| BBC | 6 | −1 % | −3 % |
| GitHub, rust-lang/rust | 6 | 0 % | +3 % |

The changes of BBC and GitHub, which mostly parse, are within the noise. Pictures of BBC, GitHub, MDN and react.dev are identical pixel by
pixel.

Next, by size: the parser (allocation and copies of large syntax tree nodes; it has to be vendored
first), nested flexbox layouts, then garbage from calls (an environment takes two allocations).

### The Verge did not come to rest

With Intl, a headless run of https://www.theverge.com went on for more than 150 s. 91 % of the
cycles went to `addEventListener`, in the `load` events of images. A library of the page waits
with `addEventListener('load', () => wait(), true)` on `window` and adds itself again until
`document.readyState` is `complete`. Sinter passed the `load` events of images on to `window`,
which the DOM standard (§4.5, "get the parent" of a document) rules out, so every image doubled
the listeners. `window` now hears only its own `load`, and listeners are kept by target, so that
adding one compares it only with those of the same target. Runs now end after 43 to 51 s, of
which 28 s are the page's own scripts, mostly timers.
