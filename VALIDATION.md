# Provenance and verification

The format implementation was written separately from the earlier converter survey. Two fresh implementation sessions received the functional requirements, a Rust interface, links to public format documentation and binary media examples. They had no inherited survey conversation or reference converter code in their instructions. They implemented the Android and Apple formats separately and shared this project's own container primitives. The integration session handled the app adapter, repository setup and independent verification.

The sessions shared a development machine. This describes process separation, without a claim of legal certification or OS sandbox isolation. Third-party converter sources and media samples are excluded from the distribution. Dependencies have their own licenses.

## Reproduce the checks

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
```

Tests use generated containers. For real photos, record the input hash, inspect, extract, convert to each target and inspect again. Compare the movie bytes for Android repacking. For Apple, check the paired identifier, timed marker and compressed audio/video packet hashes. Check the gain map separately on HDR samples. Test a JPEG without a movie, wrong identifiers, unsupported codecs, truncated input, and destination name collisions.

Media-only test references include [AndroidX Media](https://github.com/androidx/media/tree/c2ad13e8f34b72c4b4bf63bfa0af811e0f129e14/libraries/test_data/src/test/assets/media/jpeg), [MotionSwap camera samples](https://github.com/Shiniese/MotionSwap/tree/7dc288de159d3e1d642fcddbda87a038ff6869ce/samples), [HEIC and MOV samples](https://github.com/RhetTbull/makelive/tree/40abfa4a5bc458609ddb9087d3a2743a826103a4/tests) and [JPEG and MOV samples](https://github.com/LimitPoint/LivePhoto/tree/0263052d14e2fc8399b9f6d0ef73e31054ae9427/Sample%20Code/Live%20Photos).

## Hardware acceptance

Verify each phone and gallery version independently. Capture and send an original, confirm complete playback and sound, export a copy, then reimport it and check the cover frame and HDR appearance. On Apple devices, confirm that Photos shows one Live Photo, plays motion, exports both original resources and handles denied permissions and iCloud-only media. On Windows, verify that two files keep the same stem on collisions and that the selected system player supports the codec. A successful container round trip alone cannot certify these behaviors.
