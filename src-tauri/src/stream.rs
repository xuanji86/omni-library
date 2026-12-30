//! Audio for the WebView player over a link that comes and goes.
//!
//! WebKit asks for a block half a second before it needs it, reports it as
//! buffered at once, runs its clock on when it is late, and never asks again
//! when it failed. So sound is read well ahead here, a block is retried until
//! it arrives, and the player hears about a link that stopped delivering.
use std::{
    collections::VecDeque,
    sync::{mpsc, Arc, Condvar, Mutex, MutexGuard},
    time::{Duration, Instant},
};
use tauri::http::HeaderValue;

pub type Block = (HeaderValue, Vec<u8>);
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Span {
    pub start: u64,
    /// The last byte, as in a Range header.
    pub end: u64,
    pub head: bool,
}
pub enum Failure {
    /// The server answered. Asking again gives the same result.
    Refused(String),
    Link(String),
}
pub type Fetch = Arc<dyn Fn(Span, Duration) -> Result<Block, Failure> + Send + Sync>;

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Link {
    pub play: String,
    /// late (silence by now), waiting (trouble), ok (it came after all),
    /// lost (gave up) or refused (by the server)
    pub state: &'static str,
    /// Milliseconds since the player asked for the block.
    pub since: u64,
}

#[derive(Clone, Copy)]
pub struct Patience {
    late: Duration,
    warn: Duration,
    again: Duration,
    limit: Duration,
}
pub const PATIENCE: Patience = Patience {
    late: Duration::from_millis(1500),
    warn: Duration::from_secs(5),
    again: Duration::from_secs(8),
    limit: Duration::from_secs(300),
};
/// Two to four minutes of a spoken chapter.
const AHEAD: u64 = 2 * 1024 * 1024;
const STEP: u64 = 128 * 1024;
const BEHIND: u64 = 512 * 1024;
/// Smaller reads look at tags and tables, not at sound.
const SOUND: u64 = 1024;
/// A request follows a seek sooner than this, and what was read has arrived.
const QUIET: Duration = Duration::from_millis(200);
const STOPPED: &str = "播放已切换";

struct Ahead {
    serial: u64,
    start: u64,
    bytes: Vec<u8>,
    mime: HeaderValue,
    goal: u64,
    /// Doubles with every block of sound, so a look around costs little data.
    window: u64,
    reading: bool,
    failed: bool,
}
impl Ahead {
    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
}
#[derive(Default)]
struct State {
    play: String,
    /// Where the next block starts if the player reads on.
    tail: u64,
    serial: u64,
    /// When a block last came over the network.
    arrived: Option<Instant>,
    /// Counts the times that one came after a long silence.
    revived: u64,
    ahead: Option<Ahead>,
    /// Plays that another one replaced. A request that one of them left behind
    /// must not take the place of the chapter on screen.
    retired: VecDeque<String>,
    /// Requests of the player that still wait for their bytes.
    busy: u32,
    /// When one of them last came or was answered.
    stirred: Option<Instant>,
}
impl State {
    fn deliver(&mut self, again: Duration) {
        let now = Instant::now();
        if self.arrived.is_none_or(|last| now - last >= again) {
            self.revived += 1;
        }
        self.arrived = Some(now);
    }
}
/// The play on screen. Another one, or `stop`, ends its reads and retries.
#[derive(Clone, Default)]
pub struct Plays(Arc<(Mutex<State>, Condvar)>);

/// One request of the player.
pub struct Want<'a> {
    pub play: &'a str,
    pub size: u64,
    pub span: Span,
    /// Hidden libraries are never kept in memory.
    pub keep: bool,
    pub notify: &'a dyn Fn(Link),
}
struct Wait<'a> {
    want: &'a Want<'a>,
    patience: Patience,
    begun: Instant,
    /// How many of late and waiting were told.
    told: usize,
}
impl Wait<'_> {
    fn tell(&self, state: &'static str) {
        (self.want.notify)(Link {
            play: self.want.play.into(),
            state,
            since: self.begun.elapsed().as_millis() as u64,
        })
    }
    fn tick(&mut self) -> Duration {
        let steps = [
            (self.patience.late, "late"),
            (self.patience.warn, "waiting"),
        ];
        while let Some((after, state)) = steps.get(self.told) {
            if self.begun.elapsed() < *after {
                break;
            }
            self.told += 1;
            self.tell(state);
        }
        self.patience.late / 15
    }
    fn done(&self) {
        if self.told > 0 {
            self.tell("ok")
        }
    }
}

impl Plays {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0 .0.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn stop(&self) {
        self.switch(&mut self.state(), "");
    }
    fn switch(&self, state: &mut State, play: &str) {
        let mut old = std::mem::take(state);
        old.retired.push_back(old.play);
        if old.retired.len() > 8 {
            old.retired.pop_front();
        }
        *state = State {
            play: play.into(),
            // A reader of an earlier play must never find its number again.
            serial: old.serial,
            arrived: old.arrived,
            revived: old.revived,
            retired: old.retired,
            ..State::default()
        };
        self.0 .1.notify_all();
    }

    /// Returns once the player has all that it asked for. Only then is it safe
    /// to start it (see `begin` in steadyAudio.ts).
    pub fn quiet(&self, play: &str) {
        let mut state = self.state();
        while state.play == play {
            let since = state.stirred.map_or(QUIET, |at| at.elapsed());
            if state.busy == 0 && since >= QUIET {
                return;
            }
            let pause = QUIET.saturating_sub(since).max(QUIET / 10);
            state = self
                .0
                 .1
                .wait_timeout(state, pause)
                .map_or_else(|e| e.into_inner().0, |r| r.0);
        }
    }
    fn stir(&self, play: &str, change: i32) {
        let mut state = self.state();
        if state.play == play {
            state.busy = state.busy.saturating_add_signed(change);
            state.stirred = Some(Instant::now());
            self.0 .1.notify_all();
        }
    }

    pub fn read(&self, want: Want, fetch: &Fetch, patience: Patience) -> Result<Block, String> {
        self.enter(want.play)?;
        self.stir(want.play, 1);
        let play = want.play;
        let result = self.deliver(want, fetch, patience);
        self.stir(play, -1);
        result
    }
    fn enter(&self, play: &str) -> Result<(), String> {
        let mut state = self.state();
        if state.play != play {
            if !state.play.is_empty() && state.retired.iter().any(|old| old == play) {
                return Err(STOPPED.into());
            }
            self.switch(&mut state, play);
        }
        Ok(())
    }
    fn deliver(&self, want: Want, fetch: &Fetch, patience: Patience) -> Result<Block, String> {
        let mut state = self.state();
        let mut wait = Wait {
            want: &want,
            patience,
            begun: Instant::now(),
            told: 0,
        };
        let Span { start, end, head } = want.span;
        while !head && state.play == want.play {
            let Some(ahead) = state.ahead.as_mut().filter(|a| a.start <= start) else {
                break;
            };
            if end < ahead.end() {
                let from = (start - ahead.start) as usize;
                let bytes = ahead.bytes[from..from + (end - start + 1) as usize].to_vec();
                let mime = ahead.mime.clone();
                if end - start >= SOUND {
                    ahead.window = (ahead.window * 2).min(AHEAD);
                }
                // Refill in one go once half of it is used.
                if ahead.end() < end + 1 + ahead.window / 2 {
                    ahead.goal = (end + 1 + ahead.window).min(want.size);
                }
                let old = start.saturating_sub(BEHIND).saturating_sub(ahead.start) as usize;
                ahead.bytes.drain(..old);
                ahead.start += old as u64;
                self.advance(ahead, want.play, fetch, patience);
                drop(state);
                wait.done();
                return Ok((mime, bytes));
            }
            // Only wait for bytes that are being read on the way there.
            if ahead.failed || start > ahead.end().max(ahead.goal) {
                break;
            }
            ahead.goal = ahead.goal.max(end + 1);
            self.advance(ahead, want.play, fetch, patience);
            let tick = wait.tick();
            state = self
                .0
                 .1
                .wait_timeout(state, tick)
                .map_or_else(|e| e.into_inner().0, |r| r.0);
        }
        // The player went elsewhere. Reading on here would only slow it down.
        if let Some(ahead) = state.ahead.as_mut().filter(|_| end - start >= SOUND) {
            ahead.goal = ahead.end();
        }
        drop(state);
        let block = self.insist(want.play, want.span, fetch, &mut wait)?;
        wait.done();
        let mut state = self.state();
        if head || state.play != want.play {
            return Ok(block);
        }
        // Tags and tables are read here and there, sound is read in order.
        let follows = state.tail == start && end - start >= SOUND;
        state.tail = end + 1;
        if want.keep && follows && end + 1 < want.size {
            state.serial += 1;
            let mut ahead = Ahead {
                serial: state.serial,
                start: end + 1,
                bytes: vec![],
                mime: block.0.clone(),
                goal: (end + 1 + STEP).min(want.size),
                window: STEP,
                reading: false,
                failed: false,
            };
            self.advance(&mut ahead, want.play, fetch, patience);
            state.ahead = Some(ahead);
        }
        Ok(block)
    }

    fn advance(&self, ahead: &mut Ahead, play: &str, fetch: &Fetch, patience: Patience) {
        if ahead.reading || ahead.end() >= ahead.goal {
            return;
        }
        ahead.reading = true;
        let (plays, play, fetch, serial) =
            (self.clone(), play.to_owned(), fetch.clone(), ahead.serial);
        std::thread::spawn(move || loop {
            let span = {
                let mut state = plays.state();
                let Some(ahead) = state.ahead.as_mut().filter(|a| a.serial == serial) else {
                    return;
                };
                if ahead.end() >= ahead.goal {
                    ahead.reading = false;
                    return;
                }
                Span {
                    start: ahead.end(),
                    end: (ahead.end() + STEP).min(ahead.goal) - 1,
                    head: false,
                }
            };
            // Being slow back here is not trouble yet. A request that runs dry says so.
            let quiet = Want {
                play: &play,
                size: 0,
                span,
                keep: true,
                notify: &|_| {},
            };
            let mut wait = Wait {
                want: &quiet,
                patience,
                begun: Instant::now(),
                told: 0,
            };
            let result = plays.insist(&play, span, &fetch, &mut wait);
            let mut state = plays.state();
            if let Some(ahead) = state.ahead.as_mut().filter(|a| a.serial == serial) {
                match result {
                    Ok((_, bytes)) => ahead.bytes.extend(bytes),
                    Err(_) => (ahead.reading, ahead.failed) = (false, true),
                }
                let stop = ahead.failed;
                drop(state);
                plays.0 .1.notify_all();
                if stop {
                    return;
                }
            }
        });
    }

    /// Ask until the block arrives. A connection that died with the tunnel only
    /// fails at its timeout, so a fresh attempt starts beside it. The old one
    /// may still win on a slow link.
    // lazy: stopping playback does not end the retries of the last block. They
    // end with the next play, a disconnect or the limit.
    fn insist(
        &self,
        play: &str,
        span: Span,
        fetch: &Fetch,
        wait: &mut Wait,
    ) -> Result<Block, String> {
        let Patience { again, limit, .. } = wait.patience;
        let begun = Instant::now();
        let (tx, rx) = mpsc::channel();
        let (mut running, mut next, mut last) = (0, begun, begun);
        let (mut most, mut revived) = (3, self.state().revived);
        loop {
            {
                let state = self.state();
                if state.play != play {
                    break;
                }
                // Another block got through after a silence, so the link is back.
                // Do not sit out the timeouts of connections that died with it.
                if state.revived != revived && last.elapsed() > again / 8 {
                    (most, next) = (4, Instant::now());
                }
                revived = state.revived;
            }
            if begun.elapsed() >= limit {
                wait.tell("lost");
                return Err("连接已断开".into());
            }
            let tick = wait.tick();
            if running < most && Instant::now() >= next {
                let (tx, fetch) = (tx.clone(), fetch.clone());
                std::thread::spawn(move || {
                    let _ = tx.send(fetch(span, again * 3));
                });
                running += 1;
                last = Instant::now();
                next = last + again;
            }
            match rx.recv_timeout(tick) {
                Ok(Ok(block)) => {
                    self.state().deliver(again);
                    return Ok(block);
                }
                Ok(Err(Failure::Refused(e))) => {
                    wait.tell("refused");
                    return Err(e);
                }
                Ok(Err(Failure::Link(_))) => {
                    running = (running - 1).max(0);
                    next = next.min(Instant::now() + again / 8);
                }
                Err(_) => {}
            }
        }
        Err(STOPPED.into())
    }
}

#[tauri::command]
pub async fn audio_quiet(app: tauri::AppHandle, play: String) {
    use tauri::Manager;
    let wait = move || app.state::<Plays>().quiet(&play);
    let _ = tauri::async_runtime::spawn_blocking(wait).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

    const SIZE: u64 = 8 * 1024 * 1024;
    const QUICK: Patience = Patience {
        late: Duration::from_millis(30),
        warn: Duration::from_millis(100),
        again: Duration::from_millis(200),
        limit: Duration::from_millis(1200),
    };
    /// A server whose link can die. A dead attempt hangs until its timeout.
    #[derive(Default)]
    struct Server {
        dead: Mutex<bool>,
        refuse: Mutex<bool>,
        /// This place never arrives, whatever the link does.
        stuck: Mutex<Option<u64>>,
        live: AtomicU64,
        most: AtomicU64,
        slow: Mutex<Duration>,
        asked: Mutex<Vec<Span>>,
        sent: AtomicU64,
    }
    impl Server {
        fn fetch(self: &Arc<Self>) -> Fetch {
            let me = self.clone();
            Arc::new(move |span, limit| {
                me.asked.lock().unwrap().push(span);
                if *me.refuse.lock().unwrap() {
                    return Err(Failure::Refused("gone".into()));
                }
                if *me.stuck.lock().unwrap() == Some(span.start) {
                    me.most.fetch_max(me.live.fetch_add(1, SeqCst) + 1, SeqCst);
                    std::thread::sleep(limit);
                    me.live.fetch_sub(1, SeqCst);
                    return Err(Failure::Link("timeout".into()));
                }
                if *me.dead.lock().unwrap() {
                    std::thread::sleep(limit);
                    return Err(Failure::Link("timeout".into()));
                }
                std::thread::sleep(Duration::from_millis(2) + *me.slow.lock().unwrap());
                me.sent.fetch_add(span.end - span.start + 1, SeqCst);
                Ok((
                    HeaderValue::from_static("audio/mpeg"),
                    (span.start..=span.end).map(|i| (i % 251) as u8).collect(),
                ))
            })
        }
    }
    struct Player {
        plays: Plays,
        fetch: Fetch,
        seen: Mutex<Vec<&'static str>>,
    }
    impl Player {
        fn new(server: &Arc<Server>) -> Self {
            Self {
                plays: Plays::default(),
                fetch: server.fetch(),
                seen: Default::default(),
            }
        }
        fn read(&self, play: &str, start: u64, len: u64, keep: bool) -> Result<(), String> {
            let span = Span {
                start,
                end: start + len - 1,
                head: false,
            };
            let notify = |l: Link| {
                assert_eq!(l.play, play);
                self.seen.lock().unwrap().push(l.state)
            };
            let want = Want {
                play,
                size: SIZE,
                span,
                keep,
                notify: &notify,
            };
            let (_, bytes) = self.plays.read(want, &self.fetch, QUICK)?;
            assert_eq!(bytes.len() as u64, len);
            assert!((start..).zip(&bytes).all(|(i, b)| *b == (i % 251) as u8));
            Ok(())
        }
        fn seen(&self) -> Vec<&'static str> {
            std::mem::take(&mut *self.seen.lock().unwrap())
        }
    }
    fn until(what: &str, check: impl Fn() -> bool) {
        let begun = Instant::now();
        while !check() {
            assert!(begun.elapsed() < Duration::from_secs(5), "{what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn sound_already_read_outlives_the_link_and_a_dry_buffer_reports_it() {
        let server = Arc::new(Server::default());
        let p = Player::new(&server);
        // Tables at both ends, then sound in order.
        p.read("a", 0, 100, true).unwrap();
        p.read("a", SIZE - 50, 50, true).unwrap();
        p.read("a", 100, 20, true).unwrap();
        assert!(p.plays.state().ahead.is_none(), "tables are not sound");
        p.read("a", 1000, 50_000, true).unwrap();
        let mut at = 51_000;
        let rest = |p: &Player| {
            until("reader rests", || {
                p.plays.state().ahead.as_ref().is_some_and(|a| !a.reading)
            });
            p.plays.state().ahead.as_ref().unwrap().end()
        };
        let next = |at: &mut u64| {
            p.read("a", *at, 50_000, true).unwrap();
            *at += 50_000;
        };
        next(&mut at);
        assert!(rest(&p) <= at + STEP, "a look around must stay cheap");
        for _ in 0..8 {
            next(&mut at);
            rest(&p);
        }
        let ready = rest(&p);
        assert!(ready >= at + AHEAD / 2);
        *server.dead.lock().unwrap() = true;
        while at + 50_000 <= ready {
            next(&mut at);
        }
        assert_eq!(p.seen(), [""; 0], "the listener noticed nothing");
        std::thread::scope(|s| {
            let last = s.spawn(|| p.read("a", at, 50_000, true));
            until("a dry buffer says so", || {
                p.seen.lock().unwrap().contains(&"waiting")
            });
            *server.dead.lock().unwrap() = false;
            last.join().unwrap().unwrap();
        });
        assert_eq!(p.seen(), ["late", "waiting", "ok"]);
        // Moving around and back still returns the right bytes.
        for start in [6_000_000, 9000, at + 60_000, 6_050_000] {
            p.read("a", start, 40_000, true).unwrap();
            p.read("a", start + 40_000, 40_000, true).unwrap();
        }
    }

    #[test]
    fn the_end_of_a_wait_is_always_reported_or_replaced() {
        let server = Arc::new(Server::default());
        let p = Player::new(&server);
        *server.dead.lock().unwrap() = true;
        assert!(p.read("a", 0, 10, true).is_err());
        assert_eq!(p.seen(), ["late", "waiting", "lost"]);
        *server.refuse.lock().unwrap() = true;
        assert!(p.read("a", 0, 10, true).is_err());
        assert_eq!(p.seen(), ["refused"]);
        *server.refuse.lock().unwrap() = false;
        // Another chapter, or a disconnect, ends the wait without a word.
        for end in [
            (|p| p.read("b", 0, 10, true).map_or((), |_| ())) as fn(&Player),
            |p| p.plays.stop(),
        ] {
            std::thread::scope(|s| {
                let old = s.spawn(|| p.read("c", 0, 10, true));
                until("asked", || p.plays.state().play == "c");
                let begun = Instant::now();
                s.spawn(|| end(&p));
                assert_eq!(old.join().unwrap(), Err(STOPPED.into()));
                assert!(begun.elapsed() < Duration::from_millis(400));
                p.plays.stop();
            });
        }
    }

    #[test]
    fn large_blocks_are_read_ahead_too_and_stuck_ones_follow_the_first() {
        let server = Arc::new(Server::default());
        let p = Player::new(&server);
        let len = 350_000;
        let mut at = 0;
        for _ in 0..6 {
            p.read("a", at, len, true).unwrap();
            at += len;
            until("reader rests", || {
                p.plays.state().ahead.as_ref().is_none_or(|a| !a.reading)
            });
        }
        let ready = p.plays.state().ahead.as_ref().unwrap().end();
        assert!(ready >= at + AHEAD / 2, "{ready} {at}");
        // Three requests hang at different moments. Once one gets through, the
        // others do not sit out the timeouts of their dead connections.
        *server.dead.lock().unwrap() = true;
        let far = |i: u64| 7_000_000 + i * 100_000;
        std::thread::scope(|s| {
            let waits: Vec<_> = (0..3)
                .map(|i| {
                    std::thread::sleep(Duration::from_millis(60));
                    let p = &p;
                    s.spawn(move || p.read("a", far(i), 10_000, true))
                })
                .collect();
            std::thread::sleep(Duration::from_millis(460));
            *server.dead.lock().unwrap() = false;
            let begun = Instant::now();
            for wait in waits {
                wait.join().unwrap().unwrap();
            }
            assert!(begun.elapsed() < QUICK.again, "{:?}", begun.elapsed());
        });
    }

    #[test]
    fn a_slow_link_gets_no_extra_copies_of_a_block() {
        let server = Arc::new(Server::default());
        let p = Player::new(&server);
        // Blocks keep coming, each longer after the last attempt than a restart waits.
        *server.slow.lock().unwrap() = QUICK.again / 2;
        p.read("a", 0, 50_000, true).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                for i in 1..8 {
                    p.read("a", 1_000_000 * i, 10, true).unwrap();
                }
            });
            let far = 7_900_000;
            *server.stuck.lock().unwrap() = Some(far);
            assert!(p.read("a", far, 10_000, true).is_err());
            assert!(server.most.load(SeqCst) <= 4);
        });
    }

    #[test]
    fn sound_elsewhere_ends_reading_at_the_old_place() {
        let server = Arc::new(Server::default());
        let p = Player::new(&server);
        for i in 0..8 {
            p.read("a", i * 50_000, 50_000, true).unwrap();
        }
        *server.slow.lock().unwrap() = Duration::from_millis(20);
        p.read("a", 400_000, 50_000, true).unwrap();
        p.read("a", 6_000_000, 50_000, true).unwrap();
        std::thread::sleep(Duration::from_millis(60));
        let old = || {
            let asked = server.asked.lock().unwrap();
            asked.iter().filter(|s| s.start < 6_000_000).count()
        };
        let before = old();
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(old(), before);
    }

    #[test]
    fn quiet_waits_for_every_byte_that_was_asked_for() {
        let server = Arc::new(Server::default());
        let p = Player::new(&server);
        p.read("a", 0, 10, true).unwrap();
        *server.dead.lock().unwrap() = true;
        let begun = Instant::now();
        std::thread::scope(|s| {
            let read = s.spawn(|| p.read("a", 5_000_000, 50_000, true));
            until("asked", || p.plays.state().busy == 1);
            let calm = s.spawn(|| {
                p.plays.quiet("a");
                begun.elapsed()
            });
            std::thread::sleep(QUIET + Duration::from_millis(150));
            assert!(!calm.is_finished());
            *server.dead.lock().unwrap() = false;
            read.join().unwrap().unwrap();
            let there = begun.elapsed();
            assert!(calm.join().unwrap() >= there + QUIET - Duration::from_millis(20));
        });
        // Another chapter needs no wait for this one.
        *server.dead.lock().unwrap() = true;
        std::thread::scope(|s| {
            s.spawn(|| p.read("a", 7_000_000, 10, true));
            until("asked", || p.plays.state().busy == 1);
            let calm = s.spawn(|| p.plays.quiet("a"));
            p.plays.stop();
            calm.join().unwrap();
        });
    }

    #[test]
    fn a_request_left_over_from_the_last_chapter_changes_nothing() {
        let server = Arc::new(Server::default());
        let p = Player::new(&server);
        p.read("old", 0, 10, true).unwrap();
        *server.dead.lock().unwrap() = true;
        std::thread::scope(|s| {
            let new = s.spawn(|| p.read("new", 0, 10, true));
            until("asked", || p.plays.state().play == "new");
            assert_eq!(p.read("old", 10, 10, true), Err(STOPPED.into()));
            *server.dead.lock().unwrap() = false;
            new.join().unwrap().unwrap();
        });
    }

    #[test]
    fn hidden_libraries_are_not_read_ahead_or_kept() {
        let server = Arc::new(Server::default());
        let p = Player::new(&server);
        for i in 1..6 {
            p.read("a", i * 1000, 1000, false).unwrap();
        }
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(server.sent.load(SeqCst), 5000);
        assert!(p.plays.state().ahead.is_none());
    }
}
