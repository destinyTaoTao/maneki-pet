use crate::menu::{Action, Menu};
use crate::motion::{Approach, Point};
use crate::player::{Change, Player};
use crate::win::{self, Pet, Surface, Timer};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::Result;
use windows::Win32::UI::WindowsAndMessaging::*;
mod daily;
use daily::Daily;
use serde_json::json;

struct Drag {
    origin: Point,
    pressed: Point,
    moved: bool,
    samples: std::collections::VecDeque<(Point, Instant)>,
}

impl Drag {
    fn sample(&mut self, position: Point, now: Instant) {
        self.samples.push_back((position, now));
        while self.samples.len() > 32
            || self
                .samples
                .front()
                .is_some_and(|s| now.duration_since(s.1) > Duration::from_millis(90))
        {
            self.samples.pop_front();
        }
    }

    fn velocity(&self) -> (f64, f64) {
        let (Some((from, a)), Some((to, b))) = (self.samples.front(), self.samples.back()) else {
            return (0., 0.);
        };
        let dt = b.duration_since(*a).as_secs_f64() * 1000.;
        if dt < 5. {
            return (0., 0.);
        }
        (f64::from(to.x - from.x) / dt, f64::from(to.y - from.y) / dt)
    }
    fn rebase(&mut self, old: Point, here: Point, from: i32, to: i32) -> Point {
        let next = Point {
            x: here.x - (here.x - old.x) * to / from,
            y: here.y - (here.y - old.y) * to / from,
        };
        self.origin = next;
        self.pressed = here;
        next
    }
}

pub struct Viewer {
    daily: Daily,
    menu: Option<Menu>,
    pet: Pet,
    player: Player,
    surface: Surface,
    position: Point,
    drag: Option<Drag>,
    roaming: bool,
    next_run: bool,
    rest: Instant,
    approach: Approach,
    last_tick: Instant,
    reduced: bool,
    visible: bool,
}

impl Viewer {
    pub fn open(pet: Pet, player: Player, roaming: bool) -> Result<Self> {
        let surface = Surface::new(player.edge())?;
        let home = win::area(Point::default(), surface.edge)?;
        let position = home.clamp(Point {
            x: home.right - surface.edge / 3,
            y: home.bottom - surface.edge / 4,
        });
        let now = Instant::now();
        let mut viewer = Self {
            daily: Daily::default(),
            menu: None,
            pet,
            player,
            surface,
            position,
            drag: None,
            roaming,
            next_run: false,
            rest: now + Duration::from_secs(2),
            approach: Approach::default(),
            last_tick: now,
            reduced: win::reduced_motion(),
            visible: false,
        };
        viewer.player.reduce_motion(viewer.reduced);
        viewer.tick(now)?;
        Ok(viewer)
    }

    pub fn run(mut self) -> Result<()> {
        let timer = Timer::new()?;
        loop {
            if self.receive()? {
                return Ok(());
            }
            let mut msg = MSG::default();
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                if self.route(&msg) {
                    continue;
                }
                if msg.hwnd == self.pet.0 {
                    if self.handle(&msg)? {
                        return Ok(());
                    }
                } else if let Some(menu) = &mut self.menu {
                    if menu.route(&msg) {
                        continue;
                    }
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            let now = Instant::now();
            self.tick(now)?;
            if self.reduced && !self.player.busy() && self.menu.is_none() {
                timer.wait(if self.daily.attached() {
                    Duration::from_secs(1)
                } else {
                    Duration::from_secs(60)
                })?;
            } else {
                let next = self.player.next(now);
                let deadline = if self.daily.in_motion() {
                    next.min(now + Duration::from_micros(16667))
                } else {
                    next
                };
                timer.wait(deadline.saturating_duration_since(Instant::now()))?;
            }
        }
    }

    fn center(&self) -> Point {
        let half = self.surface.edge / 2;
        Point {
            x: self.position.x + half,
            y: self.position.y + half,
        }
    }

    fn pause(&mut self, now: Instant) {
        self.daily.cancel_motion();
        if self.player.travelling() {
            self.player.stop(now);
        }
        self.rest = now + Duration::from_secs(3);
    }

    fn handle(&mut self, msg: &MSG) -> Result<bool> {
        let now = Instant::now();
        let here = Point {
            x: msg.pt.x,
            y: msg.pt.y,
        };
        match msg.message {
            WM_LBUTTONDOWN => {
                self.pause(now);
                if self.dismiss_panel() {
                    return Ok(false);
                }
                if self.menu.take().is_none() && self.pet.capture(true) {
                    self.drag = Some(Drag {
                        origin: self.position,
                        pressed: here,
                        moved: false,
                        samples: std::collections::VecDeque::from([(here, now)]),
                    });
                }
            }
            WM_MOUSEMOVE | WM_LBUTTONUP => {
                if let Some(drag) = &mut self.drag {
                    drag.sample(here, now);
                    let dx = here.x - drag.pressed.x;
                    let dy = here.y - drag.pressed.y;
                    drag.moved |= dx.abs().max(dy.abs()) >= (self.surface.edge / 56).max(3);
                    if drag.moved {
                        let wanted = Point {
                            x: drag.origin.x + dx,
                            y: drag.origin.y + dy,
                        };
                        self.position = win::area(here, self.surface.edge)?.clamp(wanted);
                        self.pet.move_to(self.position)?;
                    }
                }
                if msg.message == WM_LBUTTONUP {
                    self.pet.capture(false);
                    if let Some(drag) = self.drag.take() {
                        self.pause(now);
                        if !drag.moved {
                            if self.daily.attached() {
                                self.daily.send(json!({"action":"tap"}));
                            } else {
                                self.player.tap();
                            }
                        } else {
                            self.finish_drag(drag.velocity())?;
                        }
                    }
                }
            }
            win::RELEASED => {
                self.drag = None;
            }
            _ if msg.message == WM_RBUTTONUP || win::context_key(msg) => {
                self.pause(now);
                self.drag = None;
                self.pet.capture(false);
                if self.daily.attached() {
                    if !self.dismiss_panel() {
                        self.daily.send(json!({"action":"open","target":"home"}));
                    }
                } else if self.menu.take().is_none() {
                    self.menu = Menu::open(&self.pet, self.player.character(), self.roaming).ok();
                }
            }
            win::RESUME => {
                self.pause(now);
                self.daily.send(json!({"action":"resume"}));
            }
            win::GEOMETRY => {
                self.pause(now);
                self.dismiss_panel();
                self.menu = None;
                self.reduced = win::reduced_motion();
                self.player.reduce_motion(self.reduced);
                let edge = win::edge(self.pet.0);
                self.position = win::area(self.center(), self.surface.edge)?.clamp(self.position);
                self.pet.move_to(self.position)?;
                self.player.resize(edge);
            }
            win::MENU | win::DISMISS => {
                if self.daily.attached() {
                    return self.panel_action(msg);
                }
                if let Some(menu) = &mut self.menu {
                    if msg.lParam.0 != menu.id() {
                        return Ok(false);
                    }
                    let event = if msg.message == win::DISMISS {
                        Action::Close
                    } else {
                        menu.action(msg.wParam.0)
                    };
                    match event {
                        Action::Stay => return Ok(false),
                        Action::Close => (),
                        Action::Quit => return Ok(true),
                        Action::Toggle => self.roaming = !self.roaming,
                        Action::Select(character) => {
                            self.player.select(character, win::edge(self.pet.0))
                        }
                        Action::Play(name) => self.player.play(name, None),
                    }
                    self.menu = None;
                    self.pause(now);
                }
            }
            _ => (),
        }
        Ok(false)
    }

    fn roam(&mut self, now: Instant) -> Result<()> {
        if self.daily.attached() {
            return self.travel(now);
        }
        if !self.roaming
            || self.reduced
            || self.drag.is_some()
            || self.menu.is_some()
            || now < self.rest
        {
            return Ok(());
        }
        let center = self.center();
        let near = win::cursor()
            .filter(|p| (p.x - center.x).abs().max((p.y - center.y).abs()) < self.surface.edge / 2);
        if self.approach.blocks(near, now) || win::fullscreen(center) {
            self.pause(now);
        } else if !self.player.busy() {
            let area = win::area(center, self.surface.edge)?;
            if let Some(leg) = area.plan(self.position, self.next_run, seed()) {
                self.player.play(leg.clip(), Some(leg));
            } else {
                self.pause(now);
            }
        }
        Ok(())
    }

    fn tick(&mut self, now: Instant) -> Result<()> {
        let dt = now.duration_since(self.last_tick);
        if dt > Duration::from_millis(250) {
            self.pause(now);
        }
        self.last_tick = now;
        if let Some(menu) = &mut self.menu {
            menu.update();
        }
        let before = self.position;
        if self.daily.attached() {
            self.poll_daily(now, dt)?;
        }
        self.roam(now)?;
        let moving = self.player.leg().is_some();
        if let Some(leg) = self.player.leg() {
            self.position = leg.at(self.player.elapsed(now));
        }
        match self.player.update(now) {
            Change::Started if self.player.edge() != self.surface.edge as u32 => {
                let center = self.center();
                let edge = self.player.edge() as i32;
                let next = match (self.drag.as_mut(), win::cursor()) {
                    (Some(held), Some(here)) => {
                        held.rebase(self.position, here, self.surface.edge, edge)
                    }
                    _ => Point {
                        x: center.x - edge / 2,
                        y: center.y - edge / 2,
                    },
                };
                self.position = win::area(center, edge)?.clamp(next);
                self.surface = Surface::new(self.player.edge())?;
            }
            Change::Arrived if moving => {
                if self.daily.attached() {
                    self.finish_travel(now);
                } else {
                    self.next_run = !self.next_run;
                    let pause = seed() % 997;
                    self.rest =
                        now + Duration::from_millis(2600 + 9500 * pause * pause / 1_000_000);
                    if pause >= 500 {
                        self.player
                            .play(if self.next_run { "scout" } else { "skip" }, None);
                    }
                }
            }
            Change::Failed if !self.player.ready() => {
                return Err(windows::Win32::Foundation::E_FAIL.into())
            }
            Change::Failed => self.pause(now),
            _ => (),
        }
        let shown = if let Some((clip, frame)) = self.player.frame(now) {
            if self.daily.attached() {
                let phase = frame % clip.frame_count();
                if self.daily.last_frame.is_some_and(|last| last > phase) {
                    self.daily.send(json!({"action":"cycle"}));
                }
                self.daily.last_frame = Some(phase);
            }
            self.surface.present(&self.pet, self.position, clip, frame)
        } else if self.visible && self.position != before {
            self.pet.move_to(self.position)
        } else {
            return Ok(());
        };
        if let Err(error) = shown {
            if !moving && !self.player.travelling() {
                return Err(error);
            }
            self.pause(now);
            self.position = win::rect(self.pet.0)
                .map(|r| Point {
                    x: r.left,
                    y: r.top,
                })
                .unwrap_or(before);
        } else if !self.visible {
            self.pet.show();
            self.visible = true;
        }
        Ok(())
    }
}

#[test]
fn resizing_keeps_the_pressed_point_on_the_same_part_of_the_character() {
    let mut drag = Drag {
        origin: Point { x: -400, y: 0 },
        pressed: Point { x: -344, y: 56 },
        moved: true,
        samples: Default::default(),
    };
    let cursor = Point { x: 100, y: 500 };
    assert_eq!(
        drag.rebase(Point { x: 44, y: 444 }, cursor, 224, 336),
        Point { x: 16, y: 416 }
    );
    assert_eq!(drag.pressed, cursor);
    assert!(drag.moved);
}

fn seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos()
        .into()
}
