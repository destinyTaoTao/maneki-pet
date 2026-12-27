use super::*;
use crate::desktop::{Command, Display, Frontend};
use crate::menu::{bubble::Bubble, panel::Panel};
use crate::motion::{Inertia, Mode, Slide};
use crate::player::CHARACTERS;
use serde_json::Value;
use windows::Win32::Foundation::POINT;

#[derive(Default)]
pub(super) struct Daily {
    port: Option<Frontend>,
    panel: Option<Panel>,
    bubble: Option<Bubble>,
    state: Option<Display>,
    preview: Option<Instant>,
    warning_until: Option<Instant>,
    offline: bool,
    automatic: bool,
    fullscreen: bool,
    slide: Option<Slide>,
    inertia: Option<Inertia>,
    manual: bool,
    peeked: bool,
    previous: Option<[bool; 5]>,
    last_scan: Option<Instant>,
    hovering: Option<(Instant, bool)>,
    pub(super) last_frame: Option<usize>,
    last_position: Option<Point>,
}

impl Daily {
    pub fn attached(&self) -> bool {
        self.port.is_some()
    }
    pub fn send(&self, value: Value) {
        if let Some(link) = &self.port {
            link.control.send(value);
        }
    }
    pub fn in_motion(&self) -> bool {
        self.slide.is_some() || self.inertia.is_some()
    }
    pub fn cancel_motion(&mut self) {
        self.slide = None;
        self.inertia = None;
        self.manual = false;
    }
    fn mode(&self) -> Mode {
        self.state.as_ref().map_or(Mode::Off, |s| s.motion)
    }
    fn through(&self) -> bool {
        self.state.as_ref().is_some_and(|s| s.through)
    }
    fn available(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|s| s.connected && s.available && !s.dnd && s.clip == "idle")
            && self.panel.is_none()
            && self.bubble.is_none()
            && !self.fullscreen
    }
}

impl Viewer {
    pub fn attach(&mut self, port: Frontend) {
        self.daily.port = Some(port);
    }

    pub(super) fn receive(&mut self) -> Result<bool> {
        while let Some(message) = self.daily.port.as_mut().and_then(Frontend::next) {
            let now = Instant::now();
            match message {
                Command::Exit => return Ok(true),
                Command::Show => {
                    self.pause(now);
                    self.recover()?;
                    if self.visible {
                        self.pet.show();
                    }
                    self.daily.send(json!({"action":"show"}));
                }
                Command::Position { value: [x, y] }
                    if !self.visible || self.daily.state.is_none() =>
                {
                    if x.unsigned_abs() <= 131072 && y.unsigned_abs() <= 131072 {
                        let point = Point { x, y };
                        self.position = win::area(point, self.surface.edge)?.clamp(point);
                        if self.visible {
                            self.pet.move_to(self.position)?;
                        }
                    }
                }
                Command::Display(view) => {
                    if !CHARACTERS.contains(&view.character.as_str()) || !valid_state(&view.clip) {
                        continue;
                    }
                    if self.daily.offline {
                        self.daily.offline = false;
                        self.daily.bubble = None;
                        self.daily.previous = None;
                    }
                    let old = self.daily.state.as_ref();
                    let change =
                        old.is_none_or(|v| v.character != view.character || v.clip != view.clip);
                    if old.is_none_or(|v| v.top != view.top || v.through != view.through) {
                        self.pet.style(view.top, view.through)?;
                    }
                    let mode_changed = self.daily.mode() != view.motion;
                    if mode_changed || (!view.available && !self.daily.manual) || change {
                        self.pause(now);
                        if mode_changed || (!view.available && self.drag.is_none()) {
                            self.recover()?;
                        }
                    }
                    if change {
                        self.daily.preview = None;
                        self.daily.automatic = false;
                        if !self.player.matches(&view.character, &view.clip) {
                            self.player.expression(
                                &view.character,
                                &view.clip,
                                win::edge(self.pet.0),
                            );
                        }
                    }
                    if view.through && !self.daily.through() {
                        self.dismiss_panel();
                    }
                    self.daily.state = Some(view);
                }
                Command::Play { clip, auto } => {
                    if !auto || (!self.reduced && !self.player.busy() && self.daily.available()) {
                        self.pause(now);
                        self.daily.automatic = auto;
                        self.player.play(&clip, None);
                    }
                }
                Command::Preview { clip } => {
                    if clip.is_empty() {
                        self.end_preview();
                    } else if valid_state(&clip) {
                        if let Some(view) = &self.daily.state {
                            self.player
                                .expression(&view.character, &clip, win::edge(self.pet.0));
                            self.daily.preview = Some(now + Duration::from_secs(3));
                        }
                    }
                }
                Command::StopAutomatic if self.daily.automatic => {
                    self.player.stop(now);
                    self.daily.automatic = false;
                }
                Command::Restore => {
                    if !self.player.travelling() {
                        self.player.stop(now);
                    }
                }
                Command::Page(content) => {
                    self.pause(now);
                    self.daily.bubble = None;
                    let character = self
                        .daily
                        .state
                        .as_ref()
                        .map_or(self.player.character(), |s| s.character.as_str());
                    if let Some(panel) = self.daily.panel.as_mut() {
                        if panel.replace(content, character).is_err() {
                            self.dismiss_panel();
                        }
                    } else {
                        self.daily.panel = Panel::new(&self.pet, character, content).ok();
                        if self.daily.panel.is_none() {
                            self.daily.send(json!({"action":"close"}));
                        }
                    }
                    if let Some(panel) = self.daily.panel.as_ref() {
                        self.daily.send(panel.presented());
                    }
                }
                Command::Close => {
                    self.daily.panel = None;
                    self.end_preview();
                }
                Command::Bubble {
                    id,
                    text,
                    heading,
                    more,
                    compact,
                } => {
                    if !more.is_empty()
                        && self.daily.bubble.as_ref().is_some_and(|bubble| {
                            bubble.id == id && bubble.update_more(&more).is_ok()
                        })
                    {
                        continue;
                    }
                    self.daily.bubble = None;
                    if !text.is_empty() {
                        self.pause(now);
                        self.daily.bubble = Bubble::open(
                            &self.pet,
                            id,
                            &heading,
                            &text,
                            &more,
                            self.daily.through(),
                            compact,
                        )
                        .ok();
                    }
                }
                Command::Offline | Command::Warning => {
                    let offline = matches!(message, Command::Offline);
                    if offline {
                        self.pause(now);
                        self.daily.offline = true;
                        if let Some(view) = self.daily.state.as_mut() {
                            view.connected = false;
                        }
                    }
                    self.daily.warning_until = Some(now + Duration::from_secs(5));
                    self.daily.bubble = Bubble::open(
                        &self.pet,
                        0,
                        "小招",
                        if offline {
                            crate::text::CONTROLLER_UNAVAILABLE
                        } else {
                            crate::text::STORAGE_UNAVAILABLE
                        },
                        "",
                        self.daily.through(),
                        false,
                    )
                    .ok();
                }
                _ => {}
            }
        }
        Ok(false)
    }

    fn end_preview(&mut self) {
        if self.daily.preview.take().is_some() {
            if let Some(view) = &self.daily.state {
                self.player
                    .expression(&view.character, &view.clip, win::edge(self.pet.0));
            }
        }
    }

    pub(super) fn route(&mut self, msg: &MSG) -> bool {
        if self.daily.panel.as_mut().is_some_and(|p| p.route(msg)) {
            return true;
        }
        if let Some(b) = &self.daily.bubble {
            if !self.daily.through() && b.key(self.pet.0, msg) {
                self.daily.last_scan = None;
                return true;
            }
            if let Some(more) = b.activate(msg) {
                self.daily
                    .send(json!({"action":"bubble","id":b.id,"more":more}));
                self.daily.bubble = None;
                return true;
            }
        }
        false
    }

    pub(super) fn dismiss_panel(&mut self) -> bool {
        if self.daily.panel.take().is_some() {
            self.end_preview();
            self.daily.send(json!({"action":"close"}));
            return true;
        }
        false
    }

    pub(super) fn panel_action(&mut self, msg: &MSG) -> Result<bool> {
        if let Some(panel) = &mut self.daily.panel {
            if msg.lParam.0 != panel.id() {
                return Ok(false);
            }
            if msg.message == win::DISMISS {
                self.dismiss_panel();
            } else if let Some(data) = panel.select(msg.wParam.0)? {
                self.daily.send(data);
            }
        }
        Ok(false)
    }

    fn recover(&mut self) -> Result<()> {
        let position = win::area(self.center(), self.surface.edge)?.clamp(self.position);
        self.daily.peeked = false;
        if self.position != position {
            self.position = position;
            self.pet.move_to(position)?;
        }
        Ok(())
    }

    fn remember_position(&mut self) {
        let pos = self.position;
        if self.daily.last_position != Some(pos) {
            self.daily
                .send(json!({"action":"moved","x":pos.x,"y":pos.y}));
            self.daily.last_position = Some(pos);
        }
    }

    pub(super) fn finish_drag(&mut self, velocity: (f64, f64)) -> Result<()> {
        if !self.daily.attached() {
            return Ok(());
        }
        self.daily.peeked = false;
        self.remember_position();
        if self.reduced || self.daily.fullscreen {
            return Ok(());
        }
        let area = win::area(self.center(), self.surface.edge)?;
        let falling = self.daily.available() && self.daily.mode() == Mode::Bounce;
        if falling || velocity.0.hypot(velocity.1) > 0.36 * f64::from(self.surface.edge) / 224. {
            self.daily.inertia = Some(Inertia::new(self.position, velocity, area, falling));
            self.daily.manual = true;
        }
        Ok(())
    }

    pub(super) fn finish_travel(&mut self, now: Instant) {
        self.next_run = !self.next_run;
        let millis = match self.daily.mode() {
            Mode::Roam => 2600 + seed() % 9200,
            Mode::Patrol => 12000,
            Mode::Bounce => 8000,
            _ => 1500,
        };
        self.rest = now + Duration::from_millis(millis);
    }

    pub(super) fn travel(&mut self, now: Instant) -> Result<()> {
        let mode = self.daily.mode();
        if mode == Mode::Off
            || self.reduced
            || self.drag.is_some()
            || !self.daily.available()
            || self.daily.manual
            || (now < self.rest && !self.daily.peeked)
        {
            return Ok(());
        }
        let center = self.center();
        let near = win::cursor().filter(|p| {
            if mode == Mode::Peek {
                near_peek(center, *p, self.surface.edge)
            } else {
                (p.x - center.x).abs().max((p.y - center.y).abs()) < self.surface.edge / 2
            }
        });
        if self.approach.blocks(near, now) || (near.is_some() && mode != Mode::Roam) {
            let recover = mode == Mode::Peek && (self.daily.peeked || self.daily.slide.is_some());
            self.pause(now);
            if recover {
                self.recover()?;
            }
            return Ok(());
        }
        if self.player.busy() || self.daily.in_motion() || self.daily.peeked {
            return Ok(());
        }
        let area = win::area(center, self.surface.edge)?;
        let from = self.position;
        let target = match mode {
            Mode::Roam => {
                if let Some(leg) = area.plan(from, self.next_run, seed()) {
                    self.player.play(leg.clip(), Some(leg));
                } else {
                    self.pause(now);
                }
                return Ok(());
            }
            Mode::Bounce => {
                if from.y != area.bottom {
                    self.daily.inertia = Some(Inertia::new(from, (0., 0.), area, true));
                } else {
                    self.finish_travel(now);
                }
                return Ok(());
            }
            Mode::Patrol if from.y == area.bottom => {
                if let Some(leg) = area.patrol(from, self.next_run) {
                    self.next_run = !leg.left();
                    self.player.play(leg.clip(), Some(leg));
                } else {
                    self.pause(now);
                }
                return Ok(());
            }
            Mode::Peek => {
                let (left, right) = win::native_edges(center);
                area.peek(from, left, right)
            }
            Mode::Patrol => Point {
                y: area.bottom,
                ..from
            },
            Mode::Perch => area.perch(from, win::foreground(&self.pet)),
            Mode::Off => return Ok(()),
        };
        if target != from {
            self.daily.slide = Some(Slide::new(from, target, self.surface.edge));
        } else {
            self.finish_travel(now);
        }
        Ok(())
    }

    pub(super) fn poll_daily(&mut self, now: Instant, dt: Duration) -> Result<()> {
        if self.daily.warning_until.is_some_and(|until| now >= until) {
            self.daily.warning_until = None;
            if self.daily.bubble.as_ref().is_some_and(|b| b.id == 0) {
                self.daily.bubble = None;
            }
        }
        if self.daily.preview.is_some_and(|until| now >= until) {
            self.end_preview();
        }
        if dt > Duration::from_secs(10) {
            self.daily.send(json!({"action":"resume"}));
        }
        let fast =
            self.player.travelling() || self.daily.in_motion() || self.daily.bubble.is_some();
        if self.daily.last_scan.is_none_or(|before| {
            now.duration_since(before) >= Duration::from_millis(if fast { 80 } else { 240 })
        }) {
            self.daily.last_scan = Some(now);
            let fullscreen = win::fullscreen(self.center());
            if fullscreen && !self.daily.fullscreen {
                self.pause(now);
                self.recover()?;
            }
            self.daily.fullscreen = fullscreen;
            let hover = win::cursor().map(|p| unsafe { WindowFromPoint(POINT { x: p.x, y: p.y }) });
            if hover == Some(self.pet.0) && self.drag.is_none() && !self.daily.through() {
                let (start, shown) = self.daily.hovering.get_or_insert((now, false));
                if !*shown && now.duration_since(*start) >= Duration::from_millis(650) {
                    *shown = true;
                    self.daily.send(json!({"action":"hover"}));
                }
            } else {
                self.daily.hovering = None;
            }
            if let Some(b) = &mut self.daily.bubble {
                let reading = hover == Some(b.hwnd) || b.focused();
                if b.reading != reading {
                    b.reading = reading;
                    let id = b.id;
                    self.daily
                        .send(json!({"action":"reading","id":id,"value":reading}));
                }
            }
        }
        let motion = self.daily.in_motion() || self.player.travelling();
        let state = [
            self.visible,
            self.reduced,
            self.daily.fullscreen,
            self.drag.is_some(),
            motion,
        ];
        if self.daily.previous != Some(state) {
            self.daily.previous = Some(state);
            self.daily.send(json!({"action":"presence","visible":state[0],"reduced":state[1],"fullscreen":state[2],"drag":state[3],"moving":motion}));
        }
        if let Some(slide) = &mut self.daily.slide {
            let (pos, done) = slide.step(dt);
            self.position = pos;
            if done {
                self.daily.slide = None;
                self.daily.peeked = self.daily.mode() == Mode::Peek;
                self.finish_travel(now);
            }
        }
        if let Some(inertia) = &mut self.daily.inertia {
            let (pos, done) = inertia.step(dt);
            self.position = pos;
            if done {
                self.daily.inertia = None;
                if self.daily.manual {
                    self.remember_position();
                }
                self.daily.manual = false;
                self.finish_travel(now);
            }
        }
        Ok(())
    }
}

fn near_peek(center: Point, cursor: Point, edge: i32) -> bool {
    (cursor.x - center.x).abs().max((cursor.y - center.y).abs()) <= edge / 2 + edge / 16
}

fn valid_state(clip: &str) -> bool {
    matches!(
        clip,
        "idle" | "thinking" | "working" | "waiting" | "celebrating" | "error" | "sleeping"
    )
}

#[test]
fn approaching_a_peeking_pet_recovers_it_even_during_the_pause_between_legs() {
    let center = Point { x: 9, y: 450 };
    assert!(near_peek(center, Point { x: 158, y: 452 }, 336));
    assert!(near_peek(center, Point { x: 180, y: 442 }, 336));
    assert!(!near_peek(center, Point { x: 340, y: 420 }, 336));
    assert!(!near_peek(center, Point { x: 11, y: 100 }, 336));
}
