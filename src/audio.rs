// SPDX-License-Identifier: Apache-2.0
//! Audio hints for Android Motion Photo exports. These are advisory, never
//! a reason to drop an audio track or to reject the original media.
use crate::iso::{atoms, Atom};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Audio {
    /// "none", "unknown", "compatible" or "nonstandard".
    pub status: &'static str,
    pub codec: Option<String>,
    pub sample_rate: Option<u32>,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            status: "unknown",
            codec: None,
            sample_rate: None,
        }
    }
}

/// Inspect the bounded moov index already loaded by the streaming reader.
/// Never search media samples for codec names. Report the least compatible
/// description when several audio tracks or formats are present.
pub fn inspect(index: &[u8]) -> Audio {
    inspect_index(index).unwrap_or_default()
}

fn child<'a>(d: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    atoms(d, 0, d.len())?
        .into_iter()
        .find(|a| a.kind == *kind)
        .map(|a| a.bytes(d))
}

fn inspect_index(index: &[u8]) -> Option<Audio> {
    let moov = child(index, b"moov")?;
    let mut result = Audio {
        status: "none",
        ..Audio::default()
    };
    for track in atoms(moov, 0, moov.len())? {
        if track.kind != *b"trak" {
            continue;
        }
        let mdia = child(track.bytes(moov), b"mdia")?;
        if child(mdia, b"hdlr")?.get(8..12)? != b"soun" {
            continue;
        }
        let table = child(child(mdia, b"minf")?, b"stbl")?;
        let stsd = child(table, b"stsd")?;
        let count = u32::from_be_bytes(stsd.get(4..8)?.try_into().ok()?);
        let entries = atoms(stsd, 8, stsd.len())?;
        if count == 0 || count as usize != entries.len() {
            return None;
        }
        for entry in entries {
            let audio = describe(stsd, entry).unwrap_or_default();
            if audio.status == "nonstandard" {
                return Some(audio);
            }
            if result.status == "none" || audio.status == "unknown" {
                result = audio;
            }
        }
    }
    Some(result)
}

fn describe(stsd: &[u8], entry: Atom) -> Option<Audio> {
    let data = entry.bytes(stsd);
    // QuickTime v2 replaces the 16.16 sample rate with a double.
    let (header, rate) = match data.get(8..10)? {
        [0, version @ 0..=1] => (
            if *version == 0 { 28 } else { 44 },
            u32::from_be_bytes(data.get(24..28)?.try_into().ok()?) >> 16,
        ),
        [0, 2] => {
            let hz = f64::from_be_bytes(data.get(32..40)?.try_into().ok()?);
            if !(1.0..=u32::MAX as f64).contains(&hz) || hz.fract() != 0.0 {
                return None;
            }
            (64, hz as u32)
        }
        _ => return None,
    };
    let children = data.get(header..)?;
    let (codec, rate) = match &entry.kind {
        b"mp4a" => {
            // mp4a can also carry e.g. MP3. Prefer the decoder's sampling
            // frequency, especially for 96 kHz (too large for 16.16).
            let esds =
                child(children, b"esds").or_else(|| child(child(children, b"wave")?, b"esds"))?;
            mp4_audio(esds, rate)?
        }
        b"lpcm" | b"sowt" | b"twos" | b"ipcm" | b"fpcm" | b"in24" | b"in32" | b"fl32" | b"fl64"
        | b"raw " => ("pcm", rate),
        tag if tag.iter().all(u8::is_ascii_graphic) => (std::str::from_utf8(tag).ok()?, rate),
        _ => return None,
    };
    let status = match (codec, rate) {
        ("aac", 44100 | 48000 | 96000) => "compatible",
        ("aac", 0) => "unknown",
        _ => "nonstandard",
    };
    Some(Audio {
        status,
        codec: Some(codec.to_owned()),
        sample_rate: (rate > 0).then_some(rate),
    })
}

// MPEG-4 expandable descriptor length, including fixed-width encoders that
// write the same length in four octets.
fn descriptor(data: &[u8], tag: u8) -> Option<&[u8]> {
    if *data.first()? != tag {
        return None;
    }
    let mut len = 0;
    for i in 1..=4 {
        let b = *data.get(i)?;
        len = (len << 7) | usize::from(b & 0x7f);
        if b & 0x80 == 0 {
            return data.get(i + 1..)?.get(..len);
        }
    }
    None
}

fn mp4_audio(esds: &[u8], rate: u32) -> Option<(&'static str, u32)> {
    let es = descriptor(esds.get(4..)?, 3)?;
    let flags = *es.get(2)?;
    let mut offset = if flags & 0x80 != 0 { 5 } else { 3 };
    if flags & 0x40 != 0 {
        offset += 1 + usize::from(*es.get(offset)?);
    }
    if flags & 0x20 != 0 {
        offset += 2;
    }
    let config = descriptor(es.get(offset..)?, 4)?;
    match *config.first()? {
        0x66..=0x68 => Some(("aac", rate)), // MPEG-2 AAC
        0x40 => {
            let asc = descriptor(config.get(13..)?, 5)?;
            let object = *asc.first()? >> 3;
            match object {
                1..=4 | 6 | 17 | 19 | 20 | 23 => Some(("aac", frequency(asc, 5)?)),
                // HE-AAC and HE-AACv2 signal the output frequency after the
                // core frequency and four channel configuration bits.
                5 | 29 => {
                    let explicit = asc[0] & 7 == 7 && *asc.get(1)? & 0x80 != 0;
                    Some(("aac", frequency(asc, if explicit { 37 } else { 13 })?))
                }
                0 | 31 => None,
                _ => Some(("mp4a", rate)),
            }
        }
        _ => Some(("mp4a", rate)),
    }
}

fn frequency(asc: &[u8], offset: usize) -> Option<u32> {
    const HZ: [u32; 13] = [
        96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
    ];
    let bits = |start, len| {
        (start..start + len).try_fold(0u32, |v, i: usize| {
            Some((v << 1) | u32::from((asc.get(i / 8)? >> (7 - i % 8)) & 1))
        })
    };
    match bits(offset, 4)? {
        15 => bits(offset + 4, 24),
        i => HZ.get(i as usize).copied(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iso::atom;

    fn boxed(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
        atom(tag, body).unwrap()
    }

    fn track(kind: &[u8; 4], entry: &[u8]) -> Vec<u8> {
        let mut h = vec![0; 8];
        h.extend(kind);
        let mut table = vec![0; 8];
        table[7] = 1;
        table.extend(entry);
        let minf = boxed(b"minf", &boxed(b"stbl", &boxed(b"stsd", &table)));
        let media = [boxed(b"hdlr", &h), minf].concat();
        boxed(b"trak", &boxed(b"mdia", &media))
    }

    fn mp4a(asc: &[u8]) -> Vec<u8> {
        let mut decoder = vec![0; 13];
        decoder[0] = 0x40;
        decoder.extend([5, asc.len() as u8]);
        decoder.extend(asc);
        let mut esds = vec![0; 4];
        esds.extend([3, 128, 128, 128, decoder.len() as u8 + 5]);
        esds.extend([0, 0, 0, 4, decoder.len() as u8]);
        esds.extend(decoder);
        let mut data = vec![0; 28];
        data[24..26].copy_from_slice(&44100u16.to_be_bytes());
        data.extend(boxed(b"esds", &esds));
        boxed(b"mp4a", &data)
    }

    #[test]
    fn prefers_decoder_frequency_and_handles_he_aac() {
        for (config, hz, status) in [
            (&[0x12, 0x08][..], 44100, "compatible"),
            (&[0x11, 0x90], 48000, "compatible"),
            (&[0x10, 0x10], 96000, "compatible"),
            (&[0x12, 0x88], 32000, "nonstandard"),
            (&[0x2d, 0x8c, 0x08, 0], 16000, "nonstandard"),
        ] {
            let audio = inspect(&boxed(b"moov", &track(b"soun", &mp4a(config))));
            assert_eq!(audio.codec.as_deref(), Some("aac"));
            assert_eq!(audio.sample_rate, Some(hz));
            assert_eq!(audio.status, status);
        }
    }

    #[test]
    fn inspects_all_tracks_and_quicktime_pcm() {
        let mut pcm = vec![0; 64];
        pcm[9] = 2;
        pcm[32..40].copy_from_slice(&44100f64.to_be_bytes());
        let mut tracks = track(b"vide", &boxed(b"lpcm", &pcm));
        assert_eq!(inspect(&boxed(b"moov", &tracks)).status, "none");
        tracks.extend(track(b"soun", &mp4a(&[0x12, 0x10])));
        tracks.extend(track(b"soun", &boxed(b"lpcm", &pcm)));
        let audio = inspect(&boxed(b"moov", &tracks));
        assert_eq!(audio.codec.as_deref(), Some("pcm"));
        assert_eq!(audio.sample_rate, Some(44100));
        assert_eq!(audio.status, "nonstandard");
    }

    #[test]
    fn truncated_audio_configuration_is_unknown() {
        let broken = boxed(b"moov", &track(b"soun", &mp4a(&[0x12])));
        assert_eq!(inspect(&broken), Audio::default());
        let entry = mp4a(&[0x12, 0x10]);
        for len in 0..entry.len() {
            let moov = boxed(b"moov", &track(b"soun", &entry[..len]));
            assert_eq!(inspect(&moov), Audio::default());
        }
        assert!(descriptor(&[3, 128, 128, 128, 128, 0], 3).is_none());
    }
}
