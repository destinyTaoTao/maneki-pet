//! 一条 WS 只运行一个快照读取循环。断线时连同未完成的 HTTP 请求一起丢弃。
use std::time::Duration;

use maneki_core::routine::RoutineView;
use maneki_protocol::{AsyncManekiClient, TypedWsEvent, DEFAULT_MAX_RESPONSE_BYTES};
use tokio::sync::watch;

use super::BackendEvent;

/// 只保留刷新意图。完整刷新包括会话，不能被随后到来的轻量刷新覆盖。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Requests {
    full: u64,
    sessions: u64,
}

impl Requests {
    pub(super) fn full(&mut self) {
        self.full = self.full.wrapping_add(1);
    }

    pub(super) fn sessions(&mut self) {
        self.sessions = self.sessions.wrapping_add(1);
    }

    pub(super) fn invalidate(tx: &watch::Sender<Self>, event: &TypedWsEvent) {
        // 在向 UI 投递之前使旧响应失效，不能等待 UI 的下一次消息循环。
        match event {
            TypedWsEvent::ObservationsWaiting(_)
            | TypedWsEvent::ObservationsWaitingCleared(_)
            | TypedWsEvent::AssistantObservationsChanged => tx.send_modify(Self::sessions),
            TypedWsEvent::AssistantChanged(_) => tx.send_modify(Self::full),
            _ => {}
        }
    }

    fn needs_full(self, last: Option<Self>) -> bool {
        last.map_or(true, |previous| self.full != previous.full)
    }
}

/// 日常设置和面板快照共享完整刷新信号，互不等待。短时间的多项变更只读最新一份。
pub(super) async fn routines(
    client: &AsyncManekiClient,
    mut requests: watch::Receiver<Requests>,
    emit: impl Fn(BackendEvent),
) {
    let mut last = None;
    loop {
        let request = *requests.borrow_and_update();
        if request.needs_full(last) {
            let result = client
                .get_json::<RoutineView>("/v1/assistant/routine", DEFAULT_MAX_RESPONSE_BYTES)
                .await;
            if requests.borrow().full != request.full {
                continue;
            }
            if let Ok(routine) = result {
                emit(BackendEvent::RoutineLoaded(routine));
            }
            last = Some(request);
        }
        if requests.changed().await.is_err() {
            return;
        }
    }
}

pub(super) async fn serve(
    client: &AsyncManekiClient,
    mut requests: watch::Receiver<Requests>,
    emit: impl Fn(BackendEvent),
) {
    let mut applied = None;
    loop {
        let request = *requests.borrow_and_update();
        let result = if request.needs_full(applied) {
            client
                .get_assistant_snapshot()
                .await
                .map(BackendEvent::FullSnapshot)
        } else {
            client
                .get_assistant_sessions()
                .await
                .map(BackendEvent::SessionsSnapshot)
        };
        // 同一 current_thread 上，版本核对和发送之间没有 await。
        if *requests.borrow() != request {
            continue;
        }
        match result {
            Ok(snapshot) => {
                emit(snapshot);
                applied = Some(request);
                if requests.changed().await.is_err() {
                    return;
                }
            }
            Err(_) => {
                // WS 仍在线时也可能短暂读不到快照。空闲时退避，新的待答可立即唤醒。
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(3)) => {},
                    next = requests.changed() => if next.is_err() { return; },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_connection_and_overlapping_full_refreshes_cannot_be_downgraded() {
        let (tx, rx) = watch::channel(Requests::default());
        let initial = *rx.borrow();
        assert!(initial.needs_full(None));
        Requests::invalidate(&tx, &TypedWsEvent::AssistantObservationsChanged);
        let in_flight = *rx.borrow();
        assert_ne!(initial, in_flight);
        assert!(!in_flight.needs_full(Some(initial)));
        tx.send_modify(Requests::full);
        tx.send_modify(Requests::sessions);
        let latest = *rx.borrow();
        assert_ne!(latest, in_flight);
        assert!(latest.needs_full(Some(initial)));
        assert!(latest.needs_full(None));
    }
}
