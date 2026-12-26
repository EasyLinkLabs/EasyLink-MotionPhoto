# EasyLink MotionPhoto

[English](README.md) · 简体中文

用 Rust 在本地识别实况照片、提取视频，在 Android 单文件实况和 Apple Live Photo 配对文件之间转换。无需联网，也无需安装手机厂商的 SDK。

```sh
cargo run --locked --example motion -- inspect photo.jpg
cargo run --locked --example motion -- extract photo.jpg parts
cargo run --locked --example motion -- convert apple photo.jpg live
cargo run --locked --example motion -- pack google live/Photo.jpg live/Photo.mov new.jpg
```

以上命令依次查看信息、拆分照片和视频、转换为 Apple 配对文件、重新生成 Android 实况。输出请指定新路径。HEIC 输入对应的配对照片名为 `Photo.heic`。示例使用 `stream` 接口，按需定位并分块复制媒体，无需把整张照片或完整视频读入内存。原有的字节切片接口继续保留。

- **Android** 支持 JPEG、HEIC 和 AVIF 容器。提供 Google/Pixel、小米、三星和 vivo 导出选项。OPPO、一加和华为提供实验性封装。荣耀的 JPEG 使用 Google 格式，旧机型可尝试华为格式。
- **Apple** 使用 JPEG 或 HEIC 搭配 MOV。显式转换时可补齐配对标识，已有标识互相冲突时会拒绝配对。
- **HDR** 保留已支持的增益图与原始压缩媒体，不做视频转码。转换可能影响厂商私有元数据，请保留原件。

## 文件接口

`stream::inspect` 检查已打开的文件，返回 64 位区间、格式、增益图和封面时间。`stream::preview` 只复制视频，`stream::extract` 拆分静态照片和原始视频。`stream::pack` 生成 Android 单文件，`stream::pair` 输出 Apple 照片与 MOV。视频参数传 `None` 使用内嵌影片，传 `Some(&mut video_file)` 使用独立文件。

处理期间请勿修改输入文件。调用方负责创建独立输出、失败清理和写盘。媒体数据用 128 KiB 缓冲区复制，单个元数据表上限为 32 MiB，XMP 解析上限为 4 MiB。三星 SEF 的部分长度及偏移只有 32 位，无法表示时会明确报错。

具体相册能否识别、播放取决于系统版本和编解码支持。相册授权和原件互传由 EasyLink 客户端处理。

[Android 格式](DESIGN-ANDROID.md) · [Apple 配对](DESIGN-APPLE.md) · [实现和验证范围](VALIDATION.md) · [Apache-2.0](LICENSE)
