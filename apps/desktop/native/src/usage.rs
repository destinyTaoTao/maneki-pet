//! 读取程序只在用量菜单打开期间存在；窗口线程从不等待网络或 stdout。
use crate::text;
use serde::Deserialize;
use std::io::{self, BufRead, BufReader, Read};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PROVIDERS: [&str; 7] = [
    "codex",
    "claude-code",
    "antigravity",
    "kimi-code",
    "glm",
    "deepseek",
    "openrouter",
];
pub const PAGE_SIZE: usize = 3;

fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    period: String,
    value: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    when: String,
    resets_at: Option<u64>,
    remaining: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    provider: String,
    name: String,
    #[serde(default)]
    plan: String,
    #[serde(default)]
    hint: String,
    #[serde(default)]
    fresh_until: u64,
    windows: Vec<Window>,
    #[serde(skip)]
    chosen: Option<usize>,
    #[serde(skip)]
    detail: bool,
    #[serde(skip)]
    pending: bool,
}

impl Row {
    fn pending(provider: &str, name: &str) -> Self {
        Self {
            provider: provider.into(),
            name: name.into(),
            hint: text::LOADING.into(),
            plan: String::new(),
            fresh_until: 0,
            windows: vec![],
            chosen: None,
            detail: false,
            pending: true,
        }
    }

    fn valid(&self) -> bool {
        let safe = |s: &str| s.len() <= 384 && !s.chars().any(char::is_control);
        safe(&self.name)
            && safe(&self.plan)
            && safe(&self.hint)
            && self.windows.len() <= 64
            && self
                .windows
                .iter()
                .all(|w| safe(&w.period) && safe(&w.value) && safe(&w.note) && safe(&w.when))
    }

    fn choices(&self, now: u64) -> (Vec<usize>, usize, bool) {
        let mut ids: Vec<_> = (0..self.windows.len())
            .filter(|&i| self.windows[i].resets_at.is_none_or(|t| t > now))
            .collect();
        let expired = ids.is_empty();
        if expired {
            ids.extend(0..self.windows.len());
        }
        let active = self.chosen.filter(|i| ids.contains(i)).or_else(|| {
            ids.iter()
                .copied()
                .filter_map(|i| self.windows[i].remaining.map(|amount| (i, amount)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i)
        });
        let pos = ids.iter().position(|&i| Some(i) == active).unwrap_or(0);
        (ids, pos, expired)
    }

    fn cycle(&mut self, now: u64) {
        let (ids, pos, _) = self.choices(now);
        if ids.len() > 1 {
            self.chosen = Some(ids[(pos + 1) % ids.len()]);
        } else {
            self.detail = !self.detail;
        }
    }

    fn label(&self, now: u64) -> String {
        let title = if self.plan.is_empty() {
            self.name.clone()
        } else {
            format!("{} · {}", self.name, self.plan)
        };
        if self.windows.is_empty() {
            return format!("{title}\n\n{}\n", self.hint);
        }
        let (ids, pos, expired) = self.choices(now);
        let window = &self.windows[ids[pos]];
        let old = if expired || self.fresh_until <= now {
            text::PREVIOUS
        } else {
            ""
        };
        let period = &window.period;
        let value = &window.value;
        let note = if ids.len() > 1 {
            format!("⇄  {}/{}   {}", pos + 1, ids.len(), window.note)
        } else if window.note.is_empty() {
            if self.detail {
                text::ONLY_ITEM
            } else if window.remaining.is_none() {
                match self.provider.as_str() {
                    "openrouter" => text::SPENT,
                    "deepseek" => text::BALANCE,
                    _ => text::ONLY_ITEM,
                }
            } else {
                text::REMAINING
            }
            .to_string()
        } else {
            window.note.clone()
        };
        let when = if expired {
            text::RESET
        } else {
            window.when.as_str()
        };
        format!("{title}\n{period}  {value}\n{old}{note}\n{when}")
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Reply {
    Data(Row),
    Warning {
        warning: String,
    },
    Pair {
        #[serde(rename = "pairingRequired")]
        required: bool,
    },
}

struct ReadingProcess(Child);

impl Drop for ReadingProcess {
    fn drop(&mut self) {
        // Windows 下终止请求是异步的，Child 析构会释放进程句柄。菜单线程不等待退出。
        let _ = self.0.kill();
    }
}

struct Reader {
    // 只用来持有读取进程。收起菜单时若启动还没结束，发送失败也会释放进程。
    _process: Receiver<ReadingProcess>,
    updates: Receiver<Reply>,
    deadline: Instant,
}

impl Reader {
    fn open(force: bool) -> io::Result<Self> {
        let root = std::env::current_exe()?
            .parent()
            .ok_or(io::ErrorKind::NotFound)?
            .join("resources");
        let mut cmd = Command::new(root.join("maneki-usage.exe"));
        cmd.arg("--no-addons")
            .arg(root.join("usage.mjs"))
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x08000000);
        if force {
            cmd.arg("--refresh");
        }
        Self::launch(move || cmd.spawn())
    }

    fn launch(start: impl FnOnce() -> io::Result<Child> + Send + 'static) -> io::Result<Self> {
        let (keep, process) = mpsc::sync_channel(1);
        let (tx, updates) = mpsc::sync_channel(16);
        let reader = Self {
            _process: process,
            updates,
            // 可选来源最慢路径依次读取配置、缓存和刷新结果，每次上限 10 秒。
            deadline: Instant::now() + Duration::from_secs(33),
        };
        std::thread::Builder::new().spawn(move || {
            let Ok(child) = start() else { return };
            let mut child = ReadingProcess(child);
            let Some(stream) = child.0.stdout.take() else {
                return;
            };
            if keep.send(child).is_err() {
                return;
            }
            drop(keep);
            for line in BufReader::new(stream.take(1024 * 1024)).lines().take(16) {
                let Ok(line) = line else {
                    break;
                };
                if let Ok(reply) = serde_json::from_str(&line) {
                    if tx.send(reply).is_err() {
                        break;
                    }
                }
            }
        })?;
        Ok(reader)
    }
}

pub struct Usage {
    rows: Vec<Row>,
    reader: Option<Reader>,
    pub warning: bool,
    page: usize,
    next_update: u64,
}

impl Usage {
    pub fn new(force: bool) -> Self {
        let rows = text::SOURCES
            .iter()
            .enumerate()
            .map(|(i, name)| Row::pending(PROVIDERS[i], name))
            .collect();
        Self {
            reader: Reader::open(force).ok(),
            rows,
            warning: false,
            page: 0,
            next_update: 0,
        }
    }

    pub fn reading(&self) -> bool {
        self.reader.is_some()
    }
    pub fn more(&self) -> bool {
        self.rows.len() > PAGE_SIZE
    }
    pub fn next_page(&mut self) {
        self.page = (self.page + 1) % self.rows.len().div_ceil(PAGE_SIZE);
    }

    pub fn label(&self, slot: usize) -> Option<String> {
        self.rows
            .get(self.page * PAGE_SIZE + slot)
            .map(|row| row.label(millis()))
    }

    pub fn cycle(&mut self, slot: usize) {
        if let Some(row) = self.rows.get_mut(self.page * PAGE_SIZE + slot) {
            row.cycle(millis());
        }
    }

    pub fn update(&mut self) -> bool {
        let now = millis();
        let mut changed = now >= self.next_update;
        while let Some(reader) = &self.reader {
            match reader.updates.try_recv() {
                Ok(Reply::Data(row))
                    if PROVIDERS.contains(&row.provider.as_str()) && row.valid() =>
                {
                    if let Some(slot) = self.rows.iter_mut().find(|r| r.provider == row.provider) {
                        *slot = row;
                    } else {
                        self.rows.push(row);
                        self.rows
                            .sort_by_key(|r| PROVIDERS.iter().position(|p| *p == r.provider));
                    }
                }
                Ok(Reply::Pair { required: true }) => {
                    for row in &mut self.rows {
                        row.pending = false;
                        row.plan.clear();
                        row.windows.clear();
                        row.hint = text::PAIR.into();
                    }
                }
                Ok(Reply::Warning { warning }) => self.warning = !warning.is_empty(),
                Err(TryRecvError::Empty) if Instant::now() < reader.deadline => break,
                Err(_) => self.reader = None,
                _ => self.warning = true,
            }
            changed = true;
        }
        if changed {
            self.next_update = u64::MAX;
            for row in &mut self.rows {
                if self.reader.is_none() && row.pending {
                    row.pending = false;
                    row.hint = text::FAILED.into();
                }
                for deadline in std::iter::once(row.fresh_until)
                    .chain(row.windows.iter().filter_map(|w| w.resets_at))
                {
                    if deadline > now {
                        self.next_update = self.next_update.min(deadline);
                    }
                }
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closing_the_menu_reaps_readers_even_when_spawn_finishes_late() {
        use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::Threading::{
            OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE,
        };

        // 只运行本测试可执行文件，不读用户配置或连接 Runtime。
        const FLAG: &str = "MANEKI_TEST_READER_CHILD";
        if std::env::var_os(FLAG).is_some() {
            println!("\n{{\"pairingRequired\":true}}");
            std::thread::sleep(Duration::from_secs(6));
            return;
        }
        for late in [true, false] {
            let (tx, rx) = mpsc::channel();
            let (resume, start) = mpsc::channel();
            let reader = Reader::launch(move || {
                let child = Command::new(std::env::current_exe()?)
                    .args([
                        "--nocapture",
                        "--exact",
                        "usage::tests::closing_the_menu_reaps_readers_even_when_spawn_finishes_late",
                    ])
                    .env(FLAG, "1")
                    .stdout(Stdio::piped())
                    .creation_flags(0x08000000)
                    .spawn()?;
                tx.send(child.id()).unwrap();
                start.recv_timeout(Duration::from_secs(3)).unwrap();
                Ok(child)
            }).unwrap();
            let id = rx.recv_timeout(Duration::from_secs(3)).unwrap();
            // SAFETY: 只持有自己测试子进程的等待权限。独立句柄排除 PID 复用。
            let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, id).unwrap() };
            assert_eq!(unsafe { WaitForSingleObject(handle, 0) }, WAIT_TIMEOUT);
            if late {
                drop(reader);
                resume.send(()).unwrap();
            } else {
                resume.send(()).unwrap();
                // 等待所有权实际转交给菜单再将其关闭。
                assert!(matches!(
                    reader.updates.recv_timeout(Duration::from_secs(3)),
                    Ok(Reply::Pair { required: true })
                ));
                drop(reader);
            }
            let status = unsafe { WaitForSingleObject(handle, 2000) };
            unsafe { CloseHandle(handle).unwrap() };
            assert_eq!(status, WAIT_OBJECT_0);
        }
    }

    #[test]
    fn even_a_failed_process_launch_must_stay_off_the_menu_thread() {
        let ui = std::thread::current().id();
        let (tx, rx) = mpsc::channel();
        let result = Reader::launch(move || {
            tx.send(std::thread::current().id()).unwrap();
            Err(io::ErrorKind::NotFound.into())
        });
        assert_ne!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), ui);
        let reader = result.unwrap();
        assert!(matches!(
            reader.updates.recv_timeout(Duration::from_secs(3)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
    }

    #[test]
    fn start_at_tightest_cycle_all_then_reselect_after_reset() {
        let mut row: Row = serde_json::from_str(
            r#"{"provider":"codex","name":"Codex","plan":"Plus",
            "hint":"","freshUntil":600,
            "windows":[{"period":"5h","value":"45%","remaining":45,"resetsAt":220},
            {"period":"周","value":"9%","remaining":9,"resetsAt":150},
            {"period":"月","value":"87%","remaining":87,"resetsAt":400}]}"#,
        )
        .unwrap();
        assert!(row.label(100).contains("周  9%"));
        row.cycle(100);
        assert!(row.label(100).contains("月  87%"));
        row.cycle(100);
        assert!(row.label(100).contains("5h  45%"));
        row.cycle(100);
        assert!(row.label(100).contains("周  9%"));
        assert!(row.label(150).contains("5h  45%"));
        assert!(row.label(220).contains("月  87%"));
        assert!(row.label(500).contains("上次"));
    }

    #[test]
    fn a_single_amount_is_not_a_remaining_percentage() {
        let mut row: Row = serde_json::from_str(
            r#"{"provider":"openrouter","name":"OpenRouter","freshUntil":200,
            "windows":[{"value":"$2.50","period":"已用"}]}"#,
        )
        .unwrap();
        for _ in 0..2 {
            let label = row.label(100);
            assert!(label.contains("已用  $2.50"));
            assert!(!label.contains("剩余") && !label.contains('%'));
            row.cycle(100);
        }
        row.provider = "deepseek".into();
        row.windows[0].period = "可用".into();
        assert!(row.label(100).contains("余额"));
    }

    #[test]
    fn avoid_false_ratio_and_keep_unknown_period() {
        let mut row: Row = serde_json::from_str(r#"{"provider":"openrouter","name":"OpenRouter","freshUntil":200,
            "windows":[{"value":"$2.50","period":"已用"},{"value":"71%","remaining":71,"period":"额度"}]}"#).unwrap();
        assert!(row.label(110).contains("额度  71%"));
        row.cycle(110);
        let text = row.label(110);
        assert!(text.contains("已用  $2.50"));
        assert!(!text.contains('%'));
        assert!(row.label(200).contains("上次"));
    }
}
