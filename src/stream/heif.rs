// SPDX-License-Identifier: Apache-2.0
//! HEIF uses absolute file offsets for method 0 and idat-relative offsets
//! for method 1. Keep the coded images in place when growing the meta box.
use super::*;
use crate::{
    heic::{self, Table, EXIF, XMP},
    iso,
};
use memchr::memmem;

pub(super) struct Image {
    pub end: u64,
    pub mpvd: Option<Range<u64>>,
    pub mime: &'static str,
    pub gain_map: bool,
    pub xmp: Option<Vec<u8>>,
    pub exif: Option<Vec<u8>>,
    meta: BoxHeader,
    index: Vec<u8>,
    media: Vec<Range<u64>>,
    open: bool,
}

impl Image {
    pub fn read(input: &mut File, size: u64) -> Internal<Option<Self>> {
        let Some(first) = atom(input, 0, size)? else {
            return Ok(None);
        };
        let Some(mime) = heic::mime(&read(input, 0..first.end)?) else {
            return Ok(None);
        };
        let mut pos = first.end;
        let mut meta = None;
        let mut mpvd = None;
        let mut media = Vec::new();
        let mut open = false;
        let mut count = 0;
        while pos < size {
            count += 1;
            if count > 65536 {
                return Ok(None);
            }
            let Some(a) = atom(input, pos, size)? else {
                return Ok(None);
            };
            match &a.kind {
                b"meta" if meta.is_none() => meta = Some(a),
                b"mdat" => media.push(a.body..a.end),
                b"mpvd" if a.end == size && !a.open => {
                    mpvd = Some(a.body..a.end);
                    break;
                }
                b"mpvd" | b"meta" => return Ok(None),
                _ => {}
            }
            open = a.open;
            pos = a.end;
        }
        let Some(meta) = meta else { return Ok(None) };
        let index = read(input, meta.start..meta.end)?;
        let mut item = |kind| -> Internal<Option<Vec<u8>>> {
            Table::from_meta(&index, kind, meta.start, pos)
                .and_then(|t| t.extent())
                .map(|r| read(input, r))
                .transpose()
        };
        let xmp = item(XMP)?;
        let exif = item(EXIF)?;
        let gain_map = [
            b"urn:com:apple:photo:2020:aux:hdrgainmap".as_slice(),
            b"tmap",
            b"urn:iso:std:iso:ts:21496:",
        ]
        .iter()
        .any(|tag| memmem::find(&index, tag).is_some());
        Ok(Some(Self {
            end: pos,
            mpvd,
            mime,
            gain_map,
            xmp,
            exif,
            meta,
            index,
            media,
            open,
        }))
    }

    pub fn write(
        &self,
        input: &mut File,
        meta: Option<&xmp::Metadata>,
        id: Option<&str>,
        out: &mut dyn Write,
    ) -> Internal<u64> {
        if self.open {
            return Err("Cannot append to an open-ended HEIF box".into());
        }
        let mut index = self.index.clone();
        let mut edits = Edits::default();
        let mut extra = Vec::new();
        if self.xmp.is_some() || meta.is_some() {
            let xml = xmp::rewrite(self.xmp.as_deref(), self.mime, None, meta)?;
            let table = Table::from_meta(&index, XMP, self.meta.start, self.end)
                .ok_or("Unsupported HEIF XMP layout")?;
            let old = table.extent().filter(|r| {
                table.private(r)
                    && self
                        .media
                        .iter()
                        .any(|m| m.start <= r.start && r.end <= m.end)
            });
            let mut written = false;
            if let Some(r) = old {
                let mut bytes = vec![b' '; usize::try_from(r.end - r.start)?];
                if xml.len() <= bytes.len() {
                    bytes[..xml.len()].copy_from_slice(xml.as_bytes());
                    written = true;
                }
                edits.replace(r, bytes);
            }
            if !written {
                index = table
                    .update(&index, XMP, xml.as_bytes(), self.end + 8)
                    .ok_or("Unsupported HEIF XMP item")?;
                extra.extend(iso::atom(b"mdat", xml.as_bytes()).ok_or("Oversized XMP")?);
            }
        }
        if let Some(id) = id {
            let old = self.exif.as_deref().unwrap_or(&[0; 4]);
            let pos = apple::still::item_offset(old).ok_or("Bad HEIF Exif offset")?;
            let mut item = old[..pos].to_vec();
            item.extend(
                apple::still::with_id(old.get(pos..).filter(|d| !d.is_empty()), id)
                    .ok_or("Bad HEIF Exif directory")?,
            );
            let table =
                Table::from_meta(&index, EXIF, self.meta.start, self.end + extra.len() as u64)
                    .ok_or("Unsupported HEIF Exif layout")?;
            index = table
                .update(&index, EXIF, &item, self.end + extra.len() as u64 + 8)
                .ok_or("Unsupported HEIF Exif item")?;
            extra.extend(iso::atom(b"mdat", &item).ok_or("Oversized Exif")?);
        }
        if index != self.index {
            let m = self.meta;
            if index.len() == self.index.len() {
                edits.replace(m.start..m.end, index);
            } else {
                edits.replace(m.start + 4..m.start + 8, b"free".to_vec());
                edits.replace(m.body..m.end, vec![0; (m.end - m.body) as usize]);
                extra.extend(index);
            }
        }
        edits.replace(self.end..self.end, extra);
        edits.write(input, 0..self.end, out)
    }
}
