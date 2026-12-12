use std::sync::Mutex;

#[derive(Default)]
enum State {
    #[default]
    Starting,
    Pending,
    Listening,
}

/// 单实例窗口早于 WebView 创建。注册监听前的多次打开只需在启动时处理一次。
#[derive(Default)]
pub(crate) struct AssistantEntry(Mutex<State>);

impl AssistantEntry {
    /// 返回 true 时已有监听器，由调用方在锁外发送打开事件。
    pub(crate) fn request(&self) -> bool {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*state, State::Listening) {
            return true;
        }
        *state = State::Pending;
        false
    }

    pub(crate) fn listener_ready(&self) -> bool {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        matches!(
            std::mem::replace(&mut *state, State::Listening),
            State::Pending
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_requests_coalesce_and_later_opens_are_delivered_live() {
        let entry = AssistantEntry::default();
        assert!(!entry.request());
        assert!(!entry.request());
        assert!(entry.listener_ready());
        assert!(!entry.listener_ready());
        assert!(entry.request());
        assert!(entry.request());
        assert!(!entry.listener_ready());
    }

    #[test]
    fn a_request_racing_registration_has_exactly_one_delivery_path() {
        let entry = AssistantEntry::default();
        std::thread::scope(|scope| {
            let live = scope.spawn(|| entry.request());
            let startup = entry.listener_ready();
            assert_ne!(startup, live.join().unwrap());
        });
    }
}
