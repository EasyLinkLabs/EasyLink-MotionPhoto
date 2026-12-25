// SPDX-License-Identifier: Apache-2.0
//! Small bounds-checked ISO Base Media File Format primitives.

#[derive(Clone, Copy)]
pub(crate) struct Atom {
    pub start: usize,
    pub body: usize,
    pub end: usize,
    pub kind: [u8; 4],
}

impl Atom {
    pub fn read(d: &[u8], start: usize) -> Option<Self> {
        let bytes = d.get(start..)?;
        let kind = bytes.get(4..8)?.try_into().ok()?;
        let mut header = 8;
        let length = match u32::from_be_bytes(bytes[..4].try_into().ok()?) {
            0 => bytes.len(),
            1 => {
                header = 16;
                usize::try_from(u64::from_be_bytes(bytes.get(8..16)?.try_into().ok()?)).ok()?
            }
            n => n as usize,
        };
        (header <= length && length <= bytes.len()).then(|| Self {
            start,
            body: start + header,
            end: start + length,
            kind,
        })
    }

    pub fn bytes(self, d: &[u8]) -> &[u8] {
        &d[self.body..self.end]
    }
}

/// Walk siblings within one parent. Reject missing or partial boxes.
pub(crate) fn atoms(d: &[u8], mut pos: usize, end: usize) -> Option<Vec<Atom>> {
    let d = d.get(..end)?;
    let mut result = Vec::new();
    while pos < end {
        if result.len() >= 65536 {
            return None;
        }
        let a = Atom::read(d, pos)?;
        result.push(a);
        pos = a.end;
    }
    (pos == end).then_some(result)
}

pub(crate) fn atom(tag: &[u8; 4], data: &[u8]) -> Option<Vec<u8>> {
    let size = u32::try_from(data.len() + 8).ok()?;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&size.to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    Some(out)
}

/// A well-formed ftyp + moov can survive a truncated capture. If a track
/// supplies chunk offsets, every one must point into a local mdat payload.
fn sample_table(
    d: &[u8],
    minf: Atom,
    media: &[std::ops::Range<u64>],
    fragmented: bool,
) -> Option<()> {
    let stbl = atoms(d, minf.body, minf.end)?
        .into_iter()
        .find(|a| a.kind == *b"stbl")?;
    for a in atoms(d, stbl.body, stbl.end)? {
        let b = a.bytes(d);
        let width = match &a.kind {
            b"stco" => 4,
            b"co64" => 8,
            b"stsz" => {
                let count = u32::from_be_bytes(b.get(8..12)?.try_into().ok()?) as usize;
                if count == 0 && !fragmented {
                    return None;
                }
                if b[4..8] == [0; 4] && count > (b.len() - 12) / 4 {
                    return None;
                }
                continue;
            }
            _ => continue,
        };
        let count = u32::from_be_bytes(b.get(4..8)?.try_into().ok()?) as usize;
        if count == 0 && !fragmented {
            return None;
        }
        let entries = b.get(8..8usize.checked_add(count.checked_mul(width)?)?)?;
        for entry in entries.chunks_exact(width) {
            let offset = if width == 4 {
                u32::from_be_bytes(entry.try_into().ok()?) as u64
            } else {
                u64::from_be_bytes(entry.try_into().ok()?)
            };
            let block = media.get(media.partition_point(|m| m.end <= offset))?;
            if offset < block.start {
                return None;
            }
        }
    }
    Some(())
}

pub(crate) fn video_track(
    d: &[u8],
    moov: Atom,
    media: &[std::ops::Range<u64>],
    fragmented: bool,
) -> Option<bool> {
    let mut found = false;
    for trak in atoms(d, moov.body, moov.end)?
        .iter()
        .filter(|t| t.kind == *b"trak")
    {
        let mdia = atoms(d, trak.body, trak.end)?
            .into_iter()
            .find(|a| a.kind == *b"mdia")?;
        let children = atoms(d, mdia.body, mdia.end)?;
        for child in &children {
            if child.kind == *b"hdlr" && child.bytes(d).get(8..12) == Some(b"vide") {
                if let Some(minf) = children.iter().find(|a| a.kind == *b"minf") {
                    sample_table(d, *minf, media, fragmented)?;
                }
                found = true;
            }
        }
    }
    Some(found)
}

/// Return the length belonging to a self-contained movie, stopping at a
/// camera trailer. Never use a substring inside a sample as a box boundary.
pub(crate) fn movie(d: &[u8]) -> Option<usize> {
    let first = Atom::read(d, 0)?;
    if first.kind != *b"ftyp" || first.bytes(d).len() < 8 {
        return None;
    }
    let mut pos = first.end;
    let mut moov = None;
    let mut media = Vec::new();
    let mut fragmented = false;
    let mut count = 0;
    while pos < d.len() {
        count += 1;
        if count > 65536 {
            return None;
        }
        // Samsung JPEG SEF, or Huawei auxiliary records with numeric type codes.
        let next = &d[pos..];
        if next.starts_with(b"SEFH")
            || next.starts_with(b"\0\x001\x0a")
            || (next.get(4..8).is_some_and(|t| t[1..] == [0, 0, 0])
                && d.ends_with(b" ")
                && d.get(d.len().saturating_sub(20)..)?.starts_with(b"LIVE_"))
        {
            break;
        }
        let a = Atom::read(d, pos)?;
        match &a.kind {
            b"moov" if moov.is_none() => moov = Some(a),
            b"moof" => fragmented = true,
            b"mdat" if a.body < a.end => media.push(a.body as u64..a.end as u64),
            b"sefd" => break,
            b"moov" | b"ftyp" | b"mpvd" => return None,
            _ if !a.kind.iter().all(|c| c.is_ascii_graphic() || *c == b' ') => return None,
            _ => {}
        }
        pos = a.end;
    }
    (!media.is_empty() && video_track(d, moov?, &media, fragmented)?).then_some(pos)
}
