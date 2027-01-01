//! 每条已认证 WS 独占一个串行展示会话。断连直接取消在途请求，旧候选与序号均不复用。

use std::time::Duration;

use maneki_core::{
    is_canonical_uuid, CompanionAckRequest, CompanionAckResult, CompanionAcquireRequest,
    CompanionBusyReason, CompanionCharacter, CompanionDisplayState, CompanionLease, CompanionMode,
    CompanionPolicyEvent, CompanionRenewRequest, CompanionSayRequest, CompanionSayResponse,
    CompanionStatus, CompanionUtterance, COMPANION_LIMITS,
};
use maneki_protocol::{
    AsyncManekiClient, DndState, HttpMethod, ProtocolError, TypedWsEvent, WsRuntimeEvent,
    DEFAULT_MAX_RESPONSE_BYTES, WS_EVENT_ASSISTANT_COMPANION,
};
use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use super::{BackendEvent, UiCommand};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY_NOTICE: &str = "暂时无法碎碎念，请稍后再试";

pub(super) enum Input {
    Ui(UiCommand),
    Automatic(Value),
    Policy(Value),
}

impl Input {
    pub(super) fn from_ws(event: &WsRuntimeEvent) -> Option<Self> {
        match event.kind.as_str() {
            WS_EVENT_ASSISTANT_COMPANION => Some(Self::Automatic(event.payload.clone())),
            "assistant.companion.policy" => Some(Self::Policy(event.payload.clone())),
            _ => None,
        }
    }
}

fn negotiated_display(
    status: &CompanionStatus,
    mut display: CompanionDisplayState,
) -> CompanionDisplayState {
    if status.character_templates != Some(true) {
        display.character = None;
    } else if display.character == Some(CompanionCharacter::Starlight)
        && status.starlight_templates != Some(true)
    {
        display.character = Some(CompanionCharacter::Cat);
    }
    display
}

async fn status(client: &AsyncManekiClient, epoch: &str) -> Option<CompanionStatus> {
    let view = timeout(
        REQUEST_TIMEOUT,
        client.get_json::<CompanionStatus>(
            "/v1/assistant/companion/status",
            DEFAULT_MAX_RESPONSE_BYTES,
        ),
    )
    .await
    .ok()?
    .ok()?;
    (view.runtime_epoch == epoch && view.protocol_version == 1).then_some(view)
}

struct Session {
    lease: CompanionLease,
    state: CompanionDisplayState,
    // 纯续租不会使已发出的候选过期，真实的可见性、角色和交互变化才会。
    min_state_seq: u64,
    request_seq: u64,
}

impl Session {
    async fn acquire(
        client: &AsyncManekiClient,
        view: &CompanionStatus,
        connection_id: &str,
        display: CompanionDisplayState,
    ) -> Result<Option<Self>, ProtocolError> {
        let request = CompanionAcquireRequest {
            protocol_version: 1,
            runtime_epoch: view.runtime_epoch.clone(),
            connection_id: connection_id.to_owned(),
            display_instance_id: Uuid::new_v4().to_string(),
            state: negotiated_display(view, display),
        };
        let lease = timeout(
            REQUEST_TIMEOUT,
            client.post_json::<_, CompanionLease>(
                "/v1/assistant/companion/display/acquire",
                &request,
                &[200],
            ),
        )
        .await
        .map_err(|_| ProtocolError::Timeout)??;
        let valid = lease.runtime_epoch == request.runtime_epoch
            && lease.connection_id == connection_id
            && lease.display_instance_id == request.display_instance_id
            && lease.state_seq == 0
            && is_canonical_uuid(&lease.lease_id);
        Ok(valid.then_some(Self {
            lease,
            state: request.state,
            request_seq: 0,
            min_state_seq: 0,
        }))
    }

    async fn renew(&mut self, client: &AsyncManekiClient, updated: CompanionDisplayState) -> bool {
        let renew = CompanionRenewRequest {
            protocol_version: 1,
            runtime_epoch: self.lease.runtime_epoch.clone(),
            lease_id: self.lease.lease_id.clone(),
            state_seq: self.lease.state_seq + 1,
            state: updated,
        };
        let Ok(Ok(reply)) = timeout(
            REQUEST_TIMEOUT,
            client.post_json::<_, CompanionLease>(
                "/v1/assistant/companion/display/renew",
                &renew,
                &[200],
            ),
        )
        .await
        else {
            return false;
        };
        if reply.lease_id != self.lease.lease_id
            || reply.connection_id != self.lease.connection_id
            || reply.display_instance_id != self.lease.display_instance_id
            || reply.runtime_epoch != self.lease.runtime_epoch
            || reply.state_seq != renew.state_seq
        {
            return false;
        }
        if renew.state != self.state {
            self.min_state_seq = reply.state_seq;
        }
        self.state = renew.state;
        self.lease = reply;
        true
    }

    async fn say(
        &mut self,
        client: &AsyncManekiClient,
    ) -> Result<CompanionUtterance, ProtocolError> {
        let req = CompanionSayRequest {
            protocol_version: 1,
            runtime_epoch: self.lease.runtime_epoch.clone(),
            lease_id: self.lease.lease_id.clone(),
            request_seq: self.request_seq + 1,
            request_id: Uuid::new_v4().to_string(),
        };
        let response = timeout(
            REQUEST_TIMEOUT,
            client.post_json::<_, CompanionSayResponse>(
                "/v1/assistant/companion/say",
                &req,
                &[200],
            ),
        )
        .await
        .map_err(|_| ProtocolError::Timeout)??;
        self.request_seq = req.request_seq;
        Ok(response.utterance)
    }

    fn owns(&self, item: &CompanionUtterance) -> bool {
        item.runtime_epoch == self.lease.runtime_epoch
            && item.lease_id == self.lease.lease_id
            && item.display_instance_id == self.lease.display_instance_id
            && is_canonical_uuid(&item.utterance_id)
    }

    fn accepts(
        &self,
        item: &CompanionUtterance,
        mode: CompanionMode,
        current: &CompanionDisplayState,
        policy: &CompanionStatus,
    ) -> bool {
        if item.protocol_version != 1
            || item.mode != mode
            || !current.visible
            || item.character != self.state.character
            || item.character != current.character
            || !(self.min_state_seq..=self.lease.state_seq).contains(&item.display_state_seq)
            || item.policy_revision != policy.policy_revision
            || item.settings_version != policy.settings_version
            || item.history_epoch != policy.history_epoch
            || !(item.created_at..item.expires_at).contains(&policy.server_now)
            || policy.server_now >= self.lease.expires_at
        {
            return false;
        }
        // 手动点击本身可能收起面板并更新 activitySeq，不能因此误拒用户请求。
        if mode == CompanionMode::Manual {
            return !current.busy_reasons.contains(&CompanionBusyReason::Drag);
        }
        self.state == *current
            && current.busy_reasons.is_empty()
            && !policy.dnd
            && policy.companion.as_ref().is_some_and(|p| {
                p.murmur_enabled
                    && !p
                        .murmur_snoozed_until
                        .is_some_and(|t| t > policy.server_now)
            })
    }
}

pub(super) async fn serve(
    client: &AsyncManekiClient,
    epoch: String,
    connection_id: String,
    mut display: watch::Receiver<CompanionDisplayState>,
    mut input: mpsc::Receiver<Input>,
    emit: impl Fn(BackendEvent),
) {
    // 未支持轻陪伴或暂时不可用时，不能让守夜事件流跟着反复重连。
    let (mut view, mut session) = loop {
        if let Some(view) = status(client, &epoch).await {
            // WS 只播报变化，启动和重连都需要读取已持久化的勿扰状态。
            emit(BackendEvent::WsEvent(TypedWsEvent::DndChanged(
                DndState::new(view.dnd),
            )));
            let initial = display.borrow_and_update().clone();
            match Session::acquire(client, &view, &connection_id, initial).await {
                Ok(Some(session)) => break (view, session),
                Err(ProtocolError::ApiError {
                    status: 400 | 403 | 429 | 503,
                    ..
                }) => {}
                _ => return,
            }
        } else if let Ok(Ok(dnd)) = timeout(REQUEST_TIMEOUT, client.get_dnd()).await {
            emit(BackendEvent::WsEvent(TypedWsEvent::DndChanged(dnd)));
        }
        let retry = sleep(Duration::from_secs(30));
        tokio::pin!(retry);
        loop {
            tokio::select! {
                _ = &mut retry => break,
                cmd = input.recv() => match cmd {
                    None => return,
                    Some(Input::Ui(UiCommand::CompanionAck { .. })) => {}
                    Some(Input::Ui(_)) => emit(BackendEvent::CompanionNotice(RETRY_NOTICE)),
                    _ => {}
                }
            }
        }
    };
    if let Some(prefs) = &view.companion {
        emit(BackendEvent::CompanionPreferences(prefs.clone()));
    }
    let interval = Duration::from_millis(COMPANION_LIMITS.renew_every_ms as u64);
    let mut renew_at = tokio::time::Instant::now() + interval;
    loop {
        let next = tokio::select! {
            biased;
            _ = tokio::time::sleep_until(renew_at) => None,
            changed = display.changed() => {
                if changed.is_err() {
                    return;
                }
                None
            }
            Some(input) = input.recv() => Some(input),
        };
        let Some(input) = next else {
            let updated = negotiated_display(&view, display.borrow_and_update().clone());
            if session.state == updated && tokio::time::Instant::now() < renew_at {
                continue;
            }
            if !session.renew(client, updated).await {
                return;
            }
            renew_at = tokio::time::Instant::now() + interval;
            continue;
        };
        let (utterance, mode) = match input {
            Input::Policy(raw) => {
                if let Ok(policy) = serde_json::from_value::<CompanionPolicyEvent>(raw) {
                    if policy.runtime_epoch == epoch
                        && policy.policy_revision > view.policy_revision
                    {
                        view.policy_revision = policy.policy_revision;
                        view.settings_version = policy.settings_version;
                        // 勿扰变更已有优先直达 UI 的 dnd.changed，避免排队的策略事件回放旧状态。
                        if policy.companion != view.companion {
                            view.companion = policy.companion;
                            if let Some(prefs) = &view.companion {
                                emit(BackendEvent::CompanionPreferences(prefs.clone()));
                            }
                        }
                    }
                }
                continue;
            }
            Input::Ui(UiCommand::CompanionAck {
                utterance_id,
                displayed,
            }) => {
                ack(client, &session.lease, utterance_id, displayed).await;
                continue;
            }
            Input::Ui(cmd @ (UiCommand::SetMurmurEnabled(_) | UiCommand::SnoozeCompanion2h)) => {
                let ok = timeout(
                    REQUEST_TIMEOUT,
                    write_preferences(client, view.settings_version, cmd),
                )
                .await
                .unwrap_or(false);
                if let Some(fresh) = status(client, &epoch).await {
                    view = fresh;
                    if let Some(prefs) = &view.companion {
                        emit(BackendEvent::CompanionPreferences(prefs.clone()));
                    }
                }
                if !ok {
                    emit(BackendEvent::CompanionNotice(
                        "碎碎念设置未保存，请稍后再试",
                    ));
                }
                continue;
            }
            Input::Ui(UiCommand::RequestCompanionSay { character }) => {
                if !session.state.visible
                    || display.borrow().character != Some(character)
                    || session
                        .state
                        .busy_reasons
                        .contains(&CompanionBusyReason::Drag)
                {
                    emit(BackendEvent::CompanionNotice("请在小招可见且未拖动时再试"));
                    continue;
                }
                match session.say(client).await {
                    Ok(response) => (response, CompanionMode::Manual),
                    Err(ProtocolError::ApiError { code, .. })
                        if code == "companion_rate_limited" =>
                    {
                        emit(BackendEvent::CompanionNotice("让我歇三秒，再聊一句吧"));
                        continue;
                    }
                    Err(ProtocolError::ApiError { code, status })
                        if status != 410
                            && status != 404
                            && code != "companion_sequence_conflict" =>
                    {
                        emit(BackendEvent::CompanionNotice(RETRY_NOTICE));
                        continue;
                    }
                    // 响应丢失或租约过期时无法判断序号是否已消费。新连接从 1 开始。
                    _ => {
                        emit(BackendEvent::CompanionNotice(RETRY_NOTICE));
                        return;
                    }
                }
            }
            Input::Automatic(raw) => {
                let Ok(item) = serde_json::from_value::<CompanionUtterance>(raw) else {
                    continue;
                };
                (item, CompanionMode::Automatic)
            }
            Input::Ui(_) => continue,
        };
        if !session.owns(&utterance) {
            continue;
        }
        // 候选已生成时可能恰逢切换角色、静默或清理历史，展示前重新核对服务端策略。
        let fresh = status(client, &epoch).await;
        let current = negotiated_display(&view, display.borrow().clone());
        let valid = fresh
            .as_ref()
            .is_some_and(|policy| session.accepts(&utterance, mode, &current, policy));
        if valid {
            emit(BackendEvent::CompanionUtterance(utterance));
        } else {
            if mode == CompanionMode::Manual && fresh.is_none() {
                emit(BackendEvent::CompanionNotice(RETRY_NOTICE));
            }
            ack(client, &session.lease, utterance.utterance_id, false).await;
        }
    }
}

async fn write_preferences(client: &AsyncManekiClient, version: u64, cmd: UiCommand) -> bool {
    match cmd {
        UiCommand::SetMurmurEnabled(enabled) => {
            let body = json!({"version": version, "companion": {"murmurEnabled": enabled}});
            client
                .transport()
                .exchange(
                    HttpMethod::Put,
                    "/v1/assistant/settings",
                    Some(body.to_string().into_bytes()),
                    DEFAULT_MAX_RESPONSE_BYTES,
                )
                .await
                .is_ok_and(|res| res.status == 200)
        }
        UiCommand::SnoozeCompanion2h => {
            let body = json!({
                "requestId": Uuid::new_v4().to_string(), "action": "companion.snooze", "version": version,
            });
            client
                .post_json::<_, Value>("/v1/assistant/mutations", &body, &[200])
                .await
                .is_ok()
        }
        _ => false,
    }
}

async fn ack(client: &AsyncManekiClient, lease: &CompanionLease, id: String, displayed: bool) {
    let req = CompanionAckRequest {
        protocol_version: 1,
        runtime_epoch: lease.runtime_epoch.clone(),
        lease_id: lease.lease_id.clone(),
        utterance_id: id,
        result: if displayed {
            CompanionAckResult::Displayed
        } else {
            CompanionAckResult::Discarded
        },
    };
    let _ = timeout(
        REQUEST_TIMEOUT,
        client.post_json::<_, Value>("/v1/assistant/companion/ack", &req, &[200]),
    )
    .await;
}
