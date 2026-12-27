//! 只常驻当前循环状态。切换时保留旧画面直到新资源就绪，同时至多一个解码任务和一个候选请求。
use crate::atlas::{self, Clip, Request};
use crate::motion::{frame_at, next_frame, Leg};
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const CHARACTERS: [&str; 3] = ["starlight-neko", "momo-monkey", "taro-dragon"];
const TAPS: [[&str; 4]; 3] = [
    ["finger-heart", "click-response", "nose-boop", "wave"],
    ["wave", "finger-heart", "jump", "click-response"],
    ["nose-boop", "head-tilt", "look-around", "wave"],
];

struct Active {
    clip: Clip,
    leg: Option<Leg>,
}

struct Wanted {
    base: bool,
    key: Request,
    leg: Option<Leg>,
}

pub struct Player {
    root: PathBuf,
    home: Request,
    idle: Option<Clip>,
    active: Option<Active>,
    wanted: Option<Wanted>,
    loading: Option<(Request, JoinHandle<Option<Clip>>)>,
    since: Instant,
    painted: Option<u64>,
    taps: usize,
    queued: Option<Response>,
    resize_after_action: Option<u32>,
    reduced: bool,
}

enum Response {
    Tap,
    Action(String),
}

#[derive(Debug, PartialEq)]
pub enum Change {
    None,
    Started,
    Arrived,
    Failed,
}

impl Player {
    pub fn new(root: &Path, key: Request) -> Self {
        Self {
            root: root.into(),
            idle: None,
            home: key.clone(),
            active: None,
            wanted: Some(Wanted {
                key,
                leg: None,
                base: true,
            }),
            loading: None,
            since: Instant::now(),
            painted: None,
            taps: 0,
            queued: None,
            resize_after_action: None,
            reduced: false,
        }
    }

    pub fn ready(&self) -> bool {
        self.idle.is_some()
    }
    pub fn matches(&self, character: &str, clip: &str) -> bool {
        let next = self
            .wanted
            .as_ref()
            .filter(|w| w.base)
            .map_or(&self.home, |w| &w.key);
        next.character == character && next.clip == clip
    }
    pub fn reduce_motion(&mut self, reduced: bool) {
        if self.reduced != reduced {
            self.painted = None;
        }
        self.reduced = reduced;
    }

    pub fn character(&self) -> &str {
        &self.home.character
    }
    pub fn edge(&self) -> u32 {
        self.home.edge
    }
    pub fn busy(&self) -> bool {
        self.active.is_some()
            || self.wanted.is_some()
            || self.queued.is_some()
            || self.resize_after_action.is_some()
    }
    pub fn leg(&self) -> Option<&Leg> {
        self.active.as_ref()?.leg.as_ref()
    }
    pub fn travelling(&self) -> bool {
        self.leg().is_some() || self.wanted.as_ref().is_some_and(|w| w.leg.is_some())
    }
    pub fn stop(&mut self, now: Instant) {
        if !self.wanted.as_ref().is_some_and(|w| w.base) {
            self.wanted = None;
        }
        self.queued = None;
        if self.active.take().is_some() {
            self.since = now;
            self.painted = None;
        }
    }

    pub fn select(&mut self, character: &str, edge: u32) {
        self.expression(character, "idle", edge);
    }

    pub fn expression(&mut self, character: &str, clip: &str, edge: u32) {
        self.queued = None;
        self.resize_after_action = None;
        self.taps = 0;
        self.wanted = Some(Wanted {
            base: true,
            key: Request::new(character, clip, edge, false),
            leg: None,
        });
    }

    pub fn resize(&mut self, edge: u32) {
        self.resize_after_action = None;
        if let Some(next) = self.wanted.as_mut().filter(|w| w.base) {
            next.key.edge = edge;
        } else if (self.active.is_some() || self.wanted.is_some()) && !self.travelling() {
            // 短动作加载中或播放中跨屏，播完再按最后一块屏幕的 DPI 载入待机。
            self.resize_after_action = (edge != self.edge()).then_some(edge);
        } else if edge != self.edge() {
            self.wanted = Some(Wanted {
                base: true,
                key: Request {
                    edge,
                    ..self.home.clone()
                },
                leg: None,
            });
        }
    }

    pub fn play(&mut self, clip: &str, leg: Option<Leg>) {
        if self.wanted.as_ref().is_some_and(|w| w.base) {
            if leg.is_none() {
                self.queued = Some(Response::Action(clip.into()));
            }
            return;
        }
        let key = Request::new(
            self.character(),
            clip,
            self.edge(),
            leg.as_ref().is_some_and(Leg::left),
        );
        self.wanted = Some(Wanted {
            key,
            leg,
            base: false,
        });
    }

    pub fn tap(&mut self) {
        if self.busy() {
            self.queued = Some(Response::Tap);
            return;
        }
        let idx = CHARACTERS
            .iter()
            .position(|id| *id == self.character())
            .unwrap_or_default();
        self.play(TAPS[idx][self.taps % 4], None);
        self.taps = self.taps.wrapping_add(1);
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.since)
    }

    pub fn update(&mut self, now: Instant) -> Change {
        if self
            .loading
            .as_ref()
            .is_some_and(|(_, job)| job.is_finished())
        {
            let (key, job) = self.loading.take().unwrap();
            let result = job.join().ok().flatten();
            if self.wanted.as_ref().is_some_and(|next| next.key == key) {
                let wanted = self.wanted.take().unwrap();
                let Some(clip) = result else {
                    return Change::Failed;
                };
                if wanted.base {
                    self.home = key;
                    self.idle = Some(clip);
                    self.active = None;
                } else {
                    self.active = Some(Active {
                        clip,
                        leg: wanted.leg,
                    });
                }
                self.since = now;
                self.painted = None;
                return Change::Started;
            }
        }
        if self.active.is_none() && self.wanted.is_none() {
            if let Some(edge) = self.resize_after_action.take() {
                self.resize(edge);
            }
        }
        if self.active.is_none() && self.wanted.is_none() {
            match self.queued.take() {
                Some(Response::Tap) => self.tap(),
                Some(Response::Action(name)) => self.play(&name, None),
                None => (),
            }
        }
        if let (None, Some(wanted)) = (&self.loading, &self.wanted) {
            let key = wanted.key.clone();
            let root = self.root.clone();
            let Ok(job) = thread::Builder::new().spawn(move || atlas::load(&root, &key)) else {
                self.wanted = None;
                return Change::Failed;
            };
            self.loading = Some((wanted.key.clone(), job));
        }
        if let Some(active) = &self.active {
            let elapsed = self.elapsed(now);
            let done = match &active.leg {
                Some(leg) => elapsed >= leg.duration,
                None => frame_at(elapsed, 30) >= active.clip.frame_count() as u64,
            };
            if done {
                self.active = None;
                self.since = now;
                self.painted = None;
                return Change::Arrived;
            }
        }
        Change::None
    }

    pub fn frame(&mut self, now: Instant) -> Option<(&Clip, usize)> {
        let idle = self.idle.as_ref()?;
        let index = if self.reduced && self.active.is_none() {
            0
        } else {
            frame_at(self.elapsed(now), 30)
        };
        if self.painted == Some(index) {
            return None;
        }
        self.painted = Some(index);
        Some((
            self.active.as_ref().map_or(idle, |a| &a.clip),
            index as usize,
        ))
    }

    pub fn next(&self, now: Instant) -> Instant {
        let hz = if self.leg().is_some() { 60 } else { 30 };
        self.since + next_frame(self.elapsed(now), hz)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const TEST_ROOT: &str = if cfg!(feature = "vp9") {
        "target/vp9"
    } else {
        "target/atlas"
    };

    #[test]
    fn task_states_loop_and_survive_motion_interruptions_and_action_playback() {
        let mut player = Player::new(
            Path::new(TEST_ROOT),
            Request::new(CHARACTERS[0], "idle", 224, false),
        );
        let end = Instant::now() + Duration::from_secs(10);
        let wait = |player: &mut Player| {
            while player.update(Instant::now()) != Change::Started {
                assert!(Instant::now() < end);
                thread::sleep(Duration::from_millis(4));
            }
        };
        wait(&mut player);
        player.expression(CHARACTERS[1], "working", 224);
        player.stop(Instant::now());
        player.resize(280);
        wait(&mut player);
        assert_eq!(
            player.home,
            Request::new(CHARACTERS[1], "working", 280, false)
        );
        assert_eq!(
            player.update(Instant::now() + Duration::from_secs(8)),
            Change::None
        );
        player.play("wave", None);
        wait(&mut player);
        assert_eq!(
            player.update(Instant::now() + Duration::from_secs(8)),
            Change::Arrived
        );
        assert_eq!(player.home.clip, "working");
        player.expression(CHARACTERS[1], "waiting", 280);
        player.expression(CHARACTERS[1], "idle", 280);
        wait(&mut player);
        assert_eq!(player.home.clip, "idle");
    }

    #[test]
    fn reduced_motion_holds_the_first_frame_but_allows_requested_actions() {
        let mut player = Player::new(
            Path::new(TEST_ROOT),
            Request::new(CHARACTERS[0], "idle", 224, false),
        );
        player.reduce_motion(true);
        let end = Instant::now() + Duration::from_secs(10);
        while !player.ready() && Instant::now() < end {
            player.update(Instant::now());
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(player.frame(Instant::now()).unwrap().1, 0);
        assert!(player
            .frame(Instant::now() + Duration::from_secs(2))
            .is_none());
        player.tap();
        while player.update(Instant::now()) != Change::Started && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            player
                .frame(Instant::now() + Duration::from_millis(100))
                .unwrap()
                .1
                >= 3
        );
    }

    #[test]
    fn dpi_changes_preserve_loading_and_active_responses_then_use_the_latest_size() {
        let mut player = Player::new(
            Path::new(TEST_ROOT),
            Request::new(CHARACTERS[0], "idle", 224, false),
        );
        let end = Instant::now() + Duration::from_secs(10);
        let mut now = Instant::now();
        while !player.ready() && Instant::now() < end {
            player.update(now);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(player.ready());
        player.play("dance", None);
        player.update(now);
        player.resize(336);
        let mut started = Vec::new();
        while player.busy() && Instant::now() < end {
            if player.update(now) == Change::Started {
                started.push((player.active.is_some(), player.edge()));
                if started.len() == 1 {
                    player.resize(224);
                    player.resize(280);
                    player.tap();
                }
            }
            thread::sleep(Duration::from_millis(5));
            now += Duration::from_millis(100);
        }
        assert_eq!(started, [(true, 224), (false, 280), (true, 280)]);
        assert!(!player.busy());
    }

    #[test]
    fn taps_never_cancel_a_character_or_dpi_switch_and_queue_once() {
        let mut player = Player::new(
            Path::new(TEST_ROOT),
            Request::new(CHARACTERS[0], "idle", 224, false),
        );
        player.select(CHARACTERS[1], 224);
        player.update(Instant::now());
        player.resize(336);
        for _ in 0..5 {
            player.tap();
        }
        let mut started = 0;
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut now = Instant::now();
        while player.busy() && Instant::now() < deadline {
            if player.update(now) == Change::Started {
                started += 1;
            }
            thread::sleep(Duration::from_millis(5));
            now += Duration::from_millis(100);
        }
        assert_eq!(player.character(), CHARACTERS[1]);
        assert_eq!(player.edge(), 336);
        assert_eq!(
            started, 2,
            "first show the new character, then one response"
        );
        assert!(!player.busy());
        for _ in 0..5 {
            player.tap();
        }
        started = 0;
        while player.busy() && Instant::now() < deadline {
            if player.update(now) == Change::Started {
                started += 1;
            }
            thread::sleep(Duration::from_millis(5));
            now += Duration::from_millis(100);
        }
        assert_eq!(started, 2, "an active response plus a single queued reply");
    }

    #[test]
    fn a_late_decode_cannot_replace_a_newer_choice_or_restart_a_cancelled_walk() {
        let mut player = Player::new(
            Path::new(TEST_ROOT),
            Request::new(CHARACTERS[0], "idle", 224, false),
        );
        player.select(CHARACTERS[1], 224);
        player.update(Instant::now());
        player.select(CHARACTERS[2], 280);
        let end = Instant::now() + Duration::from_secs(10);
        while player.busy() && Instant::now() < end {
            player.update(Instant::now());
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(player.character(), CHARACTERS[2]);
        assert_eq!(player.edge(), 280);
        let leg =
            crate::motion::Area::new((0, 0, 1920, 1080), 280).plan(Default::default(), false, 41);
        player.play("walk", leg);
        player.update(Instant::now());
        player.stop(Instant::now());
        while player.loading.is_some() && Instant::now() < end {
            player.update(Instant::now());
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!player.travelling());
        assert!(!player.busy());
    }
}
