// SPDX-License-Identifier: Apache-2.0
//! Streaming command-line example. Outputs are opened exclusively.
use easylink_motionphoto::stream::{self, Info};
use std::{
    env,
    fs::{self, File},
    path::Path,
    process::ExitCode,
};

const USAGE: &str = "Usage:
  motion inspect INPUT
  motion extract INPUT NEW_DIRECTORY
  motion pack TARGET STILL VIDEO OUTPUT [TIMESTAMP_US]
  motion convert TARGET INPUT NEW_DIRECTORY
Targets: google, xiaomi, samsung, vivo, oppo, oneplus, huawei, honor, apple";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn write_new(path: &Path, operation: impl FnOnce(&mut File) -> Result<()>) -> Result<()> {
    let mut file = File::options().write(true).create_new(true).open(path)?;
    let result = operation(&mut file).and_then(|()| Ok(file.sync_all()?));
    if result.is_err() {
        drop(file);
        let _ = fs::remove_file(path);
    }
    result
}

fn directory(path: &Path, operation: impl FnOnce() -> Result<()>) -> Result<()> {
    fs::create_dir(path)?;
    let result = operation();
    if result.is_err() {
        let _ = fs::remove_dir(path);
    }
    result
}

fn write_pair(
    dir: &Path,
    info: &Info,
    apple: bool,
    operation: impl FnOnce(&mut File, &mut File) -> Result<()>,
) -> Result<()> {
    let ext = info.still_extension.ok_or("Unknown still type")?;
    let image_file = dir.join(format!("Photo.{ext}"));
    let video_file = dir.join(if apple || info.video_mime == Some("video/quicktime") {
        "Photo.mov"
    } else {
        "Photo.mp4"
    });
    directory(dir, || {
        let mut completed_video = false;
        let result = write_new(&image_file, |photo| {
            write_new(&video_file, |movie| operation(photo, movie))?;
            completed_video = true;
            Ok(())
        });
        if completed_video && result.is_err() {
            let _ = fs::remove_file(video_file);
        }
        result
    })
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, input] if cmd == "inspect" => {
            let info = stream::inspect(&mut File::open(input)?)?;
            let m = info.motion.as_ref();
            println!(
                "{}",
                serde_json::json!({
                    "profile":m.map(|m|&m.format),
                    "direct_targets":m.map(|m|m.direct_targets),
                    "audio":info.audio.status,
                    "audio_codec":info.audio.codec,
                    "audio_rate":info.audio.sample_rate,
                    "still":info.still_extension,
                    "gain_map":info.gain_map,
                    "still_end":m.map(|m|m.still_end),
                    "video_mime":info.video_mime,
                    "video_start":m.map(|m|m.video.start),
                    "video_end":m.map(|m|m.video.end),
                    "timestamp_us":info.timestamp_us,
                    "apple_identifier":info.identifier,
                })
            );
        }
        [cmd, target, still, video, output, ts @ ..] if cmd == "pack" && ts.len() <= 1 => {
            let mut image = File::open(still)?;
            let mut clip = File::open(video)?;
            let time = ts.first().map(|n| n.parse()).transpose()?;
            let output = Path::new(output);
            if target.eq_ignore_ascii_case("apple") {
                let info = stream::inspect(&mut image)?;
                write_pair(output, &info, true, |photo, movie| {
                    Ok(stream::pair(
                        &mut image,
                        Some(&mut clip),
                        time,
                        photo,
                        movie,
                    )?)
                })?;
            } else {
                write_new(output, |out| {
                    Ok(stream::pack(
                        &mut image,
                        Some(&mut clip),
                        time,
                        target,
                        out,
                    )?)
                })?;
            }
        }
        [cmd, params @ ..]
            if (cmd == "extract" && params.len() == 2)
                || (cmd == "convert" && params.len() == 3) =>
        {
            let mut input = File::open(&params[params.len() - 2])?;
            let dir = Path::new(&params[params.len() - 1]);
            let info = stream::inspect(&mut input)?;
            info.motion.as_ref().ok_or("No embedded movie found")?;
            if cmd == "extract" {
                write_pair(dir, &info, false, |photo, movie| {
                    Ok(stream::extract(&mut input, photo, movie)?)
                })?;
            } else if params[0].eq_ignore_ascii_case("apple") {
                write_pair(dir, &info, true, |photo, movie| {
                    Ok(stream::pair(&mut input, None, None, photo, movie)?)
                })?;
            } else {
                let ext = info.still_extension.ok_or("Unknown still type")?;
                directory(dir, || {
                    write_new(&dir.join(format!("PhotoMP.{ext}")), |out| {
                        Ok(stream::pack(&mut input, None, None, &params[0], out)?)
                    })
                })?;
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
