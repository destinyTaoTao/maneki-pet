use std::path::Path;
use std::process::{Command, Stdio};
use tauri::AppHandle;

const ASSISTANT_EXISTING: &str = "--assistant-credential-existing";

/// 固定管理模式只输出客户端凭证；root 不越过 native 边界。
#[tauri::command]
pub async fn desktop_client_token(
    app: AppHandle,
    window: tauri::WebviewWindow,
) -> Result<String, String> {
    if window.label() != "main" {
        return Err("desktop_credential_unavailable".into());
    }
    client_token(app, "--desktop-credential").await
}

#[tauri::command]
pub async fn assistant_client_token(
    app: AppHandle,
    window: tauri::WebviewWindow,
    create: bool,
) -> Result<String, String> {
    if create && window.label() != "main" {
        return Err("assistant_credential_pairing_required".into());
    }
    client_token(
        app,
        if create {
            "--assistant-credential"
        } else {
            ASSISTANT_EXISTING
        },
    )
    .await
}

/// 启动时仅探测是否已有助理授权。存在凭证、配对锁或状态不明时仍交给管理入口校验。
fn missing_assistant_credential(config_dir: &Path, mode: &str) -> bool {
    mode == ASSISTANT_EXISTING
        && super::definitely_missing(&config_dir.join("assistant-client.lock"))
        && super::definitely_missing(&config_dir.join("assistant-client.json"))
}

async fn client_token(app: AppHandle, mode: &'static str) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let exe_dir = std::env::current_exe()
            .map_err(|_| "app location unavailable")?
            .parent()
            .ok_or("app directory unavailable")?
            .to_path_buf();
        let sidecar = exe_dir.join("maneki-runtime.exe");
        let bundle = exe_dir.join("resources").join("maneki-runtime-bundle.js");
        if !sidecar.is_file() || !bundle.is_file() {
            return Err(super::ui_text::runtime_error("not_installed").to_string());
        }
        let config_dir = super::runtime_config_dir(&app)?;
        if missing_assistant_credential(&config_dir, mode) {
            return Err("assistant_credential_pairing_required".to_string());
        }
        let mut cmd = Command::new(sidecar);
        cmd.arg(bundle)
            .arg("--config-dir")
            .arg(config_dir)
            .arg("--port")
            .arg(super::RUNTIME_PORT.to_string())
            .arg(mode)
            .stdin(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(super::CREATE_NO_WINDOW);
        }
        let output = cmd
            .output()
            .map_err(|_| super::ui_text::runtime_error("runtime_unavailable"))?;
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|_| super::ui_text::runtime_error("invalid_config"))?;
        if !output.status.success() {
            if mode != "--desktop-credential" {
                let code = match value.get("error").and_then(|v| v.as_str()) {
                    Some("credential_rejected") => "credential_rejected",
                    Some("pairing_busy") => "pairing_busy",
                    Some("identity_mismatch") => "identity_mismatch",
                    Some("runtime_unavailable") => "runtime_unavailable",
                    Some("protocol_mismatch") => "protocol_mismatch",
                    Some("pairing_required") => "pairing_required",
                    _ => "invalid_config",
                };
                return Err(format!("assistant_credential_{code}"));
            }
            return Err(super::ui_text::runtime_error(
                value
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("invalid_config"),
            )
            .to_string());
        }
        value
            .get("token")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| "desktop client token missing".to_string())
    })
    .await
    .map_err(|_| "desktop pairing helper failed".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_skip_existing_probe_if_both_credential_and_pairing_lock_are_absent() {
        let dir = std::env::temp_dir().join(format!("maneki-credential-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        assert!(missing_assistant_credential(&dir, ASSISTANT_EXISTING));
        assert!(!missing_assistant_credential(
            &dir,
            "--assistant-credential"
        ));
        assert!(!missing_assistant_credential(&dir, "--desktop-credential"));
        for name in ["assistant-client.json", "assistant-client.lock"] {
            let file = dir.join(name);
            std::fs::write(&file, b"invalid fixture").unwrap();
            assert!(!missing_assistant_credential(&dir, ASSISTANT_EXISTING));
            std::fs::remove_file(file).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }
}
