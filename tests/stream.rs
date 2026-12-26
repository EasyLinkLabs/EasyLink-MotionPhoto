// SPDX-License-Identifier: Apache-2.0
//! Seekable synthetic media. A sparse file can put a real co64 offset
//! beyond four GiB without requiring that much disk space or RAM.
mod common;
use common::{atom, heif};
use easylink_motionphoto::{apple, stream};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::PathBuf,
};

const JPEG: &[u8] = b"\xff\xd8\xff\xda\0\x02compressed\xff\0stuffed\xff\xd0restart\xff\xd9";
const PAYLOAD: &[u8] = b"opaque chunks including ftyp moov SEFH and \xff\xd9";
const LARGE: u64 = (1 << 32) + 200;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn file(&self, name: &str, bytes: &[u8]) -> File {
        let mut f = File::options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(self.0.join(name))
            .unwrap();
        f.write_all(bytes).unwrap();
        f
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn index(pos: u64) -> Vec<u8> {
    let mut mvhd = vec![0; 100];
    mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
    mvhd[16..20].copy_from_slice(&3000u32.to_be_bytes());
    let mut tkhd = [0; 84];
    tkhd[15] = 1;
    let co64 = atom(
        b"co64",
        &[&[0, 0, 0, 0, 0, 0, 0, 1][..], &pos.to_be_bytes()].concat(),
    );
    let minf = atom(b"minf", &atom(b"stbl", &co64));
    let hdlr = atom(b"hdlr", b"\0\0\0\0\0\0\0\0vide");
    let mdia = atom(b"mdia", &[hdlr, minf].concat());
    let trak = atom(b"trak", &[atom(b"tkhd", &tkhd), mdia].concat());
    atom(b"moov", &[atom(b"mvhd", &mvhd), trak].concat())
}

fn movie(f: &mut File, fast: bool, gap: u64) -> u64 {
    let ftyp = atom(b"ftyp", b"isom\0\0\0\0mp42");
    let pos = ftyp.len() as u64 + 16 + gap + if fast { index(0).len() as u64 } else { 0 };
    f.write_all(&ftyp).unwrap();
    if fast {
        f.write_all(&index(pos)).unwrap();
    }
    f.write_all(b"\0\0\0\x01mdat").unwrap();
    f.write_all(&(16 + gap + PAYLOAD.len() as u64).to_be_bytes())
        .unwrap();
    f.seek_relative(gap as i64).unwrap();
    f.write_all(PAYLOAD).unwrap();
    if !fast {
        f.write_all(&index(pos)).unwrap();
    }
    pos
}

fn payload_at(f: &mut File, offset: u64) {
    f.seek(SeekFrom::Start(offset)).unwrap();
    let mut bytes = vec![0; PAYLOAD.len()];
    f.read_exact(&mut bytes).unwrap();
    assert_eq!(bytes, PAYLOAD);
}

#[test]
fn all_profiles_extract_preview_and_repack() {
    let tmp = Temp::new();
    let mut mp4 = tmp.file("mp4", &[]);
    movie(&mut mp4, false, 0);
    let original = fs::read(tmp.0.join("mp4")).unwrap();
    for (name, image) in [
        ("jpg", JPEG.to_vec()),
        ("heic", heif(b"heic")),
        ("avif", heif(b"avif")),
    ] {
        let mut still = tmp.file(name, &image);
        for target in [
            "google", "xiaomi", "samsung", "oppo", "oneplus", "vivo", "huawei", "honor",
        ] {
            let mut bytes = Vec::new();
            stream::pack(&mut still, Some(&mut mp4), Some(765432), target, &mut bytes).unwrap();
            let mut packed = tmp.file(&format!("{name}-{target}"), &bytes);
            let info = stream::inspect(&mut packed).unwrap();
            let memory = easylink_motionphoto::inspect(&bytes).unwrap();
            assert_eq!(info.still_extension, Some(name));
            assert_eq!(info.timestamp_us, Some(765432));
            let m = info.motion.unwrap();
            assert_eq!(m.format, memory.format);
            assert!(m.direct_targets.contains(&target), "{name} {target} {m:?}");
            assert_eq!(m.video, memory.video.start as u64..memory.video.end as u64);
            let (mut photo, mut video) = (Vec::new(), Vec::new());
            stream::extract(&mut packed, &mut photo, &mut video).unwrap();
            assert_eq!(video, original);
            assert!(easylink_motionphoto::inspect(&photo).is_none());
            assert!(!photo.windows(15).any(|v| v == b"MotionPhoto=\"1\""));
            video.clear();
            stream::preview(&mut packed, None, &mut video).unwrap();
            assert_eq!(video, original);
            bytes.clear();
            stream::pack(&mut packed, None, None, "google", &mut bytes).unwrap();
            let converted = easylink_motionphoto::inspect(&bytes).unwrap();
            assert_eq!(&bytes[converted.video], original);
            assert_eq!(converted.timestamp_us, Some(765432));
        }
    }
}

// Write zero-filled blocks as holes while checking that large media writes
// are chunked. The end of the test movie is always populated.
struct Sparse(File);
impl Write for Sparse {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        static ZERO: [u8; 128 * 1024] = [0; 128 * 1024];
        assert!(bytes.len() <= ZERO.len());
        if bytes.len() == ZERO.len() && bytes == ZERO {
            self.0.seek_relative(bytes.len() as i64)?;
        } else {
            self.0.write_all(bytes)?;
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn roundtrip(image: &[u8], fast: bool, gap: u64) {
    let tmp = Temp::new();
    let mut still = tmp.file("still", image);
    let mut movie_file = tmp.file("movie", &[]);
    let pos = movie(&mut movie_file, fast, gap);
    let mut packed = Sparse(tmp.file("packed", &[]));
    stream::pack(
        &mut still,
        Some(&mut movie_file),
        Some(1234000),
        "google",
        &mut packed,
    )
    .unwrap();
    let mut packed = packed.0;
    let embedded = stream::inspect(&mut packed).unwrap().motion.unwrap();
    if gap > LARGE - 1 && !image.starts_with(b"\xff") {
        assert_eq!(embedded.video.start - embedded.still_end, 16);
    }
    payload_at(&mut packed, embedded.video.start + pos);
    let mut photo = tmp.file("photo", &[]);
    let mut mov = Sparse(tmp.file("mov", &[]));
    stream::pair(&mut packed, None, None, &mut photo, &mut mov).unwrap();
    let mut mov = mov.0;
    let marker = stream::inspect(&mut mov).unwrap();
    let info = stream::inspect(&mut photo).unwrap();
    assert!(info.identifier.is_some());
    assert_eq!(info.identifier, marker.identifier);
    assert_eq!(marker.timestamp_us, Some(1234000));
    assert_eq!(marker.video_mime, Some("video/quicktime"));
    payload_at(&mut mov, pos);
    let mut reverse = Sparse(tmp.file("reverse", &[]));
    stream::pack(&mut photo, Some(&mut mov), None, "oppo", &mut reverse).unwrap();
    let back = stream::inspect(&mut reverse.0).unwrap().motion.unwrap();
    assert_eq!(back.timestamp_us, marker.timestamp_us);
    assert_eq!(back.format, "oplus");
    payload_at(&mut reverse.0, back.video.start + pos);
    let mut recovered = Sparse(tmp.file("recovered", &[]));
    stream::extract(&mut reverse.0, &mut io::sink(), &mut recovered).unwrap();
    payload_at(&mut recovered.0, pos);
    assert_eq!(stream::inspect(&mut recovered.0).unwrap(), marker);
    if gap == 0 {
        let source = fs::read(tmp.0.join("movie")).unwrap();
        let original = fs::read(tmp.0.join("mov")).unwrap();
        assert_eq!(apple::timestamp_us(&original), marker.timestamp_us);
        assert_eq!(apple::identifier(&original), marker.identifier);
        assert_eq!(fs::read(tmp.0.join("recovered")).unwrap(), original);
        let mut paired = Vec::new();
        stream::pair(
            &mut photo,
            Some(&mut movie_file),
            Some(1234000),
            &mut io::sink(),
            &mut paired,
        )
        .unwrap();
        assert_eq!(paired, original);
        let image = fs::read(tmp.0.join("photo")).unwrap();
        assert_eq!(
            apple::pair(&image, &source, Some(1234000)).unwrap().1,
            original
        );
    }
}

#[test]
fn fast_start_and_trailing_indexes_keep_original_media_positions() {
    for fast in [false, true] {
        roundtrip(JPEG, fast, 0);
        roundtrip(&heif(b"heic"), fast, 0);
    }
    roundtrip(&heif(b"heic"), false, 4 * 1024 * 1024);
}

#[cfg(unix)]
#[test]
fn sparse_embedded_and_standalone_movies_above_four_gib() {
    let tmp = Temp::new();
    let mut input = tmp.file("embedded", JPEG);
    movie(&mut input, false, LARGE);
    let motion = stream::inspect(&mut input).unwrap().motion.unwrap();
    assert_eq!(motion.video.start, JPEG.len() as u64);
    assert_eq!(motion.video.end, input.metadata().unwrap().len());
    let mut clip = tmp.file("video", &[]);
    movie(&mut clip, true, LARGE);
    assert_eq!(
        stream::inspect(&mut clip).unwrap().video_mime,
        Some("video/mp4")
    );
    let mut still = tmp.file("still", JPEG);
    assert!(stream::pack(
        &mut still,
        Some(&mut clip),
        None,
        "samsung",
        &mut io::sink()
    )
    .unwrap_err()
    .contains("32-bit"));
    input.set_len(motion.video.end - 1).unwrap();
    assert!(stream::inspect(&mut input).unwrap().motion.is_none());
}

#[cfg(unix)]
#[test]
#[ignore = "streams 32 GiB of synthetic samples through sparse temporary files"]
fn full_large_file_roundtrip() {
    roundtrip(&heif(b"heic"), false, LARGE);
    roundtrip(JPEG, true, LARGE);
}

#[test]
fn malformed_or_truncated_input_and_failing_output_are_errors() {
    struct Truncate(File);
    impl Write for Truncate {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0.set_len(0)?;
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let tmp = Temp::new();
    let mut input = tmp.file("embedded", JPEG);
    movie(&mut input, false, 1024 * 1024);
    let mut out = &mut [0; 50][..];
    assert!(stream::preview(&mut input, None, &mut out).is_err());
    let mut mutating = Truncate(input.try_clone().unwrap());
    assert!(stream::preview(&mut input, None, &mut mutating).is_err());
    let mut bad = tmp.file("broken", &JPEG[..JPEG.len() - 1]);
    assert!(stream::inspect(&mut bad).unwrap().still_extension.is_none());
    assert!(stream::extract(&mut bad, &mut io::sink(), &mut io::sink()).is_err());
}

#[test]
fn compact_live_trailer_uses_boundaries_and_optional_milliseconds() {
    let tmp = Temp::new();
    let mut file = tmp.file("movie", &[]);
    movie(&mut file, false, 0);
    let clip = fs::read(tmp.0.join("movie")).unwrap();
    for (key, padding, expected) in [
        ("0:1299", b' ', Some(1299000)),
        ("0:123", 0, Some(123000)),
        ("0:-1", 0, None),
    ] {
        let mut bytes = JPEG.to_vec();
        bytes.extend(b"camera padding");
        let start = bytes.len();
        bytes.extend(&clip);
        let mut time = key.as_bytes().to_vec();
        time.resize(20, padding);
        let mut back = format!("LIVE_{}", clip.len()).into_bytes();
        back.resize(20, padding);
        bytes.extend(time);
        bytes.extend(back);
        let mut input = tmp.file(&format!("live-{padding}-{expected:?}"), &bytes);
        let m = stream::inspect(&mut input).unwrap().motion.unwrap();
        assert_eq!(m.format, "huawei");
        assert_eq!(m.timestamp_us, expected);
        assert_eq!(m.video, start as u64..(start + clip.len()) as u64);
        assert_eq!(
            easylink_motionphoto::inspect(&bytes).unwrap().timestamp_us,
            expected
        );
        let mut output = Vec::new();
        stream::pack(&mut input, None, None, "honor", &mut output).unwrap();
        let m = easylink_motionphoto::inspect(&output).unwrap();
        assert_eq!(m.timestamp_us, expected);
        assert_eq!(&output[m.video], clip);
    }
}

#[test]
fn oplus_split_properties_and_aliased_prefix_keep_the_primary_time() {
    let tmp = Temp::new();
    let mut file = tmp.file("movie", &[]);
    movie(&mut file, true, 0);
    let clip = fs::read(tmp.0.join("movie")).unwrap();
    for target in ["oppo", "oneplus"] {
        let xml = format!(
            r##"<r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns:o="http://ns.oplus.com/photos/1.0/camera/" xmlns:g="http://ns.google.com/photos/1.0/camera/">
          <r:Description><o:VideoLength>{}</o:VideoLength></r:Description>
          <r:Description o:MotionPhotoPrimaryPresentationTimestampUs="1234567"/>
          <r:Description o:MotionPhotoOwner="oplus"/>
          <r:Description g:MotionPhoto="1" g:MotionPhotoPresentationTimestampUs="-1"/>
        </r:RDF>"##,
            clip.len()
        );
        let xmp = [b"http://ns.adobe.com/xap/1.0/\0".as_slice(), xml.as_bytes()].concat();
        let mut bytes = b"\xff\xd8\xff\xe1".to_vec();
        bytes.extend(((xmp.len() + 2) as u16).to_be_bytes());
        bytes.extend(xmp);
        bytes.extend(&JPEG[2..]);
        bytes.extend(b"padding");
        bytes.extend(&clip);
        let mut input = tmp.file(target, &bytes);
        let m = stream::inspect(&mut input).unwrap().motion.unwrap();
        assert_eq!(m.format, "oplus");
        assert_eq!(m.timestamp_us, Some(1234567));
        assert_eq!(
            easylink_motionphoto::inspect(&bytes).unwrap().timestamp_us,
            m.timestamp_us
        );
        let mut output = Vec::new();
        stream::pack(&mut input, None, None, target, &mut output).unwrap();
        let converted = easylink_motionphoto::inspect(&output).unwrap();
        assert_eq!(converted.timestamp_us, m.timestamp_us);
        assert_eq!(&output[converted.video], clip);
    }
}

#[test]
fn apple_hdr_secondary_and_mpf_survive_two_metadata_edits() {
    let tmp = Temp::new();
    let mut clip = tmp.file("movie", &[]);
    movie(&mut clip, false, 0);
    let mut gain = b"\xff\xd8\xff\xe1".to_vec();
    let marker = b"http://ns.apple.com/HDRGainMap/1.0/";
    gain.extend(((marker.len() + 2) as u16).to_be_bytes());
    gain.extend(marker);
    gain.extend(&JPEG[2..]);
    let mut index = b"MM\0*\0\0\0\x08\0\x01\xb0\x02\0\x07\0\0\0\x20\0\0\0\x1a\0\0\0\0".to_vec();
    index.extend([0; 32]);
    let mut image = b"\xff\xd8\xff\xe2".to_vec();
    image.extend(((index.len() + 6) as u16).to_be_bytes());
    image.extend(b"MPF\0");
    let primary = (image.len() + index.len() + JPEG.len() - 2) as u32;
    index[30..34].copy_from_slice(&primary.to_be_bytes());
    index[46..50].copy_from_slice(&(gain.len() as u32).to_be_bytes());
    index[50..54].copy_from_slice(&(primary - 10).to_be_bytes());
    image.extend(index);
    image.extend(&JPEG[2..]);
    image.extend(&gain);
    let mut still = tmp.file("still", &image);
    let mut packed = tmp.file("packed", &[]);
    stream::pack(&mut still, Some(&mut clip), None, "samsung", &mut packed).unwrap();
    assert!(stream::inspect(&mut packed).unwrap().gain_map);
    let mut photo = Vec::new();
    stream::pair(&mut packed, None, None, &mut photo, &mut io::sink()).unwrap();
    let base = memchr::memmem::find(&photo, b"MPF\0").unwrap() + 4;
    let number =
        |pos| u32::from_be_bytes(photo[base + pos..base + pos + 4].try_into().unwrap()) as usize;
    assert_eq!(number(30), base + number(50));
    assert_eq!(&photo[number(30)..], gain);
    assert!(easylink_motionphoto::has_gain_map(&photo));
    assert!(apple::identifier(&photo).is_some());
}

#[test]
fn v3_live_tail_counts_the_size_word_and_supports_older_outputs() {
    let tmp = Temp::new();
    let mut file = tmp.file("movie", &[]);
    movie(&mut file, true, 0);
    let original = fs::read(tmp.0.join("movie")).unwrap();
    let mut still = tmp.file("still", JPEG);
    let mut packed = Vec::new();
    stream::pack(
        &mut still,
        Some(&mut file),
        Some(777000),
        "huawei",
        &mut packed,
    )
    .unwrap();
    let word = packed.len() - 64;
    assert_eq!(&packed[word..word + 4], &13u32.to_be_bytes());
    for count in [13, 9] {
        packed[word..word + 4].copy_from_slice(&u32::to_be_bytes(count));
        let mut input = tmp.file(&format!("v3-{count}"), &packed);
        let m = stream::inspect(&mut input).unwrap().motion.unwrap();
        assert_eq!(m.video.end, word as u64 - 9);
        assert_eq!(m.timestamp_us, Some(777000));
        assert_eq!(
            &packed[easylink_motionphoto::inspect(&packed).unwrap().video],
            original
        );
    }
    // Extra camera telemetry precedes the nine-byte terminator.
    let mut raw = JPEG.to_vec();
    raw.extend(&original);
    raw.extend(b"\0\0\0\x0c\x06\0\0\0data");
    raw.extend(&packed[word - 9..word]);
    raw.extend(25u32.to_be_bytes());
    raw.extend(b"v3_f31_c            0:1299              ");
    raw.extend(format!("{:<20}", format!("LIVE_{}", original.len() + 45)).as_bytes());
    let mut input = tmp.file("camera", &raw);
    let m = stream::inspect(&mut input).unwrap().motion.unwrap();
    assert_eq!(m.timestamp_us, Some(1299000));
    assert_eq!(m.video.end, (JPEG.len() + original.len()) as u64);
}

#[cfg(unix)]
#[test]
#[ignore = "streams a sparse 4 GiB HEIC"]
fn large_still_widens_item_bases_without_moving_existing_samples() {
    let tmp = Temp::new();
    let mut still = tmp.file("still", &heif(b"heic"));
    still.write_all(b"\0\0\0\x01free").unwrap();
    still.write_all(&LARGE.to_be_bytes()).unwrap();
    still.seek_relative(LARGE as i64 - 17).unwrap();
    still.write_all(&[0]).unwrap();
    let mut clip = tmp.file("movie", &[]);
    movie(&mut clip, false, 0);
    let mut packed = Sparse(tmp.file("packed", &[]));
    stream::pack(
        &mut still,
        Some(&mut clip),
        Some(999000),
        "google",
        &mut packed,
    )
    .unwrap();
    let m = stream::inspect(&mut packed.0).unwrap().motion.unwrap();
    assert!(m.still_end > LARGE);
    assert_eq!(m.timestamp_us, Some(999000));
    packed.0.seek(SeekFrom::Start(28)).unwrap();
    let mut payload = [0; 5];
    packed.0.read_exact(&mut payload).unwrap();
    assert_eq!(&payload, b"image");
}

#[test]
fn cross_brand_exports_preserve_clip_and_can_be_saved_without_another_rewrite() {
    let tmp = Temp::new();
    let mut clip = tmp.file("source.mov", &[]);
    movie(&mut clip, false, 0);
    let original = fs::read(tmp.0.join("source.mov")).unwrap();
    let mut still = tmp.file("image.jpg", JPEG);
    let targets = [
        "google", "samsung", "vivo", "xiaomi", "oppo", "oneplus", "honor", "huawei",
    ];
    for source in targets {
        let mut bytes = Vec::new();
        stream::pack(
            &mut still,
            Some(&mut clip),
            Some(120000),
            source,
            &mut bytes,
        )
        .unwrap();
        let mut photo = tmp.file(source, &bytes);
        for target in targets {
            let mut converted = Vec::new();
            stream::pack(&mut photo, None, None, target, &mut converted).unwrap();
            let mut file = tmp.file(&format!("{source}-{target}"), &converted);
            let info = stream::inspect(&mut file).unwrap();
            let m = info.motion.unwrap();
            assert!(m.direct_targets.contains(&target), "{source} to {target}");
            assert_eq!(m.timestamp_us, Some(120000));
            assert_eq!(
                &converted[m.video.start as usize..m.video.end as usize],
                original
            );
        }
    }
}

#[test]
fn recovered_movie_without_correct_vendor_offset_requires_repair() {
    let tmp = Temp::new();
    let mut clip = tmp.file("clip", &[]);
    movie(&mut clip, false, 0);
    let mut image = tmp.file("plain", JPEG);
    for (target, key) in [
        ("vivo", "MicroVideoOffset"),
        ("xiaomi", "MicroVideoOffset"),
        ("oppo", "VideoLength"),
        ("samsung", "SEFT"),
    ] {
        let mut bytes = Vec::new();
        stream::pack(&mut image, Some(&mut clip), Some(3000), target, &mut bytes).unwrap();
        let pos = memchr::memmem::find(&bytes, key.as_bytes()).unwrap();
        if target == "samsung" {
            // Break the SEF table's back-reference, leaving the movie intact.
            bytes[pos - 24] ^= 1;
        } else {
            bytes[pos + key.len() + 2] = b'0';
        }
        let mut file = tmp.file(target, &bytes);
        let m = stream::inspect(&mut file).unwrap().motion.unwrap();
        assert!(!m.direct_targets.contains(&target));
        let mut fixed = Vec::new();
        stream::pack(&mut file, None, None, target, &mut fixed).unwrap();
        let mut repaired = tmp.file(&format!("{target}-fixed"), &fixed);
        let m = stream::inspect(&mut repaired).unwrap().motion.unwrap();
        assert!(m.direct_targets.contains(&target));
    }
}
