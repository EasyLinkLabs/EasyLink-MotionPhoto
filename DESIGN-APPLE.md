# Apple still and movie pairing

The Rust API accepts an extracted JPEG or HEIC and a separate, self-contained movie. It reads active metadata by following container tables. Matching identifiers and an existing timed marker survive byte for byte. If one identifier is missing, the writer reuses the other. Conflicting identifiers are an error. New pairs use a shared random UUID.

## File layout

* The still carries ASCII tag 17 in the Apple MakerNote directory. Apple offsets start at the note signature. The enclosing EXIF directories use TIFF-relative offsets and may have a different byte order. New directories follow the original data, preserving existing offsets to thumbnails and other external values. A supported Apple MakerNote keeps its inline values and external data, including HDR fields. The writer moves its external offsets by the new directory entry size. A foreign MakerNote is superseded in the derived still. Its fields cease to be active. Keep the source for exact recovery. JPEG APP1 capacity is enforced and MPF sizes and offsets are repaired. HEIC uses the EXIF item, including its TIFF header offset.
* The movie uses the UTF-8 QuickTime key `com.apple.quicktime.content.identifier`. Its one-based key index selects the item in `ilst`. The writer extends the active `mdta` table without renumbering unrelated items. An obsolete `moov` inside padding or sample data is ignored.
* The timed `mebx` sample description names `com.apple.quicktime.still-image-time` with a signed byte type. A boxed sample with value −1 spans one tick. An optional empty edit positions it in the movie timeline. The sample presentation time determines the cover time. The reader checks that the sample belongs to an active media-data box and supports 32-bit and 64-bit offsets and edit lists. Existing markers are authoritative. New markers use the requested time rounded to the nearest movie tick, capped at the final tick, or the midpoint if unspecified.
* A new metadata track takes an unused track ID and references the first video track. The writer appends the sample and replacement `moov`. A leading old `moov` becomes equal-sized zeroed padding. A trailing old `moov` is removed. Original audio, video and auxiliary samples keep their absolute positions and timing. New output is branded QuickTime and may lose fast-start streaming.

## File-backed pairing

`stream::pair` accepts a separate movie or selects the embedded range.
The index and marker are read independently of the movie payload. A new
marker beyond 4 GiB uses `co64`. Existing sample positions stay relative to
the movie start. When converting a single file, the writer also retires
active motion declarations and repairs the MPF index after the combined
EXIF and XMP edits. The paired resources can be passed directly to
`stream::pack` for the reverse operation. A caller-supplied timestamp
overrides automatic selection when writing Android XMP.

## Scope and evidence

The implementation was written from scratch in Rust. The format references were Apple's [QuickTime File Format](https://developer.apple.com/documentation/quicktime-file-format), [metadata atoms and types](https://developer.apple.com/documentation/quicktime-file-format/metadata_atoms_and_types) and [content identifier key](https://developer.apple.com/documentation/avfoundation/avmetadatakey/quicktimemetadatakeycontentidentifier). Additional format facts came from independent binary inspection of sample media, including an older zero-time marker and a newer multi-key sample with an empty edit. No converter implementation or media fixture is bundled. Tests construct their own containers.

For independent validation, use ExifTool with `-ee -G1 -ContentIdentifier -StillImageTime` on both resources. Use ffprobe to compare source and output A/V packet hashes, offsets, presentation and decode times and durations, and to inspect the start time of the new metadata track. These checks cover structural interoperability. PhotoKit import and playback require validation on Apple hardware. The writer does not transcode unsupported codecs or synthesize stabilization, depth or other optional Apple camera metadata. Fragmented movies, ambiguous or unsupported item layouts and multi-sample marker tracks are outside its scope.
