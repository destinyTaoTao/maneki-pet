//! 入口与绘图线程各自拥有窗口。通道只传值，队列和进程间输入均有上限。
use crate::{
    atlas::Request,
    menu::panel::Content,
    motion::Mode,
    player::{Player, CHARACTERS},
    viewer::Viewer,
    win,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicU32, Ordering},
    mpsc::{sync_channel, Receiver, SyncSender},
    Arc,
};
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::*, System::Threading::GetCurrentThreadId, UI::WindowsAndMessaging::*,
};

#[derive(Deserialize)]
pub struct Display {
    pub character: String,
    pub clip: String,
    pub available: bool,
    pub top: bool,
    pub through: bool,
    pub dnd: bool,
    pub connected: bool,
    pub(crate) motion: Mode,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Command {
    Display(Display),
    Position {
        value: [i32; 2],
    },
    Play {
        clip: String,
        #[serde(default)]
        auto: bool,
    },
    Preview {
        clip: String,
    },
    Restore,
    StopAutomatic,
    Page(Content),
    Close,
    Bubble {
        id: u64,
        text: String,
        heading: String,
        #[serde(default)]
        more: String,
        #[serde(default)]
        compact: bool,
    },
    Warning,
    #[serde(skip)]
    Offline,
    #[serde(skip)]
    Show,
    #[serde(skip)]
    Exit,
}

#[derive(Clone)]
pub struct Control {
    commands: SyncSender<Command>,
    thread: Arc<AtomicU32>,
    output: SyncSender<Value>,
}

impl Control {
    pub fn post(&self, command: Command) -> bool {
        if self.commands.try_send(command).is_err() {
            return false;
        }
        let thread = self.thread.load(Ordering::Acquire);
        if thread != 0 {
            unsafe {
                let _ = PostThreadMessageW(thread, WM_APP + 18, WPARAM(0), LPARAM(0));
            }
        }
        true
    }

    pub fn send(&self, action: Value) -> bool {
        self.output.try_send(action).is_ok()
    }
}

pub struct Frontend {
    commands: Receiver<Command>,
    initial: VecDeque<Command>,
    pub(crate) control: Control,
}
pub fn channel() -> (Control, Frontend, Receiver<Value>) {
    let (tx, rx) = sync_channel(64);
    let (output, events) = sync_channel(64);
    let control = Control {
        commands: tx,
        thread: Arc::default(),
        output,
    };
    let ui = Frontend {
        commands: rx,
        initial: VecDeque::new(),
        control: control.clone(),
    };
    (control, ui, events)
}

impl Frontend {
    pub(crate) fn next(&mut self) -> Option<Command> {
        self.initial
            .pop_front()
            .or_else(|| self.commands.try_recv().ok())
    }

    // 使用控制器已验证的偏好初始化首帧；控制器失联时仍可显示默认形象。
    fn prepare(&mut self, timeout: Duration) -> (String, Option<crate::motion::Point>) {
        let deadline = Instant::now() + timeout;
        let mut position = None;
        let mut character = CHARACTERS[0].to_string();
        while self.initial.len() < 64 {
            let Ok(message) = self
                .commands
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            else {
                break;
            };
            match &message {
                Command::Position { value: [x, y] }
                    if x.unsigned_abs() <= 131072 && y.unsigned_abs() <= 131072 =>
                {
                    position = Some(crate::motion::Point { x: *x, y: *y });
                }
                Command::Display(view) if CHARACTERS.contains(&view.character.as_str()) => {
                    character.clone_from(&view.character);
                }
                _ => {}
            }
            let done = matches!(message, Command::Display(_) | Command::Exit);
            self.initial.push_back(message);
            if done {
                break;
            }
        }
        (character, position)
    }

    pub fn run(mut self, root: &std::path::Path) -> windows::core::Result<()> {
        let pet = win::Pet::create()?;
        let (character, position) = self.prepare(Duration::from_millis(500));
        if let Some(at) = position {
            pet.move_to(win::area(at, win::edge(pet.0) as i32)?.clamp(at))?;
        }
        self.control
            .thread
            .store(unsafe { GetCurrentThreadId() }, Ordering::Release);
        let key = Request::new(&character, "idle", win::edge(pet.0), false);
        let mut viewer = Viewer::open(pet, Player::new(root, key), false)?;
        viewer.attach(self);
        viewer.run()
    }
}

impl Drop for Frontend {
    fn drop(&mut self) {
        self.control.thread.store(0, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn startup_uses_the_initial_character_and_keeps_control_order() {
        let (control, mut ui, _) = channel();
        control.post(Command::Show);
        control.post(Command::Position { value: [-600, 90] });
        control.post(serde_json::from_value(json!({"kind":"display","character":"momo-monkey","clip":"idle",
            "motion":"off","dnd":false,"through":false,"top":true,"connected":false,"available":false})).unwrap());
        let (character, pos) = ui.prepare(Duration::ZERO);
        assert_eq!(character, "momo-monkey");
        assert_eq!(pos.unwrap().x, -600);
        assert!(matches!(ui.next(), Some(Command::Show)));
        assert!(matches!(ui.next(), Some(Command::Position { .. })));
        assert!(matches!(ui.next(), Some(Command::Display(_))));
        assert!(ui.next().is_none());
    }
    #[test]
    fn only_declared_draw_commands_cross_the_wire() {
        assert!(matches!(
            serde_json::from_value::<Command>(json!({
              "kind":"page","rev":1,"title":"用量","back":true,"rows":[{"label":"Codex","detail":"5h","enabled":true}]
            })),
            Ok(Command::Page(_))
        ));
        for name in ["system", "exit", "show", "startup", "command"] {
            assert!(serde_json::from_value::<Command>(json!({"kind":name})).is_err());
        }
        let (control, _frontend, _events) = channel();
        for _ in 0..64 {
            assert!(control.post(Command::Warning));
        }
        assert!(!control.post(Command::Warning));
    }
}
