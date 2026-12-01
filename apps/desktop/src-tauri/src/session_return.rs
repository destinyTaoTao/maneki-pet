// 只允许已有线程的规范 UUID，避免打开新会话、预填提示或触发其他协议路由。
fn thread_uri(id: &str) -> Option<String> {
    let bytes = id.as_bytes();
    if bytes.len() != 36
        || !matches!(bytes[14], b'1'..=b'8')
        || !matches!(bytes[19].to_ascii_lowercase(), b'8' | b'9' | b'a' | b'b')
        || !bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
    {
        return None;
    }
    Some(format!("codex://threads/{}", id.to_ascii_lowercase()))
}

#[cfg(windows)]
mod native {
    use windows::core::{Result, HSTRING};
    use windows::Foundation::Uri;
    use windows::System::{
        LaunchQuerySupportStatus, LaunchQuerySupportType, Launcher, LauncherOptions,
    };

    const CODEX_PACKAGE: &str = "OpenAI.Codex_2p2nqsd0c76g0";

    pub async fn supports(uri: &Uri) -> Result<bool> {
        let status = Launcher::QueryUriSupportWithPackageFamilyNameAsync(
            uri,
            LaunchQuerySupportType::Uri,
            &HSTRING::from(CODEX_PACKAGE),
        )?
        .await?;
        Ok(status == LaunchQuerySupportStatus::Available)
    }

    pub async fn open(address: &str) -> Result<bool> {
        let uri = Uri::CreateUri(&HSTRING::from(address))?;
        if !supports(&uri).await? {
            return Ok(false);
        }
        let options = LauncherOptions::new()?;
        options.SetTargetApplicationPackageFamilyName(&HSTRING::from(CODEX_PACKAGE))?;
        Launcher::LaunchUriWithOptionsAsync(&uri, &options)?.await
    }

    pub async fn available() -> Result<bool> {
        // Windows 仅查询包族是否处理该协议，不打开链接，也不读取会话。
        let probe = Uri::CreateUri(&HSTRING::from(
            "codex://threads/00000000-0000-4000-8000-000000000000",
        ))?;
        supports(&probe).await
    }
}

#[tauri::command]
pub async fn can_return_to_codex() -> bool {
    #[cfg(windows)]
    {
        native::available().await.unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[tauri::command]
pub async fn return_to_codex(session_id: String) -> Result<(), &'static str> {
    let uri = thread_uri(&session_id).ok_or("invalid_session_id")?;
    #[cfg(windows)]
    if native::open(&uri).await.map_err(|_| "host_open_failed")? {
        return Ok(());
    }
    #[cfg(not(windows))]
    let _ = uri;
    Err("host_unavailable")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructs_only_existing_thread_links() {
        let id = "019DEABC-0000-7000-ABCD-000000000000";
        assert_eq!(
            thread_uri(id).as_deref(),
            Some("codex://threads/019deabc-0000-7000-abcd-000000000000")
        );
        for invalid in [
            "new",
            "wake",
            "019deabc00007000abcd000000000000",
            "019deabc-0000-7000-0bcd-000000000000",
            "019deabc-0000-z000-abcd-000000000000",
            &format!("{id}?prompt=x"),
            &format!("{id}\n"),
            &format!("/{id}"),
        ] {
            assert!(thread_uri(invalid).is_none());
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "需要安装官方 Windows Codex；只查询协议，不启动宿主"]
    fn installed_codex_accepts_thread_protocol() {
        assert!(tauri::async_runtime::block_on(can_return_to_codex()));
    }
}
