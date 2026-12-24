# Android motion containers

## Design inputs

This Apache-2.0 implementation was written independently in Rust for EasyLink.
The design follows the public [Android Motion Photo 1.0 specification](https://developer.android.com/media/platform/motion-photo-format),
[Ultra HDR image format](https://developer.android.com/media/platform/hdr-image-format),
JPEG marker syntax, XMP/RDF namespaces, CIPA MPF, ISO Base Media File Format
and HEIF item storage conventions. Vendor-specific fields were inferred from
the bytes of raw camera and interoperability samples supplied separately.
No third-party converter source was consulted or incorporated during this
implementation. No sample files are distributed in the repository.

## Try the command-line example

Run these commands from the crate root. Output files and directories must
be new. The example opens output files with exclusive creation and never
edits the input resources.

```sh
cargo run --example motion -- inspect source.jpg
cargo run --example motion -- extract source.jpg extracted
cargo run --example motion -- pack google still.jpg clip.mp4 PhotoMP.jpg 1250000
cargo run --example motion -- convert samsung source.jpg converted
cargo run --example motion -- convert apple source.jpg apple-pair
cargo run --example motion -- pack google apple-pair/Photo.jpg apple-pair/Photo.mov RoundTripMP.jpg
```

The optional last argument to `pack` is the still presentation time in
microseconds. The CLI checks for a paired movie marker when that argument is
absent. The library uses the XMP value -1 when there is no timestamp.
`inspect` emits JSON. A null profile means no validated embedded movie was
found. `extract` writes a still and a movie with extensions selected from
their actual containers. `convert` writes into a new directory. For `pack`,
the output is a file for Android targets or a new directory for Apple.
Using a basename ending in `MP` helps Android gallery discovery.

## File model

* JPEG scanning skips length-prefixed marker bodies, embedded thumbnails
  and stuffed entropy bytes. Consecutive JPEG images, including a gain map,
  stay with the primary image. The writer updates the primary MPF size
  and secondary offsets after metadata edits.
* HEIC and AVIF use a final `mpvd` box. XMP and Exif are resolved by HEIF
  item IDs. If a metadata item needs more room, the writer appends an
  `mdat`. A growing item table can move to a new `meta` while the old box
  becomes `free`. Existing encoded-image offsets stay fixed.
* XMP parsing resolves namespace URIs, modern item lengths and legacy
  MicroVideo offsets. Explicitly disabled MotionPhoto metadata is honored.
  The writer replaces the motion properties and container directory while
  keeping unrelated XML and Extended XMP segments. A duplicated Exif
  tag 700 containing motion declarations is retired.
* A movie requires bounded ISO boxes, an `ftyp`, nonempty `mdat`, and a
  `moov` with a video handler. When present, video chunk offsets must point
  into media payloads. Empty sample tables in a nonfragmented movie are
  rejected. The parser checks container structure without decoding frames.
  A plausible header alone cannot establish a playable image/movie pair.
* The API borrows input bytes. `Motion.video` selects the movie without
  the surrounding compatibility records. `extract_still` also clears the
  active motion declarations. Camera debug padding and vendor footers are
  omitted from the clean still. Keep the original to retain every byte.

## Compatibility profiles

| Target | Written envelope |
| --- | --- |
| google | Motion Photo 1.0 XMP with a MIME-aware item directory |
| xiaomi | Modern XMP plus legacy MicroVideo fields |
| samsung | Samsung Extended Format directory and motion version record, with an HEIF reference in `sefd` or a JPEG data prefix |
| vivo | VCamera XMP and a sharing UUID when one is absent |
| oppo, oneplus | Shared OPlus owner, version, length and timestamp properties |
| huawei, honor | Experimental LIVE_ back-reference, millisecond marker and end record |

All targets retain the source video encoding, tracks and sample bytes.
A supplied vivo UUID stays in the movie. When the writer appends its own
sharing UUID, it records that decision in an EasyLink XMP property so the
extractor can distinguish it from an original sidecar record.
The returned profile identifies the observed envelope. In particular,
`microvideo` does not uniquely identify a manufacturer, and `oplus` covers
both OPPO and OnePlus. Older separate-file captures can be supplied to
`pack` as an explicit still/movie pair.

## Verification and limitations

`cargo test --test android` generates its own byte-level fixtures. Additional
local interoperability checks covered ten valid embedded movies, including
two Pixel captures, two Xiaomi generations, vivo, Huawei, OPlus and three
Samsung-envelope files across JPEG and HEIC. A shortened Samsung example
with out-of-range chunk offsets, a video-removed Pixel sample, ordinary
stills and standalone videos returned no embedded motion. External tools
were used for test diagnostics only. They are unnecessary at runtime.

Gallery recognition, playback and proprietary editing controls need real
device testing. Honor and OnePlus share related profiles without independent
device confirmation. AVIF has synthetic container coverage. Signed provenance
can become invalid after any metadata edit. Unsupported XML layouts, unknown
directory resources, oversized APP1 data and complex HEIF metadata extents
may fail conversion. An inferred camera footer cannot reproduce proprietary
capture telemetry. Movie-level checks cannot guarantee valid codecs, sync
or frame-level integrity. Operations hold complete resources in memory,
so callers should enforce a size limit appropriate for their platform.
