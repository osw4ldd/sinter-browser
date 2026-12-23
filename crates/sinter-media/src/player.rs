//! Playback: a thread per resource that decodes, feeds the sound output and hands
//! out the picture that is due.
//!
//! The sound output is the clock. What has been written minus what is still queued
//! is what the user hears; pictures follow it and those already past are dropped.
//! Without sound, or after it has ended, the system clock takes over.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::{AudioChunk, AudioInfo, ByteSource, Decoder, MediaError, MediaInfo, VideoFrame};

/// Where decoded sound goes. Used from the player's thread only.
pub trait AudioSink {
    /// Queues interleaved samples; returns how many were taken.
    fn write(&mut self, samples: &[f32]) -> usize;
    /// Seconds of sound queued but not heard yet.
    fn queued(&self) -> f64;
    fn play(&mut self);
    fn pause(&mut self);
    /// Forgets what is queued.
    fn flush(&mut self);
    /// Gain from 0 to 1, effective at once.
    fn set_volume(&mut self, volume: f32);
}

/// Consumes sound at the speed it would play, silently.
#[derive(Debug)]
pub struct NullSink {
    per_second: f64,
    queued: f64,
    since: Option<Instant>,
}

impl NullSink {
    pub fn new(format: AudioInfo) -> Self {
        NullSink {
            per_second: f64::from(format.rate) * f64::from(format.channels),
            queued: 0.0,
            since: None,
        }
    }
}

impl AudioSink for NullSink {
    fn write(&mut self, samples: &[f32]) -> usize {
        self.queued = self.queued() + samples.len() as f64 / self.per_second;
        self.since = self.since.map(|_| Instant::now());
        samples.len()
    }

    fn queued(&self) -> f64 {
        let played = self.since.map_or(0.0, |s| s.elapsed().as_secs_f64());
        (self.queued - played).max(0.0)
    }

    fn play(&mut self) {
        self.since = Some(Instant::now());
    }

    fn pause(&mut self) {
        self.queued = self.queued();
        self.since = None;
    }

    fn flush(&mut self) {
        self.queued = 0.0;
        self.since = self.since.map(|_| Instant::now());
    }

    fn set_volume(&mut self, _: f32) {}
}

/// Makes the sound output once the format is known.
pub type OpenSink = Box<dyn FnOnce(AudioInfo) -> Box<dyn AudioSink> + Send>;

/// Finds the resource (blocking).
pub type OpenSource = Box<dyn FnOnce() -> Result<Arc<dyn ByteSource>, String> + Send>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Play,
    Pause,
    /// Continue from this time in seconds.
    Seek(f64),
    Volume(f32),
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlayerEvent {
    Opened(MediaInfo),
    /// The first picture and sound are decoded.
    Ready,
    /// A new picture waits in [`Player::take_frame`]; sent once until it is taken.
    Frame,
    /// Position in seconds, a few times a second.
    Time(f64),
    Seeked(f64),
    Ended,
    /// The resource could not be opened.
    Failed(String),
    /// Playback broke down later.
    Broken(String),
}

type FrameSlot = Arc<Mutex<Option<VideoFrame>>>;

/// Controls a playback thread, which ends when this is dropped.
#[derive(Debug)]
pub struct Player {
    commands: Sender<Command>,
    frame: FrameSlot,
}

impl Player {
    /// Opens a resource, paused at its start. `notify` is called on the player's thread.
    pub fn new(
        source: OpenSource,
        sink: OpenSink,
        notify: impl Fn(PlayerEvent) + Send + 'static,
    ) -> Self {
        let (commands, receiver) = channel();
        let frame = FrameSlot::default();
        let slot = Arc::clone(&frame);
        std::thread::spawn(move || {
            let opened = source().map_err(MediaError::Read).and_then(crate::open);
            match opened {
                Ok(decoder) => run(decoder, sink, &receiver, &slot, &notify),
                Err(e) => notify(PlayerEvent::Failed(e.to_string())),
            }
        });
        Player { commands, frame }
    }

    pub fn send(&self, command: Command) {
        // The thread is gone after an error, which was reported.
        let _ = self.commands.send(command);
    }

    /// The newest picture since the last call.
    pub fn take_frame(&self) -> Option<VideoFrame> {
        self.frame
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

/// Sound kept queued ahead, in seconds.
const AUDIO_AHEAD: f64 = 0.4;
/// Time between position reports.
const REPORT_EVERY: Duration = Duration::from_millis(250);
/// A picture is shown at least this often when decoding cannot keep up.
const CATCH_UP: Duration = Duration::from_millis(100);

struct Playback<'a> {
    decoder: Box<dyn Decoder>,
    sink: Option<Box<dyn AudioSink>>,
    slot: &'a FrameSlot,
    notify: &'a dyn Fn(PlayerEvent),
    playing: bool,
    /// Sound is left to play, so the sink is the clock.
    sounding: bool,
    /// Media time up to which sound has been written.
    audio_end: f64,
    /// Sound the sink had no room for.
    pending: Option<AudioChunk>,
    /// System clock: media time at `since`, or while paused.
    base: f64,
    since: Option<Instant>,
    next: Option<VideoFrame>,
    video_done: bool,
    reported: Instant,
}

fn run(
    decoder: Box<dyn Decoder>,
    sink: OpenSink,
    commands: &Receiver<Command>,
    slot: &FrameSlot,
    notify: &dyn Fn(PlayerEvent),
) {
    let info = *decoder.info();
    notify(PlayerEvent::Opened(info));
    let mut p = Playback {
        decoder,
        sink: info.audio.map(sink),
        slot,
        notify,
        playing: false,
        sounding: info.audio.is_some(),
        audio_end: 0.0,
        pending: None,
        base: 0.0,
        since: None,
        next: None,
        video_done: info.video.is_none(),
        reported: Instant::now(),
    };
    if let Err(e) = p.prepare().and_then(|()| {
        notify(PlayerEvent::Ready);
        p.control(commands)
    }) {
        if let Some(s) = &mut p.sink {
            s.pause();
        }
        notify(PlayerEvent::Broken(e.to_string()));
    }
}

impl Playback<'_> {
    /// Shows the picture at the current position.
    fn prepare(&mut self) -> Result<(), MediaError> {
        if !self.video_done {
            match self.decoder.next_video()? {
                Some(f) => self.show(f),
                None => self.video_done = true,
            }
        }
        Ok(())
    }

    fn show(&self, frame: VideoFrame) {
        let old = self
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(frame);
        if old.is_none() {
            (self.notify)(PlayerEvent::Frame);
        }
    }

    fn control(&mut self, commands: &Receiver<Command>) -> Result<(), MediaError> {
        let mut wait = Duration::ZERO;
        loop {
            let first = if self.playing {
                match commands.recv_timeout(wait) {
                    Ok(c) => Some(c),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                }
            } else {
                match commands.recv() {
                    Ok(c) => Some(c),
                    Err(_) => return Ok(()),
                }
            };
            // While scrubbing, only the last of the queued seeks counts.
            let mut seek = None;
            for c in first.into_iter().chain(commands.try_iter()) {
                match c {
                    Command::Play => self.play(),
                    Command::Pause => self.pause(),
                    Command::Seek(t) => seek = Some(t),
                    Command::Volume(v) => {
                        if let Some(s) = &mut self.sink {
                            s.set_volume(v);
                        }
                    }
                }
            }
            if let Some(t) = seek {
                self.seek(t)?;
            }
            if self.playing {
                wait = self.advance()?;
            }
        }
    }

    fn now(&self) -> f64 {
        match &self.sink {
            Some(s) if self.sounding => self.audio_end - s.queued(),
            _ => self.base + self.since.map_or(0.0, |s| s.elapsed().as_secs_f64()),
        }
    }

    fn play(&mut self) {
        if !self.playing {
            self.playing = true;
            self.since = Some(Instant::now());
            self.reported = Instant::now();
            if let Some(s) = &mut self.sink {
                s.play();
            }
        }
    }

    fn pause(&mut self) {
        if self.playing {
            self.base = self.now();
            self.since = None;
            self.playing = false;
            if let Some(s) = &mut self.sink {
                s.pause();
            }
        }
    }

    fn seek(&mut self, t: f64) -> Result<(), MediaError> {
        self.decoder.seek(t)?;
        let info = *self.decoder.info();
        if let Some(s) = &mut self.sink {
            s.flush();
        }
        self.pending = None;
        self.sounding = info.audio.is_some();
        self.audio_end = t;
        self.next = None;
        self.video_done = info.video.is_none();
        self.prepare()?;
        self.base = t;
        self.since = self.playing.then(Instant::now);
        (self.notify)(PlayerEvent::Seeked(t));
        Ok(())
    }

    /// Keeps the sound output fed. When the sound is over the system clock goes on
    /// from there.
    fn feed(&mut self) -> Result<(), MediaError> {
        let Some(format) = self.decoder.info().audio else {
            return Ok(());
        };
        while self.sounding
            && let Some(sink) = &mut self.sink
        {
            if sink.queued() >= AUDIO_AHEAD {
                break;
            }
            let chunk = match self.pending.take() {
                Some(c) => c,
                None => match self.decoder.next_audio()? {
                    Some(c) => c,
                    None => {
                        if sink.queued() > 0.0 {
                            break;
                        }
                        self.base = self.audio_end;
                        self.since = Some(Instant::now());
                        self.sounding = false;
                        break;
                    }
                },
            };
            let taken = sink.write(&chunk.samples).min(chunk.samples.len());
            let seconds = taken as f64 / f64::from(format.rate) / f64::from(format.channels);
            self.audio_end = chunk.time + seconds;
            if taken < chunk.samples.len() {
                self.pending = Some(AudioChunk {
                    time: self.audio_end,
                    samples: chunk.samples[taken..].to_vec(),
                });
                break;
            }
        }
        Ok(())
    }

    /// Shows the picture that is due, reports the position, and returns how long to
    /// wait before the next step.
    fn advance(&mut self) -> Result<Duration, MediaError> {
        self.feed()?;
        let started = Instant::now();
        let mut due = None;
        while !self.video_done {
            if self.next.is_none() {
                self.next = self.decoder.next_video()?;
                self.video_done = self.next.is_none();
            }
            match &self.next {
                // Replaces an earlier one that is late by now.
                Some(f) if f.time <= self.now() => due = self.next.take(),
                _ => break,
            }
            if started.elapsed() >= CATCH_UP {
                break;
            }
        }
        if let Some(f) = due {
            self.show(f);
        }
        let now = self.now();
        let length = self.decoder.info().duration.unwrap_or(0.0);
        if self.video_done && !self.sounding && now >= length {
            self.pause();
            (self.notify)(PlayerEvent::Ended);
            return Ok(Duration::ZERO);
        }
        if self.reported.elapsed() >= REPORT_EVERY {
            self.reported = Instant::now();
            (self.notify)(PlayerEvent::Time(now));
        }
        let until = self.next.as_ref().map_or(0.02, |f| f.time - now);
        Ok(Duration::from_secs_f64(until.clamp(0.001, 0.02)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VideoInfo;

    /// Pictures every 40 ms and sound for `sound` seconds.
    struct Fake {
        info: MediaInfo,
        frame: u32,
        frames: u32,
        audio: f64,
        sound: f64,
        /// Time one picture takes to decode.
        cost: Duration,
        fail_at: Option<u32>,
    }

    impl Fake {
        fn new(frames: u32, sound: f64) -> Self {
            Fake {
                info: MediaInfo {
                    duration: Some(f64::from(frames) * 0.04),
                    video: Some(VideoInfo {
                        width: 1,
                        height: 1,
                    }),
                    audio: (sound > 0.0).then_some(AudioInfo {
                        rate: 1000,
                        channels: 1,
                    }),
                },
                frame: 0,
                frames,
                audio: 0.0,
                sound,
                cost: Duration::ZERO,
                fail_at: None,
            }
        }
    }

    impl Decoder for Fake {
        fn info(&self) -> &MediaInfo {
            &self.info
        }

        fn next_video(&mut self) -> Result<Option<VideoFrame>, MediaError> {
            if self.fail_at == Some(self.frame) {
                return Err(MediaError::Decoder("broken".into()));
            }
            if self.frame >= self.frames {
                return Ok(None);
            }
            std::thread::sleep(self.cost);
            self.frame += 1;
            Ok(Some(VideoFrame {
                time: f64::from(self.frame - 1) * 0.04,
                width: 1,
                height: 1,
                pixels: vec![0; 4],
            }))
        }

        fn next_audio(&mut self) -> Result<Option<AudioChunk>, MediaError> {
            if self.audio >= self.sound {
                return Ok(None);
            }
            let time = self.audio;
            self.audio += 0.1;
            Ok(Some(AudioChunk {
                time,
                samples: vec![0.0; 100],
            }))
        }

        fn seek(&mut self, t: f64) -> Result<(), MediaError> {
            self.frame = (t / 0.04).floor() as u32;
            self.audio = t;
            Ok(())
        }
    }

    struct Session {
        commands: Sender<Command>,
        events: Receiver<(PlayerEvent, Instant)>,
        slot: FrameSlot,
    }

    fn start(fake: Fake) -> Session {
        let (commands, receiver) = channel();
        let (tx, events) = channel();
        let slot = FrameSlot::default();
        let s = Arc::clone(&slot);
        std::thread::spawn(move || {
            run(
                Box::new(fake),
                Box::new(|f| Box::new(NullSink::new(f))),
                &receiver,
                &s,
                &|e| drop(tx.send((e, Instant::now()))),
            );
        });
        Session {
            commands,
            events,
            slot,
        }
    }

    impl Session {
        fn send(&self, c: Command) {
            self.commands.send(c).unwrap();
        }

        /// Shown picture times and other events up to and including `last`.
        fn until(&self, last: impl Fn(&PlayerEvent) -> bool) -> (Vec<f64>, Vec<PlayerEvent>) {
            let (mut shown, mut events) = (Vec::new(), Vec::new());
            loop {
                let (e, _) = self
                    .events
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap_or_else(|_| panic!("no more events after {events:?}"));
                if e == PlayerEvent::Frame {
                    shown.push(self.slot.lock().unwrap().take().expect("a frame").time);
                    continue;
                }
                let done = last(&e);
                events.push(e);
                if done {
                    return (shown, events);
                }
            }
        }
    }

    #[test]
    fn opens_paused_on_the_first_picture() {
        let s = start(Fake::new(10, 0.4));
        let (shown, events) = s.until(|e| *e == PlayerEvent::Ready);
        assert_eq!(shown, [0.0]);
        assert!(matches!(events[0], PlayerEvent::Opened(i) if i.video.is_some()));
        assert!(
            s.events.recv_timeout(Duration::from_millis(100)).is_err(),
            "nothing moves while paused"
        );
    }

    #[test]
    fn plays_in_real_time_to_the_end() {
        // Sound as long as the pictures, shorter, and none at all.
        for sound in [0.6, 0.2, 0.0] {
            let s = start(Fake::new(15, sound));
            s.until(|e| *e == PlayerEvent::Ready);
            let begun = Instant::now();
            s.send(Command::Play);
            let (shown, events) = s.until(|e| *e == PlayerEvent::Ended);
            let took = begun.elapsed().as_secs_f64();
            assert!((0.55..1.2).contains(&took), "{sound}: {took}");
            assert!(shown.windows(2).all(|w| w[0] < w[1]), "{shown:?}");
            assert!(shown.len() >= 8, "{sound}: {shown:?}");
            assert_eq!(*shown.last().unwrap(), 0.56, "{sound}");
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, PlayerEvent::Time(t) if *t > 0.1 && *t < 0.5))
            );
        }
    }

    #[test]
    fn late_pictures_are_dropped() {
        // Decoding takes 1.5 times as long as the pictures last.
        let mut fake = Fake::new(15, 0.6);
        fake.cost = Duration::from_millis(60);
        let s = start(fake);
        s.until(|e| *e == PlayerEvent::Ready);
        s.send(Command::Play);
        let (shown, _) = s.until(|e| *e == PlayerEvent::Ended);
        assert!((3..13).contains(&shown.len()), "{shown:?}");
    }

    #[test]
    fn pausing_stops_the_clock() {
        let s = start(Fake::new(50, 2.0));
        s.until(|e| *e == PlayerEvent::Ready);
        s.send(Command::Play);
        let (shown, _) = s.until(|e| matches!(e, PlayerEvent::Time(_)));
        s.send(Command::Pause);
        std::thread::sleep(Duration::from_millis(300));
        s.send(Command::Play);
        let (after, _) = s.until(|e| matches!(e, PlayerEvent::Time(_)));
        let gap = after[0] - shown.last().unwrap();
        assert!(gap < 0.2, "went on from where it was, not {gap} s later");
    }

    #[test]
    fn seeking_shows_the_picture_and_reports_once() {
        let s = start(Fake::new(50, 2.0));
        s.until(|e| *e == PlayerEvent::Ready);
        s.send(Command::Seek(1.0));
        let (shown, events) = s.until(|e| matches!(e, PlayerEvent::Seeked(_)));
        assert_eq!(events, [PlayerEvent::Seeked(1.0)]);
        assert_eq!(shown, [1.0]);
        s.send(Command::Play);
        let (shown, _) = s.until(|e| *e == PlayerEvent::Ended);
        assert!(
            shown[0] > 1.0 && *shown.last().unwrap() == 1.96,
            "{shown:?}"
        );
        // After the end it can start over.
        s.send(Command::Seek(1.9));
        s.send(Command::Play);
        s.until(|e| *e == PlayerEvent::Ended);
    }

    #[test]
    fn errors_are_reported() {
        let mut fake = Fake::new(10, 0.0);
        fake.fail_at = Some(3);
        let s = start(fake);
        s.send(Command::Play);
        let (_, events) = s.until(|e| matches!(e, PlayerEvent::Broken(_)));
        assert!(events.contains(&PlayerEvent::Ready));

        let (tx, rx) = channel();
        let _p = Player::new(
            Box::new(|| Err("offline".into())),
            Box::new(|f| Box::new(NullSink::new(f))),
            move |e| drop(tx.send(e)),
        );
        let e = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(e, PlayerEvent::Failed(m) if m.contains("offline")));
    }
}
