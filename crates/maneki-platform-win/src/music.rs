//! Windows SMTC（`GlobalSystemMediaTransportControlsSessionManager`）只读音乐播放检测。
//!
//! 严格隐私与只读边界（见 `docs/architecture.md §7`）：
//! - 仅读取系统媒体会话的播放状态（`PlaybackStatus`）与内容类型（`PlaybackType`）；
//! - **仅**当同时满足 `Playing` 且 `Music` 时返回 `Ok(true)`；视频、图片、未知类型或暂停/停止均返回 `Ok(false)`；
//! - 绝不采集音频流、曲名、艺术家、应用身份或播放历史，绝不调用任何媒体控制接口。

use crate::PlatformResult;

#[cfg(not(windows))]
use crate::PlatformError;

/// 只读检查当前系统是否存在正在播放的 `Music` 媒体会话。
///
/// 在 Windows 桌面环境下返回 `Ok(true/false)`；若 SMTC 服务不可用则返回 `Err(PlatformError::WindowsApi)`；
/// 非 Windows 平台返回 `Err(PlatformError::UnsupportedPlatform)`。
pub fn is_music_playing() -> PlatformResult<bool> {
    #[cfg(windows)]
    {
        native::query_music_playing()
    }
    #[cfg(not(windows))]
    {
        Err(PlatformError::UnsupportedPlatform)
    }
}

#[cfg(windows)]
mod native {
    use crate::{ComGuard, PlatformError, PlatformResult};
    use windows::Media::{
        Control::{
            GlobalSystemMediaTransportControlsSessionManager as SessionManager,
            GlobalSystemMediaTransportControlsSessionPlaybackStatus as PlaybackStatus,
        },
        MediaPlaybackType,
    };

    /// 唯一判定条件：必须显式处于 `Playing` 状态且媒体类型为 `Music`。
    pub(super) fn is_playing_music(
        status: PlaybackStatus,
        kind: Option<MediaPlaybackType>,
    ) -> bool {
        status == PlaybackStatus::Playing && kind == Some(MediaPlaybackType::Music)
    }

    pub(super) fn query_music_playing() -> PlatformResult<bool> {
        let _com = ComGuard::init_mta()?;
        let manager = SessionManager::RequestAsync()
            .and_then(|op| op.join())
            .map_err(|e| PlatformError::WindowsApi {
                context: "GlobalSystemMediaTransportControlsSessionManager::RequestAsync",
                detail: format!("HRESULT 0x{:08X}", e.code().0 as u32),
            })?;

        let sessions = manager
            .GetSessions()
            .map_err(|e| PlatformError::WindowsApi {
                context: "SMTC::GetSessions",
                detail: format!("HRESULT 0x{:08X}", e.code().0 as u32),
            })?;

        let count = sessions.Size().unwrap_or(0);
        for index in 0..count {
            // 会话可能在枚举期间随时关闭，单条读取失败安全跳过。
            let Ok(info) = sessions.GetAt(index).and_then(|s| s.GetPlaybackInfo()) else {
                continue;
            };
            let Ok(status) = info.PlaybackStatus() else {
                continue;
            };
            let kind = info.PlaybackType().and_then(|k| k.Value()).ok();
            if is_playing_music(status, kind) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn only_playing_music_qualifies_and_video_paused_unknown_are_false() {
            assert!(is_playing_music(
                PlaybackStatus::Playing,
                Some(MediaPlaybackType::Music)
            ));
            assert!(!is_playing_music(
                PlaybackStatus::Paused,
                Some(MediaPlaybackType::Music)
            ));
            assert!(!is_playing_music(
                PlaybackStatus::Stopped,
                Some(MediaPlaybackType::Music)
            ));
            assert!(!is_playing_music(
                PlaybackStatus::Changing,
                Some(MediaPlaybackType::Music)
            ));
            assert!(!is_playing_music(
                PlaybackStatus::Closed,
                Some(MediaPlaybackType::Music)
            ));
            assert!(!is_playing_music(
                PlaybackStatus::Playing,
                Some(MediaPlaybackType::Video)
            ));
            assert!(!is_playing_music(
                PlaybackStatus::Playing,
                Some(MediaPlaybackType::Image)
            ));
            assert!(!is_playing_music(
                PlaybackStatus::Playing,
                Some(MediaPlaybackType::Unknown)
            ));
            assert!(!is_playing_music(PlaybackStatus::Playing, None));
        }

        #[test]
        fn smtc_query_returns_clean_result_without_panicking() {
            // 只读查询 SMTC；在正常桌面返回 Ok(bool)，在无媒体服务的受限环境返回受控 Err。
            let _ = super::query_music_playing();
        }
    }
}
