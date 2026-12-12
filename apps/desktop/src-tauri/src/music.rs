#[cfg(windows)]
use windows::Media::{
    Control::{
        GlobalSystemMediaTransportControlsSessionManager as SessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    },
    MediaPlaybackType,
};

#[cfg(windows)]
fn is_music(status: Status, kind: Option<MediaPlaybackType>) -> bool {
    status == Status::Playing && kind == Some(MediaPlaybackType::Music)
}

/// 只读系统暴露的播放状态和内容类型。会话可能在枚举期间消失。
#[cfg(windows)]
async fn playing() -> windows::core::Result<bool> {
    let manager = SessionManager::RequestAsync()?.await?;
    let sessions = manager.GetSessions()?;
    for index in 0..sessions.Size()? {
        let Ok(info) = sessions.GetAt(index).and_then(|s| s.GetPlaybackInfo()) else {
            continue;
        };
        let Ok(status) = info.PlaybackStatus() else {
            continue;
        };
        let kind = info.PlaybackType().and_then(|kind| kind.Value()).ok();
        if is_music(status, kind) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[tauri::command]
pub(crate) async fn music_playing() -> Result<bool, &'static str> {
    #[cfg(windows)]
    {
        playing().await.map_err(|_| "music_unavailable")
    }
    #[cfg(not(windows))]
    {
        Err("unsupported_platform")
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn only_explicitly_playing_music_qualifies() {
        assert!(is_music(Status::Playing, Some(MediaPlaybackType::Music)));
        assert!(!is_music(Status::Paused, Some(MediaPlaybackType::Music)));
        assert!(!is_music(Status::Stopped, Some(MediaPlaybackType::Music)));
        assert!(!is_music(Status::Playing, Some(MediaPlaybackType::Video)));
        assert!(!is_music(Status::Playing, None));
    }

    #[test]
    #[ignore = "仅在 Windows 交互会话手动检查媒体接口，不记录播放结果"]
    fn windows_media_query_is_available() {
        assert!(tauri::async_runtime::block_on(music_playing()).is_ok());
    }
}
