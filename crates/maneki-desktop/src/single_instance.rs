//! 桌面壳单实例锁（`desktop.lock`）与隐藏 Win32 `WM_COPYDATA` IPC 路由。
//!
//! 保证同一配置目录至多运行一个桌面主程序实例；当用户或 `dsh-plugin` 再次以
//! `--show` / `--assistant-view` / `--close-view` / `--menu` 启动时，将请求安全转发至
//! 正在运行的桌宠实例并干净退出。

use std::path::Path;

use maneki_storage::InstanceLock;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::cli::LaunchAction;
use crate::{DesktopError, DesktopResult};

/// `WM_COPYDATA` 固定魔数，确保只受理本协议指令。
pub const IPC_COPYDATA_MAGIC: usize = 0x4D4E_4B33; // "MNK3"

/// 经 `WM_COPYDATA` 投递给已运行桌面实例的单条控制命令（≤ 256 字节 JSON）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopIpcCommand {
    Show,
    OpenProgress,
    OpenMenu,
    CloseView,
}

impl From<LaunchAction> for DesktopIpcCommand {
    fn from(action: LaunchAction) -> Self {
        match action {
            LaunchAction::Show => Self::Show,
            LaunchAction::OpenProgress => Self::OpenProgress,
            LaunchAction::OpenMenu => Self::OpenMenu,
            LaunchAction::CloseView => Self::CloseView,
        }
    }
}

impl DesktopIpcCommand {
    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() || bytes.len() > 256 {
            return None;
        }
        serde_json::from_slice(bytes).ok()
    }
}

/// 由配置目录规范化路径生成唯一隐藏 IPC 窗口类名（隔离标准 / 试用 / 便携 / 测试实例）。
pub fn ipc_window_class_name(runtime_dir: &Path) -> String {
    let normalized = runtime_dir
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    let mut hasher = Sha256::new();
    hasher.update(b"maneki-desktop-ipc-v3:");
    hasher.update(normalized.as_bytes());
    let digest = hasher.finalize();
    let mut hex_prefix = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(&mut hex_prefix, "{b:02x}");
    }
    format!("ManekiDesktopIpc_{hex_prefix}")
}

/// 单实例获取结果。
pub enum SingleInstanceAcquire {
    /// 成功抢占主实例内核锁。
    Primary(SingleInstanceGuard),
    /// 已有同配置目录的桌面实例在运行（可选已通过 `WM_COPYDATA` 投递指令）。
    SecondaryForwarded { forwarded: bool },
}

/// 主实例桌面内核锁守卫（独立于 `runtime.lock`；`Drop` 自动释放）。
pub struct SingleInstanceGuard {
    lock: Option<InstanceLock>,
    class_name: String,
}

impl SingleInstanceGuard {
    /// 尝试获取 `desktop.lock`；若已被占用则尝试经 `WM_COPYDATA` 将 `command` 转发给现存主实例。
    pub fn acquire_or_forward(
        desktop_lock_path: &Path,
        runtime_dir: &Path,
        forward_command: DesktopIpcCommand,
    ) -> DesktopResult<SingleInstanceAcquire> {
        let class_name = ipc_window_class_name(runtime_dir);
        match InstanceLock::acquire(desktop_lock_path) {
            Ok(lock) => Ok(SingleInstanceAcquire::Primary(Self {
                lock: Some(lock),
                class_name,
            })),
            Err(maneki_storage::StorageError::LockBusy { .. }) => {
                let forwarded = send_ipc_command(&class_name, forward_command);
                Ok(SingleInstanceAcquire::SecondaryForwarded { forwarded })
            }
            Err(err) => Err(DesktopError::Config(format!(
                "failed to acquire desktop single-instance lock: {err}"
            ))),
        }
    }

    pub fn ipc_class_name(&self) -> &str {
        &self.class_name
    }

    pub fn release(mut self) -> DesktopResult<()> {
        if let Some(lock) = self.lock.take() {
            lock.release()?;
        }
        Ok(())
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Some(lock) = self.lock.take() {
            let _ = lock.release();
        }
    }
}

/// 向同配置目录已运行的桌面实例发送 `WM_COPYDATA` 指令（不阻塞超过 2 秒）。
pub fn send_ipc_command(class_name: &str, command: DesktopIpcCommand) -> bool {
    #[cfg(windows)]
    {
        native::send_copydata(class_name, command)
    }
    #[cfg(not(windows))]
    {
        let _ = (class_name, command);
        false
    }
}

/// 隐藏 Win32 IPC 接收窗口句柄（在主 UI 线程创建并泵送消息，收到 `WM_COPYDATA` 时写入通道）。
#[cfg(windows)]
pub struct IpcReceiverWindow {
    hwnd: windows::Win32::Foundation::HWND,
    class_name: windows::core::HSTRING,
    hinstance: windows::Win32::Foundation::HINSTANCE,
}

#[cfg(windows)]
impl IpcReceiverWindow {
    pub fn create(
        class_name: &str,
        tx: std::sync::mpsc::Sender<DesktopIpcCommand>,
        wake_hwnd: Option<isize>,
        wake_msg: u32,
    ) -> DesktopResult<Self> {
        native::create_receiver_window(class_name, tx, wake_hwnd, wake_msg)
    }

    pub fn raw_hwnd(&self) -> isize {
        self.hwnd.0 as isize
    }
}

#[cfg(windows)]
impl Drop for IpcReceiverWindow {
    fn drop(&mut self) {
        // SAFETY: 在创建线程上销毁隐藏 IPC 窗口并注销独占窗口类。
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
            let _ = windows::Win32::UI::WindowsAndMessaging::UnregisterClassW(
                windows::core::PCWSTR::from_raw(self.class_name.as_ptr()),
                Some(self.hinstance),
            );
        }
    }
}

#[cfg(windows)]
mod native {
    use std::ffi::c_void;
    use std::sync::mpsc::Sender;

    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, FindWindowW, GetWindowLongPtrW, PostMessageW,
        RegisterClassExW, SendMessageTimeoutW, SetWindowLongPtrW, UnregisterClassW, GWLP_USERDATA,
        SMTO_ABORTIFHUNG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_COPYDATA, WM_NCDESTROY, WNDCLASSEXW,
    };

    use super::{DesktopIpcCommand, IpcReceiverWindow, IPC_COPYDATA_MAGIC};
    use crate::{DesktopError, DesktopResult};

    struct ReceiverState {
        tx: Sender<DesktopIpcCommand>,
        wake_hwnd: Option<isize>,
        wake_msg: u32,
    }

    unsafe extern "system" fn ipc_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ReceiverState;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        if msg == WM_COPYDATA && lparam.0 != 0 {
            let cds = &*(lparam.0 as *const COPYDATASTRUCT);
            if cds.dwData == IPC_COPYDATA_MAGIC
                && !cds.lpData.is_null()
                && cds.cbData > 0
                && cds.cbData <= 256
            {
                let bytes = std::slice::from_raw_parts(cds.lpData.cast::<u8>(), cds.cbData as usize);
                if let Some(cmd) = DesktopIpcCommand::decode(bytes) {
                    let state = &*ptr;
                    let _ = state.tx.send(cmd);
                    if let Some(raw) = state.wake_hwnd {
                        if raw != 0 && state.wake_msg != 0 {
                            let _ = PostMessageW(
                                Some(HWND(raw as *mut c_void)),
                                state.wake_msg,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                    return LRESULT(1);
                }
            }
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    pub(super) fn create_receiver_window(
        class_name_str: &str,
        tx: Sender<DesktopIpcCommand>,
        wake_hwnd: Option<isize>,
        wake_msg: u32,
    ) -> DesktopResult<IpcReceiverWindow> {
        unsafe {
            let hmod = GetModuleHandleW(None)
                .map_err(|e| DesktopError::Platform(format!("GetModuleHandleW: {e}")))?;
            let hinstance = HINSTANCE(hmod.0);
            let class_name = HSTRING::from(class_name_str);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(ipc_wnd_proc),
                hInstance: hinstance,
                lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err(DesktopError::Platform(
                    "RegisterClassExW(IPC) failed".into(),
                ));
            }
            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR::from_raw(class_name.as_ptr()),
                PCWSTR::from_raw(class_name.as_ptr()),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    let _ = UnregisterClassW(
                        PCWSTR::from_raw(class_name.as_ptr()),
                        Some(hinstance),
                    );
                    return Err(DesktopError::Platform(format!("CreateWindowExW(IPC): {e}")));
                }
            };
            let state = Box::new(ReceiverState {
                tx,
                wake_hwnd,
                wake_msg,
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
            Ok(IpcReceiverWindow {
                hwnd,
                class_name,
                hinstance,
            })
        }
    }

    pub(super) fn send_copydata(class_name_str: &str, command: DesktopIpcCommand) -> bool {
        let class_name = HSTRING::from(class_name_str);
        let payload = command.encode();
        unsafe {
            let Ok(target) = FindWindowW(PCWSTR::from_raw(class_name.as_ptr()), PCWSTR::null())
            else {
                return false;
            };
            if target.is_invalid() {
                return false;
            }
            let cds = COPYDATASTRUCT {
                dwData: IPC_COPYDATA_MAGIC,
                cbData: payload.len() as u32,
                lpData: payload.as_ptr() as *mut c_void,
            };
            let mut result: usize = 0;
            let sent = SendMessageTimeoutW(
                target,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM(&cds as *const COPYDATASTRUCT as isize),
                SMTO_ABORTIFHUNG,
                2_000,
                Some(&mut result),
            );
            sent.0 != 0 && result != 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn ipc_command_roundtrips_and_rejects_oversized_payloads() {
        for cmd in [
            DesktopIpcCommand::Show,
            DesktopIpcCommand::OpenProgress,
            DesktopIpcCommand::OpenMenu,
            DesktopIpcCommand::CloseView,
        ] {
            let bytes = cmd.encode();
            assert_eq!(DesktopIpcCommand::decode(&bytes), Some(cmd));
        }
        assert_eq!(DesktopIpcCommand::decode(&[]), None);
        assert_eq!(DesktopIpcCommand::decode(&vec![b'x'; 257]), None);
    }

    #[test]
    fn single_instance_lock_allows_first_and_detects_second() {
        let dir = std::env::temp_dir().join(format!("maneki-si-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let lock_path = dir.join("desktop.lock");

        let first = SingleInstanceGuard::acquire_or_forward(
            &lock_path,
            &dir,
            DesktopIpcCommand::Show,
        )
        .unwrap();
        let guard = match first {
            SingleInstanceAcquire::Primary(g) => g,
            SingleInstanceAcquire::SecondaryForwarded { .. } => panic!("expected primary"),
        };

        let second = SingleInstanceGuard::acquire_or_forward(
            &lock_path,
            &dir,
            DesktopIpcCommand::OpenProgress,
        )
        .unwrap();
        assert!(matches!(
            second,
            SingleInstanceAcquire::SecondaryForwarded { .. }
        ));

        guard.release().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
