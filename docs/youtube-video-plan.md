# Plan: playing YouTube videos

Status: plan, nothing built yet. Findings from 23 December 2026.

## What stands in the way

- **There is no plain video URL.** The page of a test video lists 14 streams, none with a `url` or
  a `signatureCipher`, only one `serverAbrStreamingUrl`. The older single 360p file is not offered
  either. The player asks that address for data (SABR: the server picks the quality) and receives
  a binary format of YouTube's own (UMP), which its script unpacks.
- **The script hands the data to Media Source Extensions (MSE)**, which Sinter does not have: the
  player stops with "Your browser can't play this video." Its script refers to `MediaSource.isTypeSupported`,
  `addSourceBuffer`, `appendBuffer`, `changeType`, append windows, `timestampOffset`, and
  `response.body.getReader()`. Sinter has no `response.body` either.
- **Formats offered:** H.264, VP9 and AV1 video; AAC and Opus sound. H.264 with AAC in fragmented
  MP4 is enough to start, and Windows decodes both. A page only gets what `isTypeSupported`
  admits to.
- **The watch page is slow:** still busy after 45 s, 57 s of script in one run. The player must
  keep a buffer filled, so page speed decides whether playback is smooth.
- **YouTube checks its clients (BotGuard).** The page's script runs that check. Sinter runs the
  script like any other and does not imitate another browser or work around a refusal. If the
  servers refuse Sinter, this plan stops there. This is the largest risk, so it is tested first.

Ladybird took the same way: initial MSE in March 2026 with VP9 and Opus in WebM, on by default in
May with limits on buffered data, fragmented MP4 in August
([March](https://ladybird.org/newsletter/2026-03-31),
[May](https://ladybird.org/newsletter/2026-05-31/),
[August](https://ladybird.org/newsletter/2026-08-31)). YouTube worked there.

## Steps

Each step ends in something that can be checked without a window.

| Step | Work | Done when | Size |
|---|---|---|---|
| V0 Does YouTube send data? | A throwaway `MediaSource` that accepts and counts bytes, and `response.body` with `getReader()` over a finished body | Bytes of valid MP4 segments arrive for a test video. If not, stop and report why | Small |
| V1 Demuxer | Fragmented MP4 in safe Rust (`sinter-media/src/fmp4.rs`): `moov`, `moof`, `trun`, `tfdt`; coded frames with times and key frames. Input is untrusted: every size checked, limits on tables | Frame times match those of generated files; damaged and truncated files give errors, not panics | Medium |
| V2 Decoding frames | A decoder fed with single frames (Media Foundation transforms for H.264 and AAC) beside today's file reader, behind the existing `Decoder` trait, so `Player` stays as it is | The same pictures as the file reader for the same clip | Medium |
| V3 MSE for scripts | `MediaSource`, `SourceBuffer`, `TimeRanges`: append, remove, `buffered`, `timestampOffset`, append window, `changeType`, `endOfStream`, events; eviction with a limit (150 MB video, 12 MB sound); `waiting` when data runs out; `blob:` URLs of a `MediaSource` | Unit tests after the specification; an own test page plays, seeks and changes quality | Large |
| V4 YouTube | Fix what the player still misses; seeking, end of video, quality changes | A test video plays for 60 s headless, sound clock and pictures in step; then a check in the real window | Medium, uncertain |
| V5 Smoothness | Watch page speed, `response.body` that streams while loading, `playbackRate` | No stop for data during a 5 minute video | Medium, uncertain |
| V6 More formats | WebM demuxer, VP9 and Opus, then AV1 if Windows has the decoder; hardware decoding | Videos above 1080p play | Medium |

## Decisions

- **Own demuxers, system decoders.** `SourceBuffer` must know the time and size of every frame
  for `buffered`, eviction and seeking. Media Foundation has an MSE object of its own
  (`IMFMediaSourceExtension`), but it belongs to its media engine, which would replace Sinter's
  player, clock and painting, and it would parse untrusted data in C++.
- **H.264 before VP9.** One container and two decoders that every Windows 11 has. YouTube offers
  H.264 up to 1080p.
- **`isTypeSupported` tells the truth.** It only admits to formats that Sinter plays.

## Not part of this

Films and series behind DRM (Widevine needs a licence from Google), live streams, downloading
videos, blocking ads, playing in the background.
