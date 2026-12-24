//! Plays a video through the crate the way a DASH player would, without
//! decoding it: `cargo run --example play -- <yt-dlp dump.json> [height] [seconds] [paced]`.
//! `paced` keeps 40 s ahead of a playing clock instead of reading flat out.
//! The dump comes from the extractor (docs/sabr.md).

use std::time::{Duration, Instant};

use tawny_sabr::{Source, Stream, index};

#[derive(serde::Deserialize)]
struct Dump {
    tawny_sabr: Vec<Source>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1);
    let path = arguments.next().ok_or("name a yt-dlp dump")?;
    let height: u32 = arguments.next().map_or(Ok(1080), |value| value.parse())?;
    let seconds: u64 = arguments.next().map_or(Ok(60), |value| value.parse())?;
    let paced = arguments.next().is_some();
    let dump: Dump = serde_json::from_slice(&std::fs::read(path)?)?;
    let source = dump.tawny_sabr.first().ok_or("no SABR source")?;
    let best = |audio: bool, height: u32| {
        (0..source.formats.len())
            .filter(|index| {
                let format = &source.formats[*index];
                format.is_indexed()
                    && format.is_audio() == audio
                    && format.height.unwrap_or(0) <= height
                    && !format.is_drc
                    && format.mime_type.contains("mp4")
            })
            .max_by_key(|index| {
                let format = &source.formats[*index];
                (
                    format.height,
                    format.mime_type.contains("avc1"),
                    format.bitrate,
                )
            })
    };
    let audio = best(true, 0).ok_or("no audio")?;
    let video = best(false, height).ok_or("no video")?;
    let lower = best(false, height / 2).ok_or("no lower video")?;
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .build()?;
    let stream = Stream::new(http, source)?;
    let started = Instant::now();
    let head = async |format: usize| {
        let file = &source.formats[format];
        let end = file.index_range.expect("indexed").end;
        let bytes = stream.read(format, 0, Some(end)).await?;
        let segments = index::parse(
            &bytes,
            file.content_length.unwrap_or(0),
            file.approx_duration_ms.unwrap_or(0),
        );
        println!(
            "{:6.2}s head of itag {} {:?} ({} segments)",
            started.elapsed().as_secs_f32(),
            file.itag,
            file.quality_label,
            segments.as_ref().map_or(0, Vec::len)
        );
        Ok::<_, tawny_sabr::Error>(segments.unwrap_or_default())
    };
    let (audio_segments, video_segments) = tokio::try_join!(head(audio), head(video))?;
    let play =
        async |name: &str, format: usize, segments: &[index::Segment], from: u64, to: u64| {
            let (mut bytes, mut slowest) = (0, Duration::ZERO);
            for segment in segments
                .iter()
                .filter(|segment| segment.end_ms() > from && segment.start_ms < to)
            {
                let due = Duration::from_millis(
                    (segment.start_ms - from.min(segment.start_ms)).saturating_sub(40_000),
                );
                if paced && due > started.elapsed() {
                    tokio::time::sleep(due - started.elapsed()).await;
                }
                let asked = Instant::now();
                let data = stream
                    .read(format, segment.offset, Some(segment.end() - 1))
                    .await
                    .inspect_err(|error| {
                        println!(
                            "{:6.2}s {name} at {} s: {error}",
                            started.elapsed().as_secs_f32(),
                            segment.start_ms / 1000
                        );
                    })?;
                assert_eq!(data.len() as u64, segment.size);
                bytes += data.len();
                slowest = slowest.max(asked.elapsed());
            }
            println!(
                "{:6.2}s {name}: {}-{} s, {:.1} MB, slowest segment {:.2}s",
                started.elapsed().as_secs_f32(),
                from / 1000,
                to / 1000,
                bytes as f32 / 1e6,
                slowest.as_secs_f32()
            );
            Ok::<_, tawny_sabr::Error>(())
        };
    let to = seconds * 1000;
    tokio::try_join!(
        play("audio", audio, &audio_segments, 0, to),
        play("video", video, &video_segments, 0, to)
    )?;
    let seek = audio_segments.last().map_or(0, |last| last.end_ms()) * 7 / 10;
    tokio::try_join!(
        play(
            "audio after a seek",
            audio,
            &audio_segments,
            seek,
            seek + 15_000
        ),
        play(
            "video after a seek",
            video,
            &video_segments,
            seek,
            seek + 15_000
        )
    )?;
    let lower_segments = head(lower).await?;
    play(
        "lower quality",
        lower,
        &lower_segments,
        seek + 15_000,
        seek + 30_000,
    )
    .await?;
    play(
        "audio alone, back at the start",
        audio,
        &audio_segments,
        0,
        30_000,
    )
    .await?;
    Ok(())
}
