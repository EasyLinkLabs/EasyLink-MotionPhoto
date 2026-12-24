// SPDX-License-Identifier: Apache-2.0
//! Structural test data assembled here, with no camera files in the repository.
use easylink_motionphoto::{
    extract_still, has_gain_map, inspect, pack, still_extension, video_mime,
};

fn atom(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let size = ((body.len() + 8) as u32).to_be_bytes();
    [size.as_slice(), tag, body].concat()
}

fn movie(handler: &[u8; 4]) -> Vec<u8> {
    let hdlr = atom(b"hdlr", &[&[0u8; 8][..], handler].concat());
    let trak = atom(b"trak", &atom(b"mdia", &hdlr));
    [
        atom(b"ftyp", b"isom\0\0\0\0mp42"),
        atom(b"moov", &trak),
        atom(b"mdat", b"sample with ftyp and moov and SEFH inside"),
    ]
    .concat()
}

fn app(tag: u8, body: &[u8]) -> Vec<u8> {
    [
        &[0xff, tag][..],
        &((body.len() + 2) as u16).to_be_bytes(),
        body,
    ]
    .concat()
}

fn jpeg(segments: &[u8]) -> Vec<u8> {
    [
        b"\xff\xd8".as_slice(),
        segments,
        b"\xff\xda\0\x08\x01\x01\0\0?\0\x56\xff\0\x7f\xff\xd9",
    ]
    .concat()
}

fn heif(brand: &[u8; 4]) -> Vec<u8> {
    let ftyp = atom(b"ftyp", &[brand.as_slice(), b"\0\0\0\0mif1"].concat());
    let mdat = atom(b"mdat", b"image");
    let mut loc = vec![0, 0, 0, 0, 0x44, 0, 0, 1, 0, 1, 0, 0, 0, 1];
    loc.extend_from_slice(&((ftyp.len() + 8) as u32).to_be_bytes());
    loc.extend_from_slice(&5u32.to_be_bytes());
    let entry = atom(b"infe", b"\x02\0\0\0\0\x01\0\0hvc1\0");
    let iinf = atom(b"iinf", &[b"\0\0\0\0\0\x01".as_slice(), &entry].concat());
    let pitm = atom(b"pitm", b"\0\0\0\0\0\x01");
    let meta = atom(
        b"meta",
        &[vec![0; 4], pitm, iinf, atom(b"iloc", &loc)].concat(),
    );
    [ftyp, mdat, meta].concat()
}

fn contains(data: &[u8], needle: &str) -> bool {
    memchr::memmem::find(data, needle.as_bytes()).is_some()
}

#[test]
fn round_trip_all_envelopes_and_still_types() {
    let mp4 = movie(b"vide");
    let cases = [
        ("google", "google"),
        ("xiaomi", "microvideo"),
        ("samsung", "samsung"),
        ("vivo", "vivo"),
        ("oppo", "oplus"),
        ("oneplus", "oplus"),
        ("huawei", "huawei"),
        ("honor", "huawei"),
    ];
    for (still, ext) in [
        (jpeg(&[]), "jpg"),
        (heif(b"heic"), "heic"),
        (heif(b"avif"), "avif"),
    ] {
        for (target, expected) in cases {
            let bytes = pack(&still, &mp4, Some(432123), target).unwrap();
            let m = inspect(&bytes).unwrap();
            assert_eq!(m.format, expected);
            assert_eq!(still_extension(&bytes), Some(ext));
            assert_eq!(m.timestamp_us, Some(432123));
            assert_eq!(&bytes[m.video.clone()], mp4);
            assert!(contains(&bytes, "MotionPhoto=\"1\""));
            if ext != "jpg" {
                assert_eq!(&bytes[m.still_end + 4..m.video.start], b"mpvd");
                assert!(contains(&bytes, "Item:Padding=\"8\""));
            }
            let extracted = extract_still(&bytes, &m).unwrap();
            assert!(inspect(&extracted).is_none());
            assert!(!contains(&extracted, "MotionPhoto=\"1\""));
            assert!(!contains(&extracted, "MicroVideo"));
            assert_eq!(still_extension(&extracted), Some(ext));
        }
    }
}

#[test]
fn legacy_namespace_alias_and_disabled_flag() {
    let video = movie(b"vide");
    let legacy = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><r:RDF xmlns:r="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
      <r:Description xmlns:c="http://ns.google.com/photos/1.0/camera/" xmlns:u="urn:private" u:Note="retain me" c:MicroVideo="1" c:MicroVideoOffset="{}"><c:MicroVideoPresentationTimestampUs>345</c:MicroVideoPresentationTimestampUs></r:Description></r:RDF></x:xmpmeta>"#,
        video.len()
    );
    let resource = |packet: &str| {
        let xmp = [
            b"http://ns.adobe.com/xap/1.0/\0".as_slice(),
            packet.as_bytes(),
        ]
        .concat();
        [jpeg(&app(0xe1, &xmp)), video.clone()].concat()
    };
    let bytes = resource(&legacy);
    let m = inspect(&bytes).unwrap();
    assert_eq!(m.timestamp_us, Some(345));
    let still = extract_still(&bytes, &m).unwrap();
    assert!(contains(&still, "retain me"));
    assert!(!contains(&still, "MicroVideo"));
    let disabled = legacy.replace("c:MicroVideo=", "c:MotionPhoto=\"0\" c:MicroVideo=");
    assert!(inspect(&resource(&disabled)).is_none());
}

#[test]
fn strip_works_across_profiles_without_appending_another_movie() {
    let mp4 = movie(b"vide");
    let mut mov = mp4.clone();
    mov[8..12].copy_from_slice(b"qt  ");
    assert_eq!(video_mime(&mov), Some("video/quicktime"));
    let s = pack(&jpeg(&[]), &mp4, None, "xiaomi").unwrap();
    let g = pack(&s, &mov, None, "google").unwrap();
    let m = inspect(&g).unwrap();
    assert_eq!(m.timestamp_us, None);
    assert_eq!(&g[m.video], mov);
    assert!(!contains(&g, "MicroVideo"));
    assert!(!contains(&g, "ftypisom"));
    assert!(contains(&g, "video/quicktime"));
    assert_eq!(
        memchr::memmem::find_iter(&g, b"MotionPhoto=\"1\"").count(),
        1
    );
}

#[test]
fn stale_xmp_audio_only_and_partial_boxes_are_not_motion() {
    let mp4 = movie(b"vide");
    let plain = jpeg(&app(0xe1, b"Exif\0\0thumbnail\xff\xd9 thumbnail ftyp"));
    let valid = pack(&plain, &mp4, Some(0), "google").unwrap();
    let m = inspect(&valid).unwrap();
    for n in 0..valid.len() {
        assert!(inspect(&valid[..n]).is_none(), "truncation at {n}");
    }
    let audio = movie(b"soun");
    assert!(pack(&plain, &audio, None, "google").is_err());
    assert!(inspect(&[plain.clone(), audio].concat()).is_none());
    assert!(pack(&plain, &mp4, None, "invalid").is_err());
    assert!(pack(&plain, &mp4, Some(u64::MAX), "google").is_err());
    assert!(pack(&plain[..7], &mp4, None, "google").is_err());
    assert!(inspect(&mp4).is_none());
    let mut bad = m;
    bad.still_end = usize::MAX;
    assert!(extract_still(&valid, &bad).is_err());
}

#[test]
fn mpf_gain_map_offsets_survive_metadata_growth() {
    let gain = jpeg(&app(0xe2, b"urn:iso:std:iso:ts:21496:-1\0"));
    let mut tiff = b"MM\0*\0\0\0\x08\0\x01\xb0\x02\0\x07\0\0\0\x20\0\0\0\x1a\0\0\0\0".to_vec();
    tiff.extend_from_slice(&[0; 32]);
    let wrap = |index: &[u8]| jpeg(&app(0xe2, &[b"MPF\0".as_slice(), index].concat()));
    let primary = wrap(&tiff).len() as u32;
    tiff[30..34].copy_from_slice(&primary.to_be_bytes());
    tiff[46..50].copy_from_slice(&(gain.len() as u32).to_be_bytes());
    tiff[50..54].copy_from_slice(&(primary - 10).to_be_bytes());
    let original = [wrap(&tiff), gain.clone()].concat();
    let bytes = pack(&original, &movie(b"vide"), Some(1234), "google").unwrap();
    let m = inspect(&bytes).unwrap();
    let still = extract_still(&bytes, &m).unwrap();
    for image in [&bytes, &still] {
        let base = memchr::memmem::find(image, b"MPF\0").unwrap() + 4;
        let read = |off| {
            u32::from_be_bytes(image[base + off..base + off + 4].try_into().unwrap()) as usize
        };
        let start = base + read(50);
        assert_eq!(start, read(30));
        assert_eq!(&image[start..start + gain.len()], gain);
        assert!(has_gain_map(image));
        assert!(contains(image, "GainMap"));
    }
}

#[test]
fn vendor_directories_and_bounded_extended_atom() {
    let movie = movie(b"vide");
    let still = jpeg(&[]);
    let mut large = movie[..movie.len() - 49].to_vec();
    let tail = &movie[movie.len() - 49..];
    large.extend_from_slice(b"\0\0\0\x01mdat");
    large.extend_from_slice(&57u64.to_be_bytes());
    large.extend_from_slice(&tail[8..]);
    assert_eq!(video_mime(&large), Some("video/mp4"));
    let samsung = pack(&still, &large, None, "samsung").unwrap();
    assert!(samsung.ends_with(b"SEFT"));
    let m = inspect(&samsung).unwrap();
    assert_eq!(&samsung[m.video], large);
    let oppo = pack(&still, &movie, None, "oneplus").unwrap();
    assert!(contains(&oppo, "OpCamera:OLivePhotoVersion=\"2\""));
    let vivo = pack(&still, &movie, None, "vivo").unwrap();
    assert!(contains(&vivo, "uuidvivoMediaExtInfo"));
    let huawei = pack(&still, &movie, None, "honor").unwrap();
    assert!(huawei[huawei.len() - 20..].starts_with(b"LIVE_"));
}

#[test]
fn reject_missing_video_chunks_even_with_a_complete_moov() {
    let mut clip = atom(b"ftyp", b"isom\0\0\0\0mp42");
    clip.extend(atom(b"mdat", b"data"));
    let mut stco = vec![0, 0, 0, 0, 0, 0, 0, 2];
    stco.extend_from_slice(&28u32.to_be_bytes());
    stco.extend_from_slice(&29u32.to_be_bytes());
    let minf = atom(b"minf", &atom(b"stbl", &atom(b"stco", &stco)));
    let hdlr = atom(b"hdlr", b"\0\0\0\0\0\0\0\0vide");
    let mdia = atom(b"mdia", &[hdlr, minf].concat());
    clip.extend(atom(b"moov", &atom(b"trak", &mdia)));
    assert_eq!(video_mime(&clip), Some("video/mp4"));
    let n = clip.len();
    clip[n - 4..].copy_from_slice(&900_000u32.to_be_bytes());
    assert_eq!(video_mime(&clip), None);
    assert!(inspect(&[jpeg(&[]), clip].concat()).is_none());
}

#[test]
fn repeated_same_target_pack_is_stable() {
    let mp4 = movie(b"vide");
    let first = pack(&jpeg(&[]), &mp4, Some(42), "google").unwrap();
    let mut latest = first.clone();
    for _ in 0..16 {
        latest = pack(&latest, &mp4, Some(42), "google").unwrap();
    }
    assert_eq!(first, latest);
}

#[test]
fn existing_vivo_uuid_is_part_of_the_supplied_movie() {
    let still = jpeg(&[]);
    let clip = movie(b"vide");
    let vivo = pack(&still, &clip, Some(0), "vivo").unwrap();
    let m = inspect(&vivo).unwrap();
    // Exercise an existing sharing UUID byte-identical to the one our
    // writer appends. The source sidecar must be recovered in full.
    let sidecar = &vivo[m.video.start..];
    assert!(sidecar.len() > clip.len());
    for target in ["google", "vivo", "xiaomi", "oppo", "samsung", "huawei"] {
        let packed = pack(&still, sidecar, None, target).unwrap();
        let motion = inspect(&packed).unwrap();
        if target == "google" {
            assert_eq!(motion.format, "google");
        }
        assert_eq!(&packed[motion.video], sidecar);
    }
}
