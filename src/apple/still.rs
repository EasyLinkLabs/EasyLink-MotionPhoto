// SPDX-License-Identifier: Apache-2.0
//! EXIF offsets are TIFF-relative, except the Apple IFD inside MakerNote,
//! whose offsets start at the Apple signature and have their own byte order.

use crate::{heic, jpeg};

const EXIF: u16 = 0x8769;
const NOTE: u16 = 0x927c;
const ASSET: u16 = 17;
const APPLE: &[u8] = b"Apple iOS\0\0\x01";

#[derive(Clone, Copy)]
enum Order {
    Le,
    Be,
}
impl Order {
    fn read(bytes: &[u8]) -> Option<Self> {
        match bytes.get(..2)? {
            b"II" => Some(Self::Le),
            b"MM" => Some(Self::Be),
            _ => None,
        }
    }

    fn short(self, n: u16) -> [u8; 2] {
        match self {
            Self::Le => n.to_le_bytes(),
            Self::Be => n.to_be_bytes(),
        }
    }

    fn long(self, n: u32) -> [u8; 4] {
        match self {
            Self::Le => n.to_le_bytes(),
            Self::Be => n.to_be_bytes(),
        }
    }

    fn u16(self, raw: &[u8]) -> Option<u16> {
        let b = raw.get(..2)?.try_into().ok()?;
        Some(match self {
            Self::Le => u16::from_le_bytes(b),
            Self::Be => u16::from_be_bytes(b),
        })
    }

    fn offset(self, raw: &[u8]) -> Option<usize> {
        let b = raw.get(..4)?.try_into().ok()?;
        Some(match self {
            Self::Le => u32::from_le_bytes(b),
            Self::Be => u32::from_be_bytes(b),
        } as usize)
    }

    fn directory(self, buf: &[u8], offset: usize) -> Option<std::ops::Range<usize>> {
        let n = self.u16(buf.get(offset..)?)? as usize;
        let end = offset + 2 + n * 12;
        buf.get(end..end + 4)?;
        Some(offset + 2..end)
    }

    fn field(self, buf: &[u8], offset: usize, tag: u16) -> Option<&[u8]> {
        buf[self.directory(buf, offset)?]
            .as_chunks::<12>()
            .0
            .iter()
            .find(|e| e[..2] == self.short(tag))
            .map(|e| &e[..])
    }

    fn data<'a>(self, buf: &'a [u8], entry: &[u8], typ: u16) -> Option<&'a [u8]> {
        if self.u16(&entry[2..])? != typ {
            return None;
        }
        let len = self.offset(&entry[4..])?;
        if len <= 4 {
            return None;
        }
        buf.get(self.offset(&entry[8..])?..)?.get(..len)
    }

    // Place a new, sorted IFD after all original data. External values (GPS,
    // thumbnail, other subdirectories) keep their old TIFF-relative offsets.
    fn upsert(
        self,
        buf: &mut Vec<u8>,
        old: Option<usize>,
        tag: u16,
        ty: u16,
        count: u32,
        value: u32,
    ) -> Option<u32> {
        let mut next = [0; 4];
        let mut entries: Vec<[u8; 12]> = Vec::new();
        if let Some(pos) = old {
            let range = self.directory(buf, pos)?;
            next.copy_from_slice(&buf[range.end..range.end + 4]);
            for item in buf[range].as_chunks::<12>().0 {
                if item[..2] != self.short(tag) {
                    entries.push(*item);
                }
            }
        }
        let mut e = [0u8; 12];
        e[..2].copy_from_slice(&self.short(tag));
        e[2..4].copy_from_slice(&self.short(ty));
        e[4..8].copy_from_slice(&self.long(count));
        e[8..].copy_from_slice(&self.long(value));
        let i = entries
            .iter()
            .position(|e| self.u16(e) > Some(tag))
            .unwrap_or(entries.len());
        entries.insert(i, e);
        if !buf.len().is_multiple_of(2) {
            buf.push(0);
        }
        let offset = u32::try_from(buf.len()).ok()?;
        buf.extend(self.short(u16::try_from(entries.len()).ok()?));
        for e in entries {
            buf.extend(e);
        }
        buf.extend(next);
        Some(offset)
    }
}

fn item_offset(item: &[u8]) -> Option<usize> {
    let pos = Order::Be.offset(item)?.checked_add(4)?;
    (pos <= item.len()).then_some(pos)
}

fn exif_jpeg(data: &[u8]) -> Option<std::ops::Range<usize>> {
    jpeg::segment(data, 0xe1, b"Exif\0\0")
}

fn header(tiff: &[u8]) -> Option<(Order, usize)> {
    let endian = Order::read(tiff)?;
    if endian.u16(&tiff[2..])? != 42 {
        return None;
    }
    let top = endian.offset(&tiff[4..])?;
    (top >= 8).then_some((endian, top))
}

pub(super) fn identifier(data: &[u8]) -> Option<String> {
    let tiff = if data.starts_with(b"\xff\xd8") {
        data.get(exif_jpeg(data)?)?.get(10..)?
    } else {
        let item = heic::exif(data)?;
        &item[item_offset(item)?..]
    };
    let (o, top) = header(tiff)?;
    let exif = o.offset(&o.field(tiff, top, EXIF)?[8..])?;
    let note = o.data(tiff, o.field(tiff, exif, NOTE)?, 7)?;
    let n = Order::read(note.strip_prefix(APPLE)?)?;
    let id = n.data(note, n.field(note, 14, ASSET)?, 2)?;
    super::content_id(id)
}

fn with_id(old: Option<&[u8]>, id: &str) -> Option<Vec<u8>> {
    let mut tiff = old.unwrap_or(b"MM\0*\0\0\0\x08\0\0\0\0\0\0").to_vec();
    let (o, top) = header(&tiff)?;
    let previous = o.field(&tiff, top, EXIF).and_then(|e| o.offset(&e[8..]));
    // Apple MakerNote has a 14 byte header, a one-entry directory (18
    // bytes), then the NUL-terminated content identifier at relative 32.
    let mut note = APPLE.to_vec();
    note.extend(b"MM");
    Order::Be.upsert(&mut note, None, ASSET, 2, id.len() as u32 + 1, 32)?;
    note.extend(id.as_bytes());
    note.push(0);
    if !tiff.len().is_multiple_of(2) {
        tiff.push(0);
    }
    let offset = u32::try_from(tiff.len()).ok()?;
    tiff.extend(&note);
    let exif = o.upsert(&mut tiff, previous, NOTE, 7, note.len() as u32, offset)?;
    let ifd = o.upsert(&mut tiff, Some(top), EXIF, 4, 1, exif)?;
    tiff[4..8].copy_from_slice(&o.long(ifd));
    Some(tiff)
}

pub(super) fn write(still: &[u8], id: &str) -> Result<Vec<u8>, String> {
    if !still.starts_with(b"\xff\xd8") {
        let old = heic::exif(still).unwrap_or(&[0; 4]);
        let pos = item_offset(old).ok_or("Bad HEIF Exif offset")?;
        let mut item = old[..pos].to_vec();
        item.extend(
            with_id(old.get(pos..).filter(|b| !b.is_empty()), id)
                .ok_or("Bad HEIF Exif directory")?,
        );
        return heic::set_exif(still, &item);
    }
    let existing = exif_jpeg(still);
    let old = existing
        .as_ref()
        .and_then(|r| still.get(r.clone())?.get(10..));
    let tiff = with_id(old, id).ok_or("Bad JPEG Exif directory")?;
    let length =
        u16::try_from(8 + tiff.len()).map_err(|_| "Apple identifier exceeds JPEG APP1 capacity")?;
    let r = existing.unwrap_or_else(|| {
        let start = jpeg::segment(still, 0xe0, b"JFIF\0").map_or(2, |app| app.end);
        start..start
    });
    let mut buf = Vec::with_capacity(still.len() + tiff.len() + 10);
    buf.extend_from_slice(&still[..r.start]);
    buf.extend(b"\xff\xe1");
    buf.extend(length.to_be_bytes());
    buf.extend(b"Exif\0\0");
    buf.extend(tiff);
    buf.extend_from_slice(&still[r.end..]);
    jpeg::repair_mpf(still, &mut buf)?;
    Ok(buf)
}
