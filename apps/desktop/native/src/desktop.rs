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
use std::sync::{
    atomic::{AtomicU32, Ordering},
    mpsc::{sync_channel, Receiver, SyncSender},
    Arc,
};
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
    },
    Warning,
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
    pub(crate) commands: Receiver<Command>,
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
        control: control.clone(),
    };
    (control, ui, events)
}

impl Frontend {
    pub fn run(self, root: &std::path::Path) -> windows::core::Result<()> {
        let pet = win::Pet::create()?;
        self.control
            .thread
            .store(unsafe { GetCurrentThreadId() }, Ordering::Release);
        let key = Request::new(CHARACTERS[0], "idle", win::edge(pet.0), false);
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
