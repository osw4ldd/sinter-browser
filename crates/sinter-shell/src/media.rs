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
    image: Option<ImageRef>,
    started: bool,
}

/// Players by page and element.
#[derive(Default)]
pub struct Players {
    entries: HashMap<(u64, NodeId), Entry>,
}

/// `canPlayType()` for this system.
pub fn support(ty: &str) -> CanPlay {
    match sinter_media::can_play(ty) {
        Support::No => CanPlay::No,
        Support::Maybe => CanPlay::Maybe,
        Support::Yes => CanPlay::Probably,
    }
}

fn sink() -> OpenSink {
    Box::new(|format| Box::new(NullSink::new(format)))
}

impl Players {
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
                    e.player.send(match op {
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
        let player = Player::new(source, sink(), move |event| {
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
                image: None,
                started: false,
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
            PlayerEvent::Ended => MediaEvent::Ended,
            PlayerEvent::Failed(m) => MediaEvent::Failed(m),
            PlayerEvent::Broken(m) => MediaEvent::Broken(m),
        });
        Some(r)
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
