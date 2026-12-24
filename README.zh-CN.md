# EasyLink MotionPhoto

[English](README.md) · 简体中文

用 Rust 在本地识别实况照片、提取视频，在 Android 单文件实况和 Apple Live Photo 配对文件之间转换。无需联网，也无需安装手机厂商的 SDK。

```sh
cargo run --locked --example motion -- inspect photo.jpg
cargo run --locked --example motion -- extract photo.jpg parts
cargo run --locked --example motion -- convert apple photo.jpg live
cargo run --locked --example motion -- pack google live/Photo.jpg live/Photo.mov new.jpg
```

以上命令依次查看信息、拆分照片和视频、转换为 Apple 配对文件、重新生成 Android 实况。输出请指定新路径。HEIC 输入对应的配对照片名为 `Photo.heic`。示例会将整个文件读入内存，应用接入时需限制输入大小。

- **Android** 支持 JPEG、HEIC 和 AVIF 容器。提供 Google/Pixel、小米、三星和 vivo 导出选项。OPPO 与一加、华为与荣耀分别共用实验性封装。
- **Apple** 使用 JPEG 或 HEIC 搭配 MOV。显式转换时可补齐配对标识，已有标识互相冲突时会拒绝配对。
- **HDR** 保留已支持的增益图与原始压缩媒体，不做视频转码。转换可能影响厂商私有元数据，请保留原件。

具体相册能否识别、播放取决于系统版本和编解码支持。相册授权和原件互传由 EasyLink 客户端处理。

[Android 格式](DESIGN-ANDROID.md) · [Apple 配对](DESIGN-APPLE.md) · [实现和验证范围](VALIDATION.md) · [Apache-2.0](LICENSE)
