//! Tests of `<canvas>`, its 2D context and the images it draws.

use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use sinter_canvas::Image;
use sinter_dom::{CrossOrigin, Document, ImageKey};

use super::*;

fn realm(doc_html: &str) -> (Realm, Document) {
    let doc = Document::parse_html(doc_html);
    let realm = Realm::new(RealmOptions {
        url: "https://example.test/dir/page.html".into(),
        user_agent: "test".into(),
        viewport: (800.0, 600.0),
    });
    (realm, doc)
}

/// Evaluates `src` with helpers: `ctx` of the canvas `#c`, `px(x, y)` its pixel and
/// `err(f)` the name of what `f` throws.
fn ev(r: &mut Realm, d: &mut Document, src: &str) -> String {
    let helpers = "var c = document.getElementById('c'), ctx = c && c.getContext('2d');
        var px = (x, y, on = ctx) => [...on.getImageData(x, y, 1, 1).data].join();
        var err = f => { try { f(); return 'none' } catch (e) { return e.name } };";
    r.eval(d, &format!("{helpers} {src}"))
        .unwrap_or_else(|e| panic!("{src}: {e}"))
}

/// Each expression on a 20 by 10 canvas of its own.
fn check(cases: &[(&str, &str)]) {
    for (src, expected) in cases {
        let (mut r, mut d) = realm("<canvas id=c width=20 height=10></canvas>");
        assert_eq!(ev(&mut r, &mut d, src), *expected, "{src}");
    }
}

/// An opaque picture of one colour.
fn picture(rgb: [u8; 3], (w, h): (u32, u32), clean: bool) -> Picture {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
    Picture {
        size: (w as f32, h as f32),
        clean,
        bytes: (w * h * 4) as usize,
        id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        pixels: Rc::new(move || {
            let pixel = [rgb[0], rgb[1], rgb[2], 255];
            Image::from_rgba(w, h, &pixel.repeat((w * h) as usize)).ok()
        }),
    }
}

/// Answers the only outstanding request.
fn answer(r: &mut Realm, d: &mut Document, picture: Option<Picture>) -> ImageKey {
    let requests = r.take_image_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    r.finish_image(d, &requests[0].key, picture);
    requests[0].key.clone()
}

fn run_timers(r: &mut Realm, d: &mut Document) {
    r.run_timers(d, Instant::now() + Duration::from_secs(1));
}

#[test]
fn element_and_context() {
    check(&[
        ("[c.width, c.height, typeof ctx].join()", "20,10,object"),
        ("ctx === c.getContext('2d') && ctx.canvas === c", "true"),
        (
            "['webgl', 'webgl2', 'bitmaprenderer', '2D', ''].map(k => c.getContext(k)).join('')",
            "",
        ),
        ("err(() => c.getContext())", "TypeError"),
        (
            "err(() => HTMLCanvasElement.prototype.getContext.call(document.body, '2d'))",
            "TypeError",
        ),
        (
            "[ctx instanceof CanvasRenderingContext2D, c instanceof HTMLCanvasElement, String(ctx)].join()",
            "true,true,[object CanvasRenderingContext2D]",
        ),
        ("err(() => new CanvasRenderingContext2D())", "TypeError"),
        (
            "var n = document.createElement('canvas'); [n.width, n.height, n.getAttribute('width')].join()",
            "300,150,",
        ),
        (
            "c.width = -1; c.height = 7.9; [c.width, c.height, c.getAttribute('height')].join()",
            "300,7,7",
        ),
        (
            "c.setAttribute('width', ' 12px'); [c.width, ctx.getImageData(0, 0, 12, 1).width].join()",
            "12,12",
        ),
        (
            "JSON.stringify(ctx.getContextAttributes())",
            r#"{"alpha":true,"colorSpace":"srgb","desynchronized":false,"willReadFrequently":false}"#,
        ),
        ("ctx.isContextLost()", "false"),
        ("'fillText' in ctx || 'measureText' in ctx", "false"),
    ]);
}

#[test]
fn setting_the_size_resets_everything() {
    for reset in [
        "c.width = c.width",
        "c.height = 10",
        "c.setAttribute('width', '20')",
        "ctx.reset()",
    ] {
        check(&[(
            &format!(
                "ctx.fillStyle = ctx.createLinearGradient(0, 0, 1, 1); ctx.save(); ctx.lineWidth = 9;
                 ctx.fillStyle = 'red'; ctx.translate(3, 3); ctx.fillRect(0, 0, 9, 9);
                 var before = px(4, 4); {reset}; ctx.restore();
                 [before, px(4, 4), ctx.fillStyle, ctx.lineWidth, ctx.getTransform().e].join('|')"
            ),
            "255,0,0,255|0,0,0,0|#000000|1|0",
        )]);
    }
}

#[test]
fn drawing() {
    check(&[
        ("ctx.fillStyle = '#ff0000'; ctx.fillRect(0, 0, 5, 5); [px(2, 2), px(7, 7)].join('|')",
         "255,0,0,255|0,0,0,0"),
        ("ctx.fillRect(0, 0, 20, 10); ctx.clearRect(5, 5, 2, 2); [px(5, 5), px(0, 0)].join('|')",
         "0,0,0,0|0,0,0,255"),
        ("ctx.fillStyle = 'lime'; ctx.beginPath(); ctx.moveTo(0, 0); ctx.lineTo(20, 0);
          ctx.lineTo(20, 10); ctx.lineTo(0, 10); ctx.closePath(); ctx.fill(); px(10, 5)", "0,255,0,255"),
        ("var p = new Path2D('M0 0H20V10H0Z'); ctx.fillStyle = 'blue'; ctx.fill(p); px(10, 5)", "0,0,255,255"),
        ("var p = new Path2D(); p.rect(0, 0, 20, 10); p.rect(5, 2, 5, 5); ctx.fill(p, 'evenodd');
          [px(7, 4), px(1, 1)].join('|')", "0,0,0,0|0,0,0,255"),
        ("var p = new Path2D(); p.addPath(new Path2D('M0 0H1V1H0Z'), { a: 5, d: 5 }); ctx.fill(p); px(4, 4)",
         "0,0,0,255"),
        ("ctx.strokeStyle = 'red'; ctx.lineWidth = 4; ctx.strokeRect(5, 4, 10, 0); px(10, 4)", "255,0,0,255"),
        ("ctx.beginPath(); ctx.rect(0, 0, 5, 5); ctx.clip(); ctx.fillRect(0, 0, 20, 10);
          [px(2, 2), px(8, 8)].join('|')", "0,0,0,255|0,0,0,0"),
        ("ctx.beginPath(); ctx.arc(10, 5, 4, 0, 7); ctx.fill(); [px(10, 5), px(0, 0)].join('|')",
         "0,0,0,255|0,0,0,0"),
        ("ctx.beginPath(); ctx.roundRect(0, 0, 20, 10, [5, { x: 1, y: 2 }]);
          [ctx.isPointInPath(10, 5), ctx.isPointInPath(0.1, 0.1)].join()", "true,false"),
        ("ctx.beginPath(); ctx.moveTo(0, 5); ctx.lineTo(20, 5);
          [ctx.isPointInStroke(5, 5), ctx.isPointInStroke(5, 9)].join()", "true,false"),
        ("ctx.isPointInPath(new Path2D('M0 0H9V9H0Z'), 5, 5, 'evenodd')", "true"),
        ("var g = ctx.createLinearGradient(0, 0, 20, 0); g.addColorStop(0, 'red'); g.addColorStop(1, 'red');
          ctx.fillStyle = g; ctx.fillRect(0, 0, 20, 10); [px(10, 5), ctx.fillStyle === g].join('|')",
         "255,0,0,255|true"),
        ("ctx.globalAlpha = 0.5; ctx.fillStyle = 'white'; ctx.fillRect(0, 0, 9, 9); px(1, 1)", "255,255,255,128"),
        ("ctx.setTransform({ a: 2, d: 2, e: 4 }); ctx.fillRect(0, 0, 1, 1); [px(5, 1), px(3, 1)].join('|')",
         "0,0,0,255|0,0,0,0"),
        // Values that are not finite do nothing.
        ("ctx.fillRect(0, 0, NaN, 5); ctx.moveTo(Infinity, 0); ctx.scale(NaN, 1);
          [px(0, 0), ctx.getTransform().a].join('|')", "0,0,0,0|1"),
    ]);
}

#[test]
fn errors() {
    check(&[
        ("err(() => ctx.fillRect(1, 2, 3))", "TypeError"),
        ("err(() => ctx.arc(1, 2, -3, 0, 1))", "IndexSizeError"),
        ("err(() => ctx.roundRect(0, 0, 5, 5, -1))", "RangeError"),
        ("err(() => ctx.roundRect(0, 0, 5, 5, []))", "RangeError"),
        ("err(() => ctx.fill('odd'))", "TypeError"),
        ("err(() => ctx.fill({}))", "TypeError"),
        ("err(() => ctx.stroke({}))", "TypeError"),
        (
            "err(() => ctx.createLinearGradient(0, 0, 1, Infinity))",
            "TypeError",
        ),
        (
            "err(() => ctx.createRadialGradient(0, 0, -1, 0, 0, 1))",
            "IndexSizeError",
        ),
        (
            "err(() => ctx.createLinearGradient(0, 0, 1, 1).addColorStop(2, 'red'))",
            "IndexSizeError",
        ),
        (
            "err(() => ctx.createLinearGradient(0, 0, 1, 1).addColorStop(0, 'nocolor'))",
            "SyntaxError",
        ),
        ("err(() => ctx.createPattern(c, 'both'))", "SyntaxError"),
        ("err(() => ctx.getImageData(0, 0, 0, 5))", "IndexSizeError"),
        ("err(() => ctx.getImageData(0, 0, 5, 1e10))", "TypeError"),
        ("err(() => ctx.putImageData({}, 0, 0))", "TypeError"),
        ("err(() => ctx.drawImage(c, 1))", "TypeError"),
        ("err(() => ctx.drawImage(document.body, 0, 0))", "TypeError"),
        ("err(() => ctx.drawImage(null, 0, 0))", "TypeError"),
        (
            "var n = document.createElement('canvas'); n.width = 0; err(() => ctx.drawImage(n, 0, 0))",
            "InvalidStateError",
        ),
        ("err(() => ctx.setLineDash(5))", "TypeError"),
        (
            "err(() => CanvasRenderingContext2D.prototype.save.call({}))",
            "TypeError",
        ),
        ("err(() => ctx.setTransform({ a: 1, m11: 2 }))", "TypeError"),
    ]);
}

#[test]
fn attributes_convert_and_ignore_bad_values() {
    let set = |name: &str, value: &str| format!("ctx.{name} = {value}; String(ctx.{name})");
    for (name, value, expected) in [
        ("fillStyle", "'RED'", "#ff0000"),
        ("fillStyle", "'rgba(1, 2, 3, 0.5)'", "rgba(1, 2, 3, 0.5)"),
        ("fillStyle", "'#0f08'", "rgba(0, 255, 0, 0.533)"),
        ("fillStyle", "'transparent'", "rgba(0, 0, 0, 0)"),
        ("fillStyle", "'rebeccapurple'", "#663399"),
        ("fillStyle", "'hsl(120, 100%, 50%)'", "#00ff00"),
        ("fillStyle", "'nocolor'", "#000000"),
        ("fillStyle", "'red; color: blue'", "#000000"),
        ("fillStyle", "'red !important'", "#000000"),
        ("fillStyle", "'red blue'", "#000000"),
        ("fillStyle", "{}", "#000000"),
        ("fillStyle", "{ toString: () => 'blue' }", "#0000ff"),
        // Not the colours of the user's own system.
        ("fillStyle", "'ButtonFace'", "#f0f0f0"),
        ("strokeStyle", "'#abc'", "#aabbcc"),
        ("shadowColor", "'blue'", "#0000ff"),
        ("shadowBlur", "-1", "0"),
        ("lineWidth", "3.5", "3.5"),
        ("lineWidth", "0", "1"),
        ("lineWidth", "'7'", "7"),
        ("miterLimit", "NaN", "10"),
        ("globalAlpha", "2", "1"),
        ("lineCap", "'round'", "round"),
        ("lineCap", "'Round'", "butt"),
        ("lineJoin", "'bevel'", "bevel"),
        ("lineDashOffset", "-4", "-4"),
        (
            "globalCompositeOperation",
            "'destination-out'",
            "destination-out",
        ),
        ("globalCompositeOperation", "'nothing'", "source-over"),
        ("imageSmoothingEnabled", "0", "false"),
        ("textAlign", "'center'", "center"),
        ("textBaseline", "'middle'", "middle"),
        ("font", "'bold  12px serif'", "bold 12px serif"),
        ("font", "'nonsense'", "10px sans-serif"),
    ] {
        check(&[(&set(name, value), expected)]);
    }
    check(&[
        ("c.style.color = 'red'; ctx.fillStyle = 'currentcolor'; ctx.fillStyle", "#ff0000"),
        ("ctx.setLineDash([1, 2, 3]); ctx.setLineDash([-1]); ctx.getLineDash().join()", "1,2,3,1,2,3"),
        ("ctx.save(); ctx.fillStyle = ctx.createPattern(c, null); ctx.save(); ctx.fillStyle = 'red';
          ctx.restore(); var p = ctx.fillStyle instanceof CanvasPattern; ctx.restore(); ctx.restore();
          [p, ctx.fillStyle].join()", "true,#000000"),
        ("var m = ctx.getTransform(); m.e = 5; ctx.setTransform(m.scale(2).translate(1, 1));
          var t = ctx.getTransform(); [t.a, t.d, t.e, t.f, t.is2D, t.isIdentity, m.isIdentity].join()",
         "2,2,7,2,true,false,false"),
        ("var p = ctx.getTransform().rotate(90).inverse().transformPoint({ x: 0, y: 1 }); Math.round(p.x)", "1"),
        ("typeof DOMMatrix", "undefined"),
    ]);
}

#[test]
fn image_data() {
    check(&[
        ("var i = new ImageData(2, 3); [i.width, i.height, i.data.length, i.data.constructor.name].join()",
         "2,3,24,Uint8ClampedArray"),
        ("var a = new Uint8ClampedArray(16), i = new ImageData(a, 2); [i.height, i.data === a].join()", "2,true"),
        ("err(() => new ImageData(new Uint8ClampedArray(16), 3))", "IndexSizeError"),
        ("err(() => new ImageData(new Uint8ClampedArray(16), 2, 3))", "IndexSizeError"),
        ("err(() => new ImageData(new Uint8ClampedArray(15), 2))", "InvalidStateError"),
        ("err(() => new ImageData(new Uint8Array(16), 2))", "TypeError"),
        ("err(() => new ImageData(0, 2))", "IndexSizeError"),
        ("err(() => ImageData(1, 1))", "TypeError"),
        ("var i = ctx.createImageData(2, 2); i.data[0] = 300; i.data[3] = 255; ctx.putImageData(i, 3, 3);
          [px(3, 3), px(4, 4)].join('|')", "255,0,0,255|0,0,0,0"),
        ("var i = ctx.createImageData(4, 1); i.data.fill(255); ctx.putImageData(i, 0, 0, 1, 0, 2, 1);
          [px(0, 0), px(1, 0), px(2, 0), px(3, 0)].join('|')", "0,0,0,0|255,255,255,255|255,255,255,255|0,0,0,0"),
        // A view into a part of a buffer.
        ("var b = new ArrayBuffer(12); new Uint8Array(b).fill(255, 4, 8);
          ctx.putImageData(new ImageData(new Uint8ClampedArray(b, 4, 4), 1), 0, 0); px(0, 0)", "255,255,255,255"),
        ("var i = ctx.getImageData(-1, 0, 2, 1); [i.width, i.data[3]].join()", "2,0"),
        ("var i = ctx.createImageData(ctx.createImageData(-3, 2)); [i.width, i.height].join()", "3,2"),
        ("var i = ctx.getImageData(0, 0, 1, 1); i.data = 5; i.width = 9; [i.width, i.data.length].join()", "1,4"),
    ]);
}

#[test]
fn opaque_contexts_have_no_holes() {
    let (mut r, mut d) = realm("<canvas id=o width=4 height=4></canvas>");
    let got = ev(
        &mut r,
        &mut d,
        "var o = document.getElementById('o').getContext('2d', { alpha: false }), all = [px(1, 1, o)];
         o.fillStyle = 'red'; o.fillRect(0, 0, 4, 4); o.clearRect(0, 0, 2, 2); all.push(px(1, 1, o), o.fillStyle);
         o.canvas.width = 5; all.push(px(4, 1, o), o.getContextAttributes().alpha); all.join('|')",
    );
    assert_eq!(got, "0,0,0,255|0,0,0,255|#ff0000|0,0,0,255|false");
}

#[test]
fn encoding() {
    check(&[
        (
            "c.toDataURL().slice(0, 32)",
            "data:image/png;base64,iVBORw0KGg",
        ),
        (
            "c.toDataURL('image/jpeg', 0.5).slice(0, 15)",
            "data:image/png;",
        ),
        ("c.width = 0; c.toDataURL()", "data:,"),
        (
            "document.createElement('canvas').toDataURL().slice(0, 15)",
            "data:image/png;",
        ),
        ("err(() => c.toBlob(5))", "TypeError"),
    ]);
    let (mut r, mut d) = realm("<canvas id=c></canvas><canvas id=e width=0></canvas>");
    let src = "var got = []; c.toBlob(b => got.push(b.type, b.size > 50, b instanceof Blob));
        document.getElementById('e').toBlob(b => got.push(b)); got.length";
    assert_eq!(
        ev(&mut r, &mut d, src),
        "0",
        "not before the script is done"
    );
    run_timers(&mut r, &mut d);
    assert_eq!(
        r.eval(&mut d, "got.join()").unwrap(),
        "image/png,true,true,"
    );
}

#[test]
fn canvases_too_large_or_too_many() {
    check(&[
        (
            "c.width = 100000; ctx.fillRect(0, 0, 5, 5); [c.width, ctx.isContextLost(), c.toDataURL()].join('|')",
            "100000|true|data:,",
        ),
        (
            "c.width = 100000; c.width = 5; ctx.fillRect(0, 0, 5, 5); [px(1, 1), ctx.isContextLost()].join('|')",
            "0,0,0,255|false",
        ),
        // 4096 by 4096 pixels are 64 MiB, and a page may have 256 MiB.
        (
            "var all = []; for (var i = 0; i < 6; i++) { var n = document.createElement('canvas');
            n.width = n.height = 4096; all.push(n.getContext('2d')); }
          all.map(x => x.isContextLost()).join()",
            "false,false,false,true,true,true",
        ),
        (
            "for (var i = 0; i < 20000; i++) ctx.save(); for (i = 0; i < 20000; i++) ctx.restore(); ctx.fillStyle",
            "#000000",
        ),
    ]);
}

#[test]
fn unreachable_canvases_are_freed() {
    let (mut r, mut d) = realm("<canvas id=c width=5 height=5></canvas><p id=p></p>");
    // Each would take a quarter of what the page may have.
    let src = "var kept = document.createElement('canvas'); kept.width = kept.height = 2048; kept.mark = 'mine';
        var kctx = kept.getContext('2d'); kctx.fillStyle = 'red'; kctx.fillRect(0, 0, 9, 9);
        kept.addEventListener('ping', () => { kept.pinged = true }); kept.onclick = () => { kept.clicked = true };
        var lost = 0;
        for (var i = 0; i < 12; i++) (function () {
            var div = document.createElement('div'), n = document.createElement('canvas');
            div.append(n); n.width = n.height = 4096; n.self = div; n.onclick = () => n;
            n.addEventListener('x', () => div);
            if (n.getContext('2d').isContextLost()) lost++;
        })();
        kept = kept; lost";
    assert_eq!(ev(&mut r, &mut d, src), "0", "none is refused");
    let after = "document.getElementById('p').append(kept); kept.dispatchEvent(new Event('ping')); kept.click();
        [kept.mark, kept.pinged, kept.clicked, kept.getContext('2d') === kctx, px(3, 3, kctx),
         document.querySelector('p canvas') === kept].join('|')";
    assert_eq!(
        ev(&mut r, &mut d, after),
        "mine|true|true|true|255,0,0,255|true",
        "one in use keeps everything"
    );
    let h = r.host.borrow();
    assert!(h.canvas.entries.len() <= 6, "{}", h.canvas.entries.len());
}

#[test]
fn a_canvas_reached_through_a_part_of_its_tree_stays() {
    let (mut r, mut d) = realm("<canvas id=c></canvas>");
    let src = "var span = document.createElement('span');
        (function () { var div = document.createElement('div'), n = document.createElement('canvas');
            n.width = n.height = 4096; n.id = 'deep'; n.getContext('2d').fillRect(0, 0, 9, 9); div.append(n, span);
        })();
        for (var i = 0; i < 9; i++) { var n = document.createElement('canvas'); n.width = n.height = 4096; n.getContext('2d'); }
        px(1, 1, span.previousSibling.getContext('2d'))";
    assert_eq!(ev(&mut r, &mut d, src), "0,0,0,255");
}

#[test]
fn the_embedder_sees_what_changed() {
    let (mut r, mut d) = realm("<canvas id=c width=4 height=4></canvas>");
    let c = d.element_by_id("c").unwrap();
    assert!(r.canvas_frame(c).is_none(), "blank without a context");
    ev(&mut r, &mut d, "0");
    assert_eq!(r.take_canvas_changes(), [c]);
    let first = r.canvas_frame(c).unwrap().version;
    ev(
        &mut r,
        &mut d,
        "ctx.lineWidth = 4; ctx.beginPath(); ctx.rect(0, 0, 3, 3); px(0, 0)",
    );
    assert!(r.take_canvas_changes().is_empty(), "nothing was drawn");
    assert_eq!(r.canvas_frame(c).unwrap().version, first);
    let generation = d.generation();
    ev(&mut r, &mut d, "ctx.fill()");
    assert_eq!(r.take_canvas_changes(), [c]);
    assert!(r.take_canvas_changes().is_empty());
    let frame = r.canvas_frame(c).unwrap();
    assert_ne!(frame.version, first);
    assert_eq!(frame.image.premultiplied_pixels()[..4], [0, 0, 0, 255]);
    assert_eq!(d.generation(), generation, "no new layout");
    ev(&mut r, &mut d, "c.width = 0");
    assert!(r.canvas_frame(c).is_none());
}

#[test]
fn new_image_loads_and_draws() {
    let (mut r, mut d) = realm("<canvas id=c width=9 height=9></canvas>");
    ev(
        &mut r,
        &mut d,
        "var log = [], i = new Image(); i.onload = () => { ctx.drawImage(i, 1, 1); log.push('load'); };
         i.onerror = () => log.push('error'); i.src = 'a.png';
         ctx.drawImage(i, 0, 0); log.push(i.complete, i.naturalWidth);",
    );
    let key = answer(&mut r, &mut d, Some(picture([255, 0, 0], (2, 3), true)));
    assert_eq!(key, ImageKey::plain("https://example.test/dir/a.png"));
    let state = "[log.join(), i.complete, i.naturalWidth, i.naturalHeight, i.width, px(0, 0), px(1, 1), px(2, 3),
        px(3, 3)].join('|')";
    assert_eq!(
        ev(&mut r, &mut d, state),
        "false,0,load|true|2|3|2|0,0,0,0|255,0,0,255|255,0,0,255|0,0,0,0"
    );
    // Scaled, and a part of it.
    let src = "ctx.reset(); ctx.drawImage(i, 0, 0, 9, 9); var a = px(8, 8); ctx.reset();
        ctx.drawImage(i, 0, 0, 1, 1, 4, 4, 2, 2); [a, px(5, 5), px(6, 6)].join('|')";
    assert_eq!(ev(&mut r, &mut d, src), "255,0,0,255|255,0,0,255|0,0,0,0");

    // One that fails: a broken picture is an error, not an empty one.
    ev(&mut r, &mut d, "log = []; i.src = 'b.png'");
    answer(&mut r, &mut d, None);
    let src = "[log.join(), i.complete, i.naturalWidth, err(() => ctx.drawImage(i, 0, 0)),
        err(() => ctx.createPattern(i, ''))].join('|')";
    assert_eq!(
        ev(&mut r, &mut d, src),
        "error|true|0|InvalidStateError|InvalidStateError"
    );
    // One without an address is neither.
    let src = "ctx.drawImage(new Image(), 0, 0); String(ctx.createPattern(new Image(), 'repeat'))";
    assert_eq!(ev(&mut r, &mut d, src), "null");
}

#[test]
fn image_requests() {
    let (mut r, mut d) = realm("");
    let mut keys = |src: &str| {
        r.eval(&mut d, src).unwrap();
        let requests = r.take_image_requests().into_iter();
        requests
            .map(|q| (q.key.url, q.key.cors, q.data))
            .collect::<Vec<_>>()
    };
    let url = |s: &str| format!("https://example.test/{s}");
    // `crossOrigin` counts whether it is set before or after `src`.
    for (src, name) in [
        ("var i = new Image(); i.crossOrigin = ''; i.src = '/a'", "a"),
        (
            "var i = new Image(); i.src = '/b'; i.crossOrigin = 'anonymous'",
            "b",
        ),
    ] {
        assert_eq!(keys(src), [(url(name), CrossOrigin::Anonymous, None)]);
    }
    assert_eq!(
        keys("var i = new Image(); i.src = '/x'; i.src = '/y'; var j = new Image(); j.src = '/y'")
            .len(),
        1,
        "the last address, once"
    );
    for refused in [
        "file:///C:/a.png",
        "javascript:1",
        "blob:https://example.test/0",
    ] {
        assert!(
            keys(&format!(
                "var e = 0, i = new Image(); i.onerror = () => e++; i.src = '{refused}'"
            ))
            .is_empty()
        );
    }
    let blob = keys(
        "var i = new Image(), u = URL.createObjectURL(new Blob(['abc'])); i.src = u; URL.revokeObjectURL(u)",
    );
    assert_eq!(blob[0].2.as_deref(), Some(&b"abc"[..]));
    run_timers(&mut r, &mut d);
    assert_eq!(
        r.eval(&mut d, "e").unwrap(),
        "3",
        "each refusal is an error"
    );
}

#[test]
fn foreign_pictures_taint() {
    let reads = "[err(() => ctx.getImageData(0, 0, 1, 1)), err(() => c.toDataURL()), err(() => c.toBlob(() => 0))]
        .join()";
    let tainted = "SecurityError,SecurityError,SecurityError";
    let ways = [
        "ctx.drawImage(i, 0, 0)",
        "ctx.drawImage(i, 0, 0, 1, 1)",
        "ctx.drawImage(i, 0, 0, 1, 1, 0, 0, 1, 1)",
        // Even if nothing of it can be seen.
        "ctx.drawImage(i, 500, 500)",
        "ctx.globalAlpha = 0; ctx.drawImage(i, 0, 0)",
        "ctx.drawImage(i, 0, 0, 0, 0)",
        "ctx.fillStyle = ctx.createPattern(i, 'repeat'); ctx.fillRect(0, 0, 9, 9)",
        "ctx.strokeStyle = ctx.createPattern(i, 'repeat'); ctx.strokeRect(0, 0, 9, 9)",
        // Through another canvas, and a pattern of that.
        "var n = document.createElement('canvas'), x = n.getContext('2d'); x.drawImage(i, 0, 0);
         ctx.drawImage(n, 0, 0)",
        "var n = document.createElement('canvas'), x = n.getContext('2d'); x.drawImage(i, 0, 0);
         ctx.fillStyle = ctx.createPattern(n, 'repeat'); ctx.fillRect(0, 0, 9, 9)",
        // A pattern keeps the taint after its canvas was reset.
        "var n = document.createElement('canvas'), x = n.getContext('2d'); x.drawImage(i, 0, 0);
         var p = ctx.createPattern(n, 'repeat'); n.width = 5; ctx.fillStyle = p; ctx.fillRect(0, 0, 9, 9)",
        // No operation takes it back.
        "ctx.drawImage(i, 0, 0); ctx.clearRect(0, 0, 99, 99); ctx.reset(); c.width = 7",
        "ctx.save(); ctx.drawImage(i, 0, 0); ctx.restore(); ctx.putImageData(new ImageData(9, 9), 0, 0)",
        // Not by moving the element either.
        "ctx.drawImage(i, 0, 0); c.remove(); document.body.append(c)",
    ];
    for clean in [false, true] {
        for way in ways {
            let (mut r, mut d) = realm("<canvas id=c width=9 height=9></canvas>");
            ev(
                &mut r,
                &mut d,
                "var i = new Image(); i.src = 'https://other.test/a.png'",
            );
            answer(&mut r, &mut d, Some(picture([1, 2, 3], (9, 9), clean)));
            ev(&mut r, &mut d, way);
            let expected = if clean { "none,none,none" } else { tainted };
            assert_eq!(ev(&mut r, &mut d, reads), expected, "{way}");
        }
    }
}

#[test]
fn taint_does_not_spread_to_others() {
    let (mut r, mut d) = realm("<canvas id=c width=9 height=9></canvas>");
    ev(
        &mut r,
        &mut d,
        "var i = new Image(); i.src = 'https://other.test/a.png'",
    );
    answer(&mut r, &mut d, Some(picture([1, 2, 3], (9, 9), false)));
    // A pattern that is only created, and another canvas, leave this one readable.
    let src = "ctx.createPattern(i, 'repeat'); var n = document.createElement('canvas');
        n.getContext('2d').drawImage(i, 0, 0); [err(() => px(0, 0)), err(() => n.toDataURL())].join()";
    assert_eq!(ev(&mut r, &mut d, src), "none,SecurityError");
    // A new picture in the same element does not inherit the old one's.
    ev(&mut r, &mut d, "i.src = 'own.png'");
    answer(&mut r, &mut d, Some(picture([9, 9, 9], (9, 9), true)));
    assert_eq!(
        ev(&mut r, &mut d, "ctx.drawImage(i, 0, 0); px(0, 0)"),
        "9,9,9,255"
    );
}

#[test]
fn pictures_with_and_without_cors_stay_apart() {
    let (mut r, mut d) = realm("<canvas id=c width=9 height=9></canvas>");
    ev(
        &mut r,
        &mut d,
        "var a = new Image(), b = new Image(); a.crossOrigin = 'anonymous';
         a.src = b.src = 'https://other.test/a.png'",
    );
    let requests = r.take_image_requests();
    assert_eq!(requests.len(), 2);
    for q in requests {
        let clean = q.key.cors == CrossOrigin::Anonymous;
        r.finish_image(&mut d, &q.key, Some(picture([1, 2, 3], (1, 1), clean)));
    }
    let src = "ctx.drawImage(a, 0, 0); var ok = err(() => px(0, 0)); ctx.drawImage(b, 0, 0);
        [ok, err(() => px(0, 0))].join()";
    assert_eq!(ev(&mut r, &mut d, src), "none,SecurityError");
}

#[test]
fn pictures_of_the_page() {
    let (mut r, mut d) = realm(
        "<canvas id=c width=9 height=9></canvas><img id=own src=own.png><img id=far src=//other.test/a.png>
         <img id=bad src=bad.png>",
    );
    let arrived = Rc::new(Cell::new(false));
    let there = arrived.clone();
    r.set_image_hook(Some(Rc::new(move |raw: &str, _| match raw {
        _ if !there.get() => ImageStatus::Loading,
        "own.png" => ImageStatus::Ready(picture([1, 1, 1], (4, 5), true)),
        "bad.png" => ImageStatus::Broken,
        _ => ImageStatus::Ready(picture([2, 2, 2], (4, 5), false)),
    })));
    ev(
        &mut r,
        &mut d,
        "var log = [], id = x => document.getElementById(x); addEventListener('load', () => log.push('window'));
         for (const x of document.images) { x.onload = () => log.push(x.id); x.onerror = () => log.push('!' + x.id) }",
    );
    r.document_loaded(&mut d);
    let state = "[log.join(), document.readyState, id('own').complete].join('|')";
    assert_eq!(r.eval(&mut d, state).unwrap(), "|interactive|false");
    arrived.set(true);
    let key = |s: &str| ImageKey::plain(format!("https://{s}"));
    r.page_image_done(&mut d, &key("example.test/dir/own.png"), true);
    assert_eq!(
        r.eval(&mut d, state).unwrap(),
        "own,window|complete|true",
        "the window waits for all of them"
    );
    r.page_image_done(&mut d, &key("example.test/dir/bad.png"), false);
    r.page_image_done(&mut d, &key("other.test/a.png"), true);
    let src = "ctx.drawImage(id('own'), 0, 0); var a = px(3, 3); ctx.drawImage(id('far'), 0, 0);
        [log.join(), a, id('own').naturalHeight, err(() => px(0, 0)), err(() => ctx.drawImage(id('bad'), 0, 0))]
        .join('|')";
    assert_eq!(
        ev(&mut r, &mut d, src),
        "own,window,!bad,far|1,1,1,255|5|SecurityError|InvalidStateError"
    );
}

#[test]
fn dense_pictures_keep_their_size() {
    // An SVG image comes with two pixels per CSS pixel.
    let (mut r, mut d) = realm("<canvas id=c width=12 height=12></canvas>");
    ev(&mut r, &mut d, "var i = new Image(); i.src = 'a.svg'");
    let mut p = picture([5, 5, 5], (8, 8), true);
    p.size = (4.0, 4.0);
    answer(&mut r, &mut d, Some(p));
    let src = "ctx.drawImage(i, 0, 0); var a = [px(3, 3), px(4, 4)]; ctx.reset();
        ctx.fillStyle = ctx.createPattern(i, 'no-repeat'); ctx.fillRect(0, 0, 12, 12);
        a.concat(px(3, 3), px(4, 4)).join('|')";
    assert_eq!(
        ev(&mut r, &mut d, src),
        "5,5,5,255|0,0,0,0|5,5,5,255|0,0,0,0"
    );
}

#[test]
fn videos() {
    let (mut r, mut d) =
        realm("<canvas id=c width=9 height=9></canvas><video id=v src=a.mp4></video>");
    let v = d.element_by_id("v").unwrap();
    r.document_loaded(&mut d);
    let load = |r: &mut Realm, d: &mut Document| {
        run_timers(r, d);
        (r.take_media().into_iter().rev())
            .find(|c| matches!(c.op, MediaOp::Load { .. }))
            .expect("a load")
            .load
    };
    let first = load(&mut r, &mut d);
    let draw = "ctx.drawImage(document.getElementById('v'), 0, 0); err(() => px(0, 0))";
    assert_eq!(ev(&mut r, &mut d, draw), "none", "no frame yet");
    ev(
        &mut r,
        &mut d,
        "document.getElementById('v').src = 'data:video/mp4,x'",
    );
    let second = load(&mut r, &mut d);
    assert_ne!(first, second);
    // A late frame of the old resource is not drawn.
    r.set_video_frame(v, first, Some(picture([1, 1, 1], (9, 9), true)));
    assert_eq!(ev(&mut r, &mut d, &format!("{draw}; px(0, 0)")), "0,0,0,0");
    r.set_video_frame(v, second, Some(picture([1, 1, 1], (9, 9), true)));
    assert_eq!(
        ev(&mut r, &mut d, &format!("{draw}; px(0, 0)")),
        "1,1,1,255"
    );
    // From the network it may have been redirected: not readable, even from the same origin.
    ev(&mut r, &mut d, "document.getElementById('v').src = 'b.mp4'");
    let third = load(&mut r, &mut d);
    r.set_video_frame(v, third, Some(picture([1, 1, 1], (9, 9), true)));
    assert_eq!(ev(&mut r, &mut d, draw), "SecurityError");
}

#[test]
fn animation_frames_draw() {
    let (mut r, mut d) = realm("<canvas id=c width=9 height=9></canvas>");
    ev(
        &mut r,
        &mut d,
        "var n = 0, times = []; (function step(t) { times.push(t); ctx.clearRect(0, 0, 9, 9); ctx.fillRect(n++, 0, 1, 1);
         if (n < 5) requestAnimationFrame(step); })()",
    );
    let c = d.element_by_id("c").unwrap();
    for _ in 0..4 {
        assert_eq!(r.take_canvas_changes(), [c]);
        let next = r.next_timer().expect("the next frame");
        r.run_timers(&mut d, next);
    }
    assert_eq!(ev(&mut r, &mut d, "[n, px(4, 0)].join('|')"), "5|0,0,0,255");
    let in_order =
        "times.slice(1).every((t, i) => t > 0 && t <= performance.now() && !(t < times[i]))";
    assert_eq!(ev(&mut r, &mut d, in_order), "true");
    assert_eq!(
        ev(&mut r, &mut d, "err(() => requestAnimationFrame())"),
        "TypeError"
    );
}
