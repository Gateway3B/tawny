//! Against a stand-in for YouTube's media server that follows the protocol:
//! it answers from the request alone, and can be told to misbehave.

use std::sync::atomic::{AtomicU32, Ordering};

use prost::Message;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

use super::*;
use crate::{index::tests::mp4_head, proto, source, ump};

const SEGMENTS: u32 = 40;
const SEGMENT_MS: u32 = 5_000;
const AUDIO: usize = 0;
const VIDEO: usize = 1;
const LOWER: usize = 2;
/// Segment sizes, by format.
const SIZES: [u32; 3] = [2_000, 40_000, 9_000];

/// A format's whole file. Every byte differs from its neighbours, so a slice
/// taken from the wrong place shows.
fn file(format: usize) -> Vec<u8> {
    let listed = vec![(SIZES[format], SEGMENT_MS); SEGMENTS as usize];
    let mut file = mp4_head(1000, &listed);
    let head = file.len();
    file.extend((0..SEGMENTS * SIZES[format]).map(|at| (at * 7 + format as u32) as u8));
    assert_eq!(file.len(), head + (SEGMENTS * SIZES[format]) as usize);
    file
}

fn head_length(format: usize) -> usize {
    file(format).len() - (SEGMENTS * SIZES[format]) as usize
}

fn range(format: usize, segment: u32) -> (u64, u64) {
    let start = head_length(format) as u64 + u64::from(segment * SIZES[format]);
    (start, start + u64::from(SIZES[format]) - 1)
}

fn source(port: u16) -> Source {
    Source {
        client: "test".into(),
        url: format!("http://127.0.0.1:{port}/videoplayback?sabr=1"),
        ustreamer_config: "Y29uZmln".into(),
        po_token: Some("dG9rZW4=".into()),
        client_info: source::Client {
            name: 101,
            ..Default::default()
        },
        is_live: false,
        formats: (0..3)
            .map(|format| source::Format {
                itag: 100 + format as i32,
                last_modified: Some(7),
                mime_type: if format == AUDIO {
                    "audio/mp4"
                } else {
                    "video/mp4"
                }
                .into(),
                content_length: Some(file(format).len() as u64),
                approx_duration_ms: Some(u64::from(SEGMENTS * SEGMENT_MS)),
                init_range: Some(source::ByteRange { start: 0, end: 15 }),
                index_range: Some(source::ByteRange {
                    start: 16,
                    end: head_length(format) as u64 - 1,
                }),
                ..Default::default()
            })
            .collect(),
    }
}

#[derive(Default)]
struct Behaviour {
    /// Refuse this many requests with 403 first.
    refusals: u32,
    /// Send only policy, no media.
    empty: bool,
    /// Ask for a token.
    protected: bool,
    /// Go silent for good in the middle of this request's first segment.
    silent_on: Option<u32>,
    /// Name another address first.
    redirects: bool,
    /// Always send media from the start, whatever was asked for.
    beside_the_point: bool,
}

#[derive(Default)]
struct Seen {
    count: AtomicU32,
    requests: Mutex<Vec<proto::VideoPlaybackAbrRequest>>,
}

impl Seen {
    fn count(&self) -> u32 {
        self.count.load(Ordering::SeqCst)
    }

    fn last(&self) -> proto::VideoPlaybackAbrRequest {
        self.requests.lock().unwrap().last().unwrap().clone()
    }
}

/// Starts the stand-in and a stream that plays from it.
async fn youtube(behaviour: Behaviour) -> (Stream, Arc<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Seen::default());
    let behaviour = Arc::new(behaviour);
    let remembered = seen.clone();
    tokio::spawn(async move {
        while let Ok((connection, _)) = listener.accept().await {
            tokio::spawn(answer(
                connection,
                port,
                behaviour.clone(),
                remembered.clone(),
            ));
        }
    });
    let stream = Stream::with_servers(reqwest::Client::new(), &source(port), |_| true).unwrap();
    (stream, seen)
}

async fn answer(
    mut connection: TcpStream,
    port: u16,
    behaviour: Arc<Behaviour>,
    seen: Arc<Seen>,
) -> Option<()> {
    let mut received = Vec::new();
    let (head, length) = loop {
        let mut chunk = [0; 8192];
        let read = connection
            .read(&mut chunk)
            .await
            .ok()
            .filter(|read| *read > 0)?;
        received.extend_from_slice(&chunk[..read]);
        if let Some(at) = received.windows(4).position(|window| window == b"\r\n\r\n") {
            let text = String::from_utf8_lossy(&received[..at]).to_ascii_lowercase();
            let length = text.split("content-length: ").nth(1)?;
            break (at + 4, length.lines().next()?.trim().parse::<usize>().ok()?);
        }
    };
    let redirected = received.starts_with(b"POST /elsewhere");
    while received.len() < head + length {
        let mut chunk = [0; 8192];
        let read = connection.read(&mut chunk).await.ok()?;
        received.extend_from_slice(&chunk[..read]);
    }
    let request = proto::VideoPlaybackAbrRequest::decode(&received[head..]).unwrap();
    let number = seen.count.fetch_add(1, Ordering::SeqCst) + 1;
    seen.requests.lock().unwrap().push(request.clone());
    if number <= behaviour.refusals {
        connection
            .write_all(b"HTTP/1.1 403 Forbidden\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            .await
            .ok()?;
        return Some(());
    }
    let mut body = Vec::new();
    if behaviour.redirects && !redirected {
        let redirect = proto::SabrRedirect {
            redirect_url: Some(format!("http://127.0.0.1:{port}/elsewhere?sabr=1")),
        };
        ump::write_part(
            &mut body,
            ump::part::SABR_REDIRECT,
            &redirect.encode_to_vec(),
        );
    } else if behaviour.protected {
        let status = proto::StreamProtectionStatus { status: Some(3) };
        ump::write_part(
            &mut body,
            ump::part::STREAM_PROTECTION_STATUS,
            &status.encode_to_vec(),
        );
    } else {
        let mut request = request;
        if behaviour.beside_the_point {
            request.client_abr_state.as_mut().unwrap().player_time_ms = Some(0);
        }
        media(&mut body, &request, behaviour.empty);
    }
    let head =
        "HTTP/1.1 200 OK\r\ncontent-type: application/vnd.yt-ump\r\nconnection: close\r\n\r\n";
    connection.write_all(head.as_bytes()).await.ok()?;
    if behaviour.silent_on == Some(number) {
        connection.write_all(&body[..600]).await.ok()?;
        std::future::pending::<()>().await;
    }
    // In odd sizes, as a network would.
    for chunk in body.chunks(7_919) {
        connection.write_all(chunk).await.ok()?;
    }
    connection.shutdown().await.ok()
}

/// What YouTube answers: the head of a format it has not been told is known,
/// then the segments from the player's position that are not already held.
fn media(body: &mut Vec<u8>, request: &proto::VideoPlaybackAbrRequest, empty: bool) {
    let policy = proto::NextRequestPolicy {
        backoff_time_ms: None,
        playback_cookie: Some(b"cookie".to_vec()),
    };
    ump::write_part(
        body,
        ump::part::NEXT_REQUEST_POLICY,
        &policy.encode_to_vec(),
    );
    if empty {
        return;
    }
    let state = request.client_abr_state.clone().unwrap();
    let first = (state.player_time_ms.unwrap() / i64::from(SEGMENT_MS)) as u32;
    let mut header_id = 0;
    let audio_only = state.enabled_track_types_bitfield == Some(1);
    let wanted = request.preferred_audio_format_ids.iter().chain(
        request
            .preferred_video_format_ids
            .iter()
            .filter(|_| !audio_only),
    );
    for id in wanted {
        let format = (id.itag.unwrap() - 100) as usize;
        let bytes = file(format);
        let mut send = |sequence: Option<u32>, data: &[u8]| {
            header_id += 1;
            let header = proto::MediaHeader {
                header_id: Some(header_id),
                is_init_segment: Some(sequence.is_none()),
                sequence_number: sequence.map(|segment| i64::from(segment) + 1),
                format_id: Some(id.clone()),
                content_length: Some(data.len() as i64),
                ..Default::default()
            };
            ump::write_part(body, ump::part::MEDIA_HEADER, &header.encode_to_vec());
            for piece in data.chunks(10_000) {
                let part = [&[header_id as u8], piece].concat();
                ump::write_part(body, ump::part::MEDIA, &part);
            }
            ump::write_part(body, ump::part::MEDIA_END, &[header_id as u8]);
        };
        if !request.initialized_format_ids.contains(id) {
            send(None, &bytes[..head_length(format)]);
        }
        let held = |segment: u32| {
            request.buffered_ranges.iter().any(|range| {
                range.format_id.as_ref() == Some(id)
                    && (range.start_segment_index.unwrap()..=range.end_segment_index.unwrap())
                        .contains(&(segment as i32 + 1))
            })
        };
        for segment in (first..SEGMENTS).filter(|segment| !held(*segment)).take(3) {
            let (start, end) = range(format, segment);
            send(Some(segment), &bytes[start as usize..=end as usize]);
        }
    }
}

/// Reads one segment and checks it byte for byte.
async fn segment(stream: &Stream, format: usize, segment: u32) -> Result<(), Error> {
    let (start, end) = range(format, segment);
    let bytes = stream.read(format, start, Some(end)).await?;
    assert_eq!(
        bytes,
        file(format)[start as usize..=end as usize],
        "{format}/{segment}"
    );
    Ok(())
}

#[tokio::test]
async fn a_player_reads_ordinary_files() {
    let (stream, seen) = youtube(Behaviour::default()).await;
    // Audio and video start together and share one request.
    let (audio, video) = tokio::join!(
        stream.read(AUDIO, 16, Some(head_length(AUDIO) as u64 - 1)),
        stream.read(VIDEO, 0, Some(15)),
    );
    assert_eq!(audio.unwrap(), file(AUDIO)[16..head_length(AUDIO)]);
    assert_eq!(video.unwrap(), file(VIDEO)[..16]);
    assert_eq!(seen.count(), 1);
    for number in 0..SEGMENTS {
        let (audio, video) = tokio::join!(
            segment(&stream, AUDIO, number),
            segment(&stream, VIDEO, number)
        );
        audio.unwrap();
        video.unwrap();
    }
    assert!(
        seen.count() <= SEGMENTS / 3 + 2,
        "{} requests",
        seen.count()
    );
    let last = seen.last();
    assert_eq!(last.initialized_format_ids.len(), 2);
    let context = last.streamer_context.unwrap();
    assert_eq!(context.playback_cookie.as_deref(), Some(&b"cookie"[..]));
    assert_eq!(context.po_token.as_deref(), Some(&b"token"[..]));
    // Without an end, to the end of the file; past it, nothing.
    let (start, _) = range(VIDEO, SEGMENTS - 1);
    let tail = stream.read(VIDEO, start, None).await.unwrap();
    assert_eq!(tail, file(VIDEO)[start as usize..]);
    let past = stream.read(VIDEO, file(VIDEO).len() as u64, None).await;
    assert_eq!(past, Err(Error::OutOfRange));
}

#[tokio::test]
async fn a_seek_and_a_new_quality_ask_from_where_the_player_is() {
    let (stream, seen) = youtube(Behaviour::default()).await;
    segment(&stream, AUDIO, 0).await.unwrap();
    segment(&stream, VIDEO, 0).await.unwrap();
    segment(&stream, VIDEO, 30).await.unwrap();
    let time = seen.last().client_abr_state.unwrap().player_time_ms;
    assert_eq!(time, Some(i64::from(30 * SEGMENT_MS)));
    segment(&stream, LOWER, 31).await.unwrap();
    let last = seen.last();
    assert_eq!(
        last.preferred_video_format_ids[0].itag,
        Some(100 + LOWER as i32)
    );
    // The format left behind is not reported any more.
    assert!(
        last.buffered_ranges
            .iter()
            .all(|range| range.format_id.as_ref().unwrap().itag != Some(100 + VIDEO as i32))
    );
    // And back to the start: what was held is served without asking.
    let before = seen.count();
    segment(&stream, VIDEO, 0).await.unwrap();
    assert_eq!(seen.count(), before);
}

#[tokio::test]
async fn audio_alone_asks_for_no_video() {
    let (stream, seen) = youtube(Behaviour::default()).await;
    segment(&stream, AUDIO, 5).await.unwrap();
    let last = seen.last();
    assert_eq!(
        last.client_abr_state.unwrap().enabled_track_types_bitfield,
        Some(1)
    );
    assert!(last.preferred_video_format_ids.is_empty());
}

#[tokio::test]
async fn a_refusal_is_waited_out_and_a_redirect_followed() {
    let (stream, seen) = youtube(Behaviour {
        refusals: 2,
        redirects: true,
        ..Default::default()
    })
    .await;
    segment(&stream, VIDEO, 3).await.unwrap();
    assert!(seen.count() >= 4);
}

#[tokio::test]
async fn an_answer_that_goes_silent_is_asked_for_again() {
    let (stream, seen) = youtube(Behaviour {
        silent_on: Some(2),
        ..Default::default()
    })
    .await;
    segment(&stream, VIDEO, 0).await.unwrap();
    let asked = Instant::now();
    segment(&stream, VIDEO, 20).await.unwrap();
    assert!(asked.elapsed() < SILENCE + Duration::from_secs(2));
    assert_eq!(seen.count(), 3);
}

#[tokio::test]
async fn what_cannot_be_served_fails_and_says_why() {
    let (stream, seen) = youtube(Behaviour {
        protected: true,
        ..Default::default()
    })
    .await;
    assert_eq!(segment(&stream, VIDEO, 0).await, Err(Error::TokenRequired));
    // Final: asking again does not go back to YouTube.
    assert_eq!(segment(&stream, VIDEO, 0).await, Err(Error::TokenRequired));
    assert_eq!(seen.count(), 1);

    let (stream, seen) = youtube(Behaviour {
        empty: true,
        ..Default::default()
    })
    .await;
    assert_eq!(segment(&stream, VIDEO, 0).await, Err(Error::Stalled));
    assert_eq!(seen.count(), EMPTY_ANSWERS);

    // Media that never includes what was asked for is no better than none.
    let (stream, seen) = youtube(Behaviour {
        beside_the_point: true,
        ..Default::default()
    })
    .await;
    assert_eq!(segment(&stream, VIDEO, 39).await, Err(Error::Stalled));
    assert!(seen.count() <= EMPTY_ANSWERS + 1);

    let mut live = source(1);
    live.is_live = true;
    assert_eq!(
        Stream::new(reqwest::Client::new(), &live).unwrap_err(),
        Error::Live
    );
    // Only YouTube's own media servers are ever posted a token.
    assert_eq!(
        Stream::new(reqwest::Client::new(), &source(1)).unwrap_err(),
        Error::Unreadable
    );
}

#[tokio::test]
async fn a_reader_that_leaves_does_not_hold_the_next_one_up() {
    let (stream, _) = youtube(Behaviour {
        silent_on: Some(1),
        ..Default::default()
    })
    .await;
    let left = tokio::time::timeout(Duration::from_millis(200), segment(&stream, VIDEO, 0)).await;
    assert!(left.is_err());
    segment(&stream, VIDEO, 30).await.unwrap();
    stream.rest();
    segment(&stream, VIDEO, 30).await.unwrap();
}

#[tokio::test]
async fn readers_of_two_qualities_are_both_served() {
    let (stream, seen) = youtube(Behaviour::default()).await;
    let (first, second, audio) = tokio::join!(
        segment(&stream, VIDEO, 10),
        segment(&stream, LOWER, 10),
        segment(&stream, AUDIO, 10),
    );
    first.unwrap();
    second.unwrap();
    audio.unwrap();
    // A little is read ahead, and then nothing more is asked for.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let asked = seen.count();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(seen.count(), asked);
    assert!(asked <= 6, "{asked} requests");
}

#[tokio::test]
async fn the_next_segments_are_ready_before_they_are_asked_for() {
    let (stream, seen) = youtube(Behaviour::default()).await;
    segment(&stream, AUDIO, 0).await.unwrap();
    segment(&stream, VIDEO, 0).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let asked = seen.count();
    for number in 1..3 {
        segment(&stream, AUDIO, number).await.unwrap();
        segment(&stream, VIDEO, number).await.unwrap();
    }
    assert_eq!(seen.count(), asked);
    // Up to the end of the file, and not past it.
    segment(&stream, VIDEO, SEGMENTS - 1).await.unwrap();
    segment(&stream, AUDIO, SEGMENTS - 1).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let asked = seen.count();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(seen.count(), asked);
}
