//! Windows 主进程。Tauri 保留单实例、托盘、系统权限和安装入口，独立 UI 线程持有 HWND。
pub mod legacy;
mod system;

use maneki_native::desktop::{channel, Command, Control};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;
use tauri::{AppHandle, Manager};

const LINE_LIMIT: u64 = 256 * 1024;
pub struct Fullscreen(AtomicBool);

pub fn trial() -> bool {
    static TRIAL: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRIAL.get_or_init(|| std::env::args().any(|arg| arg == "--native-trial"))
}
pub fn port() -> u16 {
    if trial() {
        18110
    } else {
        super::RUNTIME_PORT
    }
}

pub fn open(app: &AppHandle, target: &str) {
    if let Some(link) = app.try_state::<Control>() {
        if target != "locate" {
            link.post(Command::Show);
        }
        link.send(json!({"action":"open","target":target}));
    }
}

pub fn tray(app: &AppHandle, id: &str) {
    let Some(link) = app.try_state::<Control>() else {
        return;
    };
    let action = match id {
        "show" => {
            link.post(Command::Show);
            return;
        }
        "assistant" => return open(app, "progress"),
        "usage" | "settings" => return open(app, id),
        "dnd" => "dnd",
        "click_through" => "through",
        "always_on_top" => "top",
        "close" => {
            link.post(Command::Exit);
            app.exit(0);
            return;
        }
        "quit" => return crate::assistant_control::quit_from_tray(app.clone()),
        _ => return,
    };
    link.send(json!({"action":action}));
}

fn receive(app: &AppHandle, link: &Control, frame: Value) {
    if frame["kind"] == "system" {
        let Some(id) = frame["id"].as_u64() else {
            return;
        };
        let op = json!({"op":frame["op"],"args":frame["args"]});
        let app = app.clone();
        let link = link.clone();
        tauri::async_runtime::spawn(async move {
            let result = system::run(app, op).await;
            link.send(json!({"action":"result","id":id,"ok":result.is_some(),"value":result}));
        });
    } else if let Ok(command) = serde_json::from_value::<Command>(frame) {
        if let Command::Display(ref state) = command {
            if let Some(items) = app.try_state::<crate::TrayToggles>() {
                let _ = items.dnd.set_checked(state.dnd);
                let _ = items.click_through.set_checked(state.through);
                let _ = items.always_on_top.set_checked(state.top);
            }
        }
        link.post(command);
    }
}

fn read_packet<R: BufRead>(reader: &mut R) -> Option<Value> {
    let mut line = Vec::with_capacity(1024);
    let size = reader
        .take(LINE_LIMIT + 1)
        .read_until(b'\n', &mut line)
        .ok()? as u64;
    if size == 0 || size > LINE_LIMIT || line.last() != Some(&b'\n') {
        return None;
    }
    serde_json::from_slice(&line).ok()
}

fn write_packet(w: &mut impl Write, data: &Value) -> std::io::Result<()> {
    let mut body = serde_json::to_vec(data)?;
    body.push(b'\n');
    if body.len() as u64 > LINE_LIMIT {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    w.write_all(&body)
}

fn serve(
    root: &Path,
    app: &AppHandle,
    link: &Control,
    events: &Receiver<Value>,
    init: Value,
) -> std::io::Result<()> {
    let mut command = std::process::Command::new(root.join("maneki-runtime.exe"));
    command.arg(root.join("resources/maneki-native-host.mjs"));
    if trial() {
        command.arg("--native-trial");
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .creation_flags(super::CREATE_NO_WINDOW)
        .spawn()?;
    let mut input = child.stdin.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
    let output = child.stdout.take().ok_or(std::io::ErrorKind::BrokenPipe)?;
    write_packet(&mut input, &init)?;
    let sink = link.clone();
    let handle = app.clone();
    let reader = std::thread::Builder::new()
        .name("maneki-display".into())
        .spawn(move || {
            let mut source = BufReader::new(output);
            while let Some(value) = read_packet(&mut source) {
                receive(&handle, &sink, value);
            }
        })?;
    loop {
        match events.recv_timeout(Duration::from_secs(2)) {
            Ok(data) => {
                if data["action"] == "presence" {
                    app.state::<Fullscreen>()
                        .0
                        .store(data["fullscreen"] == true, Ordering::Release);
                }
                write_packet(&mut input, &data)?;
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {}
        }
        if child.try_wait()?.is_some() || reader.is_finished() {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
    }
}

pub fn start(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::current_exe()?
        .parent()
        .ok_or("not installed")?
        .to_path_buf();
    let config = crate::runtime_config_dir(app)?;
    if !root.join("resources/maneki-native-host.mjs").is_file()
        || !root.join("maneki-runtime.exe").is_file()
    {
        return Err(crate::ui_text::runtime_error("not_installed").into());
    }
    let (link, ui, events) = channel();
    app.manage(Fullscreen(AtomicBool::new(false)));
    app.manage(link.clone());
    let owner = app.clone();
    let assets = root.join("vp9");
    std::thread::Builder::new()
        .name("maneki-player".into())
        .spawn(move || {
            owner.exit(if ui.run(&assets).is_ok() { 0 } else { 1 });
        })?;
    let handle = app.clone();
    std::thread::Builder::new()
        .name("maneki-host".into())
        .spawn(move || {
            let legacy = legacy::read(&config);
            let mut init = json!({"action":"init","legacy":legacy});
            let mut delay = 2;
            loop {
                let started = std::time::Instant::now();
                if serve(&root, &handle, &link, &events, init).is_ok() {
                    break;
                }
                link.post(Command::Close);
                link.post(Command::Offline);
                std::thread::sleep(Duration::from_secs(delay));
                // 丢弃失联前的控件选择，防止新控制器重用相同的页面编号。
                while events.try_recv().is_ok() {}
                init = json!({"action":"init"});
                delay = if started.elapsed() > Duration::from_secs(60) {
                    2
                } else {
                    (delay * 2).min(30)
                };
            }
        })?;
    if std::env::args().any(|arg| arg == "--assistant-view") {
        open(app, "progress");
    }
    Ok(())
}

#[test]
fn desktop_packets_are_bounded_and_require_a_complete_record() {
    assert!(read_packet(&mut &b"{}"[..]).is_none());
    let bytes = [vec![b' '; LINE_LIMIT as usize], b"{}\n".to_vec()].concat();
    assert!(read_packet(&mut &bytes[..]).is_none());
    let mut output = Vec::new();
    let data = json!({"action":"choose","index":0,"rev":9,"input":"中文"});
    write_packet(&mut output, &data).unwrap();
    assert_eq!(read_packet(&mut output.as_slice()), Some(data));
    assert!(write_packet(
        &mut output,
        &json!({"data":"x".repeat(LINE_LIMIT as usize)})
    )
    .is_err());
}
