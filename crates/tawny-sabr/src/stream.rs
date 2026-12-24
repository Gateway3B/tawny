//! Byte ranges in, SABR requests out.
//!
//! A player asks for audio and video separately; one SABR answer brings both.
//! So readers only say what they are waiting for, and a single task per stream
//! asks YouTube for whatever is missing, one request at a time, waking the
//! readers as segments come in.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use bytes::Bytes;
use tokio::sync::Notify;

use crate::{
    Error, Source, host,
    session::{Ask, Handled, Missing, Session},
    ump::Decoder,
};

/// Waiting this long before the first request lets the player's audio and
/// video, asked for a few milliseconds apart, share it.
const GATHER: Duration = Duration::from_millis(15);

/// The longest a request may go without a byte.
const SILENCE: Duration = Duration::from_secs(4);

/// How long an answer may crawl before it is abandoned for another server,
/// and what counts as crawling: below what 480p needs. YouTube has trickled a
/// segment at a tenth of its bitrate for minutes.
const CRAWL: Duration = Duration::from_secs(4);
const CRAWL_BYTES: usize = 200 * 1024;

/// Pauses before each retry of a failed request. A fresh address answers 403
/// for its first seconds, so a refusal is waited out for longer than that.
const RETRY_MS: [u64; 7] = [300, 700, 1_500, 2_500, 3_000, 3_000, 3_000];

/// Answers in a row that may bring nothing that is waited for.
const EMPTY_ANSWERS: u32 = 4;

/// Video asked for within this long is still being watched. A player with a
/// full buffer asks every few seconds; one playing audio alone, never.
const WATCHING: Duration = Duration::from_secs(20);

/// How far past what an answer has brought so far a reader may be and still
/// be left waiting for that answer.
const REACH_MS: u64 = 20_000;

/// Media fetched past what was last read while a player is reading, so its next
/// ranges are here before it asks. Every request is a round trip, and a player
/// filling its buffer asks for one segment after another.
const AHEAD_MS: u64 = 15_000;

/// How recent the last read has to be for that.
const READING: Duration = Duration::from_secs(3);

/// The longest pause the server's own backoff is granted.
const BACKOFF_LIMIT_MS: u64 = 10_000;

/// One video's stream. Costs nothing until it is first read.
///
/// For one player: two reading at different places would take turns pulling
/// the session back and forth.
#[derive(Clone)]
pub struct Stream(Arc<Inner>);

struct Inner {
    http: reqwest::Client,
    user_agent: Option<String>,
    allowed: fn(&reqwest::Url) -> bool,
    state: Mutex<State>,
    /// A segment arrived, or a request failed.
    changed: Notify,
    /// Someone new is waiting.
    asked: Notify,
}

struct State {
    session: Session,
    waiting: BTreeMap<u64, Waiting>,
    next_waiting: u64,
    running: bool,
    /// An error no later request can get past.
    over: Option<Error>,
    audio: Option<usize>,
    video: Option<usize>,
    video_asked: Option<Instant>,
    /// When media, not only a file's head, was last read.
    read: Option<Instant>,
}

struct Waiting {
    format: usize,
    missing: Missing,
    failed: Option<Error>,
}

/// Forgets a reader however it leaves, a dropped connection included.
struct Place<'a> {
    inner: &'a Inner,
    number: Option<u64>,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        if let Some(number) = self.number {
            self.inner.state().waiting.remove(&number);
        }
    }
}

impl std::fmt::Debug for Stream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Addresses and tokens stay out of logs.
        formatter.write_str("Stream")
    }
}

impl Stream {
    pub fn new(http: reqwest::Client, source: &Source) -> Result<Self, Error> {
        Self::with_servers(http, source, host::is_media_server)
    }

    fn with_servers(
        http: reqwest::Client,
        source: &Source,
        allowed: fn(&reqwest::Url) -> bool,
    ) -> Result<Self, Error> {
        let session = Session::new(source)?;
        let url: reqwest::Url = source.url.parse().map_err(|_| Error::Unreadable)?;
        if !allowed(&url) {
            return Err(Error::Unreadable);
        }
        Ok(Self(Arc::new(Inner {
            http,
            user_agent: source.client_info.user_agent.clone(),
            allowed,
            state: Mutex::new(State {
                session,
                waiting: BTreeMap::new(),
                next_waiting: 0,
                running: false,
                over: None,
                audio: None,
                video: None,
                video_asked: None,
                read: None,
            }),
            changed: Notify::new(),
            asked: Notify::new(),
        })))
    }

    /// The size of a format's file. `format` is its place in
    /// [`Source::formats`].
    pub fn length(&self, format: usize) -> Option<u64> {
        self.0.state().session.length(format)
    }

    /// The bytes `start..=end` of a format's file, to its last byte without
    /// an `end`. Waits for YouTube when they are not held yet.
    pub async fn read(&self, format: usize, start: u64, end: Option<u64>) -> Result<Bytes, Error> {
        let inner = &self.0;
        let length = self.length(format).ok_or(Error::OutOfRange)?;
        let end = end.unwrap_or(u64::MAX).min(length.saturating_sub(1));
        if start > end {
            return Err(Error::OutOfRange);
        }
        let mut place = Place {
            inner,
            number: None,
        };
        loop {
            let changed = inner.changed.notified();
            tokio::pin!(changed);
            // Registered before looking, so nothing that arrives in between
            // is missed.
            changed.as_mut().enable();
            {
                let mut state = inner.state();
                state.chosen(format);
                state.reading(format, start);
                let missing = match state.session.read(format, start, end) {
                    Ok(bytes) => return Ok(bytes),
                    Err(missing) => missing,
                };
                if let Some(error) = &state.over {
                    return Err(error.clone());
                }
                let number = *place.number.get_or_insert_with(|| {
                    state.next_waiting += 1;
                    state.next_waiting
                });
                let waiting = state.waiting.entry(number).or_insert(Waiting {
                    format,
                    missing,
                    failed: None,
                });
                if let Some(error) = &waiting.failed {
                    return Err(error.clone());
                }
                waiting.missing = missing;
                if state.running {
                    inner.asked.notify_one();
                } else {
                    state.running = true;
                    tokio::spawn(run(inner.clone()));
                }
            }
            changed.await;
        }
    }

    /// Lets go of the media held, for a stream nobody has read in a while.
    pub fn rest(&self) {
        let mut state = self.0.state();
        if state.waiting.is_empty() {
            state.session.clear();
        }
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    /// Follows the player's choice of format: the last one it read.
    fn chosen(&mut self, format: usize) {
        if self.session.is_audio(format) {
            self.audio = Some(format);
        } else {
            self.video = Some(format);
            self.video_asked = Some(Instant::now());
        }
    }

    /// Notes that media from byte `start` is being read.
    fn reading(&mut self, format: usize, start: u64) {
        if let Some(at_ms) = self.session.time_of(format, start) {
            self.session.head_ms = at_ms;
            self.read = Some(Instant::now());
        }
    }

    /// The request that keeps a reading player supplied, when nobody waits.
    fn ask_ahead(&self) -> Option<Ask> {
        self.read.filter(|at| at.elapsed() < READING)?;
        let watching = self.video_asked.is_some_and(|at| at.elapsed() < WATCHING);
        let video = self.video.filter(|_| watching);
        let from = self.session.head_ms;
        let at_ms = [self.audio, video]
            .into_iter()
            .flatten()
            .map(|format| self.session.held_until(format, from))
            .min()?;
        let over = [self.audio, video]
            .into_iter()
            .flatten()
            .all(|format| at_ms >= self.session.end_ms(format));
        (at_ms < from + AHEAD_MS && !over).then_some(Ask {
            at_ms,
            audio: self.audio,
            video,
        })
    }

    /// Whoever is still waiting, oldest first, with their numbers. A reader
    /// whose bytes just arrived is only slow to leave.
    fn unmet(&self) -> impl DoubleEndedIterator<Item = (u64, &Waiting)> {
        self.waiting
            .iter()
            .filter(|(_, one)| one.failed.is_none() && !self.is_met(one))
            .map(|(number, one)| (*number, one))
    }

    fn is_met(&self, waiting: &Waiting) -> bool {
        match waiting.missing {
            Missing::Head => self.session.has_head(waiting.format),
            Missing::Media { start_ms } => {
                self.session.held_until(waiting.format, start_ms) > start_ms
            }
        }
    }

    /// The next request, or `None` when nobody is waiting for one.
    fn ask(&self) -> Option<Ask> {
        self.unmet().next()?;
        // Formats someone waits for come first, the newest reader's among
        // them: one of an older quality is served after it, if still there.
        let waited = |audio: bool| {
            self.unmet()
                .rev()
                .map(|(_, one)| one.format)
                .find(|format| self.session.is_audio(*format) == audio)
        };
        let watching = self.video_asked.is_some_and(|at| at.elapsed() < WATCHING);
        let mut ask = Ask {
            at_ms: self.session.head_ms,
            audio: waited(true).or(self.audio),
            video: waited(false).or(self.video.filter(|_| watching)),
        };
        let times = || {
            self.unmet().filter_map(|(_, one)| match one.missing {
                Missing::Media { start_ms } if ask.includes(one.format) => Some(start_ms),
                _ => None,
            })
        };
        // The newest reader says where the player is. One waiting close by is
        // the other half of the same moment; one far away is left over from
        // before a seek.
        if let Some(newest) = times().next_back() {
            ask.at_ms = times()
                .filter(|time| time.abs_diff(newest) <= REACH_MS)
                .min()
                .unwrap_or(newest);
        }
        Some(ask)
    }

    /// Whether the answer to `ask` may still bring what someone waits for.
    fn is_served_by(&self, ask: &Ask) -> bool {
        let mut unmet = self.unmet().peekable();
        unmet.peek().is_none()
            || unmet.any(|(_, one)| {
                ask.includes(one.format)
                    && match one.missing {
                        Missing::Head => true,
                        Missing::Media { start_ms } => {
                            start_ms >= ask.at_ms
                                && start_ms
                                    <= self.session.held_until(one.format, ask.at_ms) + REACH_MS
                        }
                    }
            })
    }

    /// Whether any of these readers has what they waited for, or has left.
    fn is_progress(&self, waited: &[u64]) -> bool {
        let unmet: Vec<u64> = self.unmet().map(|(number, _)| number).collect();
        waited.iter().any(|number| !unmet.contains(number))
    }

    fn fail(&mut self, error: &Error) {
        for waiting in self.waiting.values_mut() {
            waiting.failed.get_or_insert_with(|| error.clone());
        }
        if error.is_final() {
            self.over = Some(error.clone());
        }
    }
}

enum Answer {
    /// Read to its end; whether it only named another address.
    Whole { redirected: bool },
    /// Nobody waits for the rest of it any more.
    Abandoned,
}

/// Asks YouTube until nobody is waiting.
async fn run(inner: Arc<Inner>) {
    tokio::time::sleep(GATHER).await;
    let mut failures = 0;
    let mut empty = 0;
    loop {
        let (ask, waited) = {
            let mut state = inner.state();
            // Only after an answer that got somewhere: reading ahead is never
            // worth retrying.
            let ahead = || state.ask_ahead().filter(|_| failures == 0 && empty == 0);
            let Some(ask) = state.ask().or_else(ahead) else {
                state.running = false;
                return;
            };
            let waited: Vec<u64> = state.unmet().map(|(number, _)| number).collect();
            (ask, waited)
        };
        let pause = match request(&inner, &ask).await {
            Ok(Answer::Abandoned) => continue,
            Ok(Answer::Whole { redirected }) => {
                failures = 0;
                // Media nobody waited for does not count: an answer that
                // keeps missing the point would be asked for without end.
                let progress = {
                    let state = inner.state();
                    if waited.is_empty() {
                        state.ask_ahead().is_none_or(|next| next.at_ms > ask.at_ms)
                    } else {
                        state.is_progress(&waited)
                    }
                };
                if progress {
                    empty = 0;
                    continue;
                }
                empty += 1;
                if empty >= EMPTY_ANSWERS {
                    empty = 0;
                    inner.state().fail(&Error::Stalled);
                    inner.changed.notify_waiters();
                    continue;
                }
                // Asked again at once, a server that wanted a pause only
                // answers with nothing again.
                if redirected {
                    continue;
                }
                let backoff = inner.state().session.backoff_ms.min(BACKOFF_LIMIT_MS);
                backoff.max(200)
            }
            Err(error) => {
                let pause = RETRY_MS.get(failures).copied();
                failures += 1;
                match pause.filter(|_| !error.is_final()) {
                    Some(pause) => {
                        // A refusal is the address, not the server.
                        if !matches!(error, Error::Refused(400..=499)) && failures >= 2 {
                            inner.change_server();
                        }
                        pause
                    }
                    None => {
                        failures = 0;
                        inner.state().fail(&error);
                        inner.changed.notify_waiters();
                        continue;
                    }
                }
            }
        };
        tokio::time::sleep(Duration::from_millis(pause)).await;
    }
}

impl Inner {
    fn change_server(&self) {
        let mut state = self.state();
        let next = state
            .session
            .url
            .parse()
            .ok()
            .as_ref()
            .and_then(host::fallback);
        if let Some(next) = next.filter(self.allowed) {
            state.session.url = next.into();
        }
    }
}

async fn request(inner: &Inner, ask: &Ask) -> Result<Answer, Error> {
    let (url, body) = {
        let mut state = inner.state();
        let (body, number) = state.session.request(ask);
        let mut url: reqwest::Url = state.session.url.parse().map_err(|_| Error::Unreadable)?;
        if !(inner.allowed)(&url) {
            return Err(Error::Unreadable);
        }
        url.query_pairs_mut().append_pair("rn", &number.to_string());
        (url, body)
    };
    let mut request = inner
        .http
        .post(url)
        .header("content-type", "application/x-protobuf")
        .header("accept", "application/vnd.yt-ump")
        .header("accept-encoding", "identity")
        .body(body);
    if let Some(user_agent) = &inner.user_agent {
        request = request.header("user-agent", user_agent);
    }
    let mut response = tokio::time::timeout(SILENCE * 2, request.send())
        .await
        .map_err(|_| Error::Unreachable)?
        .map_err(|_| Error::Unreachable)?;
    if !response.status().is_success() {
        return Err(Error::Refused(response.status().as_u16()));
    }

    let mut decoder = Decoder::default();
    let mut redirected = false;
    let (mut since, mut received) = (Instant::now(), 0);
    loop {
        let chunk = tokio::select! {
            chunk = tokio::time::timeout(SILENCE, response.chunk()) => chunk
                .map_err(|_| Error::Unreachable)?
                .map_err(|_| Error::Unreachable)?,
            // A seek or a new quality: the rest of this answer may be for
            // where the player no longer is.
            () = inner.asked.notified() => {
                if inner.state().is_served_by(ask) {
                    continue;
                }
                return Ok(Answer::Abandoned);
            }
        };
        let Some(chunk) = chunk else {
            return Ok(Answer::Whole { redirected });
        };
        received += chunk.len();
        if since.elapsed() >= CRAWL {
            let crawling = received < CRAWL_BYTES;
            (since, received) = (Instant::now(), 0);
            if crawling && !inner.state().waiting.is_empty() {
                return Err(Error::Unreachable);
            }
        }
        decoder.push(&chunk);
        while let Some(part) = decoder.next_part().map_err(|_| Error::Unreadable)? {
            let handled = inner.state().session.handle(part)?;
            match handled {
                Handled::Nothing => {}
                Handled::Segment => inner.changed.notify_waiters(),
                Handled::Redirected => redirected = true,
            }
        }
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
