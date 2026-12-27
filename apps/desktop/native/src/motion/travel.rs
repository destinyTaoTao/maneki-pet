use super::{Area, Duration, Leg, Point};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Off,
    Roam,
    Patrol,
    Bounce,
    Peek,
    Perch,
}

impl Area {
    fn scale(&self) -> f64 {
        f64::from(self.edge) / 224.0
    }
    fn feet(&self) -> i32 {
        self.edge - (18 * self.edge + 112) / 224
    }
    pub fn peek(&self, from: Point, left: bool, right: bool) -> Point {
        let mut p = self.clamp(from);
        if (left || right) && self.left < self.right {
            let inset = self.edge / 2 - (6. * self.scale()).ceil() as i32;
            p.x = if left && (!right || p.x - self.left <= self.right - p.x) {
                self.left - inset
            } else {
                self.right + inset
            };
        }
        p
    }

    pub fn perch(&self, from: Point, foreground: Option<(i32, i32, i32)>) -> Point {
        let p = self.clamp(from);
        if let Some((left, y, right)) = foreground {
            let margin = ((72. * self.scale()) as i32).min((right - left) / 2);
            let low = self.left.max(left + margin - self.edge / 2);
            let high = self.right.min(right - margin - self.edge / 2);
            let target = y - self.feet();
            if f64::from(right - left) >= 100. * self.scale()
                && low <= high
                && (self.top..=self.bottom).contains(&target)
            {
                return Point {
                    x: p.x.clamp(low, high),
                    y: target,
                };
            }
        }
        Point {
            y: self.bottom,
            ..p
        }
    }

    pub fn patrol(&self, from: Point, right: bool) -> Option<Leg> {
        if self.right <= self.left {
            return None;
        }
        let room = if right {
            self.right - from.x
        } else {
            from.x - self.left
        };
        let forward =
            right ^ (room < ((64. * self.scale()) as i32).min((self.right - self.left + 1) / 2));
        let dx = (248. * self.scale()).round() as i32 * if forward { 1 } else { -1 };
        let to = self.clamp(Point {
            x: from.x + dx,
            y: self.bottom,
        });
        let steps = (f64::from((from.x - to.x).abs()) / self.scale() / 62.)
            .round()
            .max(1.);
        Some(Leg {
            from,
            to,
            run: false,
            duration: Duration::from_secs_f64(steps * 0.4),
        })
    }
}

pub struct Slide {
    from: Point,
    to: Point,
    elapsed: f64,
    duration: f64,
}
impl Slide {
    pub fn new(from: Point, to: Point, edge: i32) -> Self {
        let distance =
            f64::from(to.x - from.x).hypot(f64::from(to.y - from.y)) * 224. / f64::from(edge);
        Self {
            from,
            to,
            elapsed: 0.,
            duration: (distance * 2.5).clamp(320., 1800.),
        }
    }
    pub fn step(&mut self, dt: Duration) -> (Point, bool) {
        self.elapsed += (dt.as_secs_f64() * 1000.).min(64.);
        if self.elapsed >= self.duration {
            return (self.to, true);
        }
        let t = self.elapsed / self.duration;
        let easing = t * t * (3. - 2. * t);
        let axis = |a: i32, b: i32| a + (f64::from(b - a) * easing).round() as i32;
        (
            Point {
                x: axis(self.from.x, self.to.x),
                y: axis(self.from.y, self.to.y),
            },
            false,
        )
    }
}

/// 速度以物理像素 / 毫秒表示。用有界子步处理墙壁和地面反弹，休眠期间不推进轨迹。
pub struct Inertia {
    bounds: Area,
    bounce: bool,
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
}

impl Inertia {
    pub fn new(p: Point, (vx, vy): (f64, f64), area: Area, bounce: bool) -> Self {
        let s = area.scale();
        Self {
            bounds: area,
            bounce,
            x: p.x.into(),
            y: p.y.into(),
            vx: vx.clamp(-1.9 * s, 1.9 * s),
            vy: vy.clamp(-1.6 * s, 1.6 * s),
        }
    }
    pub fn step(&mut self, dt: Duration) -> (Point, bool) {
        let mut remaining = (dt.as_secs_f64() * 1000.).min(64.);
        let area = self.bounds;
        let scale = area.scale();
        let g = if self.bounce { 0.00235 * scale } else { 0. };
        let floor = area.bottom as f64;
        while remaining > 0. {
            let step = remaining.min(12.);
            remaining -= step;
            if !self.bounce {
                let friction = (-step * 0.0022).exp();
                self.vx *= friction;
                self.vy *= friction;
            }
            self.x += self.vx * step;
            self.y += (self.vy + 0.5 * g * step) * step;
            self.vy += g * step;
            if self.x < area.left as f64 || self.x > area.right as f64 {
                self.x = self.x.clamp(area.left.into(), area.right.into());
                self.vx *= if self.bounce { -0.63 } else { 0. };
            }
            if self.y < area.top as f64 {
                self.y = area.top.into();
                self.vy = if self.bounce {
                    self.vy.abs() * 0.48
                } else {
                    0.
                };
            }
            if self.y >= floor {
                self.y = floor;
                if self.bounce && self.vy > 0.16 * scale && area.bottom > area.top {
                    self.vy *= -0.48;
                    self.vx *= 0.83;
                } else {
                    self.vy = 0.;
                    if self.bounce {
                        self.vx *= (-step * 0.009).exp();
                    }
                }
            }
        }
        let done = if self.bounce {
            self.y == floor && self.vy == 0. && self.vx.abs() <= 0.025 * scale
        } else {
            self.vx.hypot(self.vy) <= 0.04 * scale
        };
        (
            Point {
                x: self.x.round() as i32,
                y: self.y.round() as i32,
            },
            done,
        )
    }
}
