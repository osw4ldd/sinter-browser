# Plan: playing YouTube videos

Status: V0 is done, nothing else is built. **YouTube sends Sinter about one minute of a video, then
asks for proof of a genuine client and stops.** The page's own check runs to its end in Sinter,
and YouTube still does not accept the result. Findings from 23 and 24 December 2026.

## Result of V0

A throwaway `MediaSource`, written in JavaScript and given to the page before its own scripts,
counted what the player hands over. It is not part of Sinter. Its clock ran four times as fast as
a real one, so that the end of the buffer came sooner. Test video: `aqz-KE-bpKQ`.

- The player starts, picks H.264 (`avc1.4D401E`) and AAC, and appends valid fragmented MP4. Times
  and boxes are right, and the player reports "playing".
- The data ended at 62 s of video in one run and at 59 s in another; sound was up to 10 s ahead.
  The first of these runs ended with "Something went wrong. Refresh or try again later."
- Every answer of the server carries a protection status (UMP part 58). It was 2 from the first
  answer on and 3 in the last ones, which held no media. The projects that document this format
  call these values "attestation pending" and "attestation required". YouTube does not document
  them.
- Also seen: `fetch()` of `data:` URLs is not supported, some requests to the video servers failed
  in Sinter, and the page kept the main thread busy for up to 20 s at a time.

### Why it stops (24 December)

The first runs left open whether the page's check (BotGuard) failed or never started. It starts,
and it was slow:

- The check works in slices and asks for the next one with `requestIdleCallback(f, {timeout: 4})`.
  Sinter ignored the timeout, waited 50 ms each time and passed no `IdleDeadline`. This is fixed.
  Alone on a small page the check went from 5.7 s to 1.1 s.
- On the watch page it still ends only after 55 s, because the page's other scripts take the time.
- After that every step runs: the check hands over its result, the page sends it
  (`youtubei/v1/att/log`), and YouTube answers with status 200.
- That answer holds only a "fallback" token instead of a full one, and the check did not return the
  function that would make tokens for a video. In a run that went on for 30 s after this answer,
  the video servers kept refusing.
- The recording wrapped some of the page's functions, which the check might have noticed. A run
  that left the page alone, with only the browser noting the answer, got the same fallback token.

So Sinter is no longer just late: YouTube has seen the result and does not treat Sinter as a client
it trusts. Which property decides that is not known. Finding out would mean taking the check apart
in order to satisfy it, which this project does not do. If Sinter gains features for other reasons
(canvas is the largest one missing), the test can be repeated.

### Repeated with new features (24 December, afternoon)

`Intl`, canvas and faster scripts were added for all sites, and the test was repeated:

- The watch page runs without an uncaught script error now. YouTube's answer still holds only the
  fallback token. The official embed page (`youtube-nocookie.com/embed`) gets the same.
- In Ladybird the video [stopped at the same point](https://github.com/LadybirdBrowser/ladybird/issues/17838)
  for a user whose pages saw the time zone `UTC`, and played on with the real one. Sinter names only
  the offset (`+03:00`), for privacy. A throwaway build that named the real zone was compared with
  one that did not, side by side: both got status 2, then 3, and 62.2 s of video. So the zone is not
  the reason here, or not the only one, and Sinter keeps naming the offset.

This is the refusal that the plan names below as its end: V4 to V6 are on hold for YouTube. Sinter
does not forge the proof, take one from another browser or pose as one. V1 to V3 do not depend on
YouTube, since other sites with streaming video use the same interface.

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
V1 to V3 are worked out in the [MSE plan](mse-plan.md), which replaces them here.

| Step | Work | Done when | Size |
|---|---|---|---|
| V0 Does YouTube send data? (done: for one minute) | A throwaway `MediaSource` that accepts and counts bytes, and `response.body` with `getReader()` over a finished body | Bytes of valid MP4 segments arrive for a test video. If not, stop and report why | Small |
| V1 Demuxer | Fragmented MP4 in safe Rust (`sinter-media/src/fmp4.rs`): `moov`, `moof`, `trun`, `tfdt`; coded frames with times and key frames. Input is untrusted: every size checked, limits on tables | Frame times match those of generated files; damaged and truncated files give errors, not panics | Medium |
| V2 Decoding frames | A decoder fed with single frames (Media Foundation transforms for H.264 and AAC) beside today's file reader, behind the existing `Decoder` trait, so `Player` stays as it is | The same pictures as the file reader for the same clip | Medium |
| V3 MSE for scripts | `MediaSource`, `SourceBuffer`, `TimeRanges`: append, remove, `buffered`, `timestampOffset`, append window, `changeType`, `endOfStream`, events; eviction with a limit (150 MB video, 12 MB sound); `waiting` when data runs out; `blob:` URLs of a `MediaSource` | Unit tests after the specification; an own test page plays, seeks and changes quality | Large |
| V4 YouTube (on hold) | Fix what the player still misses; seeking, end of video, quality changes | A test video plays for 60 s headless, sound clock and pictures in step; then a check in the real window | Medium, uncertain |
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
