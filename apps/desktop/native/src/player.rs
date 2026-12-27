//! 常驻只有待机帧。切换时保留旧画面直到新资源就绪，同时至多一个解码任务和一个候选请求。
use crate::motion::{frame_at, next_frame, Leg};
use maneki_native::atlas::{self, Clip, Request};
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
    key: Request,
    leg: Option<Leg>,
}

pub struct Player {
    root: PathBuf,
    home: Request,
    idle: Clip,
    active: Option<Active>,
    wanted: Option<Wanted>,
    loading: Option<(Request, JoinHandle<Option<Clip>>)>,
    since: Instant,
    painted: Option<u64>,
    taps: usize,
}

#[derive(Debug, PartialEq)]
pub enum Change {
    None,
    Started,
    Arrived,
    Failed,
}

impl Player {
    pub fn new(root: &Path, key: Request) -> Option<Self> {
        let idle = atlas::load(root, &key)?;
        Some(Self {
            root: root.into(),
            idle,
            home: key,
            active: None,
            wanted: None,
            loading: None,
            since: Instant::now(),
            painted: None,
            taps: 0,
        })
    }

    pub fn character(&self) -> &str {
        &self.home.character
    }
    pub fn edge(&self) -> u32 {
        self.home.edge
    }
    pub fn busy(&self) -> bool {
        self.active.is_some() || self.wanted.is_some()
    }
    pub fn leg(&self) -> Option<&Leg> {
        self.active.as_ref()?.leg.as_ref()
    }
    pub fn travelling(&self) -> bool {
        self.leg().is_some() || self.wanted.as_ref().is_some_and(|w| w.leg.is_some())
    }
    pub fn stop(&mut self, now: Instant) {
        self.wanted = None;
        if self.active.take().is_some() {
            self.since = now;
            self.painted = None;
        }
    }

    pub fn select(&mut self, character: &str, edge: u32) {
        self.wanted = Some(Wanted {
            key: Request::new(character, "idle", edge, false),
            leg: None,
        });
    }

    pub fn resize(&mut self, edge: u32) {
        if let Some(next) = self.wanted.as_mut().filter(|w| w.key.clip == "idle") {
            next.key.edge = edge;
        } else if edge != self.edge() {
            self.wanted = Some(Wanted {
                key: Request {
                    edge,
                    ..self.home.clone()
                },
                leg: None,
            });
        }
    }

    pub fn play(&mut self, clip: &str, leg: Option<Leg>) {
        let key = Request::new(
            self.character(),
            clip,
            self.edge(),
            leg.as_ref().is_some_and(Leg::left),
        );
        self.wanted = Some(Wanted { key, leg });
    }

    pub fn tap(&mut self) {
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
                if key.clip == "idle" {
                    self.home = key;
                    self.idle = clip;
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
        let index = frame_at(self.elapsed(now), 30);
        if self.painted == Some(index) {
            return None;
        }
        self.painted = Some(index);
        Some((
            self.active.as_ref().map_or(&self.idle, |a| &a.clip),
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

    #[test]
    fn a_late_decode_cannot_replace_a_newer_choice_or_restart_a_cancelled_walk() {
        let mut player = Player::new(
            Path::new("target/atlas"),
            Request::new(CHARACTERS[0], "idle", 224, false),
        )
        .unwrap();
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
