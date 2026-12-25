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
    pub last: BoxHeader,
    first: BoxHeader,
    moov: BoxHeader,
    index: Vec<u8>,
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
        let vivo = last.kind == *b"uuid"
            && last.end - last.body >= (vendors::VIVO_ID.len() + vendors::VIVO_END.len()) as u64
            && read(input, last.body..last.body + vendors::VIVO_ID.len() as u64)?
                == vendors::VIVO_ID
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
            let motion = Motion {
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
