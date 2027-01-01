//! 本机点播的短表演。坐标只用于呈现，绝不改写桌宠位置偏好。
use crate::motion_engine::{MotionArea, PetPoint};
use maneki_render::widgets::StageShow;

pub(crate) fn clips(show: StageShow) -> [&'static str; 3] {
    match show {
        StageShow::Twins => ["jump", "dance", "bow"],
        StageShow::Dance => ["clap", "dance", "spin"],
        StageShow::Mischief => ["look-around", "skip", "nose-boop"],
    }
}

#[derive(Debug)]
pub(crate) struct Pose {
    pub lead: PetPoint,
    pub twins: Option<([PetPoint; 2], u8)>,
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 按解码片段实际帧数归一化进度，不假设三个角色的片段长度一致。
pub(crate) fn pose(
    show: StageShow,
    step: usize,
    progress: f32,
    origin: PetPoint,
    area: MotionArea,
) -> Pose {
    use std::f32::consts::{PI, TAU};
    let t = progress.clamp(0.0, 1.0);
    let edge = area.edge as f32;
    let at = |dx: f32, lift: f32| {
        area.clamp(PetPoint {
            x: origin.x + dx.round() as i32,
            y: origin.y - lift.round() as i32,
        })
    };
    let mut result = Pose {
        lead: origin,
        twins: None,
    };
    match show {
        StageShow::Twins => {
            let open = match step {
                0 => smooth(t * 1.7),
                1 => 1.0,
                _ => smooth((1.0 - t) * 1.8),
            };
            // 靠屏幕边缘先把主角向内让出一格，两个分身始终有对称的活动空间。
            let radius = (edge * 0.77).min(((area.right - area.left) / 2) as f32);
            let center = origin
                .x
                .clamp(area.left + radius as i32, area.right - radius as i32);
            let shift = (center - origin.x) as f32 * open;
            let jump = (t * TAU).sin() * edge * 0.08 * open;
            result.lead = at(shift, 0.0);
            if open > 0.01 && radius > edge * 0.28 {
                result.twins = Some((
                    [
                        at(shift - radius * open, jump.max(0.0)),
                        at(shift + radius * open, (-jump).max(0.0)),
                    ],
                    (open * 215.0) as u8,
                ));
            }
        }
        StageShow::Dance => {
            let beat = t * TAU * if step == 1 { 2.0 } else { 1.0 };
            result.lead = at(beat.sin() * edge * 0.10, beat.sin().abs() * edge * 0.045);
        }
        StageShow::Mischief => {
            let direction = if area.right - origin.x > origin.x - area.left {
                1.0
            } else {
                -1.0
            };
            let (dx, lift) = match step {
                0 => (0.10 * (t * TAU).sin(), 0.0),
                1 => (0.84 * (t * PI).sin(), 0.15 * (t * TAU).sin().abs()),
                _ => (0.055 * (t * TAU * 3.0).sin() * (1.0 - t), 0.0),
            };
            result.lead = at(dx * direction * edge, lift * edge);
        }
    }
    result
}

#[cfg(windows)]
pub(crate) mod native {
    use super::*;
    use crate::pet_window::{PetClipPlayer, PetWindow};
    use crate::DesktopResult;
    use maneki_render::atlas::Clip;
    use std::time::Instant;

    pub(crate) struct Stage {
        show: StageShow,
        step: usize,
        area: MotionArea,
        origin: PetPoint,
        decoded: bool,
        twins: Option<[PetWindow; 2]>,
    }

    impl Stage {
        pub fn start(
            show: StageShow,
            area: MotionArea,
            origin: PetPoint,
            player: &mut PetClipPlayer,
            topmost: bool,
        ) -> DesktopResult<Self> {
            let twins = if show == StageShow::Twins {
                Some([
                    PetWindow::create_shadow(topmost)?,
                    PetWindow::create_shadow(topmost)?,
                ])
            } else {
                None
            };
            player.stop_active(Instant::now());
            player.play_action(clips(show)[0], None);
            Ok(Self {
                show,
                step: 0,
                area,
                origin,
                decoded: false,
                twins,
            })
        }

        /// 解码期间保留上一帧；丢失素材时结束，不循环重试。
        pub fn advance(&mut self, player: &mut PetClipPlayer) -> bool {
            if player.has_action() {
                // 首批帧之后仍可能失败，只有整段成功才允许接播下一段。
                self.decoded |= player.action_decoded();
                return true;
            }
            self.step += 1;
            if let Some(next) = clips(self.show).get(self.step).filter(|_| self.decoded) {
                self.decoded = false;
                player.play_action(next, None);
                // 这一轮正好播完上一段，立即开始下一段解码，避免整帧的额外等待。
                player.start_load(Instant::now());
                return player.has_action();
            }
            false
        }

        pub fn paint(
            &mut self,
            pet: &mut PetWindow,
            clip: &Clip,
            frame: usize,
        ) -> DesktopResult<()> {
            let t = frame as f32 / clip.frame_count().saturating_sub(1).max(1) as f32;
            let pose = pose(self.show, self.step, t, self.origin, self.area);
            if let (Some(windows), Some((points, opacity))) = (&mut self.twins, pose.twins) {
                for (i, win) in windows.iter_mut().enumerate() {
                    // 复用同一段解码数据，左右错开半拍。分身没有命中区域，不激活、不接管输入。
                    win.present_shadow(
                        points[i],
                        clip,
                        frame.saturating_sub(2 + i * 3),
                        opacity,
                        i == 0,
                    )?;
                }
            }
            pet.present_clip(pose.lead, self.area.edge as u32, clip, frame)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_performance_returns_home_and_stays_inside_monitor() {
        for area in [
            MotionArea::new((-1920, -180, 0, 1080), 336),
            MotionArea::new((0, 0, 420, 390), 320),
        ] {
            for origin in [
                PetPoint {
                    x: area.right,
                    y: area.bottom,
                },
                PetPoint {
                    x: area.left,
                    y: area.top,
                },
            ] {
                for show in StageShow::ALL {
                    assert_eq!(pose(show, 0, 0.0, origin, area).lead, origin);
                    let last = pose(show, clips(show).len() - 1, 1.0, origin, area);
                    assert_eq!(last.lead, origin);
                    assert!(last.twins.is_none());
                    for step in 0..3 {
                        for frame in 0..=100 {
                            let p = pose(show, step, frame as f32 / 100.0, origin, area);
                            assert_eq!(area.clamp(p.lead), p.lead);
                            if let Some((twins, _)) = p.twins {
                                assert_eq!(twins.map(|t| area.clamp(t)), twins);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn corner_formation_separates_and_mischief_moves_inward() {
        let area = MotionArea::new((0, 0, 1920, 1040), 224);
        let origin = PetPoint {
            x: area.right,
            y: area.bottom,
        };
        let full = pose(StageShow::Twins, 1, 0.5, origin, area);
        let ([left, right], alpha) = full.twins.unwrap();
        assert!(left.x < full.lead.x && full.lead.x < right.x && alpha > 180);
        let prank = pose(StageShow::Mischief, 1, 0.5, origin, area);
        assert!(prank.lead.x < origin.x - 100);
    }
}
