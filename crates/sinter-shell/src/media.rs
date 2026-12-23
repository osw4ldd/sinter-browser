//! Media players of the open pages: carries out what the realms ask for
//! ([`MediaCommand`]), keeps the picture each `<video>` shows, and translates
//! player events for scripts.

use std::collections::HashMap;
use std::sync::Arc;

use sinter_js::{CanPlay, MediaCommand, MediaEvent, MediaOp};
use sinter_media::player::{Command, NullSink, OpenSink, Player, PlayerEvent};
use sinter_media::{Support, VideoInfo};
use sinter_render::{DecodedImage, ImageRef, NodeId};

/// A player event on its way to the UI thread.
#[derive(Debug)]
pub struct MediaMsg {
    pub page_id: u64,
    pub node: NodeId,
    pub load: u32,
    pub event: PlayerEvent,
}

/// What the embedder must do after a [`MediaMsg`].
#[derive(Debug, Default)]
pub struct Reaction {
    /// Tell the realm.
    pub script: Option<MediaEvent>,
    /// The picture size became known.
    pub size: Option<(u32, u32)>,
    /// A new picture is there.
    pub repaint: bool,
}

/// The picture of a `<video>` element.
#[derive(Debug, Clone)]
pub struct Shown {
    pub image: ImageRef,
    /// Size it is shown at before it is fitted into the element.
    pub size: (f32, f32),
    /// Playback or a seek has begun, so it replaces the poster.
    pub started: bool,
}

struct Entry {
    load: u32,
    player: Player,
    video: Option<VideoInfo>,
    /// Known to have no sound.
    mute: bool,
    image: Option<ImageRef>,
    started: bool,
    /// The page wants it to play.
    playing: bool,
}

impl Entry {
    /// Videos of pages that are not shown wait; sound alone goes on.
    fn held(&self, shown: bool) -> bool {
        self.video.is_some() && !shown
    }
}

/// Players by page and element. Silent by default, for headless runs and tests.
#[derive(Default)]
pub struct Players {
    entries: HashMap<(u64, NodeId), Entry>,
    /// The page of the active tab.
    shown_page: u64,
    audible: bool,
}

/// `canPlayType()` for this system.
pub fn support(ty: &str) -> CanPlay {
    match sinter_media::can_play(ty) {
        Support::No => CanPlay::No,
        Support::Maybe => CanPlay::Maybe,
        Support::Yes => CanPlay::Probably,
    }
}

fn sink(audible: bool) -> OpenSink {
    if audible {
        Box::new(sinter_media::speakers)
    } else {
        Box::new(|format| Box::new(NullSink::new(format)))
    }
}

impl Players {
    /// Players whose sound can be heard.
    pub fn audible() -> Self {
        Players {
            audible: true,
            ..Players::default()
        }
    }

    /// Makes `page_id` the one the user sees: its videos go on, those of the page
    /// before wait. Scripts are not told, as in other browsers.
    pub fn show_page(&mut self, page_id: u64) {
        let before = std::mem::replace(&mut self.shown_page, page_id);
        if before == page_id {
            return;
        }
        for ((page, _), e) in &self.entries {
            if e.playing && e.video.is_some() {
                if *page == page_id {
                    e.player.send(Command::Play);
                } else if *page == before {
                    e.player.send(Command::Pause);
                }
            }
        }
    }

    /// Carries out `cmd` for the page at `page_url`. `notify` runs on player threads.
    pub fn command(
        &mut self,
        page_id: u64,
        page_url: &str,
        cmd: MediaCommand,
        notify: impl Fn(MediaMsg) + Send + 'static,
    ) {
        let MediaCommand { node, load, op } = cmd;
        let key = (page_id, node);
        let (url, data) = match op {
            MediaOp::Load { url, data } => (url, data),
            MediaOp::Unload => {
                self.entries.remove(&key);
                return;
            }
            op => {
                if let Some(e) = self.entries.get_mut(&key).filter(|e| e.load == load) {
                    e.started |= matches!(op, MediaOp::Play | MediaOp::Seek(_));
                    match op {
                        MediaOp::Play => e.playing = true,
                        MediaOp::Pause => e.playing = false,
                        _ => {}
                    }
                    e.player.send(match op {
                        MediaOp::Play if e.held(page_id == self.shown_page) => return,
                        MediaOp::Play => Command::Play,
                        MediaOp::Pause => Command::Pause,
                        MediaOp::Seek(t) => Command::Seek(t),
                        MediaOp::Volume(v) => Command::Volume(v),
                        MediaOp::Load { .. } | MediaOp::Unload => return,
                    });
                }
                return;
            }
        };
        let page_url = page_url.to_owned();
        let source = Box::new(move || match data {
            Some(bytes) => {
                Ok(Arc::new(bytes.as_ref().clone()) as Arc<dyn sinter_media::ByteSource>)
            }
            None => crate::loader::open_media(&url, &page_url),
        });
        let player = Player::new(source, sink(self.audible), move |event| {
            notify(MediaMsg {
                page_id,
                node,
                load,
                event,
            });
        });
        self.entries.insert(
            key,
            Entry {
                load,
                player,
                video: None,
                mute: false,
                image: None,
                started: false,
                playing: false,
            },
        );
    }

    /// Takes in a player event; `None` when its resource is gone.
    pub fn event(&mut self, msg: MediaMsg) -> Option<Reaction> {
        let e = self
            .entries
            .get_mut(&(msg.page_id, msg.node))
            .filter(|e| e.load == msg.load)?;
        let mut r = Reaction::default();
        r.script = Some(match msg.event {
            PlayerEvent::Opened(info) => {
                e.video = info.video;
                e.mute = info.audio.is_none();
                // It may have been told to play before it was known to be a video.
                if e.playing && e.held(msg.page_id == self.shown_page) {
                    e.player.send(Command::Pause);
                }
                r.size = info.video.map(|v| (v.width, v.height));
                MediaEvent::Metadata {
                    duration: info.duration.unwrap_or(f64::INFINITY),
                    size: r.size,
                    audio: info.audio.is_some(),
                }
            }
            PlayerEvent::Frame => {
                if let Some(f) = e.player.take_frame() {
                    e.image = Some(ImageRef(Arc::new(DecodedImage {
                        width: f.width,
                        height: f.height,
                        pixels: f.pixels,
                        density: 1,
                    })));
                    r.repaint = true;
                }
                return Some(r);
            }
            PlayerEvent::Ready => MediaEvent::Ready,
            PlayerEvent::Time(t) => MediaEvent::Time(t),
            PlayerEvent::Seeked(t) => MediaEvent::Seeked(t),
            PlayerEvent::Ended => {
                e.playing = false;
                MediaEvent::Ended
            }
            PlayerEvent::Failed(m) => MediaEvent::Failed(m),
            PlayerEvent::Broken(m) => MediaEvent::Broken(m),
        });
        Some(r)
    }

    /// Whether the element may make a sound (also while that is not known yet).
    pub fn has_sound(&self, page_id: u64, node: NodeId) -> bool {
        self.entries.get(&(page_id, node)).is_none_or(|e| !e.mute)
    }

    pub fn shown(&self, page_id: u64, node: NodeId) -> Option<Shown> {
        let e = self.entries.get(&(page_id, node))?;
        let video = e.video?;
        Some(Shown {
            image: e.image.clone()?,
            size: (video.width as f32, video.height as f32),
            started: e.started,
        })
    }

    /// Drops the players of pages that are no longer shown.
    pub fn retain_pages(&mut self, open: impl Fn(u64) -> bool) {
        self.entries.retain(|(page, _), _| open(*page));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    struct Page {
        players: Players,
        node: NodeId,
        events: Receiver<MediaMsg>,
        tx: std::sync::mpsc::Sender<MediaMsg>,
    }

    impl Page {
        /// Page 1, shown, with the test clip (2 s, sound and pictures) or its sound.
        fn new(file: &str) -> Self {
            let (tx, events) = channel();
            let mut p = Page {
                players: Players::default(),
                node: sinter_dom::Document::parse_html("").create_element("video"),
                events,
                tx,
            };
            p.players.show_page(1);
            let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../sinter-media/testdata/");
            let data = std::fs::read(format!("{path}{file}")).unwrap();
            p.op(MediaOp::Load {
                url: String::new(),
                data: Some(Arc::new(data)),
            });
            p
        }

        fn op(&mut self, op: MediaOp) {
            let tx = self.tx.clone();
            let cmd = MediaCommand {
                node: self.node,
                load: 1,
                op,
            };
            self.players.command(1, "", cmd, move |m| drop(tx.send(m)));
        }

        /// Handles events until one matches; `None` when nothing comes for `ms`.
        fn wait(&mut self, ms: u64, want: impl Fn(&MediaEvent) -> bool) -> Option<MediaEvent> {
            loop {
                let msg = self.events.recv_timeout(Duration::from_millis(ms)).ok()?;
                let ev = self.players.event(msg).and_then(|r| r.script);
                if let Some(ev) = ev.filter(&want) {
                    return Some(ev);
                }
            }
        }

        fn time(&mut self) -> Option<f64> {
            match self.wait(600, |e| matches!(e, MediaEvent::Time(_)))? {
                MediaEvent::Time(t) => Some(t),
                _ => None,
            }
        }
    }

    #[test]
    fn videos_of_hidden_pages_wait() {
        let mut p = Page::new("clip.mp4");
        assert!(p.wait(5000, |e| *e == MediaEvent::Ready).is_some());
        p.op(MediaOp::Play);
        let before = p.time().unwrap();
        assert!(p.players.shown(1, p.node).unwrap().started);

        p.players.show_page(2);
        while p.wait(100, |_| true).is_some() {}
        assert_eq!(p.time(), None, "held");
        p.players.show_page(1);
        let after = p.time().unwrap();
        assert!(
            after - before < 0.6,
            "went on where it was: {before}, {after}"
        );

        // A pause asked for while hidden holds after coming back.
        p.players.show_page(2);
        p.op(MediaOp::Pause);
        p.players.show_page(1);
        while p.wait(100, |_| true).is_some() {}
        assert_eq!(p.time(), None, "paused");
    }

    #[test]
    fn videos_started_by_hidden_pages_wait() {
        let mut p = Page::new("clip.mp4");
        p.players.show_page(2);
        p.op(MediaOp::Play);
        assert!(p.wait(5000, |e| *e == MediaEvent::Ready).is_some());
        while p.wait(100, |_| true).is_some() {}
        assert_eq!(p.time(), None);
        p.players.show_page(1);
        assert!(p.time().unwrap() < 0.6);
    }

    #[test]
    fn sound_of_hidden_pages_goes_on() {
        let mut p = Page::new("tone.mp3");
        p.op(MediaOp::Play);
        p.players.show_page(2);
        assert!(p.wait(5000, |e| *e == MediaEvent::Ended).is_some());
    }

    #[test]
    fn dropped_players_are_silent_and_forgotten() {
        let mut p = Page::new("clip.mp4");
        p.wait(5000, |e| *e == MediaEvent::Ready).unwrap();
        p.players.retain_pages(|id| id != 1);
        assert!(p.players.shown(1, p.node).is_none());
    }
}
