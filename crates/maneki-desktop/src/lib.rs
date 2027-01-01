//! `maneki-desktop` — Maneki v3 纯 Rust Windows 原生桌宠主程序与「笺纸星阁 · Atelier Folio」交互闭环。
//!
//! 零 Tauri、零 WebView2、零 Node.js、零 `host.mjs`：
//! - [`cli`]：启动参数、运行模式（Standard / Trial / Portable）与路径解析；
//! - [`assistant_cli`]：100% 兼容 `apps/dsh-plugin` 与安装器的 `--assistant` 单行 JSON 控制契约；
//! - [`runtime_launcher`]：`maneki-runtime.exe` 独立拉起、同连接 HMAC 验证、自动配对与纯 Rust Alpha.8 零 WebView2 迁移；
//! - [`single_instance`]：基于 `maneki_storage::InstanceLock` (`desktop.lock`) 与隐藏 `WM_COPYDATA` 的单实例协调；
//! - [`bridge`]：轻量单线程 `tokio` 回环 HTTP/WS 异步桥 + 进程内直调 `maneki_cli`；
//! - [`motion_engine`]：纯 Rust 桌宠物理游走（漫游/弹跳/巡逻/探头/栖息）、三角色空闲节律、悬停 650 ms 与减少动态护栏；
//! - [`state`] & [`controller`]：全 5 条交互闭环与可跳过两步引导卡的可单测纯 Rust 状态机；
//! - [`pet_window`] / [`flyout_window`] / [`windows_ui`]：纯 Win32 分层桌宠、透明浮层、Win11 DWM 浮出面板与 IME 安全无边框 `EDIT`；
//! - [`capture`]：`--smoke-test` 与 `--capture-live <dir>` 实机联调与 PNG 视觉快照验证入口。

pub mod assistant_cli;
pub mod bridge;
pub mod capture;
pub mod cli;
pub mod controller;
pub mod flyout_window;
pub mod motion_engine;
pub mod pet_window;
pub mod runtime_launcher;
pub mod single_instance;
#[cfg(any(windows, test))]
mod stage;
pub mod state;
pub mod windows_ui;

use thiserror::Error;

/// `maneki-desktop` 统一错误类型。
#[derive(Debug, Error)]
pub enum DesktopError {
    #[error("invalid command line arguments: {0}")]
    InvalidArgs(String),

    #[error("configuration error: {0}")]
    Config(String),

    #[error("runtime error: {0}")]
    Runtime(String),

    #[error("platform error: {0}")]
    Platform(String),

    #[error("render error: {0}")]
    Render(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type DesktopResult<T> = Result<T, DesktopError>;

impl From<maneki_protocol::ProtocolError> for DesktopError {
    fn from(err: maneki_protocol::ProtocolError) -> Self {
        Self::Runtime(err.to_string())
    }
}

impl From<maneki_storage::StorageError> for DesktopError {
    fn from(err: maneki_storage::StorageError) -> Self {
        Self::Config(err.to_string())
    }
}

impl From<maneki_platform_win::PlatformError> for DesktopError {
    fn from(err: maneki_platform_win::PlatformError) -> Self {
        Self::Platform(err.to_string())
    }
}

impl From<maneki_render::RenderError> for DesktopError {
    fn from(err: maneki_render::RenderError) -> Self {
        Self::Render(err.to_string())
    }
}
