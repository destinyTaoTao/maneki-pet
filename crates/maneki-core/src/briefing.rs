//! 跨 Agent 开工简报模型与纯构筑器（对标 `work-briefing.ts` 与 architecture §4.3）。

use serde::{Deserialize, Serialize};

use crate::observation::{ObservationHost, ObservationPhase, SessionObservationSource};
use crate::reminder::PersonalTodo;

/// 简报中待办与等待会话的最大条数。
pub const MAX_BRIEFING_ITEMS: usize = 8;

/// 简报中的单条到期/逾期待办摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefingTodo {
    pub title: String,
    pub due_date: String,
}

/// 简报中的单条待答会话摘要（严禁携带 `focusHint`、`focusPidAt`、`selectionId`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefingWaiting {
    pub host: ObservationHost,
    pub client_id: String,
    pub profile_id: String,
    pub source_id: String,
    pub project_name: String,
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub observed_at: i64,
}

/// `GET /v1/briefing` 跨 Agent 开工简报响应结构。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkBriefing {
    pub date: String,
    pub time_zone: String,
    pub todos: Vec<BriefingTodo>,
    pub more_todos: bool,
    pub waiting: Vec<BriefingWaiting>,
    pub active_count: usize,
    pub online_sources: usize,
    pub offline_sources: usize,
    pub partial_sessions: bool,
}

/// 从当日/逾期待办与会话观察源构筑跨 Agent 开工简报。
///
/// - 待办：仅取未完成且 `due_date <= date` 的项，按到期日升序、标题升序，最多 8 条 + `more_todos`。
/// - 等待会话：仅取在线来源中的 `waiting_input` 会话，按 `observed_at` 倒序，最多 8 条 + `partial_sessions`。
/// - `active_count`：统计所有在线来源中处于 `thinking` 或 `working` 的会话总数。
pub fn build_work_briefing(
    date: &str,
    time_zone: &str,
    todos: &[PersonalTodo],
    sources: &[SessionObservationSource],
) -> WorkBriefing {
    let mut due_todos: Vec<BriefingTodo> = todos
        .iter()
        .filter(|t| !t.completed)
        .filter_map(|t| {
            let due = t.due_date.as_deref()?;
            if due <= date {
                Some(BriefingTodo {
                    title: t.title.clone(),
                    due_date: due.to_string(),
                })
            } else {
                None
            }
        })
        .collect();
    due_todos.sort_by(|a, b| a.due_date.cmp(&b.due_date).then_with(|| a.title.cmp(&b.title)));
    let more_todos = due_todos.len() > MAX_BRIEFING_ITEMS;
    due_todos.truncate(MAX_BRIEFING_ITEMS);

    let mut online_sources = 0usize;
    let mut offline_sources = 0usize;
    let mut active_count = 0usize;
    let mut partial_sessions = false;
    let mut waiting: Vec<BriefingWaiting> = Vec::new();

    for source in sources {
        if !source.connected {
            offline_sources += 1;
            continue;
        }
        online_sources += 1;
        if source.truncated {
            partial_sessions = true;
        }
        for row in &source.sessions {
            match row.phase {
                ObservationPhase::Working | ObservationPhase::Thinking => {
                    active_count += 1;
                }
                ObservationPhase::WaitingInput => {
                    let host = row.host.or(source.host).unwrap_or(ObservationHost::Dsh);
                    waiting.push(BriefingWaiting {
                        host,
                        client_id: source.client_id.clone(),
                        profile_id: source.profile_id.clone(),
                        source_id: source.source_id.clone(),
                        project_name: row.project_name.clone(),
                        session_id: row.session_id.clone(),
                        summary: row.summary.clone(),
                        observed_at: row.observed_at,
                    });
                }
                ObservationPhase::Completed
                | ObservationPhase::Failed
                | ObservationPhase::Cancelled => {}
            }
        }
    }

    waiting.sort_by_key(|a| std::cmp::Reverse(a.observed_at));
    if waiting.len() > MAX_BRIEFING_ITEMS {
        partial_sessions = true;
        waiting.truncate(MAX_BRIEFING_ITEMS);
    }

    WorkBriefing {
        date: date.to_string(),
        time_zone: time_zone.to_string(),
        todos: due_todos,
        more_todos,
        waiting,
        active_count,
        online_sources,
        offline_sources,
        partial_sessions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observation::ObservedSession;

    fn make_todo(id: usize, due: Option<&str>, completed: bool) -> PersonalTodo {
        PersonalTodo {
            id: format!("t-{id}"),
            title: format!("待办 {id:02}"),
            notes: String::new(),
            due_date: due.map(str::to_string),
            completed,
            version: 1,
            created_at: "2026-11-01T00:00:00Z".to_string(),
            updated_at: "2026-11-01T00:00:00Z".to_string(),
        }
    }

    fn make_session(id: usize, phase: ObservationPhase, observed_at: i64) -> ObservedSession {
        ObservedSession {
            session_id: format!("s-{id}"),
            project_name: "maneki-pet".to_string(),
            project_parent: None,
            phase,
            selection_id: Some("sel-hidden-from-briefing".to_string()),
            acknowledged: None,
            sequence: 1,
            wait_start_sequence: None,
            observed_at,
            host: Some(ObservationHost::Codex),
            summary: Some("等待确认".to_string()),
            focus_hint: None,
            focus_pid_at: Some(observed_at),
        }
    }

    #[test]
    fn builds_briefing_with_eight_item_caps_and_source_counts() {
        let mut todos = Vec::new();
        for i in 0..10 {
            todos.push(make_todo(i, Some("2026-11-07"), false));
        }
        todos.push(make_todo(99, Some("2026-11-08"), false)); // 未来日期不纳入
        todos.push(make_todo(100, Some("2026-11-06"), true)); // 已完成不纳入

        let mut waiting_sessions = Vec::new();
        for i in 0..9 {
            waiting_sessions.push(make_session(i, ObservationPhase::WaitingInput, 1000 + i as i64));
        }
        waiting_sessions.push(make_session(50, ObservationPhase::Working, 2000));
        waiting_sessions.push(make_session(51, ObservationPhase::Thinking, 2001));

        let sources = vec![
            SessionObservationSource {
                client_id: "c1".to_string(),
                source_id: "hook-codex".to_string(),
                host: Some(ObservationHost::Codex),
                profile_id: "codex".to_string(),
                connected: true,
                truncated: false,
                last_seen_at: 3000,
                sessions: waiting_sessions,
            },
            SessionObservationSource {
                client_id: "c2".to_string(),
                source_id: "dsh-1".to_string(),
                host: Some(ObservationHost::Dsh),
                profile_id: "default".to_string(),
                connected: false,
                truncated: false,
                last_seen_at: 100,
                sessions: vec![make_session(80, ObservationPhase::WaitingInput, 5000)],
            },
        ];

        let b = build_work_briefing("2026-11-07", "Asia/Shanghai", &todos, &sources);
        assert_eq!(b.todos.len(), 8);
        assert!(b.more_todos);
        assert_eq!(b.waiting.len(), 8);
        assert_eq!(b.waiting[0].observed_at, 1008); // 最新等待排最前
        assert!(b.partial_sessions);
        assert_eq!(b.active_count, 2);
        assert_eq!(b.online_sources, 1);
        assert_eq!(b.offline_sources, 1);
    }
}
