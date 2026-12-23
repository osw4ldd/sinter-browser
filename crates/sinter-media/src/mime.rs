//! Media types: MIME strings, `codecs` parameters, and container signatures.

/// Whether a type can be played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    No,
    /// The container is supported; the codecs are not named.
    Maybe,
    /// Every named codec is supported.
    Yes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Container {
    /// ISO base media (`.mp4`, `.m4a`, `.mov`).
    Mp4,
    /// Matroska and WebM.
    WebM,
    Mp3,
    /// Raw AAC in ADTS frames.
    Adts,
    Wav,
    Flac,
    Ogg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    H264,
    Hevc,
    Vp8,
    Vp9,
    Av1,
    Aac,
    Mp3,
    Opus,
    Vorbis,
    Flac,
    Pcm,
}

impl Container {
    /// The container a resource starting with `head` is in.
    pub fn sniff(head: &[u8]) -> Option<Self> {
        let at = |i: usize, sig: &[u8]| head.get(i..i + sig.len()) == Some(sig);
        if at(4, b"ftyp") || at(4, b"moov") || at(4, b"mdat") {
            Some(Container::Mp4)
        } else if at(0, &[0x1A, 0x45, 0xDF, 0xA3]) {
            Some(Container::WebM)
        } else if at(0, b"RIFF") && at(8, b"WAVE") {
            Some(Container::Wav)
        } else if at(0, b"fLaC") {
            Some(Container::Flac)
        } else if at(0, b"OggS") {
            Some(Container::Ogg)
        } else if at(0, b"ID3") {
            Some(Container::Mp3)
        } else {
            // MPEG audio frame sync; layer bits 00 mean AAC in ADTS.
            let (&a, &b) = (head.first()?, head.get(1)?);
            match (a, b & 0xE0, b & 0x06) {
                (0xFF, 0xE0, 0) if b & 0xF0 == 0xF0 => Some(Container::Adts),
                (0xFF, 0xE0, layer) if layer != 0 => Some(Container::Mp3),
                _ => None,
            }
        }
    }

    /// The container named by a MIME type without parameters.
    fn of_mime(essence: &str) -> Option<Self> {
        Some(match essence {
            "video/mp4" | "audio/mp4" | "video/x-m4v" | "audio/x-m4a" | "video/quicktime" => {
                Container::Mp4
            }
            "video/webm" | "audio/webm" | "video/x-matroska" => Container::WebM,
            "audio/mpeg" | "audio/mp3" => Container::Mp3,
            "audio/aac" | "audio/aacp" => Container::Adts,
            "audio/wav" | "audio/wave" | "audio/x-wav" | "audio/vnd.wave" => Container::Wav,
            "audio/flac" | "audio/x-flac" => Container::Flac,
            "audio/ogg" | "video/ogg" | "application/ogg" => Container::Ogg,
            _ => return None,
        })
    }

    /// MIME type for this container.
    pub fn mime(self) -> &'static str {
        match self {
            Container::Mp4 => "video/mp4",
            Container::WebM => "video/webm",
            Container::Mp3 => "audio/mpeg",
            Container::Adts => "audio/aac",
            Container::Wav => "audio/wav",
            Container::Flac => "audio/flac",
            Container::Ogg => "audio/ogg",
        }
    }

    /// The only codec the container is used with, if there is one.
    fn implied_codec(self) -> Option<Codec> {
        match self {
            Container::Mp3 => Some(Codec::Mp3),
            Container::Adts => Some(Codec::Aac),
            Container::Flac => Some(Codec::Flac),
            _ => None,
        }
    }
}

impl Codec {
    /// The codec named by one entry of a `codecs` parameter (RFC 6381).
    pub fn parse(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        let (family, rest) = name.split_once('.').unwrap_or((&name, ""));
        Some(match family {
            "avc1" | "avc3" => Codec::H264,
            "hvc1" | "hev1" => Codec::Hevc,
            "vp8" => Codec::Vp8,
            "vp9" | "vp09" => Codec::Vp9,
            "av01" => Codec::Av1,
            // Object types 0x69 and 0x6B are MP3 in MP4.
            "mp4a" if matches!(rest, "69" | "6b") => Codec::Mp3,
            "mp4a" => Codec::Aac,
            "mp3" => Codec::Mp3,
            "opus" => Codec::Opus,
            "vorbis" => Codec::Vorbis,
            "flac" => Codec::Flac,
            "1" => Codec::Pcm,
            _ => return None,
        })
    }
}

/// `canPlayType()` for `ty`, given what the platform has.
pub fn support(
    ty: &str,
    has_container: &dyn Fn(Container) -> bool,
    has_codec: &dyn Fn(Codec) -> bool,
) -> Support {
    let mut parts = ty.split(';');
    let essence = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let Some(container) = Container::of_mime(&essence).filter(|&c| has_container(c)) else {
        return Support::No;
    };
    let codecs = parts.find_map(|p| {
        let (key, value) = p.split_once('=')?;
        key.trim()
            .eq_ignore_ascii_case("codecs")
            .then(|| value.trim().trim_matches(['"', '\'']).to_owned())
    });
    let playable = |c: Option<Codec>| c.is_some_and(has_codec);
    match codecs.filter(|c| !c.trim().is_empty()) {
        Some(list) if list.split(',').all(|c| playable(Codec::parse(c))) => Support::Yes,
        Some(_) => Support::No,
        None => match container.implied_codec() {
            Some(c) if !has_codec(c) => Support::No,
            _ => Support::Maybe,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn containers_are_recognized_by_content() {
        for (head, want) in [
            (&b"\0\0\0\x20ftypisom"[..], Some(Container::Mp4)),
            (b"\x1A\x45\xDF\xA3\x01", Some(Container::WebM)),
            (b"RIFF\0\0\0\0WAVEfmt ", Some(Container::Wav)),
            (b"RIFF\0\0\0\0AVI LIST", None),
            (b"ID3\x04\0", Some(Container::Mp3)),
            (b"\xFF\xFB\x90\x44", Some(Container::Mp3)),
            (b"\xFF\xF1\x50\x80", Some(Container::Adts)),
            (b"fLaC\0", Some(Container::Flac)),
            (b"OggS\0", Some(Container::Ogg)),
            // Playlists would let the system open connections.
            (b"<asx version=\"3.0\">", None),
            (b"#EXTM3U\n", None),
            (b"[playlist]", None),
            (b"", None),
            (b"\xFF", None),
        ] {
            assert_eq!(Container::sniff(head), want, "{head:?}");
        }
    }

    #[test]
    fn codec_names() {
        for (name, want) in [
            ("avc1.42E01E", Some(Codec::H264)),
            (" mp4a.40.2", Some(Codec::Aac)),
            ("mp4a.6B", Some(Codec::Mp3)),
            ("vp09.00.10.08", Some(Codec::Vp9)),
            ("av01.0.04M.08", Some(Codec::Av1)),
            ("hev1.1.6.L93.B0", Some(Codec::Hevc)),
            ("theora", None),
            ("", None),
        ] {
            assert_eq!(Codec::parse(name), want, "{name}");
        }
    }

    #[test]
    fn support_depends_on_what_is_installed() {
        let containers = |c| c != Container::Ogg;
        let codecs = |c| matches!(c, Codec::H264 | Codec::Aac | Codec::Mp3);
        let ask = |ty| support(ty, &containers, &codecs);
        assert_eq!(ask("video/mp4"), Support::Maybe);
        assert_eq!(
            ask("Video/MP4; codecs=\"avc1.42E01E, mp4a.40.2\""),
            Support::Yes
        );
        assert_eq!(ask("video/mp4; codecs=hvc1.1.6.L93.B0"), Support::No);
        assert_eq!(ask("video/mp4; codecs=\"avc1.42E01E, nope\""), Support::No);
        assert_eq!(ask("audio/mpeg"), Support::Maybe);
        assert_eq!(
            ask("audio/flac"),
            Support::No,
            "container implies the codec"
        );
        assert_eq!(ask("audio/ogg; codecs=opus"), Support::No);
        assert_eq!(ask("application/x-mpegurl"), Support::No);
        assert_eq!(ask(""), Support::No);
    }
}
