use std::time::{Duration, Instant};

use sinter_dom::{Document, NodeId};

use super::MediaAction;
use super::{CanPlay, MediaCommand, MediaEvent, MediaOp};
use crate::{Realm, RealmOptions};

const EVENTS: &str = "loadstart suspend abort error emptied loadedmetadata loadeddata canplay \
     canplaythrough playing waiting seeking seeked ended durationchange timeupdate play pause \
     volumechange resize";

struct Page {
    r: Realm,
    d: Document,
}

impl Page {
    fn new(html: &str) -> Self {
        let d = Document::parse_html(html);
        let mut r = Realm::new(RealmOptions {
            url: "https://example.test/dir/page.html".into(),
            user_agent: "test".into(),
            viewport: (800.0, 600.0),
        });
        r.set_media_support(|ty| match ty {
            "video/mp4" | "audio/mpeg" => CanPlay::Maybe,
            t if t.contains("avc1") => CanPlay::Probably,
            _ => CanPlay::No,
        });
        let mut p = Page { r, d };
        p.ev(&format!(
            "globalThis.log = [];
             globalThis.watch = (el) => {{ for (const t of '{EVENTS}'.split(/\\s+/))
               el.addEventListener(t, (e) => log.push(e.type)); return el; }};
             globalThis.settle = (p) => p.then(() => log.push('resolved'), (e) => log.push(e.name));
             globalThis.v = document.querySelector('video, audio'); if (v) watch(v);"
        ));
        p
    }

    fn ev(&mut self, src: &str) -> String {
        self.r
            .eval(&mut self.d, src)
            .unwrap_or_else(|e| panic!("{src}: {e}"))
    }

    fn tasks(&mut self) {
        for _ in 0..8 {
            self.r
                .run_timers(&mut self.d, Instant::now() + Duration::from_millis(1));
        }
    }

    /// Events and promise results since the last call.
    fn log(&mut self) -> String {
        self.tasks();
        self.ev("log.splice(0).join(' ')")
    }

    fn node(&self) -> NodeId {
        self.d
            .find_element("video")
            .or_else(|| self.d.find_element("audio"))
            .expect("media element")
    }

    fn commands(&mut self) -> Vec<MediaCommand> {
        self.tasks();
        self.r.take_media()
    }

    /// Commands without their element and load number.
    fn ops(&mut self) -> Vec<MediaOp> {
        self.commands().into_iter().map(|c| c.op).collect()
    }

    /// Finishes the load the page asked for, as the embedder would.
    fn send(&mut self, load: u32, events: &[MediaEvent]) {
        let node = self.node();
        for e in events {
            self.r.media_event(&mut self.d, node, load, e.clone());
        }
    }
}

fn metadata() -> MediaEvent {
    MediaEvent::Metadata {
        duration: 10.0,
        size: Some((640, 360)),
        audio: true,
    }
}

fn load_url(ops: &[MediaOp]) -> Option<&str> {
    ops.iter().find_map(|o| match o {
        MediaOp::Load { url, .. } => Some(url.as_str()),
        _ => None,
    })
}

/// A page whose `<video>` is loaded and paused at 0; returns its load number.
fn loaded(html: &str) -> (Page, u32) {
    let mut p = Page::new(html);
    p.r.document_loaded(&mut p.d);
    let load = p.commands().first().expect("a load").load;
    p.send(load, &[metadata(), MediaEvent::Ready]);
    (p, load)
}

#[test]
fn initial_state() {
    let mut p = Page::new("<video></video>");
    assert_eq!(
        p.ev(
            "[v.paused, v.ended, v.currentTime, v.duration, v.volume, v.muted, v.loop,
               v.autoplay, v.controls, v.preload, v.readyState, v.networkState, v.error,
               v.videoWidth, v.videoHeight, v.seeking, v.currentSrc, v.playbackRate].join()"
        ),
        "true,false,0,NaN,1,false,false,false,false,metadata,0,0,,0,0,false,,1"
    );
    assert_eq!(
        p.ev(
            "[v.NETWORK_NO_SOURCE, HTMLMediaElement.HAVE_ENOUGH_DATA, MediaError.MEDIA_ERR_DECODE,
               v.buffered.length, v.seekable.length].join()"
        ),
        "3,4,3,0,0"
    );
    assert!(p.ops().is_empty(), "nothing to load");
}

#[test]
fn attributes_reflect() {
    let mut p = Page::new("<video muted loop poster=p.png width=320 preload=NONE playsinline>");
    assert_eq!(
        p.ev(
            "[v.muted, v.defaultMuted, v.loop, v.poster, v.width, v.height, v.preload,
               v.playsInline].join()"
        ),
        "true,true,true,https://example.test/dir/p.png,320,0,none,true"
    );
    p.ev("v.loop = false; v.controls = true; v.height = 90; v.autoplay = true; v.muted = false;");
    assert_eq!(
        p.ev(
            "[v.hasAttribute('loop'), v.hasAttribute('controls'), v.getAttribute('height'),
               v.hasAttribute('autoplay'), v.hasAttribute('muted')].join()"
        ),
        "false,true,90,true,true"
    );
}

#[test]
fn media_members_belong_to_media_elements() {
    let mut p = Page::new("<audio></audio><p></p>");
    assert_eq!(
        p.ev(
            "['play' in document.querySelector('p'), 'videoWidth' in v, 'play' in v,
               v instanceof HTMLMediaElement].join()"
        ),
        "false,false,true,true"
    );
    assert!(
        p.ev("try { HTMLMediaElement.prototype.play.call(document.body) } catch (e) { e.message }")
            .contains("Illegal")
    );
}

#[test]
fn can_play_type_asks_the_embedder() {
    let mut p = Page::new("<video></video>");
    assert_eq!(
        p.ev(
            "['video/mp4', 'video/mp4; codecs=\"avc1.42E01E\"', 'video/x-nope', '']
               .map((t) => JSON.stringify(v.canPlayType(t))).join()"
        ),
        "\"maybe\",\"probably\",\"\",\"\""
    );
}

#[test]
fn parsed_element_loads_and_reports_progress() {
    let mut p = Page::new("<video src=a.mp4></video>");
    p.r.document_loaded(&mut p.d);
    let cmds = p.commands();
    assert_eq!(cmds[0].node, p.node());
    let ops: Vec<_> = cmds.iter().map(|c| c.op.clone()).collect();
    assert_eq!(load_url(&ops), Some("https://example.test/dir/a.mp4"));
    assert_eq!(p.log(), "loadstart");
    assert_eq!(
        p.ev("v.networkState + v.currentSrc"),
        "2https://example.test/dir/a.mp4"
    );

    let load = cmds[0].load;
    p.send(load, &[metadata()]);
    assert_eq!(p.log(), "durationchange resize loadedmetadata");
    assert_eq!(
        p.ev("[v.readyState, v.duration, v.videoWidth, v.videoHeight, v.seekable.end(0)].join()"),
        "1,10,640,360,10"
    );
    p.send(load, &[MediaEvent::Ready]);
    assert_eq!(p.log(), "loadeddata canplay canplaythrough suspend");
    assert_eq!(
        p.ev("[v.readyState, v.networkState, v.paused].join()"),
        "4,1,true"
    );
}

#[test]
fn play_and_pause() {
    let (mut p, load) = loaded("<video src=a.mp4 muted></video>");
    p.log();
    p.ops();
    p.ev("settle(v.play())");
    assert_eq!(p.ev("v.paused"), "false");
    assert_eq!(p.ops(), [MediaOp::Play]);
    assert_eq!(p.log(), "play playing resolved");

    p.send(load, &[MediaEvent::Time(2.5)]);
    assert_eq!(p.log(), "timeupdate");
    assert_eq!(p.ev("v.currentTime >= 2.5 && v.currentTime < 3.6"), "true");

    p.ev("v.pause()");
    assert_eq!(p.ops(), [MediaOp::Pause]);
    assert_eq!(p.log(), "timeupdate pause");
    p.ev("v.pause()");
    assert!(p.ops().is_empty(), "already paused");
}

#[test]
fn play_waits_for_data_and_pause_aborts_it() {
    let mut p = Page::new("<video src=a.mp4 muted></video>");
    p.ev("settle(v.play())");
    let cmds = p.commands();
    assert!(matches!(cmds[0].op, MediaOp::Load { .. }));
    assert_eq!(
        cmds.last().unwrap().op,
        MediaOp::Play,
        "play follows the load"
    );
    assert_eq!(p.log(), "play waiting loadstart");
    p.ev("v.pause()");
    assert_eq!(p.log(), "timeupdate pause AbortError");

    p.ev("settle(v.play())");
    p.log();
    p.send(cmds[0].load, &[metadata(), MediaEvent::Ready]);
    assert_eq!(
        p.log(),
        "durationchange resize loadedmetadata loadeddata canplay playing canplaythrough \
         suspend resolved"
    );
}

#[test]
fn sound_needs_a_user_gesture() {
    let (mut p, load) = loaded("<video src=a.mp4></video>");
    p.log();
    p.ops();
    p.ev("settle(v.play())");
    assert_eq!(p.log(), "NotAllowedError");
    assert_eq!(p.ev("v.paused"), "true");
    assert!(p.ops().is_empty());

    let body = p.d.find_element("body").unwrap();
    p.r.click(&mut p.d, body);
    p.ev("settle(v.play())");
    assert_eq!(p.log(), "play playing resolved");

    // A clip without sound never needs one.
    let mut p = Page::new("<video src=a.mp4 autoplay></video>");
    p.r.document_loaded(&mut p.d);
    let load2 = p.commands()[0].load;
    let silent = MediaEvent::Metadata {
        duration: 1.0,
        size: Some((2, 2)),
        audio: false,
    };
    p.send(load2, &[silent, MediaEvent::Ready]);
    assert_eq!(p.ev("v.paused"), "false");
    let _ = load;
}

#[test]
fn autoplay_only_when_muted() {
    let (mut p, _) = loaded("<video src=a.mp4 autoplay muted></video>");
    assert_eq!(p.ev("v.paused"), "false");
    assert!(
        p.log()
            .ends_with("canplay canplaythrough suspend play playing")
    );
    assert_eq!(p.ops().last(), Some(&MediaOp::Play));

    let (mut p, _) = loaded("<video src=a.mp4 autoplay></video>");
    assert_eq!(p.ev("v.paused"), "true");
}

#[test]
fn seeking() {
    let (mut p, load) = loaded("<video src=a.mp4></video>");
    p.log();
    p.ops();
    p.ev("v.currentTime = 99");
    assert_eq!(
        p.ev("[v.seeking, v.currentTime].join()"),
        "true,10",
        "clamped"
    );
    assert_eq!(p.ops(), [MediaOp::Seek(10.0)]);
    p.ev("v.currentTime = 4");
    assert_eq!(p.log(), "seeking seeking");
    p.send(load, &[MediaEvent::Seeked(4.0)]);
    assert_eq!(p.log(), "timeupdate seeked");
    assert_eq!(p.ev("[v.seeking, v.currentTime].join()"), "false,4");
}

#[test]
fn a_seek_before_metadata_sets_the_start_position() {
    let mut p = Page::new("<video src=a.mp4></video>");
    p.ev("v.currentTime = 3");
    assert_eq!(p.ev("v.currentTime"), "3");
    p.r.document_loaded(&mut p.d);
    let load = p.commands()[0].load;
    p.send(load, &[metadata()]);
    assert_eq!(p.ops(), [MediaOp::Seek(3.0)]);
}

#[test]
fn volume_and_mute() {
    let (mut p, _) = loaded("<video src=a.mp4></video>");
    p.log();
    p.ops();
    p.ev("v.volume = 0.25");
    p.ev("v.muted = true");
    assert_eq!(p.ops(), [MediaOp::Volume(0.25), MediaOp::Volume(0.0)]);
    assert_eq!(p.log(), "volumechange volumechange");
    p.ev("v.muted = true");
    assert_eq!(p.log(), "", "unchanged");
    assert_eq!(
        p.ev("try { v.volume = 2 } catch (e) { e.name }"),
        "IndexSizeError"
    );
    assert_eq!(p.ev("v.volume"), "0.25");
}

#[test]
fn end_and_loop() {
    let (mut p, load) = loaded("<video src=a.mp4 muted></video>");
    p.ev("v.play()");
    p.log();
    p.ops();
    p.send(load, &[MediaEvent::Ended]);
    assert_eq!(p.log(), "timeupdate pause ended");
    assert_eq!(
        p.ev("[v.ended, v.paused, v.currentTime].join()"),
        "true,true,10"
    );
    // Playing again starts over.
    p.ev("v.play()");
    assert_eq!(p.ops(), [MediaOp::Seek(0.0), MediaOp::Play]);
    assert_eq!(p.ev("v.ended"), "false");
    p.send(load, &[MediaEvent::Seeked(0.0)]);
    p.log();

    p.ev("v.loop = true");
    p.send(load, &[MediaEvent::Ended]);
    // The player stops at the end by itself.
    assert_eq!(p.ops(), [MediaOp::Seek(0.0), MediaOp::Play]);
    assert_eq!(p.log(), "seeking");
    assert_eq!(p.ev("[v.ended, v.paused].join()"), "false,false");
}

#[test]
fn unusable_source_attribute_is_an_error() {
    let mut p = Page::new("<video src=a.mp4 muted></video>");
    p.ev("settle(v.play())");
    let load = p.commands()[0].load;
    p.log();
    p.send(load, &[MediaEvent::Failed("no decoder".into())]);
    assert_eq!(p.log(), "error NotSupportedError");
    assert_eq!(
        p.ev(
            "[v.error.code, v.error.message, v.networkState, v.error instanceof MediaError].join()"
        ),
        "4,no decoder,3,true"
    );
    p.ev("settle(v.play())");
    assert_eq!(p.log(), "NotSupportedError");
    // An empty src fails without a request.
    p.ev("v.src = ''");
    assert!(load_url(&p.ops()).is_none());
    assert_eq!(p.ev("v.error.code"), "4");
}

#[test]
fn source_children_are_tried_in_order() {
    let mut p = Page::new(
        "<video><source src=a.nope type=video/x-nope><source type=video/mp4>\
         <source src=n.mp4 media='(max-width: 100px)'>\
         <source src=b.mp4 type=video/mp4><source src=c.mp4></video>",
    );
    p.ev("document.querySelectorAll('source').forEach((s, i) =>
            s.onerror = () => log.push('source' + i));");
    p.r.document_loaded(&mut p.d);
    let cmds = p.commands();
    let ops: Vec<_> = cmds.iter().map(|c| c.op.clone()).collect();
    assert_eq!(load_url(&ops), Some("https://example.test/dir/b.mp4"));
    assert_eq!(p.log(), "loadstart source0 source1 source2");
    p.send(cmds[0].load, &[MediaEvent::Failed("404".into())]);
    let ops = p.ops();
    assert_eq!(load_url(&ops), Some("https://example.test/dir/c.mp4"));
    p.send(cmds[0].load, &[MediaEvent::Failed("404".into())]);
    assert_eq!(p.log(), "source3 source4");
    assert_eq!(p.ev("[v.error, v.networkState].join()"), ",3");
    // A source added later is tried too.
    p.ev("{ const s = document.createElement('source'); s.src = 'd.mp4'; v.append(s); }");
    assert_eq!(load_url(&p.ops()), Some("https://example.test/dir/d.mp4"));
}

#[test]
fn changing_src_restarts_and_drops_old_events() {
    let (mut p, load) = loaded("<video src=a.mp4 muted></video>");
    p.ev("settle(v.play()); v.play().catch(() => {});");
    p.log();
    p.ops();
    p.ev("v.src = 'b.mp4'");
    assert_eq!(
        p.ev("[v.readyState, v.paused, v.duration].join()"),
        "0,true,NaN"
    );
    let cmds = p.commands();
    assert_eq!(cmds[0].op, MediaOp::Unload);
    let new = cmds
        .iter()
        .find(|c| matches!(c.op, MediaOp::Load { .. }))
        .unwrap()
        .load;
    assert_ne!(new, load);
    assert_eq!(p.log(), "abort emptied loadstart");
    p.send(load, &[metadata(), MediaEvent::Ended]);
    assert_eq!(p.log(), "", "the old resource is gone");
}

#[test]
fn preload_none_waits_for_play() {
    let mut p = Page::new("<video src=a.mp4 preload=none muted></video>");
    p.r.document_loaded(&mut p.d);
    assert!(p.ops().is_empty());
    assert_eq!(p.log(), "loadstart suspend");
    p.ev("v.play()");
    let ops = p.ops();
    assert!(
        load_url(&ops).is_some() && ops.last() == Some(&MediaOp::Play),
        "{ops:?}"
    );
}

#[test]
fn audio_constructor_and_blob_urls() {
    let mut p = Page::new("<body></body>");
    p.ev("globalThis.a = new Audio('x.mp3')");
    assert_eq!(
        p.ev("[a instanceof HTMLAudioElement, a.preload, a.src, a.isConnected].join()"),
        "true,auto,https://example.test/dir/x.mp3,false"
    );
    assert_eq!(load_url(&p.ops()), Some("https://example.test/dir/x.mp3"));
    p.ev("a.src = URL.createObjectURL(new Blob(['abc'], { type: 'audio/mpeg' }))");
    let ops = p.ops();
    let data = ops.iter().find_map(|o| match o {
        MediaOp::Load { data, .. } => data.clone(),
        _ => None,
    });
    assert_eq!(data.as_deref().map(Vec::as_slice), Some(&b"abc"[..]));
}

#[test]
fn removed_elements_pause_but_moved_ones_do_not() {
    let (mut p, _) = loaded("<video src=a.mp4 muted></video><div></div>");
    p.ev("v.play()");
    p.log();
    p.ops();
    p.ev("document.querySelector('div').append(v)");
    assert_eq!(p.log(), "", "a move keeps playing");
    p.ev("v.remove()");
    assert_eq!(p.log(), "timeupdate pause");
    assert_eq!(p.ops(), [MediaOp::Pause]);
}

#[test]
fn handler_attributes_run() {
    let mut p = Page::new("<video src=a.mp4 onloadedmetadata='log.push(\"attr\")'></video>");
    p.ev("v.onloadstart = () => log.push('prop')");
    p.r.document_loaded(&mut p.d);
    let load = p.commands()[0].load;
    p.send(load, &[metadata()]);
    assert_eq!(
        p.log(),
        "loadstart prop durationchange resize loadedmetadata attr"
    );
}

#[test]
fn controls_act_like_the_user() {
    let (mut p, load) = loaded("<video controls src=a.mp4></video>");
    let node = p.node();
    p.log();
    p.ops();
    // Sound may start: using the controls is a user gesture.
    p.r.media_action(&mut p.d, node, MediaAction::TogglePlay);
    assert_eq!(p.log(), "play playing");
    assert_eq!(p.ops(), [MediaOp::Play]);
    p.send(load, &[MediaEvent::Time(4.0)]);
    p.log();
    p.r.media_action(&mut p.d, node, MediaAction::TogglePlay);
    assert_eq!(p.log(), "timeupdate pause");
    assert_eq!(p.ops(), [MediaOp::Pause]);

    p.r.media_action(&mut p.d, node, MediaAction::Seek(99.0));
    assert_eq!(p.log(), "seeking");
    assert_eq!(p.ops(), [MediaOp::Seek(10.0)], "limited to the end");

    p.r.media_action(&mut p.d, node, MediaAction::Volume(0.5));
    p.r.media_action(&mut p.d, node, MediaAction::ToggleMute);
    assert_eq!(p.ops(), [MediaOp::Volume(0.5), MediaOp::Volume(0.0)]);
    let s = p.r.media_state(node);
    assert!(s.muted && s.paused && s.volume == 0.5 && s.duration == Some(10.0));
    // Moving the slider is heard, also when it was muted.
    p.r.media_action(&mut p.d, node, MediaAction::Volume(0.25));
    assert_eq!(p.ops(), [MediaOp::Volume(0.25)]);
    p.r.media_action(&mut p.d, node, MediaAction::Volume(7.0));
    assert_eq!(p.ops(), [MediaOp::Volume(1.0)]);
    assert!(!p.r.media_state(node).muted);
}

#[test]
fn state_for_controls_before_and_after_loading() {
    let p = Page::new("<audio controls></audio>");
    let node = p.node();
    let s = p.r.media_state(node);
    assert_eq!(
        (s.time, s.duration, s.paused, s.failed),
        (0.0, None, true, false)
    );
    let mut p = Page::new("<video controls src=a.mp4></video>");
    p.r.document_loaded(&mut p.d);
    let load = p.commands()[0].load;
    p.send(load, &[MediaEvent::Failed("no".into())]);
    let node = p.node();
    assert!(p.r.media_state(node).failed);
}
