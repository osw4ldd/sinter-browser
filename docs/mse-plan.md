# Plan: Media Source Extensions (MSE)

Status: researched on 24 December 2026, S1 in progress. This is step A6 of the
[web features plan](web-features-plan.md) and replaces steps V1 to V3 of the
[YouTube plan](youtube-video-plan.md).

With MSE a page's script downloads a video in pieces and hands them to the browser. Sinter plays
whole files today, so every site that streams this way shows an empty player.

## What to expect

- **Gains:** sites whose players are built on hls.js, dash.js, Shaka or video.js, as long as the
  video is not protected.
- **Not YouTube.** Its servers stop after about a minute because they do not accept Sinter as a
  client. MSE does not change that.
- **Not films and series with DRM.**

Ladybird needed about the same steps: WebM in March 2026, on by default in May, fragmented MP4 with
H.264 and AAC in August. Only the last one brought
[Twitch and Plex](https://ladybird.org/newsletter/2026-08-31). A
[funded project](https://nlnet.nl/project/Servo-multimedia/) for first MSE support in Servo started
in June 2026.

## What players ask for

Read from the published code of hls.js 1.7.5, dash.js 5.3.0, Shaka 4.16.61 and video.js 8.24.2.

| Need | Who | In Sinter |
|---|---|---|
| `MediaSource.isTypeSupported`, `addSourceBuffer`, `appendBuffer`, `remove`, `abort`, `endOfStream`, `duration`, `updateend` | all | no |
| `timestampOffset`, `changeType` | all | no |
| `appendWindowStart`, `appendWindowEnd` | dash.js, Shaka | no |
| `QuotaExceededError` when the buffer is full; the player then removes old data | all | the exception exists |
| `setLiveSeekableRange` | all, for live video | no |
| `ManagedMediaSource` | all, if it exists; they use `MediaSource` otherwise | no, not needed |
| `getVideoPlaybackQuality` | all | no |
| `playbackRate` | all; live video catches up with it | the property exists |
| `navigator.mediaCapabilities.decodingInfo` | hls.js, dash.js, Shaka | no |
| Data as `ArrayBuffer` through XHR | hls.js by default | yes |
| `response.body` | Shaka uses `arrayBuffer()` without it | no, not needed first |
| `Worker` | hls.js can work without one | no |

**H.264 and AAC in fragmented MP4 cover most of it.** hls.js turns MPEG-TS, the older form of HLS,
into fragmented MP4 in its script, so Sinter needs no TS reader. WebM with VP9 and Opus comes later.

## Design

```text
script ── appendBuffer ──> SourceBuffer ──> fmp4 parser ──> track buffers ──> MseDecoder ──> Player
          (sinter-js)      (event loop)     (sinter-media)  (shared, locked)  (player thread)
```

- **Ported from Chromium** where it has the part: the MP4 parser, frame processing, buffer ranges and
  the script interface, about 20,000 lines there including what Sinter leaves out (encryption, other
  formats). The port is safe, idiomatic Rust with the original's tests, and keeps its BSD notice.
- **Parser** (`sinter-media/src/fmp4.rs`). It takes bytes in any split and returns the
  tracks and the coded frames with their times. It has to accept `ftyp`, `moov` with `mvex`, one
  edit list entry, `moof` with relative addressing, and to skip unknown top-level boxes.
- **Track buffers** hold coded frames sorted by time and follow the standard's "coded frame
  processing". Frames point into the appended bytes instead of copying them.
- **`MseDecoder`** implements the existing `Decoder` trait. It feeds two Media Foundation transforms:
  - H.264 wants start codes (Annex B) and the parameter sets, while MP4 has lengths and keeps the
    sets in `avcC`: both are rewritten. The decoder reports a new picture size through
    `MF_E_TRANSFORM_STREAM_CHANGE`, which is how a quality change arrives.
  - AAC frames go in raw. The `AudioSpecificConfig` from `esds` belongs in `MF_MT_USER_DATA`.
- **`Player` has to change**, unlike the YouTube plan says. Today "no more data" means the end. It
  needs a third answer, "not yet", on which it stops its clock, reports `waiting`, and goes on when
  data arrives. It also needs to open a decoder and not only a byte source.
- **Limits:** 150 MB of video and 12 MB of sound per element, as in the YouTube plan. hls.js aims at
  60 MB and 30 s by default. When full, frames before the play position are dropped first; if that is
  not enough, `appendBuffer` throws `QuotaExceededError`.
- **`isTypeSupported` tells the truth:** only fragmented MP4 with H.264 and AAC, and only if Windows
  has the decoders.

### Why an own parser

| Crate | Licence | Finding |
|---|---|---|
| `mp4-atom` 0.18.0 | MIT or Apache-2.0 | No `unsafe`, actively kept, 32,000 lines, eight dependencies |
| `re_mp4` 0.6.0 | MIT | Reserves memory by counts the file states, without a limit |
| `symphonia-format-isomp4` 0.6.1 | MPL-2.0 | Bounded and careful, but a reader for files; `tfdt`, the time of a fragment, does not appear in it |
| `matroska-demuxer` 0.8.3 | MIT, Apache-2.0 or Zlib | Forbids `unsafe`, no dependencies: a candidate for WebM later |

Only about 20 kinds of boxes matter, and the input comes from any website, so limits have to be ours.
`mp4-atom` is useful in tests as a second opinion.

## Steps

| Step | Work | Done when | Size |
|---|---|---|---|
| S1 Parser | `fmp4.rs`; test files written with Media Foundation's fragmented MP4 sink | Times, sizes and key frames match `mp4-atom`; the same result for any split of the bytes; cut and damaged files give errors, never a panic or a large allocation | Medium |
| S2 Decoding frames | H.264 and AAC transforms behind `Decoder` | Same pictures and sound as the file reader for the same clip; a change of size in the middle works | Medium, most uncertain |
| S3 Player that waits | "Not yet", `waiting`, `playing`, `readyState` | Starved in a test, playback stops its clock and goes on without a jump | Small |
| S4 The interface | `MediaSource`, `SourceBuffer`, `SourceBufferList`, `blob:` URLs, `buffered`, `seekable`, removal and limits, `getVideoPlaybackQuality` | Unit tests after the standard; an own page plays, seeks and changes quality | Large |
| S5 Real players | hls.js first, then dash.js and Shaka, with public test streams; then live video and `playbackRate` | Each plays 60 s headless with sound and picture in step, and survives a seek and a quality change | Medium |
| S6 Later | WebM with VP9 and Opus, `Worker`, `response.body`, captions | Decided after S5 | Large |

S1 and S2 do not touch each other and can run at the same time; S3 is independent of both. S4 needs S1
and S3, S5 needs all of them. S2 can be tested early with frames that `mp4-atom` cuts out.

## Risks

- **Decoders run in the browser's process.** They already do for whole files, but MSE lets more sites
  reach them. The parser in front is safe Rust; the decoders are Windows' own. A separate process for
  decoding stays the long-term answer.
- **Slow pages.** The script has to fill the buffer while it shares a thread with the page. The
  player thread is separate, so a full buffer carries playback over a busy page.
- **Sites need more than MSE.** Twitch, for one, may depend on `Worker`. This is not checked.
- **Fingerprinting:** `isTypeSupported` and `decodingInfo` tell what the system can decode, as
  `canPlayType` does today. `decodingInfo` should answer from fixed limits and not from measurements.

## Sources

[MSE](https://www.w3.org/TR/media-source-2/) ·
[MP4 in MSE](https://www.w3.org/TR/mse-byte-stream-format-isobmff/) ·
[H.264 decoder](https://learn.microsoft.com/en-us/windows/win32/medfound/h-264-video-decoder) ·
[AAC decoder](https://learn.microsoft.com/en-us/windows/win32/medfound/aac-decoder)
