# EasyLink MotionPhoto

English · [简体中文](README.zh-CN.md)

A Rust library for identifying Motion Photos, extracting their video, and converting between single-file Motion Photos and paired Apple Live Photos. Runs locally without a platform SDK, media transcoder or network connection.

```sh
cargo run --locked --example motion -- inspect photo.jpg
cargo run --locked --example motion -- extract photo.jpg parts
cargo run --locked --example motion -- convert apple photo.jpg live
cargo run --locked --example motion -- pack google live/Photo.jpg live/Photo.mov new.jpg
```

Use new output paths. For a HEIC input, use `Photo.heic` in the last command. The example uses the `stream` API. Opened files are read with seeks and fixed-size copies, so the movie and still do not have to fit in memory. Byte-slice APIs remain available for in-memory use.

- **Android** — JPEG, HEIC and AVIF containers. Output profiles include Google/Pixel, Xiaomi, Samsung and vivo. OPPO/OnePlus and Huawei remain experimental. Honor uses Google Motion Photo for JPEGs, with Huawei available for older galleries.
- **Apple** — JPEG or HEIC plus a QuickTime movie. The two resources must share a content identifier. Missing identifiers can be created on explicit conversion. A conflicting pair is rejected.
- **HDR** — preserves supported gain-map data and existing compressed media. Unsupported codecs, edits and vendor-specific metadata may not survive or play on the destination. Keep originals.

## File API

```rust
use easylink_motionphoto::stream;
use std::fs::File;

fn export(input: &mut File, still: &mut File, movie: &mut File) -> Result<(), String> {
    let info = stream::inspect(input)?;
    info.motion.ok_or("No embedded movie")?;
    stream::pair(input, None, info.timestamp_us, still, movie)
}
```

`stream::preview` copies a video and `stream::extract` writes both original movie and cleaned still. For `stream::pack`, `stream::pair` and `stream::preview`, pass `Some(&mut video_file)` to select a separate movie or `None` to use the embedded one. Inputs must stay unchanged. Use distinct new outputs, remove partial files on error and flush or sync before publishing them. [File model and limits](DESIGN-ANDROID.md#file-model) covers metadata bounds and profile-specific constraints.

The format profiles describe file layouts. Device gallery recognition and playback depend on the OS and codecs. The EasyLink client handles photo library access and original-file transport separately.

[Android formats](DESIGN-ANDROID.md) · [Apple pairing](DESIGN-APPLE.md) · [Development and testing](VALIDATION.md) · [Apache-2.0](LICENSE)
