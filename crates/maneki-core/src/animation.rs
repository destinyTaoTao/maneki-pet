//! 桌宠状态仲裁、动画播放链与 3 秒状态预览策略。

use serde::{Deserialize, Serialize};

use crate::pet_pack::{PetAction, PetPack, PetState};

/// 状态仲裁优先级（严格遵循 `waiting_input > working > thinking > error > celebrating > sleeping > idle`）。
pub const PET_STATE_PRIORITY: &[PetState] = &[
    PetState::WaitingInput,
    PetState::Working,
    PetState::Thinking,
    PetState::Error,
    PetState::Celebrating,
    PetState::Sleeping,
    PetState::Idle,
];

/// 返回状态的优先级序号（越小优先级越高）。
pub const fn state_priority(state: PetState) -> u8 {
    match state {
        PetState::WaitingInput => 0,
        PetState::Working => 1,
        PetState::Thinking => 2,
        PetState::Error => 3,
        PetState::Celebrating => 4,
        PetState::Sleeping => 5,
        PetState::Idle => 6,
    }
}

/// 在多个候选状态中按固定优先级仲裁最终展示状态；空集合返回 `PetState::Idle`。
pub fn arbitrate_pet_state(states: impl IntoIterator<Item = PetState>) -> PetState {
    states
        .into_iter()
        .min_by_key(|&s| state_priority(s))
        .unwrap_or(PetState::Idle)
}

/// 动画链单次播放记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Playback {
    pub id: u64,
    pub clip_id: String,
    pub state: PetState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
}

#[derive(Debug, Clone)]
struct ActiveAction {
    definition: PetAction,
    clip_index: usize,
}

/// 纯状态驱动的动画链（与 `packages/core/src/animation-chain.ts` 行为 100% 对齐）。
pub struct AnimationChain<R: FnMut() -> f64> {
    pack: PetPack,
    random: R,
    next_playback_id: u64,
    requested_state: PetState,
    current_playback: Playback,
    active_action: Option<ActiveAction>,
}

impl<R: FnMut() -> f64> AnimationChain<R> {
    /// 创建动画链并进入初始 `idle` 播放片段。
    pub fn new(pack: PetPack, random: R) -> Result<Self, &'static str> {
        let mut chain = Self {
            pack,
            random,
            next_playback_id: 0,
            requested_state: PetState::Idle,
            current_playback: Playback {
                id: 0,
                clip_id: String::new(),
                state: PetState::Idle,
                action_id: None,
            },
            active_action: None,
        };
        chain.current_playback = chain.play_state()?;
        Ok(chain)
    }

    pub fn current(&self) -> &Playback {
        &self.current_playback
    }

    /// 切换目标状态（会抢占包括不可打断动作在内的任何当前动作）。
    pub fn set_state(&mut self, state: PetState) -> &Playback {
        self.requested_state = state;
        self.active_action = None;
        if let Ok(next) = self.play_state() {
            self.current_playback = next;
        }
        &self.current_playback
    }

    /// 尝试点播动作；若动作不存在或当前动作不可打断/优先级更高则返回 `None`。
    pub fn play(&mut self, action_id: &str) -> Option<&Playback> {
        let definition = self.pack.actions.iter().find(|a| a.id == action_id)?.clone();
        if let Some(active) = &self.active_action {
            if !active.definition.interruptible || active.definition.priority > definition.priority
            {
                return None;
            }
        }
        let active = ActiveAction {
            definition,
            clip_index: 0,
        };
        let playback = self.play_action(&active)?;
        self.active_action = Some(active);
        self.current_playback = playback;
        Some(&self.current_playback)
    }

    /// 推进当前播放完成事件；忽略过期或已被打断的 `playback_id`。
    pub fn complete(&mut self, playback_id: u64) -> &Playback {
        if playback_id != self.current_playback.id {
            return &self.current_playback;
        }
        if let Some(mut active) = self.active_action.take() {
            if active.clip_index + 1 < active.definition.clips.len() {
                active.clip_index += 1;
                if let Some(next) = self.play_action(&active) {
                    self.active_action = Some(active);
                    self.current_playback = next;
                    return &self.current_playback;
                }
            }
        }
        if let Ok(next) = self.play_state() {
            self.current_playback = next;
        }
        &self.current_playback
    }

    fn play_state(&mut self) -> Result<Playback, &'static str> {
        let state = if self.pack.states.contains_key(&self.requested_state) {
            self.requested_state
        } else {
            PetState::Idle
        };
        let animation = self
            .pack
            .states
            .get(&state)
            .ok_or("Pet pack idle state has no animation")?;
        let clip_id = select_clip(&animation.clips, &animation.weights, &mut self.random)
            .ok_or("Pet pack animation has no selectable clip")?;
        self.next_playback_id += 1;
        Ok(Playback {
            id: self.next_playback_id,
            clip_id,
            state,
            action_id: None,
        })
    }

    fn play_action(&mut self, action: &ActiveAction) -> Option<Playback> {
        let clip_id = action.definition.clips.get(action.clip_index)?.clone();
        self.next_playback_id += 1;
        Some(Playback {
            id: self.next_playback_id,
            clip_id,
            state: self.requested_state,
            action_id: Some(action.definition.id.clone()),
        })
    }
}

fn select_clip<R: FnMut() -> f64>(
    clips: &[String],
    weights: &[f64],
    random: &mut R,
) -> Option<String> {
    let scale = weights
        .iter()
        .copied()
        .filter(|w| w.is_finite() && *w > 0.0)
        .fold(0.0_f64, f64::max);
    if scale <= 0.0 {
        return None;
    }
    let total: f64 = weights
        .iter()
        .copied()
        .map(|w| if w > 0.0 { w / scale } else { 0.0 })
        .sum();
    if total <= 0.0 {
        return None;
    }
    let raw_rand = random().clamp(0.0, 1.0 - f64::EPSILON);
    let target = raw_rand * total;
    let mut cumulative = 0.0;
    let mut last_positive = None;
    for (clip, &weight) in clips.iter().zip(weights.iter()) {
        if weight > 0.0 {
            last_positive = Some(clip);
            cumulative += weight / scale;
            if target < cumulative {
                return Some(clip.clone());
            }
        }
    }
    last_positive.cloned()
}

/// 状态预览默认有效期：3 秒（见 `docs/architecture.md §7`）。
pub const DEFAULT_PREVIEW_DURATION_MS: u64 = 3_000;

/// 3 秒状态预览策略（到期、关闭、离开动作页或收到新任务时自动还原）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatePreviewPolicy {
    duration_ms: u64,
    active: Option<ActivePreview>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActivePreview {
    state: PetState,
    expires_at_mono_ms: u64,
}

impl Default for StatePreviewPolicy {
    fn default() -> Self {
        Self::new(DEFAULT_PREVIEW_DURATION_MS)
    }
}

impl StatePreviewPolicy {
    pub const fn new(duration_ms: u64) -> Self {
        Self {
            duration_ms,
            active: None,
        }
    }

    /// 开启状态预览，有效期为 `now_mono_ms + duration_ms`。
    pub fn start(&mut self, state: PetState, now_mono_ms: u64) -> u64 {
        let expires_at = now_mono_ms.saturating_add(self.duration_ms);
        self.active = Some(ActivePreview {
            state,
            expires_at_mono_ms: expires_at,
        });
        expires_at
    }

    /// 主动取消预览（关闭面板或离开动作页）。
    pub fn cancel(&mut self) {
        self.active = None;
    }

    /// 收到新的真实任务状态时还原预览。
    pub fn on_real_state_change(&mut self, real_state: PetState) {
        if real_state != PetState::Idle {
            self.active = None;
        }
    }

    /// 计算当前应展示的状态；预览过期时自动清除并返回真实状态。
    pub fn effective_state(&mut self, real_state: PetState, now_mono_ms: u64) -> PetState {
        if let Some(preview) = self.active {
            if now_mono_ms < preview.expires_at_mono_ms {
                return preview.state;
            }
            self.active = None;
        }
        real_state
    }

    /// 当前是否处于有效预览期内。
    pub fn is_active(&self, now_mono_ms: u64) -> bool {
        self.active
            .is_some_and(|p| now_mono_ms < p.expires_at_mono_ms)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::pet_pack::{ClipSource, PetClip, SpritesheetSource, StateAnimation};

    fn make_pack() -> PetPack {
        let src = ClipSource::Spritesheet(SpritesheetSource {
            path: "assets/breathe.png".to_string(),
            mime_type: "image/png".to_string(),
            frame_width: 128,
            frame_height: 128,
            frame_count: 2,
            frames_per_second: 2.0,
        });
        let mut clips = BTreeMap::new();
        clips.insert(
            "breathe".to_string(),
            PetClip {
                sources: vec![src.clone()],
            },
        );
        clips.insert(
            "wave".to_string(),
            PetClip {
                sources: vec![src],
            },
        );
        let mut states = BTreeMap::new();
        states.insert(
            PetState::Idle,
            StateAnimation {
                clips: vec!["breathe".to_string()],
                weights: vec![1.0],
            },
        );
        states.insert(
            PetState::Working,
            StateAnimation {
                clips: vec!["wave".to_string()],
                weights: vec![1.0],
            },
        );
        PetPack {
            schema_version: 1,
            id: "starlight-neko".to_string(),
            name: "小招".to_string(),
            version: "1.0.0".to_string(),
            permissions: Vec::new(),
            clips,
            states,
            actions: vec![
                PetAction {
                    id: "low".to_string(),
                    clips: vec!["breathe".to_string()],
                    priority: 1,
                    interruptible: true,
                },
                PetAction {
                    id: "wave".to_string(),
                    clips: vec!["wave".to_string(), "breathe".to_string()],
                    priority: 2,
                    interruptible: true,
                },
                PetAction {
                    id: "sleep".to_string(),
                    clips: vec!["breathe".to_string()],
                    priority: 1,
                    interruptible: false,
                },
                PetAction {
                    id: "celebrate".to_string(),
                    clips: vec!["wave".to_string()],
                    priority: 9,
                    interruptible: true,
                },
            ],
        }
    }

    #[test]
    fn arbitrates_pet_state_in_strict_priority_order() {
        assert_eq!(arbitrate_pet_state([]), PetState::Idle);
        assert_eq!(
            arbitrate_pet_state([PetState::Sleeping, PetState::Celebrating]),
            PetState::Celebrating
        );
        assert_eq!(
            arbitrate_pet_state([PetState::Error, PetState::Thinking, PetState::Working]),
            PetState::Working
        );
        assert_eq!(
            arbitrate_pet_state([
                PetState::Idle,
                PetState::Sleeping,
                PetState::Celebrating,
                PetState::Error,
                PetState::Thinking,
                PetState::Working,
                PetState::WaitingInput,
            ]),
            PetState::WaitingInput
        );
    }

    #[test]
    fn animation_chain_matches_v2_behavior() {
        let mut chain = AnimationChain::new(make_pack(), || 0.0).unwrap();
        // 缺失状态回退到 idle
        assert_eq!(chain.set_state(PetState::Error).state, PetState::Idle);

        // 动作按顺序播放结束后回到最新请求状态
        chain.set_state(PetState::Working);
        let p1 = chain.play("wave").unwrap().clone();
        assert_eq!(p1.clip_id, "wave");
        let p2 = chain.complete(p1.id).clone();
        assert_eq!(p2.clip_id, "breathe");
        let p3 = chain.complete(p2.id).clone();
        assert_eq!(p3.clip_id, "wave");
        assert_eq!(p3.state, PetState::Working);
        assert!(p3.action_id.is_none());

        // 优先级与不可打断控制
        chain.play("wave");
        assert!(chain.play("low").is_none());
        assert_eq!(chain.play("celebrate").unwrap().action_id.as_deref(), Some("celebrate"));

        // 忽略过期 complete
        let stale_id = chain.current().id;
        chain.set_state(PetState::Idle);
        let current_id = chain.current().id;
        assert_eq!(chain.complete(stale_id).id, current_id);

        // 不可打断动作只能被 set_state 抢占
        chain.play("sleep");
        assert!(chain.play("celebrate").is_none());
        chain.set_state(PetState::Working);
        assert!(chain.play("celebrate").is_some());
    }

    #[test]
    fn animation_chain_handles_large_finite_weights_without_overflow() {
        let mut pack = make_pack();
        pack.states.insert(
            PetState::Idle,
            StateAnimation {
                clips: vec!["breathe".to_string(), "wave".to_string()],
                weights: vec![f64::MAX, f64::MAX],
            },
        );
        let vals = [0.0, 0.999_999];
        let mut idx = 0;
        let mut chain = AnimationChain::new(pack, || {
            let v = vals.get(idx).copied().unwrap_or(0.0);
            idx += 1;
            v
        })
        .unwrap();
        assert_eq!(chain.current().clip_id, "breathe");
        let id = chain.current().id;
        assert_eq!(chain.complete(id).clip_id, "wave");
    }

    #[test]
    fn state_preview_policy_expires_after_three_seconds_and_yields_to_tasks() {
        let mut preview = StatePreviewPolicy::default();
        preview.start(PetState::Celebrating, 10_000);
        assert_eq!(preview.effective_state(PetState::Idle, 12_999), PetState::Celebrating);
        assert_eq!(preview.effective_state(PetState::Idle, 13_000), PetState::Idle);

        preview.start(PetState::Celebrating, 20_000);
        preview.on_real_state_change(PetState::Working);
        assert!(!preview.is_active(20_500));
        assert_eq!(preview.effective_state(PetState::Working, 20_500), PetState::Working);
    }
}
