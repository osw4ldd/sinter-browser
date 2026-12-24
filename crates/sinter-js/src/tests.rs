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

fn ev(r: &mut Realm, d: &mut Document, src: &str) -> String {
    r.eval(d, src).unwrap_or_else(|e| panic!("{src}: {e}"))
}

#[test]
fn dom_reads_and_writes() {
    let (mut r, mut d) =
        realm("<title>T</title><ul id=list><li class='a b'>one</li><li>two</li></ul>");
    assert_eq!(ev(&mut r, &mut d, "document.title"), "T");
    assert_eq!(
        ev(&mut r, &mut d, "document.querySelectorAll('li').length"),
        "2"
    );
    assert_eq!(
        ev(&mut r, &mut d, "document.querySelector('.b').textContent"),
        "one"
    );
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "document.getElementById('list') === document.querySelector('ul')"
        ),
        "true"
    );
    ev(
        &mut r,
        &mut d,
        "const li = document.createElement('li'); li.textContent = 'three'; \
         li.classList.add('new'); li.style.color = 'red'; \
         document.getElementById('list').appendChild(li); document.title = 'New'",
    );
    let ul = d.element_by_id("list").unwrap();
    assert_eq!(
        d.inner_html(ul),
        "<li class=\"a b\">one</li><li>two</li><li class=\"new\" style=\"color: red;\">three</li>"
    );
    assert_eq!(ev(&mut r, &mut d, "document.title"), "New");
    ev(
        &mut r,
        &mut d,
        "document.querySelector('li').remove(); document.getElementById('list').innerHTML += '<li>4</li>'",
    );
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "[...document.querySelectorAll('li')].map(e => e.textContent).join()"
        ),
        "two,three,4"
    );
    assert_eq!(
        ev(&mut r, &mut d, "document.body.firstElementChild.tagName"),
        "UL"
    );
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "document.querySelector('li') instanceof HTMLElement"
        ),
        "true"
    );
    assert!(r.eval(&mut d, "document.querySelector('[')").is_err());
}

#[test]
fn events_bubble_and_prevent_default() {
    let (mut r, mut d) =
        realm("<div id=outer><a id=link href='next.html'><b id=inner>go</b></a></div>");
    ev(
        &mut r,
        &mut d,
        "window.log = []; const outer = document.getElementById('outer'), inner = document.getElementById('inner'); \
         outer.addEventListener('click', e => log.push('capture:' + e.target.id), true); \
         inner.addEventListener('click', () => log.push('inner')); \
         outer.addEventListener('click', e => { log.push('bubble'); e.preventDefault(); });",
    );
    let inner = d.element_by_id("inner").unwrap();
    assert!(!r.click(&mut d, inner), "default prevented");
    assert_eq!(
        ev(&mut r, &mut d, "log.join()"),
        "capture:inner,inner,bubble"
    );

    // element.click() follows links unless prevented.
    ev(&mut r, &mut d, "document.getElementById('link').click()");
    assert_eq!(r.take_navigation(), None, "listener still prevents");
    let (mut r, mut d) = realm(
        "<a id=link href='next.html'>go</a><button onclick=\"document.title='clicked'\">b</button>",
    );
    ev(&mut r, &mut d, "document.getElementById('link').click()");
    assert_eq!(
        r.take_navigation().as_deref(),
        Some("https://example.test/dir/next.html")
    );
    let button = d.find_element("button").unwrap();
    assert!(r.click(&mut d, button));
    assert_eq!(ev(&mut r, &mut d, "document.title"), "clicked");
}

#[test]
fn timers_microtasks_and_load_events() {
    let (mut r, mut d) = realm("<p id=p>0</p>");
    r.run_script(
        &mut d,
        "const p = document.getElementById('p'); let n = 0; const id = setInterval(() => { p.textContent = ++n; if (n == 3) clearInterval(id); }, 0); \
         Promise.resolve().then(() => window.micro = 'micro'); \
         document.addEventListener('DOMContentLoaded', () => window.dcl = document.readyState); \
         window.onload = () => window.loaded = document.readyState;",
    );
    assert_eq!(ev(&mut r, &mut d, "window.micro"), "micro");
    r.document_loaded(&mut d);
    assert_eq!(
        ev(&mut r, &mut d, "dcl + '/' + loaded"),
        "interactive/complete"
    );
    for _ in 0..5 {
        let due = r.next_timer();
        if let Some(due) = due {
            r.run_timers(&mut d, due);
        }
    }
    assert_eq!(d.text_content(d.element_by_id("p").unwrap()), "3");
    assert_eq!(r.next_timer(), None);
}

#[test]
fn location_storage_and_console() {
    let (mut r, mut d) = realm("");
    assert_eq!(
        ev(&mut r, &mut d, "location.hostname + location.pathname"),
        "example.test/dir/page.html"
    );
    ev(
        &mut r,
        &mut d,
        "localStorage.setItem('k', 1); console.log('v=', localStorage.getItem('k'), {a: 1})",
    );
    assert_eq!(r.take_console(), vec!["v= 1 {\"a\":1}"]);
    ev(&mut r, &mut d, "location.href = '/other?x=1'");
    assert_eq!(
        r.take_navigation().as_deref(),
        Some("https://example.test/other?x=1")
    );
    r.run_script(&mut d, "undefinedFunction()");
    assert!(r.take_console()[0].starts_with("Uncaught ReferenceError"));
    r.run_script(&mut d, "while (true) {}");
    assert!(
        r.take_console()[0].contains("Uncaught"),
        "runaway loop is stopped"
    );
}

#[test]
fn fetch_resolves_and_carries_cors_mode() {
    let (mut r, mut d) = realm("");
    r.run_script(
        &mut d,
        "fetch('data.json').then(r => { window.status = r.status + ' ' + r.headers.get('content-type'); return r.json(); }).then(v => window.got = v.answer);\
         fetch('https://other.test/', { credentials: 'include' }).catch(e => window.blocked = e.message);\
         fetch('https://other.test/img', { mode: 'no-cors' }).then(r => window.opaque = [r.type, r.status, r.ok, r.url].join());\
         fetch('/x', { mode: 'no-cors', method: 'PUT' }).catch(e => window.bad = e.name);\
         fetch('ftp://other.test/').catch(e => window.bad += e.name);",
    );
    let reqs = r.take_fetches();
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[0].url, "https://example.test/dir/data.json");
    assert_eq!(reqs[0].origin, "https://example.test");
    assert_eq!(
        (reqs[0].mode, reqs[0].credentials),
        (FetchMode::Cors, Credentials::SameOrigin)
    );
    assert_eq!(
        (reqs[1].mode, reqs[1].credentials),
        (FetchMode::Cors, Credentials::Include)
    );
    assert_eq!(reqs[2].mode, FetchMode::NoCors);
    assert_eq!(ev(&mut r, &mut d, "window.bad"), "TypeErrorTypeError");
    r.finish_fetch(
        &mut d,
        reqs[1].id,
        Err("CORS: no Access-Control-Allow-Origin".into()),
    );
    assert!(ev(&mut r, &mut d, "blocked").contains("Access-Control-Allow-Origin"));
    r.finish_fetch(
        &mut d,
        reqs[2].id,
        Ok(FetchResponse {
            url: String::new(),
            status: 0,
            headers: Vec::new(),
            body: Vec::new(),
            kind: ResponseType::Opaque,
        }),
    );
    assert_eq!(ev(&mut r, &mut d, "window.opaque"), "opaque,0,false,");
    r.finish_fetch(
        &mut d,
        reqs[0].id,
        Ok(FetchResponse {
            url: reqs[0].url.clone(),
            status: 200,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: "{\"answer\": 42}".into(),
            kind: ResponseType::Basic,
        }),
    );
    assert_eq!(
        ev(&mut r, &mut d, "window.got + ' ' + window.status"),
        "42 200 application/json"
    );
}

#[test]
fn fetch_bodies_requests_and_responses() {
    let (mut r, mut d) = realm("");
    r.run_script(
        &mut d,
        "const fd = new FormData(); fd.append('a', '1'); \
         fetch('/form', { method: 'post', body: new URLSearchParams({ q: 'x y' }) }); \
         fetch(new Request('/multi', { method: 'PUT', body: fd, headers: [['X-B', '2']] })); \
         fetch('/get', { body: 'no' }).catch(e => window.bad = e instanceof TypeError);",
    );
    let reqs = r.take_fetches();
    assert_eq!(reqs.len(), 2);
    assert_eq!(reqs[0].method, "POST");
    assert_eq!(reqs[0].body.as_deref(), Some(&b"q=x+y"[..]));
    assert_eq!(
        reqs[0].headers,
        vec![(
            "content-type".to_owned(),
            "application/x-www-form-urlencoded;charset=UTF-8".to_owned()
        )]
    );
    assert_eq!(reqs[1].method, "PUT");
    let body = String::from_utf8_lossy(reqs[1].body.as_deref().unwrap_or_default());
    assert!(body.contains("name=\"a\"\r\n\r\n1\r\n"), "{body}");
    assert_eq!(reqs[1].headers[0], ("x-b".to_owned(), "2".to_owned()));
    assert!(
        reqs[1].headers[1]
            .1
            .starts_with("multipart/form-data; boundary=")
    );
    assert_eq!(ev(&mut r, &mut d, "String(window.bad)"), "true");

    r.run_script(
        &mut d,
        "const res = Response.json({ n: 1 }, { status: 201 }); const c = res.clone(); \
         Promise.all([c.json(), res.text(), new Response('ab').arrayBuffer()]).then(([j, t, b]) => \
           window.out = [j.n, t, b.byteLength, res.status, res.ok, res.headers.get('content-type'), \
             Response.error().type, Response.redirect('/x', 301).headers.get('location')].join());",
    );
    assert_eq!(
        ev(&mut r, &mut d, "window.out"),
        "1,{\"n\":1},2,201,true,application/json,error,https://example.test/x"
    );
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const q = new Request('a?b', { method: 'patch' }); q.headers.set('x', '1'); \
             [q.url, q.method, q.clone().headers.get('x')].join()"
        ),
        "https://example.test/dir/a?b,patch,1"
    );
}

#[test]
fn layout_geometry_and_scrolling() {
    let (mut r, mut d) = realm("<div id=box>hi</div><p id=gone></p>");
    let id = d.element_by_id("box").unwrap();
    let boxes = Geometry::from([(id, [10.0, 300.0, 200.0, 50.0])]);
    r.set_layout(Arc::new(boxes), (0.0, 100.0), (800.0, 2000.0));
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const b = document.getElementById('box').getBoundingClientRect(); \
             [b.left, b.top, b.width, b.height, b.bottom].join()"
        ),
        "10,200,200,50,250"
    );
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const e = document.getElementById('box'); [e.offsetTop, e.offsetWidth, \
             document.getElementById('gone').offsetHeight, scrollY, \
             document.documentElement.clientHeight, document.documentElement.scrollHeight].join()"
        ),
        "300,200,0,100,600,2000"
    );
    assert_eq!(r.take_scroll(), None);
    ev(&mut r, &mut d, "window.scrollTo({top: 5000})");
    assert_eq!(r.take_scroll(), Some((0.0, 1400.0)));
    ev(
        &mut r,
        &mut d,
        "document.getElementById('box').scrollIntoView()",
    );
    assert_eq!(r.take_scroll(), Some((0.0, 300.0)));
    ev(&mut r, &mut d, "document.documentElement.scrollTop = 40");
    assert_eq!(r.take_scroll(), Some((0.0, 40.0)));
}

#[test]
fn match_media_follows_the_viewport() {
    let (mut r, mut d) = realm("");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const m = matchMedia('(max-width: 700px)'); globalThis.seen = []; \
             m.addEventListener('change', e => seen.push(e.matches)); \
             m.onchange = e => seen.push('on'); \
             [m.matches, matchMedia('(min-width: 600px)').matches, \
              matchMedia('(prefers-color-scheme: dark)').matches].join()"
        ),
        "false,true,false"
    );
    r.set_viewport(&mut d, 500.0, 600.0);
    assert_eq!(
        ev(&mut r, &mut d, "[m.matches, innerWidth, ...seen].join()"),
        "true,500,true,on"
    );
}

#[test]
fn form_events_fire_and_can_be_cancelled() {
    let (mut r, mut d) = realm("<form id=f><input id=i value=a></form>");
    ev(
        &mut r,
        &mut d,
        "globalThis.log = []; const i = document.getElementById('i'); \
         i.addEventListener('input', () => log.push('input:' + i.value)); \
         i.onchange = () => log.push('change'); \
         i.addEventListener('focus', () => log.push('focus')); \
         document.addEventListener('focus', () => log.push('doc-focus')); \
         document.getElementById('f').addEventListener('submit', e => { log.push('submit'); e.preventDefault(); })",
    );
    let input = d.element_by_id("i").unwrap();
    let form = d.element_by_id("f").unwrap();
    assert!(r.fire(&mut d, input, "focus", false));
    d.set_attr(input, "value", "ab");
    assert!(r.fire(&mut d, input, "input", false));
    assert!(r.fire(&mut d, input, "change", false));
    assert!(!r.fire(&mut d, form, "submit", true));
    assert_eq!(
        ev(&mut r, &mut d, "log.join()"),
        "focus,input:ab,change,submit"
    );
}

#[test]
fn xhr_round_trip_and_policy() {
    let (mut r, mut d) = realm("");
    ev(
        &mut r,
        &mut d,
        "globalThis.log = []; const x = new XMLHttpRequest(); \
         x.open('POST', '/api'); x.setRequestHeader('X-A', '1'); x.responseType = 'json'; \
         x.onreadystatechange = () => log.push('rs' + x.readyState); \
         x.addEventListener('load', () => log.push('load:' + x.status + ':' + x.response.ok)); \
         x.onloadend = () => log.push('end:' + x.getResponseHeader('Content-Type')); \
         x.send('{}'); \
         const y = new XMLHttpRequest(); y.open('GET', 'https://other.test/'); y.withCredentials = true; \
         y.onerror = () => log.push('blocked'); y.send();",
    );
    let fetches = r.take_fetches();
    assert_eq!(fetches.len(), 2);
    assert_eq!(fetches[1].credentials, Credentials::Include);
    assert_eq!(fetches[0].credentials, Credentials::SameOrigin);
    r.finish_fetch(&mut d, fetches[1].id, Err("CORS".into()));
    assert_eq!(fetches[0].url, "https://example.test/api");
    assert_eq!(fetches[0].method, "POST");
    assert_eq!(fetches[0].body.as_deref(), Some(&b"{}"[..]));
    let header = |k: &str, v: &str| (k.to_owned(), v.to_owned());
    let text = header("content-type", "text/plain;charset=UTF-8");
    assert_eq!(fetches[0].headers, vec![header("x-a", "1"), text]);
    r.finish_fetch(
        &mut d,
        fetches[0].id,
        Ok(FetchResponse {
            url: "https://example.test/api".into(),
            status: 200,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: "{\"ok\":true}".into(),
            kind: ResponseType::Basic,
        }),
    );
    assert_eq!(
        ev(&mut r, &mut d, "log.join()"),
        "blocked,rs2,rs3,rs4,load:200:true,end:application/json"
    );
    assert!(
        r.eval(&mut d, "new XMLHttpRequest().open('GET', '/', false)")
            .is_err()
    );
}

#[test]
fn es_modules_import_from_fetched_sources() {
    let (mut r, mut d) = realm("<title>T</title>");
    assert_eq!(
        modules::module_requests(
            "import a from './a.js'; export { b } from '../b.js'; import 'x'; const s = 'import \"no.js\"';"
        ),
        vec!["./a.js", "../b.js", "x"]
    );
    assert_eq!(
        modules::resolve_specifier("../lib/x.js", "https://example.test/dir/page.html").as_deref(),
        Some("https://example.test/lib/x.js")
    );
    assert_eq!(
        modules::resolve_specifier("react", "https://example.test/"),
        None
    );
    r.add_modules([
        (
            "https://example.test/dir/math.js".to_owned(),
            "import { base } from './base.js'; export default function inc(n) { return n + base; }"
                .to_owned(),
        ),
        (
            "https://example.test/dir/base.js".to_owned(),
            "export const base = 1; globalThis.evaluations = (globalThis.evaluations || 0) + 1;"
                .to_owned(),
        ),
    ]);
    r.run_module(
        &mut d,
        None,
        "import inc from './math.js'; import { base } from './base.js'; document.title = 'v' + inc(41) + base;",
    );
    assert_eq!(ev(&mut r, &mut d, "document.title"), "v421");
    assert_eq!(
        ev(&mut r, &mut d, "evaluations"),
        "1",
        "each module runs once"
    );
    // Module scope: top-level bindings are not globals; `this` is undefined.
    r.run_module(
        &mut d,
        None,
        "const hidden = 1; globalThis.t = typeof this;",
    );
    assert_eq!(
        ev(&mut r, &mut d, "typeof hidden + ' ' + t"),
        "undefined undefined"
    );
    r.run_module(
        &mut d,
        Some("https://example.test/dir/app.js"),
        "globalThis.meta = import.meta.url;",
    );
    assert_eq!(
        ev(&mut r, &mut d, "meta"),
        "https://example.test/dir/app.js"
    );
    assert!(r.take_console().is_empty());
    r.run_module(&mut d, None, "import x from 'react';");
    r.run_module(&mut d, None, "import x from './missing.js';");
    r.run_module(&mut d, None, "throw new Error('boom');");
    let log = r.take_console();
    assert_eq!(log.len(), 3, "{log:?}");
    assert!(log[0].contains("react") && log[1].contains("missing.js") && log[2].contains("boom"));
}

#[test]
fn web_platform_apis() {
    let (mut r, mut d) = realm(
        "<div id=x data-user-id=7 data-x=1></div><form id=f><input name=q value=a><input type=checkbox name=c checked></form>",
    );
    let cases: &[(&str, &str)] = &[
        // URL / URLSearchParams
        (
            "new URL('../a/b?x=1#h', 'https://e.test/d/p').href",
            "https://e.test/a/b?x=1#h",
        ),
        (
            "const u = new URL('https://e.test:8080/p?a=1&b=2'); u.searchParams.set('a', 'x y'); u.href",
            "https://e.test:8080/p?a=x+y&b=2",
        ),
        (
            "u.search = '?z=9'; u.searchParams.get('z') + u.host + u.origin",
            "9e.test:8080https://e.test:8080",
        ),
        (
            "u.hash = 'top'; u.pathname = '/q'; String(u)",
            "https://e.test:8080/q?z=9#top",
        ),
        (
            "URL.canParse('nope') + ' ' + URL.canParse('/x', 'https://e.test')",
            "false true",
        ),
        (
            "try { new URL('nope') } catch (e) { e instanceof TypeError }",
            "true",
        ),
        (
            "const p = new URLSearchParams('?a=1&a=2&b=%C3%BC+x'); p.getAll('a').join() + p.get('b') + p.size",
            "1,2ü x3",
        ),
        (
            "new URLSearchParams({ q: 'a&b', n: 1 }).toString()",
            "q=a%26b&n=1",
        ),
        ("[...new URLSearchParams([['k','v']])].join()", "k,v"),
        (
            "const w = new URL('https://e.test/?b=2&a=1&a=3'); w.searchParams.delete('b'); w.searchParams.sort(); w.href",
            "https://e.test/?a=1&a=3",
        ),
        (
            "let seen2 = []; for (const [k, v] of w.searchParams) seen2.push(k + v); [...w.searchParams.keys()].join() + seen2.join()",
            "a,aa1,a3",
        ),
        (
            "try { w.href = 'nope'; 'no' } catch (e) { e instanceof TypeError }",
            "true",
        ),
        (
            "Object.prototype.toString.call(w) + ' ' + JSON.stringify({ w }) + ' ' + URL.parse('x')",
            "[object URL] {\"w\":\"https://e.test/?a=1&a=3\"} null",
        ),
        // Text encoding and base64
        (
            "Array.from(new TextEncoder().encode('aü€😀')).join()",
            "97,195,188,226,130,172,240,159,152,128",
        ),
        (
            "new TextDecoder().decode(new TextEncoder().encode('aü€😀'))",
            "aü€😀",
        ),
        (
            "new TextDecoder().decode(new Uint8Array([0x61, 0xff, 0x62]))",
            "a\u{fffd}b",
        ),
        (
            "try { new TextDecoder('utf-8', { fatal: true }).decode(new Uint8Array([0xc3])) } catch (e) { 'fatal' }",
            "fatal",
        ),
        (
            "btoa('hello!?') + ' ' + atob('aGVsbG8hPw==')",
            "aGVsbG8hPw== hello!?",
        ),
        (
            "try { btoa('€') } catch (e) { e.name }",
            "InvalidCharacterError",
        ),
        // crypto
        (
            "const a = crypto.getRandomValues(new Uint8Array(32)); a.length + ' ' + a.some(x => x !== 0)",
            "32 true",
        ),
        (
            "/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(crypto.randomUUID())",
            "true",
        ),
        ("crypto.randomUUID() !== crypto.randomUUID()", "true"),
        // AbortController
        (
            "const c = new AbortController(); let seen = ''; c.signal.addEventListener('abort', () => seen += 'L'); c.signal.onabort = () => seen += 'H'; c.abort(); seen + c.signal.aborted + c.signal.reason.name",
            "HLtrueAbortError",
        ),
        (
            "class Bus extends EventTarget { constructor() { super(); this.n = 0; } } const bus = new Bus(); \
             const busH = { handleEvent(e) { bus.n += 10; e.stopImmediatePropagation(); } }; \
             bus.addEventListener('x', () => bus.n++, { once: true }); bus.addEventListener('x', busH); bus.addEventListener('x', () => bus.n += 100); \
             bus.dispatchEvent(new Event('x')); bus.dispatchEvent(new Event('x')); bus.n + ' ' + (bus instanceof EventTarget)",
            "21 true",
        ),
        (
            "const de = new DOMException('m', 'NotFoundError'); [de instanceof Error, de.code, String(de), Object.prototype.toString.call(de)].join()",
            "true,8,NotFoundError: m,[object DOMException]",
        ),
        (
            "const a1 = new AbortController(), a2 = new AbortController(); const any = AbortSignal.any([a1.signal, a2.signal]); \
             a2.abort('why'); [any.aborted, any.reason, AbortSignal.abort().reason.code, typeof AbortSignal.timeout(5).aborted].join()",
            "true,why,20,boolean",
        ),
        (
            "let threw = ''; try { KeyboardEvent('k') } catch (e) { threw = e.constructor.name } \
             try { new AbortSignal() } catch (e) { threw += e.constructor.name } \
             const me = new MouseEvent('click', { clientX: 5 }); [threw, me instanceof UIEvent, me.clientX, me.ctrlKey, MouseEvent.name].join()",
            "TypeErrorTypeError,true,5,false,MouseEvent",
        ),
        // structuredClone
        (
            "const o = { d: new Date(5), m: new Map([[1, { z: [1] }]]) }; o.self = o; const k = structuredClone(o); (k !== o) + ' ' + (k.self === k) + ' ' + k.d.getTime() + ' ' + k.m.get(1).z[0]",
            "true true 5 1",
        ),
        (
            "try { structuredClone(() => 1) } catch (e) { e.name }",
            "DataCloneError",
        ),
        // dataset
        (
            "const x = document.getElementById('x'); x.dataset.userId + Object.keys(x.dataset).join()",
            "7userId,x",
        ),
        (
            "x.dataset.fooBar = 'q'; delete x.dataset.x; x.getAttribute('data-foo-bar') + x.hasAttribute('data-x')",
            "qfalse",
        ),
        // Events, Headers, FormData, misc
        (
            "const ke = new KeyboardEvent('keydown', { key: 'Enter', ctrlKey: true }); ke.key + ke.ctrlKey + ke.shiftKey + (ke instanceof Event) + ke.type",
            "Entertruefalsetruekeydown",
        ),
        (
            "const h = new Headers({ 'X-A': '1' }); h.append('x-a', '2'); h.get('x-a') + h.has('X-A')",
            "1, 2true",
        ),
        (
            "[...new FormData(document.getElementById('f'))].join(';')",
            "q,a;c,on",
        ),
        (
            "typeof MutationObserver + typeof IntersectionObserver + typeof ResizeObserver + typeof customElements + screen.colorDepth",
            "functionfunctionfunctionobject24",
        ),
        (
            "const sc = structuredClone({ s: new Set(['a']), u8: new Uint8Array([7, 8]).subarray(1), e: new RangeError('r'), n: null }); \
             [sc.s.has('a'), sc.u8.length + ':' + sc.u8[0], sc.e instanceof RangeError, sc.e.message, sc.n, typeof document.dataset].join()",
            "true,1:8,true,r,,undefined",
        ),
        (
            "let ceErr = ''; try { structuredClone(new (class Foo {})()) } catch (e) { ceErr = e.name + e.code } \
             class XEl extends HTMLElement {} let ready = ''; customElements.whenDefined('x-el').then(c => ready = c === XEl); \
             customElements.define('x-el', XEl); try { customElements.define('bad', XEl) } catch (e) { ceErr += ' ' + e.name } \
             try { customElements.define('x-el', class extends HTMLElement {}) } catch (e) { ceErr += ' ' + e.name } \
             new IntersectionObserver(() => {}, { threshold: [0, 1] }).thresholds.join('|') + ' ' + customElements.getName(XEl) + ' ' + ceErr",
            "0|1 x-el DataCloneError25 SyntaxError NotSupportedError",
        ),
        ("String(ready)", "true"),
        ("new Image(3).tagName", "IMG"),
        (
            "const r = new TextEncoder().encodeInto('aü', new Uint8Array(2)); r.read + ',' + r.written",
            "1,1",
        ),
        (
            "screen.width + 'x' + screen.height + ' ' + (new Image() instanceof HTMLElement)",
            "800x600 true",
        ),
        ("atob(btoa('\\u00ff\\u0000x')).length", "3"),
    ];
    for (src, want) in cases {
        assert_eq!(ev(&mut r, &mut d, src), *want, "{src}");
    }
    assert!(
        r.take_console().is_empty(),
        "web APIs installed without errors"
    );
}

#[test]
fn mutation_observer_reports_changes() {
    let (mut r, mut d) = realm("<div id=box><p id=a>one</p><p id=b>two</p></div>");
    ev(
        &mut r,
        &mut d,
        "var log = []; var box = document.getElementById('box'); \
         var mo = new MutationObserver((records, observer) => { \
           log.push(observer === mo); \
           for (const m of records) log.push([m.type, m.target.id || m.target.nodeName, \
             m.addedNodes.length, m.removedNodes.length, m.attributeName, m.oldValue].join(':')); \
         }); \
         mo.observe(box, { childList: true, attributes: true, attributeOldValue: true, \
           subtree: true, characterDataOldValue: true }); \
         const p = document.createElement('p'); p.id = 'c'; box.appendChild(p); \
         box.setAttribute('class', 'x'); box.setAttribute('class', 'y'); \
         document.getElementById('a').remove(); \
         document.getElementById('b').firstChild.data = 'TWO'; \
         log.push('sync')",
    );
    assert_eq!(
        ev(&mut r, &mut d, "log.join(' | ')"),
        "sync | true | childList:box:1:0:: | attributes:box:0:0:class: | \
         attributes:box:0:0:class:x | childList:box:0:1:: | characterData:#text:0:0::two"
    );
    // Delivery is a microtask: it runs before a later promise continuation.
    ev(
        &mut r,
        &mut d,
        "log = []; box.className = 'z'; Promise.resolve().then(() => log.push('then'))",
    );
    assert_eq!(
        ev(&mut r, &mut d, "log.join(' | ')"),
        "true | attributes:box:0:0:class:y | then"
    );
    // takeRecords empties the queue; disconnect stops reporting.
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "log = []; box.innerHTML = '<i>x</i>'; const t = mo.takeRecords(); \
             mo.disconnect(); box.id = 'gone'; \
             t.length + ':' + t[0].type + ':' + t[0].addedNodes[0].nodeName + ':' + t[0].removedNodes.length"
        ),
        "1:childList:I:2"
    );
    assert_eq!(ev(&mut r, &mut d, "log.length"), "0");
}

#[test]
fn mutation_observer_options() {
    let (mut r, mut d) = realm("<div id=box><span id=s></span></div>");
    // Without subtree only the target itself is watched; the attribute filter narrows it.
    ev(
        &mut r,
        &mut d,
        "var log = []; var box = document.getElementById('box'); \
         new MutationObserver(rs => rs.forEach(m => log.push(m.type + ':' + m.attributeName + ':' + m.oldValue))) \
           .observe(box, { attributeFilter: ['data-x'] }); \
         box.setAttribute('data-y', '1'); box.setAttribute('data-x', '2'); \
         document.getElementById('s').setAttribute('data-x', '3')",
    );
    assert_eq!(ev(&mut r, &mut d, "log.join()"), "attributes:data-x:null");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const errs = []; \
             for (const o of [{}, { attributes: false, attributeOldValue: true }]) \
               try { new MutationObserver(() => {}).observe(box, o) } catch (e) { errs.push(e.name) } \
             try { new MutationObserver(() => {}).observe({}, { childList: true }) } catch (e) { errs.push(e.name) } \
             errs.join()"
        ),
        "TypeError,TypeError,TypeError"
    );
}

#[test]
fn history_push_replace_and_traverse() {
    let (mut r, mut d) = realm("<p>spa</p>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "var log = []; \
             addEventListener('popstate', e => log.push('pop:' + JSON.stringify(e.state) + ':' + location.pathname)); \
             addEventListener('hashchange', e => log.push('hash:' + e.oldURL.split('#')[1] + '>' + e.newURL.split('#')[1])); \
             const obj = { page: 1 }; history.pushState(obj, '', 'one?x=1'); obj.page = 99; \
             history.pushState({ page: 2 }, '', '/two'); \
             history.replaceState({ page: 3 }, '', '/three#a'); \
             history.pushState(null, '', '#b'); \
             [location.href, history.length, JSON.stringify(history.state)].join()"
        ),
        "https://example.test/three#b,4,null"
    );
    assert_eq!(
        r.take_history(),
        vec![
            HistoryOp::Push("https://example.test/dir/one?x=1".into()),
            HistoryOp::Push("https://example.test/two".into()),
            HistoryOp::Replace("https://example.test/three#a".into()),
            HistoryOp::Push("https://example.test/three#b".into()),
        ]
    );
    // Back to #a: only the fragment differs, so hashchange follows popstate.
    assert!(r.traverse_history(&mut d, -1));
    // Back to the first pushed entry: its state was cloned when pushed.
    assert!(r.traverse_history(&mut d, -1));
    assert!(!r.traverse_history(&mut d, -5), "no such entry");
    assert_eq!(
        ev(&mut r, &mut d, "log.join(' | ')"),
        "pop:{\"page\":3}:/three | hash:b>a | pop:{\"page\":1}:/dir/one"
    );
    // back/forward/go are requests for the embedder; cross-origin URLs are refused.
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "history.back(); history.go(2); \
             try { history.pushState(null, '', 'https://evil.test/') } catch (e) { e.name }"
        ),
        "SecurityError"
    );
    assert_eq!(r.take_history(), vec![HistoryOp::Go(-1), HistoryOp::Go(2)]);
    assert_eq!(ev(&mut r, &mut d, "location.pathname"), "/dir/one");
}

#[test]
fn blobs_files_and_object_urls() {
    let (mut r, mut d) = realm("<p>x</p>");
    ev(
        &mut r,
        &mut d,
        "var out = []; \
         const b = new Blob(['héllo ', new Uint8Array([119, 111]).subarray(0, 2), new Blob(['rld'])], \
           { type: 'Text/Plain' }); \
         out.push(b.size, b.type, b instanceof Blob, Object.prototype.toString.call(b)); \
         const f = new File([b], 'a.txt', { lastModified: 5 }); \
         out.push(f instanceof Blob, f.name, f.lastModified, f.size, f.type === ''); \
         b.slice(-5, -2).text().then(t => out.push('slice:' + t)); \
         b.arrayBuffer().then(a => out.push('bytes:' + a.byteLength)); \
         const url = URL.createObjectURL(b); out.push(url.startsWith('blob:https://example.test/')); \
         fetch(url).then(res => res.blob()).then(x => x.text()).then(t => out.push('fetched:' + t)); \
         new Response(new Blob([new Uint8Array([0, 255])])).arrayBuffer() \
           .then(a => out.push('binary:' + [...new Uint8Array(a)])); \
         URL.revokeObjectURL(url); fetch(url).catch(e => out.push('revoked:' + e.name))",
    );
    assert_eq!(
        ev(&mut r, &mut d, "out.join()"),
        "12,text/plain,true,[object Blob],true,a.txt,5,12,true,true,\
         slice:wor,bytes:12,binary:0,255,revoked:TypeError,fetched:héllo world"
    );
}

#[test]
fn dom_parser_makes_separate_documents() {
    let (mut r, mut d) = realm("<title>Page</title><div id=host></div>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const doc = new DOMParser().parseFromString( \
               '<title>Parsed</title><p id=p class=x>hi <b>there</b></p><script>window.ran = 1</script>', 'text/html'); \
             const p = doc.getElementById('p'); \
             [doc.title, document.title, doc.body.children.length, doc.querySelector('.x b').textContent, \
              document.getElementById('p'), typeof window.ran, doc.nodeType, doc.documentElement.nodeName].join()"
        ),
        "Parsed,Page,2,there,,undefined,9,HTML"
    );
    // Nodes from a parsed document can be moved into the page.
    ev(
        &mut r,
        &mut d,
        "document.getElementById('host').appendChild(p); \
         try { new DOMParser().parseFromString('', 'text/plain') } catch (e) { window.err = e.name }",
    );
    let host = d.element_by_id("host").unwrap();
    assert_eq!(
        d.inner_html(host),
        "<p id=\"p\" class=\"x\">hi <b>there</b></p>"
    );
    assert_eq!(ev(&mut r, &mut d, "err"), "TypeError");
}

#[test]
fn profile_records_entries_native_calls_and_errors() {
    let (mut r, mut d) = realm("<ul><li>a</li><li>b</li></ul>");
    r.enable_profile();
    let page = PageScripts {
        scripts: vec![
            PageScript::Classic("for (let i = 0; i < 3; i++) document.querySelector('li');".into()),
            PageScript::Classic("missingApi();".into()),
        ],
        ..Default::default()
    };
    r.run_page_scripts(&mut d, &page);
    let json = r.take_profile().expect("profile enabled");
    assert!(json.contains("\"label\": \"script #1\""), "{json}");
    assert!(json.contains("\"kind\": \"classic\""), "{json}");
    assert!(
        json.contains("\"name\": \"querySelector\", \"calls\": 3"),
        "{json}"
    );
    assert!(
        json.contains("Uncaught ReferenceError: missingApi is not defined"),
        "{json}"
    );
    assert!(json.contains("\"exceptions\": 1"), "{json}");
    assert!(json.contains("\"nested_script_ms\": 0.000"), "{json}");
    assert!(r.take_profile().is_none(), "recording ends with take");
}

#[test]
fn current_script_and_inserted_scripts() {
    let (mut r, mut d) = realm("<script id=boot>1</script><p></p>");
    let boot = d.element_by_id("boot");
    let page = PageScripts {
        scripts: vec![PageScript::Classic(
            "var seen = document.currentScript.id;".into(),
        )],
        nodes: vec![boot],
        ..Default::default()
    };
    r.run_page_scripts(&mut d, &page);
    assert_eq!(ev(&mut r, &mut d, "seen"), "boot");
    assert_eq!(ev(&mut r, &mut d, "String(document.currentScript)"), "null");

    // Inline scripts run on insertion; innerHTML scripts and moved parser scripts do not.
    ev(
        &mut r,
        &mut d,
        "var log = []; const s = document.createElement('script'); s.id = 'dyn'; \
         s.textContent = 'log.push(document.currentScript.id)'; \
         document.body.appendChild(s); \
         document.querySelector('p').innerHTML = '<script>log.push(\"inner\")</script>'; \
         document.body.appendChild(document.getElementById('boot')); \
         const t = document.createElement('script'); t.type = 'text/plain'; \
         t.textContent = 'log.push(\"plain\")'; document.body.appendChild(t); \
         document.body.appendChild(s); 0",
    );
    assert_eq!(ev(&mut r, &mut d, "log.join()"), "dyn");

    // External scripts are fetched by the embedder, then run and fire load/error.
    ev(
        &mut r,
        &mut d,
        "for (const n of ['a.js', 'b.js']) { const e = document.createElement('script'); \
         e.src = n; e.onload = () => log.push('load ' + n); \
         e.onerror = () => log.push('error ' + n); document.head.appendChild(e); } 0",
    );
    let fetches = r.take_fetches();
    assert_eq!(fetches.len(), 2);
    assert_eq!(fetches[0].url, "https://example.test/dir/a.js");
    assert!(fetches[0].script && fetches[0].mode == crate::FetchMode::NoCors);
    let ok = crate::FetchResponse {
        url: String::new(),
        status: 0,
        headers: Vec::new(),
        body: "log.push('ran ' + document.currentScript.src)".into(),
        kind: crate::ResponseType::Opaque,
    };
    r.finish_fetch(&mut d, fetches[0].id, Ok(ok));
    r.finish_fetch(&mut d, fetches[1].id, Err("offline".into()));
    assert_eq!(
        ev(&mut r, &mut d, "log.join()"),
        "dyn,ran https://example.test/dir/a.js,load a.js,error b.js"
    );
}

#[test]
fn message_channel_delivers_as_tasks() {
    let (mut r, mut d) = realm("<p></p>");
    ev(
        &mut r,
        &mut d,
        "var got = []; var c = new MessageChannel(); \
         c.port1.onmessage = e => got.push(e.data.n); \
         var obj = { n: 1 }; c.port2.postMessage(obj); obj.n = 2; \
         var q = new MessageChannel(); \
         q.port2.addEventListener('message', e => got.push('q' + e.data)); \
         q.port1.postMessage(5); got.push('sync'); 0",
    );
    let later = std::time::Instant::now() + std::time::Duration::from_secs(1);
    r.run_timers(&mut d, later);
    assert_eq!(
        ev(&mut r, &mut d, "got.join()"),
        "sync,1",
        "cloned; port2 not started"
    );
    ev(
        &mut r,
        &mut d,
        "q.port2.start(); c.port1.close(); c.port2.postMessage({ n: 3 }); 0",
    );
    r.run_timers(&mut d, later);
    assert_eq!(ev(&mut r, &mut d, "got.join()"), "sync,1,q5");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "(c.port1 instanceof EventTarget) + ' ' + typeof MessagePort"
        ),
        "true function"
    );
}

#[test]
fn instanceof_checks_the_element_type() {
    let (mut r, mut d) = realm("<p>t</p><svg><path></path></svg><iframe></iframe>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const h = document.head, p = document.querySelector('p'), \
             path = document.querySelector('path'); \
             [h instanceof HTMLIFrameElement, h instanceof HTMLHeadElement, \
              document.querySelector('iframe') instanceof HTMLIFrameElement, \
              p instanceof HTMLElement, p instanceof HTMLParagraphElement, p instanceof HTMLDivElement, \
              path instanceof SVGElement, path instanceof HTMLElement, path instanceof Element, \
              p.firstChild instanceof Text, p.firstChild instanceof Element, \
              document instanceof Document, document instanceof Node, ({}) instanceof Node].join()"
        ),
        "false,true,true,true,true,false,true,false,true,true,false,true,true,false"
    );
}

#[test]
fn performance_user_timing() {
    let (mut r, mut d) = realm("<p></p>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "performance.mark('a'); performance.mark('b', { detail: { x: 1 } }); \
             const m = performance.measure('a-b', 'a', 'b'); performance.measure('nav', 'navigationStart'); \
             let bad = ''; try { performance.measure('x', 'nope') } catch (e) { bad = e.name } \
             [performance.getEntriesByType('mark').map(e => e.name).join('+'), \
              m.entryType, m.duration >= 0, performance.getEntriesByName('b')[0].detail.x, bad, \
              typeof performance.timeOrigin, typeof DocumentType].join()"
        ),
        "a+b,measure,true,1,SyntaxError,number,function"
    );
    ev(&mut r, &mut d, "performance.clearMarks(); 0");
    assert_eq!(ev(&mut r, &mut d, "performance.getEntries().length"), "2");
}

#[test]
fn node_equality_and_position() {
    let (mut r, mut d) = realm(
        "<div id=a><p class=x title=t>hi</p><p title=t class=x>hi</p><p>other</p></div><span id=s></span>",
    );
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const [p1, p2, p3] = document.querySelectorAll('p'); const a = document.getElementById('a'); \
             const s = document.getElementById('s'); const loose = document.createElement('i'); \
             [p1.isEqualNode(p2), p1.isEqualNode(p3), p1.isSameNode(p1), p1.isEqualNode(null), \
              a.compareDocumentPosition(p1), p1.compareDocumentPosition(a), \
              p1.compareDocumentPosition(s), s.compareDocumentPosition(p3), \
              (p1.compareDocumentPosition(loose) & 1) === 1, \
              p1.getRootNode() === document, loose.getRootNode() === loose].join()"
        ),
        "true,false,true,false,20,10,4,2,true,true,true"
    );
}

#[test]
fn images_fire_load() {
    let (mut r, mut d) = realm("<img id=a src=a.png><img id=b>");
    ev(
        &mut r,
        &mut d,
        "var got = []; document.getElementById('a').addEventListener('load', () => got.push('a')); \
         addEventListener('load', () => got.push('window')); 0",
    );
    r.document_loaded(&mut d);
    assert_eq!(
        ev(&mut r, &mut d, "got.join()"),
        "a,window",
        "images before the window"
    );
    ev(
        &mut r,
        &mut d,
        "const i = document.createElement('img'); i.onload = () => got.push('new'); \
         i.setAttribute('src', 'x.png'); got.push(String(i.complete)); 0",
    );
    assert_eq!(ev(&mut r, &mut d, "got.join()"), "a,window,false");
    let requests = r.take_image_requests();
    assert_eq!(requests[0].key.url, "https://example.test/dir/x.png");
    let picture = Picture {
        size: (1.0, 1.0),
        clean: true,
        bytes: 4,
        id: 1,
        pixels: Rc::new(|| None),
    };
    r.finish_image(&mut d, &requests[0].key, Some(picture));
    assert_eq!(ev(&mut r, &mut d, "got.join()"), "a,window,false,new");
}

#[test]
fn style_sheets_insert_rules() {
    let (mut r, mut d) = realm("<head><style id=s>p{color:red}</style></head><p>x</p>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const st = document.getElementById('s'); const sh = st.sheet; \
             sh.insertRule('.a{color:blue}', 0); sh.insertRule('.b{color:green}', 1); sh.deleteRule(0); \
             [sh === st.sheet, document.styleSheets.length, document.styleSheets[0].ownerNode === st, \
              sh.cssRules.length, sh.cssRules[0].cssText, st.textContent, \
              document.createElement('div').sheet].join('|')"
        ),
        "true|1|true|1|.b{color:green}|p{color:red}\n.b{color:green}|"
    );
}

#[test]
fn namespaces_and_annex_b() {
    let (mut r, mut d) = realm("<div id=a><svg id=s><path id=p></path></svg></div>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg:rect'); \
             svg.setAttributeNS(null, 'width', '4'); \
             [svg.localName, svg.getAttributeNS(null, 'width'), svg.hasAttributeNS(null, 'width'), \
              document.getElementById('a').namespaceURI, document.getElementById('p').namespaceURI, \
              document.namespaceURI, 'abcdef'.substr(1, 2), escape('a b')].join('|')"
        ),
        "rect|4|true|http://www.w3.org/1999/xhtml|http://www.w3.org/2000/svg||bc|a%20b"
    );
}

#[test]
fn slow_timers_yield_to_the_embedder() {
    let (mut r, mut d) = realm("<p>x</p>");
    ev(
        &mut r,
        &mut d,
        "var n = 0; const slow = () => { const t = Date.now(); while (Date.now() - t < 600); n++; }; \
         for (let i = 0; i < 6; i++) setTimeout(slow, 0); 0",
    );
    let later = std::time::Instant::now() + std::time::Duration::from_secs(60);
    r.run_timers(&mut d, later);
    let first: u32 = ev(&mut r, &mut d, "n").parse().expect("count");
    assert!(
        (1..=2).contains(&first),
        "stops after its time slice: {first}"
    );
    r.run_timers(&mut d, later);
    assert_ne!(
        ev(&mut r, &mut d, "n"),
        first.to_string(),
        "the rest run later"
    );
}

/// Scopes with many names use the hash index of the vendored `boa_ast`.
#[test]
fn large_scopes_resolve_names() {
    let (mut r, mut d) = realm("<p>x</p>");
    let names: String = (0..200).map(|i| format!("var v{i} = {i};")).collect();
    let src = format!(
        "(function () {{ {names} let l = 'let'; const c = 'const'; var v7 = 70; \
           function inner(v3) {{ v9 = 'set'; {{ let v5 = 'block'; var s = v5; }} \
             return [v3, v5, s, v7, v9, v199, l, c, typeof v200]; }} \
           let err = ''; try {{ c = 1 }} catch (e) {{ err = e.name }} \
           return inner('arg').concat(err, eval('v42')).join('|'); }})()"
    );
    assert_eq!(
        ev(&mut r, &mut d, &src),
        "arg|5|block|70|set|199|let|const|undefined|TypeError|42"
    );
}

#[test]
fn legacy_events_are_created_and_initialized() {
    let (mut r, mut d) = realm("<div id=a></div>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "var seen = [];
             document.addEventListener('spfready', e => seen.push(e.type, e.detail.n, e.cancelable));
             var e = document.createEvent('CustomEvent');
             e.initCustomEvent('spfready', true, true, {n: 3});
             document.getElementById('a').dispatchEvent(e);
             var p = document.createEvent('Event');
             p.initEvent('foo', true, true);
             p.preventDefault();
             var m = document.createEvent('MouseEvents');
             m.initMouseEvent('click', true, false, window, 1, 10, 20, 30, 40, true);
             var bad = '';
             try { document.createEvent('Nope'); } catch (x) { bad = x.name; }
             [seen.join(), p.defaultPrevented, m instanceof MouseEvent, m.clientX, m.ctrlKey,
              Event.AT_TARGET, e.BUBBLING_PHASE, bad].join('|')"
        ),
        "spfready,3,true|true|true|30|true|2|3|NotSupportedError"
    );
}

#[test]
fn document_collections_and_timing() {
    let (mut r, mut d) =
        realm("<form></form><img><a href=x></a><a></a><script src=a.js></script><canvas></canvas>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "[document.scripts.length, document.images.length, document.forms.length,
              document.links.length, document.querySelector('canvas').getContext('webgl'),
              performance.timing.navigationStart > 1e12,
              performance.timing.loadEventEnd].join('|')"
        ),
        "1|1|1|1||true|0"
    );
    r.document_loaded(&mut d);
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "var t = performance.timing;
             String(t.navigationStart <= t.domInteractive && t.domInteractive <= t.loadEventEnd)"
        ),
        "true"
    );
}

#[test]
fn interfaces_have_their_own_prototypes() {
    let (mut r, mut d) = realm("<div id=a>x</div><video></video><my-el></my-el><blink></blink>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "class A extends HTMLElement {}
             A.prototype.async = function () { return 1; };
             const has = (c, m) => Object.prototype.hasOwnProperty.call(c.prototype, m);
             const a = document.getElementById('a');
             [has(Node, 'firstChild'), has(Element, 'firstChild'),
              has(Element, 'getAttribute'), has(HTMLScriptElement, 'async'),
              has(EventTarget, 'addEventListener'), has(Node, 'addEventListener'),
              a.constructor === HTMLDivElement, 'src' in a, typeof a.append,
              typeof document.append, typeof a.firstChild.append, typeof a.firstChild.remove,
              Object.getPrototypeOf(HTMLVideoElement) === HTMLMediaElement,
              document.querySelector('my-el').constructor.name,
              document.querySelector('blink').constructor.name, Node.TEXT_NODE,
              new Text('hi').data, document.createDocumentFragment() instanceof DocumentFragment,
              window instanceof Window, window instanceof EventTarget].join()"
        ),
        "true,false,true,true,true,false,true,false,function,function,undefined,function,true,\
         HTMLElement,HTMLUnknownElement,3,hi,true,true,true"
    );
}

#[test]
fn custom_elements_upgrade_and_react() {
    let (mut r, mut d) = realm("<x-a id=p k=1 z=2></x-a><div id=box></div>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "var log = [];
             class XA extends HTMLElement {
               static get observedAttributes() { return ['k']; }
               constructor() { super(); this.made = true; log.push('new ' + (this.id || '-')); }
               connectedCallback() { log.push('in ' + (this.id || '-')); }
               disconnectedCallback() { log.push('out ' + (this.id || '-')); }
               attributeChangedCallback(n, o, v) { log.push(n + ':' + o + '>' + v); }
             }
             customElements.define('x-a', XA);
             const p = document.getElementById('p');
             log.push(p.made, p instanceof XA, '|');
             const e = document.createElement('x-a');
             e.id = 'e'; e.setAttribute('k', 'v'); e.setAttribute('z', 'v');
             const wrap = document.createElement('div'); wrap.appendChild(e);
             log.push('|');
             const box = document.getElementById('box'); box.appendChild(wrap); wrap.remove(); log.push('|');
             box.innerHTML = '<p><x-a id=h></x-a></p>'; box.textContent = ''; log.push('|');
             log.push(new XA().localName, '|');
             const t = document.createElement('template'); t.innerHTML = '<x-a id=t></x-a>';
             t.content.cloneNode(true); log.push('|');
             document.importNode(t.content, true);
             log.join(' ')"
        ),
        "new p k:null>1 in p true true | new - k:null>v | in e out e | new h in h out h | \
         new - x-a | | new t"
    );
}

#[test]
fn failed_upgrades_do_not_stop_the_page() {
    let (mut r, mut d) = realm("<x-bad></x-bad><x-bad></x-bad>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "var n = 0;
             customElements.define('x-bad', class extends HTMLElement {
               constructor() { super(); n++; throw new Error('no'); }
             });
             let plain = ''; try { new HTMLElement() } catch (e) { plain = e.name }
             n + plain"
        ),
        "2TypeError"
    );
}

#[test]
fn templates_and_tree_walkers() {
    let (mut r, mut d) = realm(
        "<template id=t><p>in</p></template><div id=a>one<b>two<!--c--></b><i>three</i></div>",
    );
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const t = document.getElementById('t'), a = document.getElementById('a');
             const texts = [];
             const w = document.createTreeWalker(a, NodeFilter.SHOW_TEXT);
             while (w.nextNode()) texts.push(w.currentNode.data);
             const f = document.createTreeWalker(a, NodeFilter.SHOW_ALL,
               n => n.localName === 'b' ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT);
             const names = [];
             while (f.nextNode()) names.push(f.currentNode.nodeName);
             const back = [f.previousNode().nodeName, f.previousSibling().nodeName, f.parentNode() === a];
             const it = document.createNodeIterator(a, NodeFilter.SHOW_ELEMENT);
             const its = []; for (let n; (n = it.nextNode());) its.push(n.localName);
             [t.content.nodeType, t.content.firstChild.textContent, t.childNodes.length,
              document.querySelectorAll('p').length, texts.join('+'), names.join('+'),
              back.join('+'), its.join('+'), it.previousNode().localName,
              document.implementation.createHTMLDocument('T').title].join()"
        ),
        "11,in,0,0,one+two+three,#text+I+#text,I+#text+true,div+b+i,i,T"
    );
}

#[test]
fn attributes_and_adjacent_insertion() {
    let (mut r, mut d) = realm("<p id=a class=k>x</p>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const a = document.getElementById('a');
             const s = a.attributes;
             a.insertAdjacentElement('afterend', document.createElement('hr'));
             a.insertAdjacentText('beforeend', 'y'); a.normalize();
             const plain = document.createElement('i');
             const flags = [a.hasAttributes(), plain.hasAttributes(), a.tabIndex].join();
             plain.setAttributeNode(a.getAttributeNode('class')); plain.tabIndex = 3;
             const list = [flags, plain.outerHTML, s.length, s[0].name, s.getNamedItem('class').value, s.item(9),
                           a.childNodes.length, a.nextSibling.localName];
             a.replaceChildren('q', document.createElement('b'));
             list.push(a.innerHTML); a.outerHTML = '<u></u>'; 
             list.push(document.body.innerHTML); list.join('|')"
        ),
        "true,false,-1|<i class=\"k\" tabindex=\"3\"></i>|2|id|k||1|hr|q<b></b>|<u></u><hr>"
    );
}

#[test]
fn ranges_selection_and_rects() {
    let (mut r, mut d) = realm("<p id=p>one<b>two</b>three</p>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const p = document.getElementById('p'), g = document.createRange();
             g.setStart(p.firstChild, 1); g.setEnd(p.lastChild, 2);
             const whole = new Range(); whole.selectNodeContents(p);
             const out = [String(g), String(whole), g.collapsed, g.commonAncestorContainer === p,
               g.compareBoundaryPoints(Range.START_TO_START, whole),
               g.compareBoundaryPoints(Range.END_TO_END, whole)];
             const s = getSelection(); out.push(s.rangeCount, s.isCollapsed);
             s.addRange(g); out.push(s.rangeCount, String(s), s === document.getSelection());
             s.removeAllRanges(); out.push(s.type);
             g.insertNode(document.createElement('i')); out.push(p.innerHTML);
             whole.setStart(p.lastChild, 5); whole.setEnd(p, 0); out.push(whole.collapsed);
             out.push(g.createContextualFragment('<u>x</u>').firstChild.localName);
             const q = new DOMRect(1, 2, 3, 4);
             out.push(q.right, q.bottom, JSON.stringify(q).length > 20,
                      p.getBoundingClientRect() instanceof DOMRect);
             out.join('|')"
        ),
        "netwoth|onetwothree|false|true|1|-1|0|true|1|netwoth|true|None|\
         o<i></i>ne<b>two</b>three|true|u|4|6|true|true"
    );
}

#[test]
fn animation_and_drag_event_classes() {
    let (mut r, mut d) = realm("");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const a = new AnimationEvent('animationend', {animationName: 'spin'});
             const g = new DragEvent('drop', {clientX: 4});
             [a instanceof Event, a.type, a.animationName, a.elapsedTime,
              g instanceof MouseEvent, g.clientX, g.dataTransfer === null].join()"
        ),
        "true,animationend,spin,0,true,4,true"
    );
}

#[test]
fn links_expose_their_url_parts() {
    let (mut r, mut d) = realm("<a href='https://x.test:8080/p/q?a=1#h'></a>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const a = document.querySelector('a');
             const l = [a.protocol, a.host, a.hostname, a.port, a.pathname, a.search, a.hash, a.origin];
             a.pathname = '/z'; a.hash = '';
             l.push(a.href, document.createElement('a').pathname === ''); l.join(' ')"
        ),
        "https: x.test:8080 x.test 8080 /p/q ?a=1 #h https://x.test:8080 \
         https://x.test:8080/z?a=1 true"
    );
}

#[test]
fn style_and_class_list_can_be_assigned() {
    let (mut r, mut d) = realm("<p id=p></p>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const p = document.getElementById('p');
             p.style = 'color: red'; p.classList = 'a b';
             [p.style.color, p.classList.length, p.className].join()"
        ),
        "red,2,a b"
    );
}

/// Endless recursion through the host stops at the recursion limit before the
/// native stack ends (an overflow would abort the test process).
#[test]
fn endless_recursion_fits_the_native_stack() {
    for body in [
        "f()",
        "[1].forEach(f)",
        "({get x() { return f() }}).x",
        "'a'.replace(/a/, f)",
        "JSON.parse('1', f)",
        "[...(function*() { f(); yield 1 })()]",
        "const e = document.createElement('i'); e.onclick = f; e.click()",
        "document.getElementById('h').innerHTML = '<z-z></z-z>'",
    ] {
        // Less than the shell's stack: the page's own work needs room as well.
        std::thread::Builder::new()
            .stack_size(STACK_SIZE / 4 * 3)
            .spawn(move || {
                let (mut r, mut d) = realm("<div id=h></div>");
                let depth = ev(
                    &mut r,
                    &mut d,
                    "var depth = 0; customElements.define('z-z', class extends HTMLElement {
                         connectedCallback() { f() }
                     }); depth",
                );
                assert_eq!(depth, "0");
                let endless = format!("function f() {{ depth++; {body}; }} f()");
                // Errors in listeners and callbacks are reported, not thrown.
                if let Err(e) = r.eval(&mut d, &endless) {
                    assert!(e.contains("recursive calls"), "{body}: {e}");
                }
                let depth: usize = ev(&mut r, &mut d, "depth").parse().unwrap();
                assert!(depth > 2_000, "{body}: only {depth} calls deep");
            })
            .unwrap()
            .join()
            .unwrap();
    }
}

#[test]
fn document_all_only_looks_undefined() {
    let (mut r, mut d) = realm("<p id=a>x</p>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const all = document.all;
             [typeof all, !all, all == null, all === undefined, all === document.all,
              all.length, all.item('a').textContent, all.item(0).tagName].join()"
        ),
        "undefined,true,true,false,true,4,x,HTML"
    );
}

#[test]
fn observer_entries_have_classes() {
    let (mut r, mut d) = realm("<p id=a>x</p>");
    ev(
        &mut r,
        &mut d,
        "var out = [];
         const p = document.getElementById('a');
         new IntersectionObserver(e => out.push(e[0] instanceof IntersectionObserverEntry,
             e[0].isIntersecting, e[0].target === p)).observe(p);
         new ResizeObserver(e => out.push(e[0] instanceof ResizeObserverEntry,
             e[0].contentRect instanceof DOMRect)).observe(p);",
    );
    r.run_timers(&mut d, Instant::now() + std::time::Duration::from_secs(1));
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "'intersectionRatio' in IntersectionObserverEntry.prototype && out.join()"
        ),
        "true,true,true,true,true"
    );
}

#[test]
fn observers_wait_for_the_layout_of_new_elements() {
    let (mut r, mut d) = realm("<p id=a></p><p id=b></p>");
    let (a, b) = (d.element_by_id("a").unwrap(), d.element_by_id("b").unwrap());
    let size = (800.0, 600.0);
    r.set_layout(Arc::default(), (0.0, 0.0), size);
    ev(
        &mut r,
        &mut d,
        "var out = [];
         const io = new IntersectionObserver(l => l.forEach(e => out.push(
             e.target.id + e.isIntersecting + e.intersectionRect.height)));
         io.observe(document.getElementById('a')); io.observe(document.getElementById('b'));",
    );
    let step = |r: &mut Realm, d: &mut Document| {
        r.run_timers(d, Instant::now() + std::time::Duration::from_secs(1));
        ev(r, d, "out.splice(0).join()")
    };
    assert_eq!(step(&mut r, &mut d), "", "no layout since");
    let boxes = Geometry::from([(a, [0.0, 0.0, 9.0, 7.0])]);
    r.set_layout(Arc::new(boxes), (0.0, 0.0), size);
    assert_eq!(step(&mut r, &mut d), "atrue7,bfalse0");
    let boxes = Geometry::from([(b, [0.0, 0.0, 9.0, 5.0])]);
    r.set_layout(Arc::new(boxes), (0.0, 0.0), size);
    assert_eq!(step(&mut r, &mut d), "afalse0,btrue5");
}

#[test]
fn observers_report_changes_of_size_and_visibility() {
    let (mut r, mut d) = realm("<p id=a></p>");
    let a = d.element_by_id("a").unwrap();
    let page = (800.0, 5000.0);
    let boxes = |y: f32, w: f32| Arc::new(Geometry::from([(a, [0.0, y, w, 100.0])]));
    r.set_layout(boxes(3000.0, 50.0), (0.0, 0.0), page);
    ev(
        &mut r,
        &mut d,
        "var out = [];
         const p = document.getElementById('a');
         const io = new IntersectionObserver(l => l.forEach(e => out.push(
             'io' + e.isIntersecting + e.intersectionRatio)), { rootMargin: '0px 0px 100px 0px', threshold: [0, 0.5] });
         io.observe(p);
         const ro = new ResizeObserver(l => out.push('ro' + l[0].contentRect.width));
         ro.observe(p);",
    );
    let height = r.viewport().1;
    let step = |r: &mut Realm, d: &mut Document| {
        r.run_timers(d, Instant::now() + std::time::Duration::from_secs(1));
        ev(r, d, "out.splice(0).join()")
    };
    assert_eq!(step(&mut r, &mut d), "iofalse0,ro50");
    let same = boxes(3000.0, 50.0);
    r.set_layout(same.clone(), (0.0, 1.0), page);
    assert_eq!(step(&mut r, &mut d), "");
    // The bottom margin reaches 100 px below the viewport: a quarter, then all of it.
    r.set_layout(same.clone(), (0.0, 3025.0 - 100.0 - height), page);
    assert_eq!(step(&mut r, &mut d), "iotrue0.25");
    r.set_layout(same, (0.0, 3000.0), page);
    assert_eq!(step(&mut r, &mut d), "iotrue1");
    r.set_layout(boxes(3000.0, 70.0), (0.0, 3000.0), page);
    assert_eq!(step(&mut r, &mut d), "ro70");
    ev(&mut r, &mut d, "io.disconnect(); ro.unobserve(p);");
    r.set_layout(boxes(0.0, 90.0), (0.0, 3000.0), page);
    assert_eq!(step(&mut r, &mut d), "");
}

#[test]
fn css_object_and_custom_properties() {
    let (mut r, mut d) = realm("<p id=a>x</p>");
    assert_eq!(
        ev(
            &mut r,
            &mut d,
            "const p = document.getElementById('a');
             p.style.setProperty('--Gap', '4px');
             [p.style.getPropertyValue('--Gap'), p.style.getPropertyValue('--gap') === '',
              CSS.supports('box-shadow', '0 0 0 var(--foo)'), CSS.supports('display', 'grid'),
              CSS.supports('(--css: variables)'), CSS.escape('1a.b'), CSS.escape('-')].join()"
        ),
        "4px,true,true,true,true,\\31 a\\.b,\\-"
    );
}

#[test]
fn request_and_response_bodies_are_bytes() {
    let (mut r, mut d) = realm("");
    ev(
        &mut r,
        &mut d,
        "var out = [];
         const gz = new Uint8Array([0x1f, 0x8b, 0xff, 0]);
         fetch('/a', { method: 'POST', body: gz, headers: { 'Content-Encoding': 'gzip' } })
             .then(r => r.arrayBuffer()).then(b => out.push([...new Uint8Array(b)].join('-')));
         const x = new XMLHttpRequest(); x.open('POST', '/b'); x.responseType = 'arraybuffer';
         x.onload = () => out.push([...new Uint8Array(x.response)].join('-')); x.send('hi');",
    );
    let reqs = r.take_fetches();
    assert_eq!(reqs[0].body.as_deref(), Some(&[0x1f, 0x8b, 0xff, 0][..]));
    assert!(!reqs[0].headers.iter().any(|(k, _)| k == "content-type"));
    let ty = reqs[1].headers.iter().find(|(k, _)| k == "content-type");
    assert_eq!(ty.unwrap().1, "text/plain;charset=UTF-8");
    for q in reqs {
        let response = crate::FetchResponse {
            url: q.url,
            status: 200,
            headers: Vec::new(),
            body: vec![0xfe, 0, 7],
            kind: crate::ResponseType::Basic,
        };
        r.finish_fetch(&mut d, q.id, Ok(response));
    }
    assert_eq!(ev(&mut r, &mut d, "out.join()"), "254-0-7,254-0-7");
}

#[test]
fn chained_timers_run_together_until_they_nest_too_deep() {
    let (mut r, mut d) = realm("");
    ev(
        &mut r,
        &mut d,
        "var n = 0, posted = 0;
         (function f() { n++; setTimeout(f, 0); })();
         const c = new MessageChannel();
         c.port1.onmessage = () => { if (++posted < 50) c.port2.postMessage(0); };
         c.port2.postMessage(0);",
    );
    r.run_due_timers(&mut d, std::time::Duration::from_millis(3));
    let n: u32 = ev(&mut r, &mut d, "n").parse().unwrap();
    // One call plus the timers without a delay; the rest wait 4 ms each.
    assert!((2..=8).contains(&n), "{n}");
    r.run_due_timers(&mut d, std::time::Duration::from_secs(1));
    assert_eq!(ev(&mut r, &mut d, "posted"), "50");
}

#[test]
fn idle_callbacks_wait_for_timers_and_honor_their_timeout() {
    let (mut r, mut d) = realm("");
    ev(
        &mut r,
        &mut d,
        "var out = [], left, chained = 0;
         requestIdleCallback((d) => { left = d.timeRemaining(); out.push('idle ' + d.didTimeout); });
         setTimeout(() => out.push('timer'), 0);
         cancelIdleCallback(requestIdleCallback(() => out.push('cancelled')));
         (function again() { chained++; requestIdleCallback(again, { timeout: 2 }); })();",
    );
    r.run_due_timers(&mut d, std::time::Duration::from_millis(300));
    assert_eq!(ev(&mut r, &mut d, "out.join()"), "timer,idle false");
    let left: f64 = ev(&mut r, &mut d, "left").parse().unwrap();
    assert!((0.0..=50.0).contains(&left), "{left}");
    r.run_due_timers(&mut d, std::time::Duration::from_millis(300));
    std::thread::sleep(std::time::Duration::from_millis(5));
    r.run_due_timers(&mut d, std::time::Duration::from_millis(300));
    std::thread::sleep(std::time::Duration::from_millis(5));
    r.run_due_timers(&mut d, std::time::Duration::from_millis(300));
    let n: u32 = ev(&mut r, &mut d, "chained").parse().unwrap();
    assert!(
        n >= 3,
        "a chain waits for its timeout, not for a full period: {n}"
    );
}

#[test]
fn functions_compiled_on_first_call_behave_like_others() {
    let (mut r, mut d) = realm("");
    let mut is = |code: &str, want: &str| {
        let got = ev(&mut r, &mut d, &format!("(() => {{ {code} }})()"));
        assert_eq!(got, want, "{code}");
    };
    // What shows without a call.
    is(
        "function f(a, b = 1, ...c) { return a } return [f.name, f.length, f.toString()].join()",
        "f,1,function f(a, b = 1, ...c) { return a }",
    );
    is(
        "const f = () => 1, g = function* () {}, h = async () => {}; \
         return [f, g, h].map(x => 'prototype' in x).join()",
        "false,true,false",
    );
    is(
        "class A { m() {} } try { new (new A().m)() } catch (e) { return e.name }",
        "TypeError",
    );
    // Closures see later values of the scopes they were created in.
    is(
        "let x = 1; const f = () => x++; { let x = 9 } f(); f(); return x",
        "3",
    );
    is(
        "const fs = []; for (let i = 0; i < 3; i++) fs.push(() => i); return fs.map(f => f()).join()",
        "0,1,2",
    );
    is(
        "function F(v) { this.v = v } F.prototype.get = function () { return this.v }; \
         return new F(4).get() + new F(5).get()",
        "9",
    );
    is(
        "const f = function fact(n) { return n < 2 ? 1 : n * fact(n - 1) }; return f(5)",
        "120",
    );
    is(
        "function* g(a = 2) { yield a; yield* [3, 4] } return [...g(), ...g(1)].join()",
        "2,3,4,1,3,4",
    );
    is(
        "class A { #p = 1; static s = () => 'S'; get p() { return this.#p } } \
         class B extends A { get p() { return super.p + 1 } } return B.s() + new B().p",
        "S2",
    );
    is(
        "function f(a) { arguments[0] = 7; return a } return f(1)",
        "7",
    );
    // Strictness and `this`.
    is(
        "function f() { 'use strict'; return this === undefined } \
         function g() { return this === window } return f() + ',' + g()",
        "true,true",
    );
    // A direct `eval` adds a binding to only one of the calls.
    is(
        "var y = 'outer'; function f(add) { if (add) eval('var y = \"inner\"'); \
         const g = () => y; return g() } return f(true) + f(false) + f(true)",
        "innerouterinner",
    );
}

#[test]
fn remembered_prototype_searches_notice_changes() {
    let (mut r, mut d) = realm("");
    let mut is = |code: &str, want: &str| {
        // `read` is one access site that all steps share; it runs often enough to be cached.
        let setup = "class A { m() { return 'A' } } class B extends A {} class C extends B {} \
                     class D extends C {} const o = new D(); \
                     const read = (x = o) => { let v; for (let i = 0; i < 9; i++) v = x.m; \
                     return typeof v === 'function' ? v.call(x) : String(v) }; \
                     const out = [read()];";
        let got = ev(
            &mut r,
            &mut d,
            &format!("(() => {{ {setup} {code}; return out.join() }})()"),
        );
        assert_eq!(got, want, "{code}");
    };
    is("A.prototype.m = () => 'new'; out.push(read())", "A,new");
    is(
        "B.prototype.m = () => 'B'; out.push(read()); delete B.prototype.m; out.push(read())",
        "A,B,A",
    );
    is(
        "o.m = () => 'own'; out.push(read(), read(new D()))",
        "A,own,A",
    );
    is("delete A.prototype.m; out.push(read())", "A,undefined");
    is(
        "Object.setPrototypeOf(C.prototype, { m() { return 'other' } }); out.push(read())",
        "A,other",
    );
    is(
        "Object.defineProperty(A.prototype, 'm', { get() { return () => this === o } }); \
         out.push(read())",
        "A,true",
    );
    // Not there at first, then added at the very end of the chain.
    is(
        "const p = Object.create(Object.create({ __proto__: null })); out.push(read(p)); \
         Object.setPrototypeOf(Object.getPrototypeOf(Object.getPrototypeOf(p)), A.prototype); \
         out.push(read(p))",
        "A,undefined,A",
    );
    // A proxy on the way answers for itself every time.
    is(
        "let n = 0; const p = Object.create(Object.create(new Proxy({}, \
         { get() { return () => ++n } }))); out.push(read(p), read(p))",
        "A,1,2",
    );
    // More shapes at one site than an inline cache holds.
    is(
        "for (let i = 0; i < 12; i++) { const x = new D(); x['p' + i] = 1; \
         if (i % 2) x.m = () => i; out.push(read(x)) }",
        "A,A,1,A,3,A,5,A,7,A,9,A,11",
    );
    // Objects of one shape, read at such a site, keep their own values.
    is(
        "const make = (i, v) => { const x = {}; x['q' + i] = 0; x.m = () => v; return x }; \
         for (let i = 0; i < 12; i++) read(make(i, i)); \
         out.push(read(make(3, 'x')), read(make(3, 'y')))",
        "A,x,y",
    );
    // A proxy can have the shape of an object that was read at the same place.
    is(
        "out.push(read(Object.create(null)), read(new Proxy(Object.create(null), \
         { get: () => () => 'proxy' })))",
        "A,undefined,proxy",
    );
    // Setters further up get the object that is written to.
    is(
        "Object.defineProperty(A.prototype, 's', { set(v) { this.got = v } }); \
         const p = new D(); for (const x of [o, p, o]) x.s = x === o ? 1 : 2; \
         out.push(o.got, p.got, Object.hasOwn(o, 's')); \
         Object.defineProperty(B.prototype, 's', { value: 3 }); \
         const w = x => { try { x.s = 5 } catch {} return x.s }; out.push(w(o))",
        "A,1,2,false,3",
    );
}

#[test]
fn regexp_literals_share_no_state() {
    let (mut r, mut d) = realm("");
    let got = ev(
        &mut r,
        &mut d,
        "(() => { const f = () => /a/g; const x = f(), y = f(); x.test('aa'); \
         return [x === y, x.lastIndex, y.lastIndex, /a/i.test('A'), /a/.test('A')].join() })()",
    );
    assert_eq!(got, "false,1,0,true,false");
}

#[test]
fn scripts_move_the_focus() {
    let (mut r, mut d) =
        realm("<body><input id=a><input id=b><p id=p>x</p><button id=off disabled>y</button>");
    ev(
        &mut r,
        &mut d,
        "var log = [];
         for (const t of ['focus', 'blur', 'focusin', 'focusout'])
           for (const e of document.querySelectorAll('input'))
             e.addEventListener(t, ev => log.push(ev.type + ' ' + e.id));
         var a = document.getElementById('a'), b = document.getElementById('b');",
    );
    let b = d.element_by_id("b").unwrap();
    ev(
        &mut r,
        &mut d,
        "a.focus(); a.focus(); document.getElementById('p').focus();
         document.getElementById('off').focus();
         log.push(document.activeElement.id); b.focus(); b.blur();
         log.push(document.activeElement.tagName); b.focus();",
    );
    assert_eq!(r.take_focus(), Some(Some(b)));
    assert_eq!(r.take_focus(), None);
    // The user leaves the field.
    r.fire(&mut d, b, "blur", false);
    assert_eq!(r.take_focus(), None, "the embedder knows");
    assert_eq!(
        ev(&mut r, &mut d, "log.join()"),
        "focus a,focusin a,a,blur a,focusout a,focus b,focusin b,blur b,focusout b,BODY,\
         focus b,focusin b,blur b,focusout b"
    );
}

/// Evaluates each expression in one realm and compares it with its text.
fn expect(cases: &[(&str, &str)]) {
    let (mut r, mut d) = realm("");
    ev(
        &mut r,
        &mut d,
        "var d = new Date(Date.UTC(2024, 0, 5, 15, 4, 9)), utc = { timeZone: 'UTC' };
         var date = (l, o) => d.toLocaleDateString(l, { ...utc, ...o });
         var time = (l, o) => d.toLocaleTimeString(l, { ...utc, ...o });
         var both = (l, o) => d.toLocaleString(l, { ...utc, ...o });
         var num = (l, o, v) => new Intl.NumberFormat(l, o).format(v);
         var rel = (l, o) => new Intl.RelativeTimeFormat(l, o);
         var types = parts => parts.map(p => `${p.type}=${p.value}`).join('|');",
    );
    for (src, want) in cases {
        assert_eq!(ev(&mut r, &mut d, src), *want, "{src}");
    }
}

#[test]
fn intl_dates_and_times() {
    expect(&[
        (
            "new Intl.DateTimeFormat('en-US', utc).format(d)",
            "1/5/2024",
        ),
        ("both('en-US')", "1/5/2024, 3:04:09\u{202f}PM"),
        (
            "both('tr-TR', { dateStyle: 'medium', timeStyle: 'short' })",
            "5 Oca 2024 15:04",
        ),
        (
            "both('tr-TR', { dateStyle: 'full', timeStyle: 'medium' })",
            "5 Ocak 2024 Cuma 15:04:09",
        ),
        ("both('de-DE', { dateStyle: 'long' })", "5. Januar 2024"),
        ("date('tr-TR', { dateStyle: 'short' })", "5.01.2024"),
        ("date('en-US', { dateStyle: 'short' })", "1/5/24"),
        (
            "date('en-US', { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric' })",
            "Friday, January 5, 2024",
        ),
        (
            "date('tr-TR', { weekday: 'long', year: 'numeric', month: 'long', day: 'numeric' })",
            "5 Ocak 2024 Cuma",
        ),
        (
            "date('en-US', { month: '2-digit', day: '2-digit', year: 'numeric' })",
            "01/05/2024",
        ),
        ("date('en-US', { month: 'short', day: 'numeric' })", "Jan 5"),
        (
            "time('en-US', { hour: '2-digit', minute: '2-digit' })",
            "03:04\u{202f}PM",
        ),
        (
            "time('tr-TR', { hour: '2-digit', minute: '2-digit' })",
            "15:04",
        ),
        ("time('en-US', { hour12: false })", "15:04:09"),
        ("time('en-US', { hourCycle: 'h23' })", "15:04:09"),
        ("time('de-DE')", "15:04:09"),
        (
            "time('en-US', { minute: '2-digit', second: '2-digit' })",
            "04:09",
        ),
        // IANA names, with summer time, and the zone's name.
        (
            "both('en-US', { timeZone: 'Europe/Istanbul' })",
            "1/5/2024, 6:04:09\u{202f}PM",
        ),
        (
            "time('en-US', { timeZone: 'America/New_York', timeZoneName: 'short' })",
            "10:04:09\u{202f}AM EST",
        ),
        (
            "new Date(Date.UTC(2024, 6, 5, 15)).toLocaleTimeString('en-US', \
             { timeZone: 'America/New_York' })",
            "11:00:00\u{202f}AM",
        ),
        (
            "both('en-US', { dateStyle: 'long', timeStyle: 'full' })",
            "January 5, 2024 at 3:04:09\u{202f}PM Coordinated Universal Time",
        ),
        (
            "new Intl.DateTimeFormat('en', { timeZone: 'europe/istanbul' })\
             .resolvedOptions().timeZone",
            "Europe/Istanbul",
        ),
        (
            "types(new Intl.DateTimeFormat('en-US', utc).formatToParts(d))",
            "month=1|literal=/|day=5|literal=/|year=2024",
        ),
        (
            "types(new Intl.DateTimeFormat('en-US', { ...utc, minute: '2-digit', \
             second: '2-digit', fractionalSecondDigits: 3 }).formatToParts(d))",
            "minute=04|literal=:|second=09|literal=.|fractionalSecond=000",
        ),
        (
            "JSON.stringify((({ hourCycle, hour, year }) => ({ hourCycle, hour, year }))\
             (new Intl.DateTimeFormat('tr-TR', { hour: 'numeric' }).resolvedOptions()))",
            r#"{"hourCycle":"h23","hour":"numeric"}"#,
        ),
    ]);
}

#[test]
fn intl_numbers() {
    expect(&[
        ("(1234567.891).toLocaleString('en-US')", "1,234,567.891"),
        ("(1234567.891).toLocaleString('tr-TR')", "1.234.567,891"),
        ("(1234567.891).toLocaleString('de-DE')", "1.234.567,891"),
        (
            "12345678901234567890n.toLocaleString('en-US')",
            "12,345,678,901,234,567,890",
        ),
        (
            "num('en-US', { minimumFractionDigits: 2 }, 1234.5)",
            "1,234.50",
        ),
        ("num('en-US', { useGrouping: false }, 1234567)", "1234567"),
        (
            "num('en-US', {}, -Infinity) + num('en-US', {}, NaN)",
            "-∞NaN",
        ),
        ("num('en-US', { style: 'percent' }, 0.25)", "25%"),
        ("num('tr-TR', { style: 'percent' }, 0.25)", "%25"),
        (
            "num('de-DE', { style: 'percent', maximumFractionDigits: 1 }, -0.1234)",
            "-12,3\u{a0}%",
        ),
        (
            "num('en-US', { style: 'percent', signDisplay: 'always' }, 0.5)",
            "+50%",
        ),
        (
            "num('en-US', { style: 'currency', currency: 'USD' }, 1234.5)",
            "$1,234.50",
        ),
        (
            "num('en-US', { style: 'currency', currency: 'JPY' }, 1234.5)",
            "¥1,235",
        ),
        (
            "num('tr-TR', { style: 'currency', currency: 'TRY' }, -1234.5)",
            "-₺1.234,50",
        ),
        (
            "num('de-DE', { style: 'currency', currency: 'EUR' }, 1234.5)",
            "1.234,50\u{a0}€",
        ),
        (
            "num('en-US', { style: 'currency', currency: 'USD', maximumFractionDigits: 0 }, 1234.5)",
            "$1,235",
        ),
        (
            "num('en-US', { style: 'currency', currency: 'USD', currencySign: 'accounting' }, -5)",
            "($5.00)",
        ),
        (
            "num('en-US', { style: 'currency', currency: 'USD', currencyDisplay: 'name' }, 2)",
            "2.00 US dollars",
        ),
        ("num('en-US', { notation: 'compact' }, 1234567)", "1.2M"),
        ("num('tr-TR', { notation: 'compact' }, 1234)", "1,2\u{a0}B"),
        (
            "num('de-DE', { notation: 'compact', compactDisplay: 'long' }, 1234567)",
            "1,2 Millionen",
        ),
        (
            "types(new Intl.NumberFormat('en-US', { style: 'currency', currency: 'USD' })\
             .formatToParts(-1234.5))",
            "minusSign=-|currency=$|integer=1|group=,|integer=234|decimal=.|fraction=50",
        ),
        (
            "types(new Intl.NumberFormat('tr-TR', { notation: 'compact' }).formatToParts(-1500))",
            "minusSign=-|integer=1|decimal=,|fraction=5|literal=\u{a0}|compact=B",
        ),
        (
            "try { num('en', { style: 'unit', unit: 'furlong' }, 1) } catch (e) { e.name }",
            "RangeError",
        ),
    ]);
}

#[test]
fn intl_compact_money_and_percent() {
    expect(&[
        (
            "[1234, 12345, 5.25, -1500].map(v => num('en-US', \
             { style: 'currency', currency: 'USD', notation: 'compact' }, v)).join(' ')",
            "$1.2K $12K $5.3 -$1.5K",
        ),
        (
            "num('de-DE', { style: 'currency', currency: 'EUR', notation: 'compact' }, 1234567)",
            "1,2\u{a0}Mio.\u{a0}€",
        ),
        (
            "num('en-US', { style: 'percent', notation: 'compact' }, 12.34)",
            "1.2K%",
        ),
    ]);
}

#[test]
fn intl_units() {
    expect(&[
        (
            "var unit = (l, u, d, v = 5) => num(l, { style: 'unit', unit: u, unitDisplay: d }, v); \
             ['short', 'narrow', 'long'].map(d => unit('en-US', 'kilometer-per-hour', d)).join(';')",
            "5 km/h;5km/h;5 kilometers per hour",
        ),
        (
            "['byte', 'megabyte', 'celsius', 'percent', 'mile-per-hour', 'hour']\
             .map(u => unit('en-US', u)).join(';')",
            "5 byte;5 MB;5°C;5%;5 mph;5 hr",
        ),
        (
            "[1, 2].map(v => unit('en', 'byte', 'long', v) + ' ' + unit('en', 'hour', 'long', v))\
             .join()",
            "1 byte 1 hour,2 bytes 2 hours",
        ),
        (
            "['meter', 'liter', 'fahrenheit', 'megabit-per-second']\
             .map(u => unit('en', u, 'long')).join(';')",
            "5 meters;5 liters;5 degrees Fahrenheit;5 megabits per second",
        ),
        (
            "['celsius', 'kilometer-per-hour', 'percent'].map(u => unit('tr-TR', u, 'long'))\
             .join(';')",
            "5 santigrat derece;saatte 5 kilometre;yüzde 5",
        ),
        (
            "unit('de-DE', 'kilometer-per-hour', 'long')",
            "5 Kilometer pro Stunde",
        ),
        (
            "types(new Intl.NumberFormat('en', { style: 'unit', unit: 'kilobyte' })\
             .formatToParts(-1234.5))",
            "minusSign=-|integer=1|group=,|integer=234|decimal=.|fraction=5|literal= |unit=kB",
        ),
    ]);
}

#[test]
fn intl_exponents() {
    expect(&[
        (
            "[12345, 0.000123, 0, -5, 999999].map(v => num('en-US', { notation: 'scientific' }, v))\
             .join(' ')",
            "1.235E4 1.23E-4 0E0 -5E0 1E6",
        ),
        (
            "[12345, 0.000123].map(v => num('en-US', { notation: 'engineering' }, v)).join(' ')",
            "12.345E3 123E-6",
        ),
        ("num('de-DE', { notation: 'scientific' }, 12345)", "1,235E4"),
        (
            "types(new Intl.NumberFormat('en', { notation: 'scientific' }).formatToParts(-0.000123))",
            "minusSign=-|integer=1|decimal=.|fraction=23|exponentSeparator=E|exponentMinusSign=-|\
             exponentInteger=4",
        ),
    ]);
}

#[test]
fn intl_date_options_do_not_throw() {
    expect(&[
        (
            "var bad = [], o = { era: 'short', year: 'numeric', month: 'long', day: 'numeric', \
             weekday: 'long', dayPeriod: 'short', hour: 'numeric', minute: '2-digit', \
             second: '2-digit', fractionalSecondDigits: 2, timeZoneName: 'short' }; \
             const keys = Object.keys(o); \
             for (let m = 0; m < 1 << keys.length; m++) { \
               const some = Object.fromEntries(keys.filter((k, i) => m >> i & 1).map(k => [k, o[k]])); \
               try { new Intl.DateTimeFormat('en', some).format(0) } \
               catch (e) { bad.push(Object.keys(some).join('+')) } \
             } bad.slice(0, 5).join()",
            "",
        ),
        (
            "both('en-US', { year: 'numeric', hour: 'numeric' })",
            "2024, 3\u{202f}PM",
        ),
        (
            "both('tr-TR', { month: 'long', hour: '2-digit', minute: '2-digit' })",
            "Ocak 15:04",
        ),
        (
            "new Intl.DateTimeFormat('en', { timeZone: 'UTC', hour: '2-digit', hourCycle: 'h24' })\
             .format(0)",
            "24",
        ),
        ("time('en-US', { dayPeriod: 'short' })", "PM"),
    ]);
}

#[test]
fn intl_numeric_dates_follow_cldr() {
    expect(&[
        (
            "['tr-TR', 'de-DE', 'en-GB', 'fr-FR', 'en-US', 'sv-SE']\
             .map(l => new Date(d).toLocaleDateString(l, utc)).join(' ')",
            "05.01.2024 5.1.2024 05/01/2024 05/01/2024 1/5/2024 2024-01-05",
        ),
        (
            "['nl-NL', 'de-AT', 'pl-PL', 'ja-JP', 'da-DK', 'es-MX', 'en-IN']\
             .map(l => date(l, {})).join(' ')",
            "5-1-2024 5.1.2024 5.01.2024 2024/1/5 5.1.2024 5/1/2024 5/1/2024",
        ),
        (
            "['en-IE', 'en-BE', 'es-CO', 'es-PE', 'fr-BE'].map(l => date(l, {})).join(' ')",
            "5/1/2024 5/1/2024 5/1/2024 5/1/2024 05/01/2024",
        ),
        (
            "var numbers = { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', \
             minute: '2-digit' }; ['tr-TR', 'de-DE'].map(l => date(l, numbers)).join(' | ')",
            "05.01.2024 15:04 | 5.1.2024, 15:04",
        ),
        (
            "['tr-TR', 'de-DE', 'sv-SE', 'en-US']\
             .map(l => date(l, { month: 'numeric', day: 'numeric' })).join(' ')",
            "5/1 5.1. 5/1 1/5",
        ),
        (
            "['tr-TR', 'de-DE', 'en-US']\
             .map(l => date(l, { month: '2-digit', day: '2-digit' })).join(' ')",
            "05/01 05.01. 01/05",
        ),
        (
            "date('de-DE', { year: 'numeric', month: '2-digit', day: '2-digit' })",
            "05.01.2024",
        ),
        (
            "['tr-TR', 'de-DE', 'en-GB', 'fr-FR', 'en-US', 'sv-SE']\
             .map(l => date(l, { day: 'numeric', month: 'long', year: 'numeric' })).join(', ')",
            "5 Ocak 2024, 5. Januar 2024, 5 January 2024, 5 janvier 2024, January 5, 2024, \
             5 januari 2024",
        ),
    ]);
}

#[test]
fn intl_narrow_names() {
    expect(&[
        (
            "['en', 'tr', 'de', 'fr'].map(l => date(l, { month: 'narrow' }) + \
             date(l, { weekday: 'narrow' })).join(' ')",
            "JF OC JF JV",
        ),
        ("date('ja', { weekday: 'narrow' })", "\u{91d1}"),
        (
            "date('pl', { month: 'narrow' }) + date('pl', { weekday: 'narrow' })",
            "SP",
        ),
        (
            "['en', 'de'].map(l => date(l, { month: 'narrow', day: 'numeric', year: 'numeric' }))\
             .join(' | ')",
            "J 5, 2024 | 5. J 2024",
        ),
        (
            "var f = new Intl.DateTimeFormat('en', { weekday: 'narrow', timeZone: 'UTC' }); \
             f.resolvedOptions().weekday + ' ' + types(f.formatToParts(d))",
            "narrow weekday=F",
        ),
    ]);
}

#[test]
fn intl_relative_times() {
    expect(&[
        ("rel('en-US').format(-1, 'day')", "1 day ago"),
        (
            "rel('en-US', { numeric: 'auto' }).format(-1, 'day')",
            "yesterday",
        ),
        ("rel('en-US').format(-0, 'seconds')", "0 seconds ago"),
        ("rel('tr-TR').format(3, 'weeks')", "3 hafta sonra"),
        (
            "rel('tr-TR', { numeric: 'auto' }).format(1, 'day')",
            "yarın",
        ),
        (
            "rel('de-DE', { style: 'short' }).format(-1000.5, 'month')",
            "vor 1.000,5\u{a0}Monaten",
        ),
        (
            "types(rel('en-US').formatToParts(1000, 'days'))",
            "literal=in |integer=1|group=,|integer=000|literal= days",
        ),
        ("rel('en').formatToParts(2, 'days')[1].unit", "day"),
        (
            "try { rel('en').format(1, 'fortnight') } catch (e) { e.name }",
            "RangeError",
        ),
    ]);
}

#[test]
fn intl_words() {
    expect(&[
        (
            "['en-US', 'tr-TR'].map(l => new Intl.PluralRules(l).select(1)).join()",
            "one,one",
        ),
        (
            "new Intl.PluralRules('en-US', { type: 'ordinal' }).select(3)",
            "few",
        ),
        ("new Intl.PluralRules('ar-EG').select(3)", "few"),
        (
            "['z', 'ç', 'i', 'c', 'ı'].sort(new Intl.Collator('tr-TR').compare).join()",
            "c,ç,ı,i,z",
        ),
        (
            "'ä'.localeCompare('z', 'de-DE') + ',' + 'ä'.localeCompare('z', 'sv-SE')",
            "-1,1",
        ),
        (
            "['a10', 'a2'].sort(new Intl.Collator('en', { numeric: true }).compare).join()",
            "a2,a10",
        ),
        (
            "'a'.localeCompare('A', 'en-US', { sensitivity: 'base' })",
            "0",
        ),
        (
            "new Intl.ListFormat('en-US').format(['a', 'b', 'c'])",
            "a, b, and c",
        ),
        (
            "new Intl.ListFormat('tr-TR').format(['a', 'b', 'c'])",
            "a, b ve c",
        ),
        (
            "new Intl.ListFormat('de-DE', { type: 'disjunction' }).format(['a', 'b'])",
            "a oder b",
        ),
        (
            "[...new Intl.Segmenter('tr-TR', { granularity: 'word' }).segment('Merhaba dünya!')]\
             .map(s => s.segment).join('|')",
            "Merhaba| |dünya|!",
        ),
        ("[...new Intl.Segmenter().segment('a👨‍👩‍👧b')].length", "3"),
        ("new Intl.Locale('en').maximize().toString()", "en-Latn-US"),
        (
            "'I'.toLocaleLowerCase('tr-TR') + 'i'.toLocaleUpperCase('tr-TR')",
            "ıİ",
        ),
        (
            "Intl.getCanonicalLocales(['EN-us', 'tr-tr']).join()",
            "en-US,tr-TR",
        ),
        (
            "Intl.DateTimeFormat.supportedLocalesOf(['tr-TR', 'xx']).join()",
            "tr-TR",
        ),
        (
            "[1234, new Date(0)].toLocaleString('en-US', utc)",
            "1,234,1/1/1970, 12:00:00\u{202f}AM",
        ),
    ]);
}

#[test]
fn intl_tells_no_more_than_navigator_and_date() {
    expect(&[
        (
            "new Intl.NumberFormat().resolvedOptions().locale === navigator.language",
            "true",
        ),
        (
            "d.toLocaleString() === d.toLocaleString(navigator.language)",
            "true",
        ),
        // The default zone is the one of `Date`, known by its offset only.
        (
            "var a = new Date(2024, 0, 5, 15, 4), b = new Date(2024, 6, 5, 15, 4);
             [a, b].map(x => x.toLocaleTimeString('en-GB')).join()",
            "15:04:00,15:04:00",
        ),
        (
            "/^(UTC|[+-]\\d\\d:\\d\\d)$/.test(Intl.DateTimeFormat().resolvedOptions().timeZone)",
            "true",
        ),
    ]);
}

/// Runs `body` with an array `out` and returns it joined.
fn collect(html: &str, body: &str) -> String {
    let (mut r, mut d) = realm(html);
    ev(
        &mut r,
        &mut d,
        &format!("(() => {{ const out = []; {body}; return out.join() }})()"),
    )
}

#[test]
fn only_wrappers_stand_for_nodes() {
    let got = collect(
        "<p id=p class=c>x</p>",
        "const p = document.getElementById('p');
         const fails = f => { try { f(); return 'no' } catch (e) { return e.name } };
         const tag = Object.getOwnPropertyDescriptor(Element.prototype, 'tagName').get;
         out.push(tag.call(p), fails(() => tag.call({})), fails(() => tag.call(Object.create(p))));
         out.push(Object.getOwnPropertySymbols(p).length, Reflect.ownKeys(p).length);
         const copy = Object.assign({}, p); out.push(fails(() => tag.call(copy)));
         p.style.color = 'red'; out.push(p.style.color, p.classList.contains('c'));
         out.push(Object.getPrototypeOf(p) === HTMLParagraphElement.prototype)",
    );
    assert_eq!(got, "P,TypeError,TypeError,0,0,TypeError,red,true,true");
}

#[test]
fn properties_of_wrappers_follow_their_prototypes() {
    // The accesses in the functions below meet many wrappers, so that caches hold their results.
    let got = collect(
        "<p></p><p></p><p></p><div></div>",
        "const [a, b, c] = document.querySelectorAll('p'), div = document.querySelector('div');
         const read = x => x.extra, tag = x => x.tagName;
         for (const x of [a, b, c, div, a]) out.push(read(x), tag(x));
         a.extra = 1; out.push(read(a), read(b));
         HTMLParagraphElement.prototype.other = 0;
         HTMLParagraphElement.prototype.extra = 2; out.push(read(a), read(b), read(div));
         delete HTMLParagraphElement.prototype.other; out.push(read(b));
         Element.prototype.extra = 3; out.push(read(b), read(div));
         delete HTMLParagraphElement.prototype.extra; out.push(read(b), read(a));
         delete a.extra; out.push(read(a));
         Object.setPrototypeOf(c, { extra: 4 }); out.push(read(c), tag(c), read(b));
         Object.defineProperty(b, 'tagName', { value: 'own' }); out.push(tag(b), tag(a))",
    );
    assert_eq!(got, ",P,,P,,P,,DIV,,P,1,,1,2,,2,2,3,3,1,3,4,,3,own,P");
}

#[test]
fn remembered_additions_notice_changes() {
    let got = collect(
        "",
        "const put = (o, v) => { 'use strict'; o.x = v; return o };
         const fresh = () => ({ a: 0 });
         const tryPut = o => { try { put(o, 9); return 'x' in o ? o.x : 'none' }
                               catch (e) { return e.name } };
         for (let i = 0; i < 4; i++) out.push(put(fresh(), i).x);
         out.push(tryPut(Object.preventExtensions(fresh())), tryPut(Object.freeze(fresh())));
         let trapped = 0;
         const proxy = new Proxy(fresh(), { set() { trapped++; return true } });
         out.push(tryPut(proxy), trapped);
         const child = Object.create(proxy); put(child, 1); out.push(trapped, Object.hasOwn(child, 'x'));
         out.push(JSON.stringify(put(put(fresh(), 5), 6)));
         // Now something further up the chain has a say.
         Object.defineProperty(Object.prototype, 'x',
           { set(v) { this.seen = v }, get() { return 'got' }, configurable: true });
         out.push(tryPut(fresh()), put(fresh(), 8).seen);
         Object.defineProperty(Object.prototype, 'x', { value: 7, writable: false });
         out.push(tryPut(fresh()));
         delete Object.prototype.x; out.push(tryPut(fresh()));
         Object.prototype.x = 'default';
         for (let i = 0; i < 3; i++) out.push(put(fresh(), i).x);
         out.push(Object.keys(put(fresh(), 1)).join('+'));
         Object.defineProperty(Object.prototype, 'x', { writable: false }); out.push(tryPut(fresh()));
         delete Object.prototype.x",
    );
    assert_eq!(
        got,
        "0,1,2,3,TypeError,TypeError,none,1,2,false,{\"a\":0,\"x\":6},got,8,TypeError,9,\
         0,1,2,a+x,TypeError"
    );
}

#[test]
fn accesses_that_see_many_shapes_write_the_right_object() {
    let got = collect(
        "",
        "const put = (o, v) => { o.x = v };
         const all = [];
         for (let i = 0; i < 12; i++) { const o = { ['k' + i]: i, x: -1 }; all.push(o) }
         for (let round = 0; round < 3; round++) all.forEach((o, i) => put(o, round * 100 + i));
         out.push(all.map(o => o.x).join('+'));
         const fixed = Object.freeze({ k0: 0, x: -1 }); put(fixed, 5); out.push(fixed.x);
         // Writing through `super` changes the receiver, not the object searched.
         class A {} class B extends A { set(v) { super.y = v } }
         const b = new B; for (let i = 0; i < 3; i++) b.set(i);
         out.push(b.y, Object.hasOwn(b, 'y'), 'y' in A.prototype);
         for (let i = 0; i < 3; i++) { const n = new B; n.set(i); out.push(n.y) }",
    );
    assert_eq!(
        got,
        "200+201+202+203+204+205+206+207+208+209+210+211,-1,2,true,false,0,1,2"
    );
}

#[test]
fn literals_and_class_fields_define_their_own_properties() {
    let got = collect(
        "",
        "Object.defineProperty(Object.prototype, 'q', { set() { out.push('setter') }, configurable: true });
         const make = v => ({ q: v, r: v, q: v + 1, 0: v });
         for (let i = 0; i < 3; i++) out.push(JSON.stringify(make(i)));
         delete Object.prototype.q;
         class Sealed { constructor() { return Object.preventExtensions({}) } }
         class F extends Sealed { q = 1 }
         class G { q = 1; r = 2 }
         for (let i = 0; i < 3; i++) out.push(Object.keys(new G).join('+'));
         for (let i = 0; i < 2; i++) try { new F; out.push('no') } catch (e) { out.push(e.name) }",
    );
    assert_eq!(
        got,
        "{\"0\":0,\"q\":1,\"r\":0},{\"0\":1,\"q\":2,\"r\":1},{\"0\":2,\"q\":3,\"r\":2},\
         q+r,q+r,q+r,TypeError,TypeError"
    );
}

#[test]
fn integral_numbers_are_index_keys() {
    let got = collect(
        "",
        "const a = [10, 20, 30], o = { '-1': 'm', '1.5': 'h', '4294967295': 'max', '1e+21': 'e',
           NaN: 'n', Infinity: 'i' };
         out.push(a[4 / 2], a[-0], a[Math.floor(1.7)], a[0.5]);
         out.push(o[-2 / 2], o[3 / 2], o[2 ** 32 - 1], o[1e21], o[0 / 0], o[1 / 0]);
         a[6 / 2] = 40; out.push(a.length, Object.keys({ [8 / 2]: 1, [2 ** 32]: 1, [-0]: 1 }).join('+'))",
    );
    assert_eq!(got, "30,10,20,,m,h,max,e,n,i,4,0+4+4294967296");
}

#[test]
fn for_in_lists_each_key_once() {
    let got = collect(
        "",
        "const keys = o => { const k = []; for (const x in o) k.push(x); return k.join('+') };
         const base = { a: 1, b: 2, c: 3 }, o = Object.create(base, {
           b: { value: 0, enumerable: false }, d: { value: 0, enumerable: true } });
         o.a = 5; o[1] = 0; out.push(keys(o), keys([7, 8]), keys('ab'), keys(null));
         // A hidden property of one prototype hides that of the next.
         const mid = Object.create(base, { c: { value: 0, enumerable: false } });
         out.push(keys(Object.create(mid)));
         const gone = { x: 1, y: 2, z: 3 }, seen = [];
         for (const k in gone) { seen.push(k); delete gone.y } out.push(seen.join('+'));
         const asked = [];
         const proxy = new Proxy({ a: 1, e: 1 }, { getOwnPropertyDescriptor(t, k) {
           asked.push(k); return Reflect.getOwnPropertyDescriptor(t, k) } });
         out.push(keys(Object.create(proxy, { a: { value: 1, enumerable: true } })), asked.join('+'))",
    );
    assert_eq!(got, "1+d+a+c,0+1,0+1,,a+b,x+z,a+e,e");
}

#[test]
fn names_added_and_deleted_by_eval_are_found() {
    let got = collect(
        "",
        "const run = new Function('code', 'after', `
           return (function (p) {
             var inner = () => typeof v;
             eval(code);
             var first = inner(), gone = eval(after);
             return [first, gone, inner(), delete p, p].join('/');
           })('p')`);
         out.push(run('var v = 1', 'delete v'), run('', 'delete p'));
         out.push(run('var v = 1', 'delete v; var v = \"s\"; delete v; var v = \"t\"; v'));
         const many = new Function('a', 'b', 'c', 'd', 'e', 'f', 'g', 'return arguments.length + g');
         out.push(many(1, 2, 3, 4, 5, 6, 7), Math.max(1, 9, 3, 4, 5, 6, 7, 8), Math.max())",
    );
    assert_eq!(
        got,
        "number/true/undefined/false/p,undefined/false/undefined/false/p,\
         number/t/string/false/p,14,9,-Infinity"
    );
}

#[test]
fn load_events_of_elements_do_not_reach_the_window() {
    let (mut r, mut d) = realm("<img src=a.png><img src=b.png><p id=p>x</p>");
    ev(
        &mut r,
        &mut d,
        "var log = [], again = 0;
         // Like the web-vitals library, which would double its listeners with every image.
         const wait = () => document.readyState === 'complete' ? log.push('complete')
           : (again++, addEventListener('load', () => wait(), true));
         wait();
         document.addEventListener('load', e => log.push('document ' + e.target.tagName), true);
         addEventListener('load', e => log.push('window ' + (e.target === window || e.target === document)));",
    );
    r.document_loaded(&mut d);
    assert_eq!(
        ev(&mut r, &mut d, "[again, ...log].join()"),
        "1,document IMG,document IMG,complete,window true"
    );
    // All other events still get there.
    let got = ev(
        &mut r,
        &mut d,
        "log = []; const p = document.getElementById('p'), f = e => log.push(e.type + e.eventPhase);
         for (const t of [window, p, p]) { t.addEventListener('x', f, true); t.addEventListener('x', f, { once: true }) }
         for (let i = 0; i < 2; i++) p.dispatchEvent(new Event('x', { bubbles: true }));
         p.removeEventListener('x', f, true); p.dispatchEvent(new Event('x')); log.join()",
    );
    assert_eq!(got, "x1,x2,x2,x3,x1,x2,x1");
}
