// SPDX-License-Identifier: Apache-2.0
//! Marker-level JPEG reader. Entropy-coded scans and unrelated APP segments
//! stay in the source, including progressive scans and secondary images.
use super::*;
use crate::jpeg::{self, EXIF, MPF, XMP};
use memchr::{memchr, memmem};
use std::io::{BufRead, BufReader};

#[derive(Default)]
pub(super) struct Image {
    pub end: u64,
    pub gain: Option<u64>,
    pub exif: Option<Vec<u8>>,
    pub xmp: Option<Vec<u8>>,
    primary: u64,
    exif_pos: Option<Range<u64>>,
    xmp_pos: Option<Range<u64>>,
    mpf: Option<Range<u64>>,
    insert: u64,
}

fn app(prefix: &[u8], data: &[u8]) -> Internal<Vec<u8>> {
    let len = u16::try_from(prefix.len() + data.len() + 2)
        .map_err(|_| "Metadata exceeds JPEG APP1 capacity")?;
    Ok([b"\xff\xe1".as_slice(), &len.to_be_bytes(), prefix, data].concat())
}

impl Image {
    pub fn read(input: &mut File, size: u64) -> Internal<Option<Self>> {
        let mut image = Self {
            insert: 2,
            ..Self::default()
        };
        input.rewind()?;
        let mut reader = BufReader::with_capacity(BUFFER, input);
        let mut pos = 0u64;
        loop {
            let start = pos;
            let mut soi = [0; 2];
            reader.read_exact(&mut soi)?;
            if soi != [0xff, 0xd8] {
                break;
            }
            pos += 2;
            let mut entropy = false;
            let mut saw_scan = false;
            let mut hdr = false;
            loop {
                if entropy {
                    loop {
                        let buf = reader.fill_buf()?;
                        if buf.is_empty() {
                            return Ok(None);
                        }
                        let hit = memchr(0xff, buf);
                        let skip = hit.unwrap_or(buf.len());
                        reader.consume(skip);
                        pos += skip as u64;
                        if hit.is_some() {
                            break;
                        }
                    }
                }
                if size.saturating_sub(pos) < 2 {
                    return Ok(None);
                }
                let mut marker = [0; 2];
                reader.read_exact(&mut marker)?;
                pos += 2;
                if marker[0] != 0xff {
                    return Ok(None);
                }
                while marker[1] == 0xff {
                    if pos >= size {
                        return Ok(None);
                    }
                    reader.read_exact(&mut marker[1..])?;
                    pos += 1;
                }
                let tag = marker[1];
                match tag {
                    0xd9 if saw_scan => break,
                    0 | 0xd0..=0xd7 if entropy => continue,
                    0 | 0xd0..=0xd9 => return Ok(None),
                    0x01 => continue,
                    _ => {}
                }
                entropy = tag == 0xda;
                saw_scan |= entropy;
                if size.saturating_sub(pos) < 2 {
                    return Ok(None);
                }
                let mut length = [0; 2];
                reader.read_exact(&mut length)?;
                let len = u16::from_be_bytes(length) as u64;
                if len < 2 || len > size - pos {
                    return Ok(None);
                }
                let r = pos - 2..pos + len;
                pos += len;
                if start == 0 && tag == 0xe0 && image.insert == 2 {
                    image.insert = r.end;
                }
                if !matches!(tag, 0xe1 | 0xe2) {
                    reader.seek_relative((len - 2) as i64)?;
                    continue;
                }
                let mut body = vec![0; (len - 2) as usize];
                reader.read_exact(&mut body)?;
                if start != 0 {
                    hdr |= [
                        b"http://ns.adobe.com/hdr-gain-map/1.0/".as_slice(),
                        b"urn:iso:std:iso:ts:21496:",
                        b"http://ns.apple.com/HDRGainMap/",
                    ]
                    .iter()
                    .any(|key| memmem::find(&body, key).is_some());
                } else if tag == 0xe1 && body.starts_with(XMP) {
                    if image.xmp.is_some() {
                        return Ok(None);
                    }
                    image.xmp_pos = Some(r);
                    image.xmp = Some(body[XMP.len()..].to_vec());
                } else if tag == 0xe1 && body.starts_with(EXIF) && image.exif.is_none() {
                    image.exif_pos = Some(r);
                    image.exif = Some(body[EXIF.len()..].to_vec());
                } else if tag == 0xe2 && body.starts_with(MPF) && image.mpf.is_none() {
                    image.mpf = Some(r.start + 4 + MPF.len() as u64..r.end);
                }
            }
            if start == 0 {
                image.primary = pos;
                if image.xmp.is_none() {
                    image.xmp = image
                        .exif
                        .as_deref()
                        .and_then(jpeg::embedded_xmp)
                        .map(<[u8]>::to_vec);
                }
            } else if start == image.primary
                && (hdr || xmp::hints(image.xmp.as_deref()).gain == Some(pos - start))
            {
                image.gain = Some(pos - start);
            }
            if size.saturating_sub(pos) < 2 {
                break;
            }
        }
        image.end = pos;
        Ok(Some(image))
    }

    pub fn write(
        &self,
        input: &mut File,
        meta: Option<&xmp::Metadata>,
        id: Option<&str>,
        out: &mut dyn Write,
    ) -> Internal<u64> {
        let mut edits = Edits::default();
        let mut exif = self.exif.clone();
        let mut changed = false;
        if let Some(data) = &mut exif {
            changed = jpeg::repair_thumbnail(data);
            changed |= jpeg::retire_xmp(data)?;
        }
        if let Some(id) = id {
            exif =
                Some(apple::still::with_id(exif.as_deref(), id).ok_or("Bad JPEG Exif directory")?);
            changed = true;
        }
        if let Some(data) = exif.filter(|_| changed) {
            let r = self.exif_pos.clone().unwrap_or(self.insert..self.insert);
            edits.replace(r, app(EXIF, &data)?);
        }
        if self.xmp.is_some() || meta.is_some() {
            let xml = xmp::rewrite(self.xmp.as_deref(), "image/jpeg", self.gain, meta)?;
            let at = self.exif_pos.as_ref().map_or(self.insert, |r| r.end);
            edits.replace(
                self.xmp_pos.clone().unwrap_or(at..at),
                app(XMP, xml.as_bytes())?,
            );
        }
        if let Some(r) = self.mpf.clone().filter(|_| !edits.0.is_empty()) {
            let mut tiff = read(input, r.clone())?;
            jpeg::relocate_mpf(
                &mut tiff,
                r.start,
                self.primary,
                edits.adjusted(r.start)?,
                edits.adjusted(self.primary)?,
            )?;
            edits.replace(r, tiff);
        }
        edits.write(input, 0..self.end, out)
    }
}
