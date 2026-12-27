//! 仅首次升级且存在旧主窗数据时启动短命子进程。读取失败保留原目录。
use super::*;
use std::io::{Read, Write};
use std::time::Instant;

const LIMIT: u64 = 96 * 1024;
pub fn folder() -> Option<PathBuf> {
    crate::ISOLATED_WEBVIEW_ROOT
        .get()
        .map(|p| p.join("main"))
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("com.manekipet.desktop"))
        })
}

fn allowed(key: &str) -> bool {
    let Some(name) = key.strip_prefix("maneki.") else {
        return false;
    };
    if matches!(
        name,
        "selectedPack"
            | "desktopMotion"
            | "musicDance"
            | "usageProviderOrder"
            | "lastHour"
            | "lastMorning"
    ) {
        return true;
    }
    let name = name.strip_suffix(".shown").unwrap_or(name);
    matches!(
        name.strip_suffix("UsageAlerts"),
        Some(
            "codex" | "claudeCode" | "antigravity" | "glm" | "kimiCode" | "deepseek" | "openrouter"
        )
    )
}

#[tauri::command]
fn import_view_settings(
    window: tauri::WebviewWindow,
    saved: std::collections::BTreeMap<String, String>,
) {
    if window.label() != "legacy" {
        return;
    }
    let filtered: serde_json::Map<String, Value> = saved
        .into_iter()
        .filter(|(k, v)| allowed(k) && v.len() <= 8192)
        .map(|(k, v)| (k, Value::String(v)))
        .collect();
    if let Ok(bytes) = serde_json::to_vec(&filtered) {
        if bytes.len() as u64 <= LIMIT {
            let _ = std::io::stdout().write_all(&bytes);
        }
    }
    window.app_handle().exit(0);
}

pub fn export(context: tauri::Context<tauri::Wry>) {
    let Some(path) = folder() else {
        return;
    };
    let _ = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![import_view_settings])
        .setup(move |app| {
            tauri::WebviewWindowBuilder::new(
                app,
                "legacy",
                tauri::WebviewUrl::App("index.html".into()),
            )
            .visible(false)
            .focused(false)
            .skip_taskbar(true)
            .data_directory(path)
            .build()?;
            Ok(())
        })
        .run(context);
}

pub fn read(config: &Path) -> Option<Value> {
    let path = folder()?;
    if trial()
        || config.join("native-preferences.json").exists()
        || !path
            .join("EBWebView/Default/Local Storage/leveldb")
            .is_dir()
    {
        return None;
    }
    let mut command = std::process::Command::new(std::env::current_exe().ok()?);
    command
        .arg("--read-web-settings")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(crate::CREATE_NO_WINDOW);
    if let Some(root) = crate::ISOLATED_WEBVIEW_ROOT.get() {
        command.env("WEBVIEW2_USER_DATA_FOLDER", root);
    }
    let mut child = command.spawn().ok()?;
    let output = child.stdout.take()?;
    let collect = std::thread::spawn(move || {
        let mut data = Vec::new();
        output.take(LIMIT + 1).read_to_end(&mut data).ok()?;
        (data.len() as u64 <= LIMIT).then_some(data)
    });
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(status) = child.try_wait().ok()? {
            if !status.success() {
                return None;
            }
            let data = collect.join().ok()??;
            let value = serde_json::from_slice::<Value>(&data).ok()?;
            return value.is_object().then_some(value);
        }
        if Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn legacy_data_excludes_client_credentials_and_arbitrary_keys() {
    assert!(allowed("maneki.codexUsageAlerts.shown"));
    assert!(allowed("maneki.selectedPack"));
    assert!(!allowed("maneki.clientToken"));
    assert!(!allowed("maneki.arbitraryUsageAlerts"));
}
