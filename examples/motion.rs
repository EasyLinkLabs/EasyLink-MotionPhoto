// SPDX-License-Identifier: Apache-2.0
//! Standalone command-line example. Outputs are opened exclusively.
use easylink_motionphoto::{
    apple, extract_still, has_gain_map, inspect, pack, still_extension, video_mime,
};
use std::{
    env,
    fs::{self, File},
    io::{self, Write},
    path::Path,
    process::ExitCode,
};

const USAGE: &str = "Usage:
  motion inspect INPUT
  motion extract INPUT NEW_DIRECTORY
  motion pack TARGET STILL VIDEO OUTPUT [TIMESTAMP_US]
  motion convert TARGET INPUT NEW_DIRECTORY
Targets: google, xiaomi, samsung, vivo, oppo, oneplus, huawei, honor, apple";

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::options().write(true).create_new(true).open(path)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    if result.is_err() {
        drop(file);
        let _ = fs::remove_file(path);
    }
    result
}

fn write_pair(
    dir: &Path,
    still: &[u8],
    video: &[u8],
    mov: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let image_file = dir.join(format!(
        "Photo.{}",
        still_extension(still).ok_or("Unknown still type")?
    ));
    let video_file = dir.join(if mov || video_mime(video) == Some("video/quicktime") {
        "Photo.mov"
    } else {
        "Photo.mp4"
    });
    fs::create_dir(dir)?;
    write_new(&image_file, still)?;
    if let Err(err) = write_new(&video_file, video) {
        let _ = fs::remove_file(image_file);
        return Err(err.into());
    }
    Ok(())
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, input] if cmd == "inspect" => {
            let d = fs::read(input)?;
            if let Some(m) = inspect(&d) {
                println!(
                    "{}",
                    serde_json::json!({"profile":m.format,"still":still_extension(&d),"gain_map":has_gain_map(&d),"still_end":m.still_end,"video_mime":video_mime(&d[m.video.clone()]),"video_start":m.video.start,"video_end":m.video.end,"timestamp_us":m.timestamp_us})
                );
            } else {
                println!(
                    "{}",
                    serde_json::json!({"profile":null,"still":still_extension(&d),"gain_map":has_gain_map(&d),"apple_identifier":apple::identifier(&d)})
                );
            }
        }
        [cmd, target, still, video, output, ts @ ..] if cmd == "pack" && ts.len() <= 1 => {
            let image = fs::read(still)?;
            let clip = fs::read(video)?;
            let time = ts
                .first()
                .map(|n| n.parse())
                .transpose()?
                .or_else(|| apple::timestamp_us(&clip));
            if target == "apple" {
                let (photo, movie) = apple::pair(&image, &clip, time)?;
                write_pair(Path::new(output), &photo, &movie, true)?;
            } else {
                let result = pack(&image, &clip, time, target)?;
                write_new(Path::new(output), &result)?;
            }
        }
        [cmd, params @ ..]
            if (cmd == "extract" && params.len() == 2)
                || (cmd == "convert" && params.len() == 3) =>
        {
            let d = fs::read(&params[params.len() - 2])?;
            let dir = Path::new(&params[params.len() - 1]);
            let m = inspect(&d).ok_or("No embedded movie found")?;
            let image = extract_still(&d, &m)?;
            let clip = &d[m.video];
            if cmd == "extract" {
                write_pair(dir, &image, clip, false)?;
            } else if params[0] == "apple" {
                let (still, video) = apple::pair(&image, clip, m.timestamp_us)?;
                write_pair(dir, &still, &video, true)?;
            } else {
                let result = pack(&image, clip, m.timestamp_us, &params[0])?;
                let ext = still_extension(&result).ok_or("Unknown output type")?;
                fs::create_dir(dir)?;
                write_new(&dir.join(format!("PhotoMP.{ext}")), &result)?;
            }
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
