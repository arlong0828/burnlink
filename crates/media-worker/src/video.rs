//! Validates probe results and builds FFmpeg arguments. Every filter value comes from
//! constants or numbers; the watermark text is passed as a file, never inside the filter.

use serde::Deserialize;

pub const OUTPUT_MIME: &str = "video/mp4";
pub const WATERMARK_FILE: &str = "watermark.txt";

const MAX_STREAMS: usize = 8;
const VIDEO_CODECS: &[&str] = &["h264", "hevc", "vp8", "vp9", "av1"];
const AUDIO_CODECS: &[&str] = &["aac", "mp3", "opus", "vorbis", "alac", "pcm_s16le"];
const AUDIO_BITS_PER_SECOND: u64 = 128_000;
const VIDEO_MAX_BITS_PER_SECOND: u64 = 6_000_000;

#[derive(Debug, Clone, Copy)]
pub struct VideoLimits {
    pub max_seconds: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub max_fps: u32,
    pub output_max_bytes: u64,
}

#[derive(Deserialize, Default)]
struct Probe {
    #[serde(default)]
    streams: Vec<Stream>,
    #[serde(default)]
    format: Format,
}
#[derive(Deserialize, Default)]
struct Format {
    duration: Option<String>,
}
#[derive(Deserialize, Default)]
struct Stream {
    #[serde(default)]
    codec_type: String,
    #[serde(default)]
    codec_name: String,
    #[serde(default)]
    width: u32,
    #[serde(default)]
    height: u32,
    #[serde(default)]
    avg_frame_rate: String,
}

#[derive(Debug, PartialEq)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    /// Browser recordings often do not state it.
    pub seconds: Option<f64>,
}

/// The demuxer is forced, so FFmpeg never guesses playlists or other container formats.
pub fn demuxer(mime: &str, header: &[u8]) -> Option<&'static str> {
    match mime {
        "video/mp4" if header.get(4..8) == Some(b"ftyp") => Some("mov"),
        // Older QuickTime files have no file type box.
        "video/quicktime"
            if matches!(
                header.get(4..8),
                Some(b"ftyp" | b"moov" | b"wide" | b"mdat" | b"free" | b"skip")
            ) =>
        {
            Some("mov")
        }
        "video/webm"
            if header.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
                && header.windows(4).any(|bytes| bytes == b"webm") =>
        {
            Some("matroska")
        }
        _ => None,
    }
}

pub fn probe_args<'a>(demuxer: &'a str, file: &'a str) -> Vec<&'a str> {
    vec![
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-probesize",
        "10000000",
        "-analyzeduration",
        "10000000",
        "-f",
        demuxer,
        "-of",
        "json",
        "-show_entries",
        "format=duration:stream=codec_type,codec_name,width,height,avg_frame_rate",
        file,
    ]
}

/// `Err` carries the rejection reason.
pub fn check(json: &[u8], limits: &VideoLimits) -> Result<VideoInfo, &'static str> {
    let probe: Probe = serde_json::from_slice(json).map_err(|_| "undecodable")?;
    let of_type = |kind: &'static str| probe.streams.iter().filter(move |s| s.codec_type == kind);
    let mut videos = of_type("video");
    let (Some(video), None) = (videos.next(), videos.next()) else {
        return Err("streams");
    };
    if probe.streams.len() > MAX_STREAMS {
        return Err("streams");
    }
    if !VIDEO_CODECS.contains(&video.codec_name.as_str())
        || of_type("audio").any(|audio| !AUDIO_CODECS.contains(&audio.codec_name.as_str()))
    {
        return Err("codec");
    }
    let (long, short) = (video.width.max(video.height), video.width.min(video.height));
    // Portrait recordings may use the same limits turned by 90 degrees.
    if short < 16
        || long > limits.max_width.max(limits.max_height)
        || short > limits.max_width.min(limits.max_height)
    {
        return Err("dimensions");
    }
    if frame_rate(&video.avg_frame_rate).is_some_and(|fps| fps > f64::from(limits.max_fps) + 0.5) {
        return Err("frame_rate");
    }
    let seconds = probe
        .format
        .duration
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0);
    if seconds.is_some_and(|seconds| seconds > f64::from(limits.max_seconds)) {
        return Err("duration");
    }
    Ok(VideoInfo {
        width: video.width,
        height: video.height,
        seconds,
    })
}

fn frame_rate(text: &str) -> Option<f64> {
    let (numerator, denominator) = text.split_once('/')?;
    let (n, d): (f64, f64) = (numerator.parse().ok()?, denominator.parse().ok()?);
    (d > 0.0).then(|| n / d)
}

/// A bit rate that keeps even the longest video below the output limit.
fn video_bit_rate(seconds: Option<f64>, limits: &VideoLimits) -> u64 {
    let seconds = seconds.unwrap_or(f64::from(limits.max_seconds)).max(1.0);
    let total = (limits.output_max_bytes as f64 * 8.0 * 0.85 / seconds) as u64;
    total
        .saturating_sub(AUDIO_BITS_PER_SECOND)
        .clamp(200_000, VIDEO_MAX_BITS_PER_SECOND)
}

pub fn transcode_args(
    demuxer: &str,
    input: &str,
    output: &str,
    font: &str,
    info: &VideoInfo,
    limits: &VideoLimits,
) -> Vec<String> {
    let rate = video_bit_rate(info.seconds, limits);
    // FFmpeg applies the rotation before the filters, so sizes are decided at run time.
    let filter = format!(
        "scale=w='if(gte(iw,ih),trunc(min(1920,iw)/2)*2,-2)':h='if(gte(iw,ih),-2,trunc(min(1920,ih)/2)*2)',\
         drawtext=fontfile={font}:textfile={WATERMARK_FILE}:expansion=none:\
         fontsize='max(12,min(w,h)/20)':fontcolor=white@0.6:shadowcolor=black@0.6:shadowx=2:shadowy=2:\
         x=w-tw-h/40:y=h-th-h/40,format=yuv420p"
    );
    let (one_more, max_fps) = (
        (limits.max_seconds + 1).to_string(),
        limits.max_fps.to_string(),
    );
    [
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-f",
        demuxer,
        "-threads",
        "2",
        "-i",
        input,
        "-map",
        "0:v:0",
        "-map",
        "0:a:0?",
        "-sn",
        "-dn",
        "-map_metadata",
        "-1",
        "-map_chapters",
        "-1",
        "-fflags",
        "+bitexact",
        "-flags:v",
        "+bitexact",
        "-flags:a",
        "+bitexact",
        // One second above the limit makes an undeclared overlong video detectable.
        "-t",
        &one_more,
        "-fpsmax",
        &max_fps,
        "-filter_threads",
        "1",
        "-vf",
        &filter,
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-crf",
        "23",
        "-maxrate",
        &rate.to_string(),
        "-bufsize",
        &(rate * 2).to_string(),
        "-c:a",
        "aac",
        "-b:a",
        "128k",
        "-ac",
        "2",
        "-movflags",
        "+faststart",
        "-f",
        "mp4",
        output,
    ]
    .map(str::to_owned)
    .to_vec()
}

pub fn thumbnail_args<'a>(input: &'a str, output: &'a str) -> Vec<&'a str> {
    vec![
        "-nostdin",
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-f",
        "mov",
        "-i",
        input,
        "-frames:v",
        "1",
        "-map_metadata",
        "-1",
        "-fflags",
        "+bitexact",
        "-flags:v",
        "+bitexact",
        "-vf",
        "thumbnail=30,scale=w='if(gte(iw,ih),min(480,iw),-2)':h='if(gte(iw,ih),-2,min(480,ih))'",
        "-c:v",
        "mjpeg",
        "-q:v",
        "4",
        "-f",
        "image2",
        "-update",
        "1",
        output,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: VideoLimits = VideoLimits {
        max_seconds: 600,
        max_width: 3840,
        max_height: 2160,
        max_fps: 60,
        output_max_bytes: 100_000_000,
    };

    fn probe(video: &str, rest: &str, duration: &str) -> String {
        format!(r#"{{"streams":[{video}{rest}],"format":{{"duration":"{duration}"}}}}"#)
    }
    fn video(codec: &str, width: u32, height: u32, fps: &str) -> String {
        format!(
            r#"{{"codec_type":"video","codec_name":"{codec}","width":{width},"height":{height},"avg_frame_rate":"{fps}"}}"#
        )
    }

    #[test]
    fn limits_are_enforced() {
        let good = video("h264", 2160, 3840, "60000/1001");
        assert_eq!(
            check(probe(&good, "", "600").as_bytes(), &LIMITS),
            Ok(VideoInfo {
                width: 2160,
                height: 3840,
                seconds: Some(600.0)
            })
        );
        for (json, reason) in [
            (probe(&good, "", "600.1"), "duration"),
            (
                probe(&video("h264", 3841, 100, "30/1"), "", "1"),
                "dimensions",
            ),
            (
                probe(&video("h264", 3000, 3000, "30/1"), "", "1"),
                "dimensions",
            ),
            (probe(&video("h264", 0, 0, "30/1"), "", "1"), "dimensions"),
            (
                probe(&video("h264", 640, 480, "240/1"), "", "1"),
                "frame_rate",
            ),
            (probe(&video("mjpeg", 640, 480, "30/1"), "", "1"), "codec"),
            (
                probe(&good, r#",{"codec_type":"audio","codec_name":"cook"}"#, "1"),
                "codec",
            ),
            (probe(&good, &format!(",{good}"), "1"), "streams"),
            (probe("", "", "1"), "streams"),
            ("not json".to_owned(), "undecodable"),
        ] {
            assert_eq!(check(json.as_bytes(), &LIMITS), Err(reason));
        }
    }

    #[test]
    fn container_must_match_the_declared_type() {
        let mp4 = b"\0\0\0\x20ftypisom";
        let webm = b"\x1A\x45\xDF\xA3....webm";
        assert_eq!(demuxer("video/mp4", mp4), Some("mov"));
        assert_eq!(demuxer("video/webm", webm), Some("matroska"));
        assert_eq!(demuxer("video/webm", mp4), None);
        assert_eq!(demuxer("video/mp4", webm), None);
        assert_eq!(demuxer("video/webm", b"\x1A\x45\xDF\xA3matroska"), None);
        assert_eq!(demuxer("video/mp4", b"#EXTM3U\nfile:///etc"), None);
        assert_eq!(demuxer("video/mp4", b""), None);
    }

    #[test]
    fn the_longest_video_fits_the_output_limit() {
        for seconds in [None, Some(600.0), Some(1.0)] {
            let bits = (video_bit_rate(seconds, &LIMITS) + AUDIO_BITS_PER_SECOND) as f64;
            assert!(bits * seconds.unwrap_or(600.0) / 8.0 < LIMITS.output_max_bytes as f64);
        }
    }
}
