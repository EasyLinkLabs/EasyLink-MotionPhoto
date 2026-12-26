// SPDX-License-Identifier: Apache-2.0
//! Walk top-level boxes with seeks. Only the movie index and the timed
//! metadata sample are read. Sample locations are relative to the clip.
use super::*;
use crate::{apple::movie, iso};
use memchr::memmem;

pub(super) struct Clip {
    pub range: Range<u64>,
    pub mime: &'static str,
    pub vivo: bool,
    vivo_record: bool,
    pub last: BoxHeader,
    first: BoxHeader,
    moov: BoxHeader,
    pub(super) index: Vec<u8>,
    media: Vec<Range<u64>>,
    fragmented: bool,
}

impl Clip {
    pub fn read(input: &mut File, r: Range<u64>, live: bool) -> Internal<Option<Self>> {
        let Some(first) = atom(input, r.start, r.end)? else {
            return Ok(None);
        };
        if first.kind != *b"ftyp" || first.end - first.body < 8 {
            return Ok(None);
        }
        let brand = read(input, first.body..first.body + 4)?;
        let mut moov = None;
        let mut media = Vec::new();
        let mut fragmented = false;
        let mut last = first;
        let mut count = 0;
        while last.end < r.end {
            count += 1;
            if count > 65536 {
                return Ok(None);
            }
            let pos = last.end;
            let head = read(input, pos..r.end.min(pos + 8))?;
            if head.starts_with(b"SEFH")
                || head.starts_with(b"\0\x001\x0a")
                || (live && head.get(5..8) == Some(&[0, 0, 0]))
            {
                break;
            }
            let Some(a) = atom(input, pos, r.end)? else {
                return Ok(None);
            };
            match &a.kind {
                b"moov" if moov.is_none() => moov = Some(a),
                b"moof" => fragmented = true,
                b"mdat" if a.body < a.end => media.push(a.body - r.start..a.end - r.start),
                b"sefd" => break,
                b"moov" | b"ftyp" | b"mpvd" => return Ok(None),
                _ if !a.kind.iter().all(|c| c.is_ascii_graphic() || *c == b' ') => return Ok(None),
                _ => {}
            }
            last = a;
        }
        let Some(moov) = moov else { return Ok(None) };
        if media.is_empty() {
            return Ok(None);
        }
        let index = read(input, moov.start..moov.end)?;
        let valid = iso::Atom::read(&index, 0)
            .filter(|m| m.kind == *b"moov" && m.end == index.len())
            .and_then(|m| iso::video_track(&index, m, &media, fragmented));
        if valid != Some(true) {
            return Ok(None);
        }
        let vivo_record = last.kind == *b"uuid"
            && last.end - last.body >= (vendors::VIVO_ID.len() + vendors::VIVO_END.len()) as u64
            && read(input, last.body..last.body + vendors::VIVO_ID.len() as u64)?
                == vendors::VIVO_ID;
        let vivo = vivo_record
            && read(input, last.end - vendors::VIVO_END.len() as u64..last.end)?
                == vendors::VIVO_END;
        Ok(Some(Self {
            range: r.start..last.end,
            mime: if brand == b"qt  " {
                "video/quicktime"
            } else {
                "video/mp4"
            },
            vivo,
            vivo_record,
            first,
            last,
            moov,
            index,
            media,
            fragmented,
        }))
    }
    pub fn id(&self) -> Option<String> {
        movie::identifier(&self.index)
    }
    pub fn time(&self, input: &mut File) -> Internal<Option<u64>> {
        let mut error = None;
        let time = movie::marker_time(&self.index, |r, key| {
            if !self
                .media
                .iter()
                .any(|m| m.start <= r.start && m.end >= r.end)
            {
                return None;
            }
            let start = self.range.start;
            match read(input, start + r.start..start + r.end) {
                Ok(sample) => movie::sample_matches(&sample, key),
                Err(e) => {
                    error = Some(e);
                    None
                }
            }
        });
        if let Some(e) = error {
            return Err(e);
        }
        Ok(time)
    }
    pub fn pair(
        &self,
        input: &mut File,
        id: &str,
        time: Option<u64>,
        out: &mut dyn Write,
    ) -> Internal<()> {
        if self.fragmented {
            return Err("Fragmented movie cannot be paired".into());
        }
        let need_track = self.time(input)?.is_none();
        if !need_track && self.id().is_some() {
            return copy(input, self.range.clone(), out);
        }
        let mut edits = Edits::default();
        edits.replace(self.first.body..self.first.body + 4, b"qt  ".to_vec());
        if self.first.end - self.first.body >= 12 {
            edits.replace(self.first.body + 8..self.first.body + 12, b"qt  ".to_vec());
        }
        // A fast-start moov becomes a same-size free box, keeping every
        // original sample at the same address. A final moov can be removed.
        let end = if self.moov.end == self.range.end {
            self.moov.start
        } else {
            let old = self.moov;
            let mut free = vec![0; (old.end - old.start - 4) as usize];
            free[..4].copy_from_slice(b"free");
            if old.body - old.start == 16 {
                free[4..12].copy_from_slice(&(old.end - old.start).to_be_bytes());
            }
            edits.replace(old.start + 4..old.end, free);
            let last = self.last;
            if last.open {
                let len = u32::try_from(last.end - last.start).map_err(|_| {
                    "Cannot expand an open-ended 32-bit box while retaining sample offsets"
                })?;
                edits.replace(last.start..last.start + 4, len.to_be_bytes().to_vec());
            }
            self.range.end
        };
        let tail = movie::trailer(&self.index, id, time, end - self.range.start, need_track)
            .ok_or("Invalid or unsupported movie or timed metadata layout")?;
        edits.write(input, self.range.start..end, out)?;
        out.write_all(&tail)?;
        Ok(())
    }
}

pub(super) fn embedded(
    input: &mut File,
    still: &Still,
    size: u64,
) -> Internal<Option<(Motion, Clip)>> {
    let offset = still.end();
    if offset >= size {
        return Ok(None);
    }
    let hints = still.hints();
    if hints.disabled {
        return Ok(None);
    }
    let tail = read(input, size.saturating_sub(80)..size)?;
    let live = vendors::live_tail(&tail, size);
    let heif = matches!(still, Still::Heif(_));
    let mut candidates = Vec::new();
    let limit = if let Still::Heif(i) = still {
        let Some(r) = &i.mpvd else { return Ok(None) };
        candidates.push(r.start);
        r.end
    } else {
        if let Some(p) = hints.length.and_then(|len| size.checked_sub(len)) {
            candidates.push(p);
        }
        if let Some(v) = live {
            candidates.push(v.start);
        }
        candidates.push(offset);
        size
    };
    let mut recovery = false;
    loop {
        for start in candidates.drain(..) {
            if start < offset || start >= limit {
                continue;
            }
            let limit = live
                .filter(|v| v.start == start)
                .map_or(limit, |v| v.end.min(limit));
            let Some(mut clip) = Clip::read(input, start..limit, live.is_some())? else {
                continue;
            };
            let mut profile = hints.profile.unwrap_or(Profile::Google);
            let mut timestamp_us = hints.time;
            let samsung = (start - offset >= 16
                && read(input, start - 16..start)? == b"MotionPhoto_Data")
                || (clip.range.end < size && tail.ends_with(b"SEFT"));
            if samsung {
                profile = Profile::Samsung;
            } else if let Some(v) = live {
                if v.start != start {
                    continue;
                }
                profile = Profile::Huawei;
                if !hints.declared {
                    timestamp_us = v.time;
                }
            } else if clip.vivo {
                if !hints.declared && hints.profile.is_none() {
                    profile = Profile::Vivo;
                }
                if profile == Profile::Vivo
                    && hints.added_uuid
                    && vendors::sharing_uuid(&read(
                        input,
                        clip.range.end.saturating_sub(64)..clip.range.end,
                    )?)
                {
                    clip.range.end = clip.last.start;
                    clip.vivo = false;
                }
            }
            let format = if !hints.declared && profile == Profile::Google {
                if heif {
                    "mpvd"
                } else {
                    "jpeg+video"
                }
            } else {
                profile.label()
            };
            let direct_targets = direct_targets(input, size, still, &clip, &hints, profile)?;
            let motion = Motion {
                direct_targets,
                video: clip.range.clone(),
                still_end: offset,
                timestamp_us,
                format: format.to_owned(),
            };
            return Ok(Some((motion, clip)));
        }
        if recovery || heif {
            return Ok(None);
        }
        // Recovery only: camera debug records and SEF fields can precede
        // the first movie. Declared offsets were already checked directly.
        recovery = true;
        let mut pos = offset;
        let end = (offset + 16 * 1024 * 1024).min(size);
        while pos + 8 <= end && candidates.len() < 12 {
            let block = read(input, pos..(pos + BUFFER as u64).min(end))?;
            for hit in memmem::find_iter(&block, b"ftyp").take(12) {
                let at = pos + hit as u64;
                if at >= offset + 4
                    && (hints.declared
                        || hints.profile.is_some()
                        || live.is_some()
                        || (at >= offset + 20
                            && read(input, at - 20..at - 4)? == b"MotionPhoto_Data"))
                {
                    candidates.push(at - 4);
                }
            }
            pos += block.len() as u64 - 3;
            if !candidates.is_empty() {
                break;
            }
        }
    }
}

// Decide separately from recovery. A clip found by scanning for ftyp is
// playable here even if the device gallery cannot follow the declared offsets.
fn direct_targets(
    input: &mut File,
    size: u64,
    still: &Still,
    clip: &Clip,
    h: &xmp::Hints,
    profile: Profile,
) -> Internal<&'static [&'static str]> {
    let start = clip.range.start;
    let span = size - start;
    let heif = matches!(still, Still::Heif(_));
    let legacy = h.legacy_offset == Some(span);
    let standard = h.standard
        && h.directory_length == Some(span)
        && h.primary_padding.is_some()
        && h.descriptions == 1;
    // Never reuse an old dual-description export or a stale directory, even
    // when one of the alternate pointers still happens to work.
    if (h.standard && !standard)
        || (h.directory_length.is_some() && h.directory_length != Some(span))
        || (h.legacy_declared && !legacy)
    {
        return Ok(&[]);
    }
    let result: &'static [&'static str] = match profile {
        Profile::Google if standard => {
            if heif {
                &["google"]
            } else {
                &["google", "honor"]
            }
        }
        Profile::Oplus if standard && h.oplus_length == Some(span) => &["oppo", "oneplus"],
        Profile::Huawei => {
            // embedded() has already matched the LIVE_ pointer to this clip.
            if heif {
                &["huawei", "honor"]
            } else {
                &["huawei"]
            }
        }
        Profile::Samsung if standard && valid_sef(input, size, &clip.range, heif)? => {
            // Older exports assigned the SEF prefix to the primary JPEG even
            // when it followed the gain map. Do not preserve those offsets.
            if let Still::Jpeg(image) = still {
                if image.gain.is_some() && (h.gain != image.gain || h.primary_padding != Some(0)) {
                    return Ok(&[]);
                }
            }
            &["samsung"]
        }
        // Native vivo can use only MicroVideo with a camera UUID. A shared
        // UUID, stripped below the media boundary, is still part of the span.
        Profile::Vivo if legacy && (clip.vivo || (h.added_uuid && clip.range.end < size)) => {
            &["vivo"]
        }
        Profile::Legacy if legacy && clip.vivo && !h.standard => &["vivo"],
        Profile::Legacy if legacy && (standard || !clip.vivo_record) => &["xiaomi"],
        _ => &[],
    };
    Ok(result)
}

// Verify the actual SEF table entry, including HEIF's separate mpv2 pointer.
// Camera files routinely contain additional entries; leave them intact.
fn valid_sef(input: &mut File, size: u64, video: &Range<u64>, heif: bool) -> Internal<bool> {
    let footer = read(input, size.saturating_sub(8)..size)?;
    if footer.len() != 8 || !footer.ends_with(b"SEFT") {
        return Ok(false);
    }
    let len = u32::from_le_bytes(footer[..4].try_into()?) as u64;
    if !(12..=1024 * 1024).contains(&len) || len > size - 8 {
        return Ok(false);
    }
    let end = size - 8 - len;
    let table = read(input, end..size - 8)?;
    let n = u32::from_le_bytes(table[8..12].try_into()?) as u64;
    if !table.starts_with(b"SEFH") || len != 12 + n * 12 {
        return Ok(false);
    }
    for record in table[12..].as_chunks::<12>().0 {
        if record[..4] != [0, 0, 0x30, 0x0a] {
            continue;
        }
        let back = u32::from_le_bytes(record[4..8].try_into()?) as u64;
        let count = u32::from_le_bytes(record[8..12].try_into()?) as u64;
        if back > end || count > back || count < 24 {
            return Ok(false);
        }
        let pos = end - back;
        if read(input, pos..pos + 24)? != vendors::SEF_PREFIX {
            return Ok(false);
        }
        if !heif {
            return Ok(pos + 24 == video.start && pos + count == video.end);
        }
        if count != 36 {
            return Ok(false);
        }
        let ptr = read(input, pos + 24..pos + 36)?;
        return Ok(ptr.starts_with(b"mpv2")
            && u32::from_be_bytes(ptr[4..8].try_into()?) as u64 == video.start
            && u32::from_be_bytes(ptr[8..12].try_into()?) as u64 == video.end - video.start);
    }
    Ok(false)
}
