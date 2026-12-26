use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MenuTarget {
    Sessions,
    Usage,
    Settings,
}

enum State {
    Starting(Option<MenuTarget>),
    Listening,
}

/// 托盘和单实例入口可能早于主窗就绪。启动时只保留最后一次明确选择。
pub(crate) struct AssistantEntry(Mutex<State>);

impl AssistantEntry {
    pub(crate) fn new(progress: bool) -> Self {
        Self(Mutex::new(State::Starting(
            progress.then_some(MenuTarget::Sessions),
        )))
    }

    /// 返回 true 时已有监听器，由调用方在锁外发送事件。
    pub(crate) fn request(&self, target: MenuTarget) -> bool {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let State::Starting(pending) = &mut *state {
            *pending = Some(target);
            return false;
        }
        true
    }

    pub(crate) fn listener_ready(&self) -> Option<MenuTarget> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        match std::mem::replace(&mut *state, State::Listening) {
            State::Starting(pending) => pending,
            State::Listening => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{AssistantEntry, MenuTarget::*};

    #[test]
    fn a_normal_start_stays_closed_and_an_explicit_launch_opens_progress_once() {
        assert_eq!(AssistantEntry::new(false).listener_ready(), None);
        let launch = AssistantEntry::new(true);
        assert_eq!(launch.listener_ready(), Some(Sessions));
        assert_eq!(launch.listener_ready(), None);
    }

    #[test]
    fn startup_requests_coalesce_and_later_opens_are_delivered_live() {
        let entry = AssistantEntry::new(true);
        assert!(!entry.request(Settings));
        assert!(!entry.request(Usage));
        assert_eq!(entry.listener_ready(), Some(Usage));
        assert_eq!(entry.listener_ready(), None);
        assert!(entry.request(Sessions));
        assert!(entry.request(Settings));
        assert_eq!(entry.listener_ready(), None);
    }

    #[test]
    fn only_known_menu_names_are_emitted() {
        for (target, label) in [
            (Sessions, "sessions"),
            (Usage, "usage"),
            (Settings, "settings"),
        ] {
            assert_eq!(serde_json::to_value(target).unwrap(), label);
        }
    }

    #[test]
    fn a_request_racing_registration_has_exactly_one_delivery_path() {
        let entry = AssistantEntry::new(false);
        std::thread::scope(|scope| {
            let live = scope.spawn(|| entry.request(Settings));
            let startup = entry.listener_ready();
            assert_ne!(startup == Some(Settings), live.join().unwrap());
        });
    }
}
