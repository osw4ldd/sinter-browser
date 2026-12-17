# WebKit → Sinter module mapping

Source of analysis: WebKit's public source tree (`github.com/WebKit/WebKit`, `Source/`).
Method: reading the public source tree for architecture only (directory layout, core
classes, pipeline order) to choose module boundaries. No WebKit code, stylesheet or other
asset is copied into Sinter; every crate is an independent implementation written from
public specifications (WHATWG, W3C, IETF RFCs). No proprietary software is disassembled
or decompiled.

## Pipeline overview

```
NetworkProcess ──bytes──▶ HTMLDocumentParser ──tokens──▶ HTMLTreeBuilder ──▶ DOM
                                                                       │
                       CSSParser ──▶ StyleSheetContents ──▶ Style::TreeResolver ──▶ RenderStyle
                                                                       │
                                     RenderTree builder ──▶ layout (LFC/IFC + legacy RenderBlockFlow)
                                                                       │
                     RenderLayer paint ──▶ GraphicsContext / DisplayList ──▶ compositing (CA / RemoteLayerTree)
```

## Mapping table

| WebKit component (path under `Source/`) | Responsibility | Sinter crate | Rust building block | Status |
|---|---|---|---|---|
| `WebKit/NetworkProcess`, `WebCore/platform/network` | Resource loading, HTTP cache, cookies | `sinter-net::{session, http, cache, cookies}` | `hyper` 1 (h1 + h2), `tokio-rustls`, `tokio`, `flate2`/`brotli-decompressor`, `encoding_rs` | M2: done (in-memory cookies/cache, no pooling) |
| `WebCore/platform/network/DNS*` | Host resolution | `sinter-net::dns` | own DoH (RFC 8484, HTTP/2) + DoT (RFC 7858) client; A/AAAA/HTTPS RR | M2: done, tested live |
| — (not in WebKit) | Connection privacy and resilience (encrypted DNS, ECH, ClientHello fragmentation, proxy, automatic fallback) | `sinter-net::{session, fragment, transport, hpke}` | `rustls` ECH + pure-Rust `hpke`, own record-splitting writer, own SOCKS5/HTTP CONNECT | M2: done; ECH + fragmentation tested live |
| `WebCore/html/parser` (`HTMLTokenizer`, `HTMLTreeBuilder`) | HTML5 parsing | `sinter-dom` | `html5ever` | M0: done |
| `WebCore/dom` (`Node`, `Element`, `Document`, `ContainerNode`) | DOM tree | `sinter-dom` | arena `Vec<Node>` + `NodeId` | M0: done (read-only) |
| `WebCore/css/parser` (`CSSParser`, `CSSTokenizer`, `CSSSelectorParser`) | CSS syntax, selectors | `sinter-style::css` | `cssparser` tokenizer + own rule/selector parser | M1: done |
| `WebCore/css/SelectorChecker` | Selector matching | `sinter-style::selector` | right-to-left matcher | M1: done (no `:hover`/`:not`) |
| `WebCore/style` (`Style::TreeResolver`, `Style::Resolver`, `RuleSet`) | Cascade, inheritance, computed values | `sinter-style` | own resolver; evaluate Stylo later | M1: cascade + ~45 properties |
| `WebCore/css/html.css` | UA stylesheet | `sinter-style/src/ua.css` | ported subset as real CSS | M1: done |
| `WebCore/rendering` (`RenderBlockFlow`, `RenderText`, `RenderBox`) | Legacy layout | `sinter-layout` | own block layout | M1: BFC + margin collapsing |
| `WebCore/layout` (LFC: `BlockFormattingContext`, `InlineFormattingContext`, `FlexFormattingContext`) | Modern layout | `sinter-layout` | own IFC; `taffy` for flex/grid | M1: IFC line breaking; flex/grid M4 |
| `WebCore/platform/graphics` (`FontCascade`, `GlyphBuffer`) | Fonts & shaping | `sinter-layout` (`TextMeasurer`) + shell | DirectWrite today; `swash`/`rustybuzz` for portability | M0: DirectWrite measure |
| `WebCore/rendering/RenderLayer*`, `platform/graphics/displaylists` | Paint, display lists | `sinter-render` | own `DisplayList` | M1: rects, borders, text, underline |
| `WebCore/platform/graphics/ca`, `WebKit/UIProcess/RemoteLayerTree` | Compositing | `sinter-render` | `wgpu` (or WebRender) | Planned M4 |
| `JavaScriptCore` (LLInt → Baseline → DFG → FTL) | JS execution | `sinter-js::Realm` | `boa_engine` 0.22 (interpreter), no boa types in the public API | M3: done |
| `WebCore/bindings/js`, `WebCore/dom/EventTarget`, `WebCore/page/DOMTimer`, `Location`, `Storage` | DOM ↔ JS bindings, events, timers | `sinter-js::{dom, events, window}` | hand-written Rust bindings (WebIDL generation later) | M3: core subset done |
| `WebKit/UIProcess` | Browser UI | `sinter-shell` | Win32 + Direct2D/DirectWrite + Mica (`windows` crate) | M0: done |

## Why sites will render broken today (gap analysis)

Ordered by how many real-world pages each gap breaks:

1. **Partial web API surface** (no modules, layout geometry, XHR, CORS): framework sites still fail. → M3 follow-ups.
2. **No media features, tables, stacking contexts or overflow clipping**: some layouts still overlap or stack. → M4b/M5.
3. **No SVG or CSS background images**: icons and decorative images are missing. → M4b.
