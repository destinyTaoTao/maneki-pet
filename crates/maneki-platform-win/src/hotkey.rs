//! 纯 Win32 全局快捷键（`RegisterHotKey` / `UnregisterHotKey`）与 RAII 卸载。
//!
//! 规则（见 `docs/architecture.md §4.2`）：
//! - 优先注册 `Ctrl+Alt+M`（[`HotkeyStatus::Primary`]）；
//! - **仅**当系统报告 `ERROR_HOTKEY_ALREADY_REGISTERED` 时才尝试 `Ctrl+Alt+Shift+M`
//!   （[`HotkeyStatus::Alternate`]）；遇到权限拒绝等其他错误不继续尝试；
//! - 同一时刻至多持有一个组合键，注册失败不阻断启动；`Drop` 自动同步卸载。

use serde::{Deserialize, Serialize};

/// 守夜全局快捷键 ID（`"MK"`）。
pub const SESSION_HOTKEY_ID: i32 = 0x4D4B;
/// 虚拟键码 `'M'`。
pub const VK_M: u32 = b'M' as u32;

/// 全局快捷键当前注册状态（与桌面 `session_hotkey` 及诊断导出对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HotkeyStatus {
    Primary,
    Alternate,
    Unavailable,
    Unsupported,
}

impl HotkeyStatus {
    /// 返回面向用户展示的快捷键文本；未注册或不支持时返回 `None`。
    pub const fn shortcut_label(self) -> Option<&'static str> {
        match self {
            Self::Primary => Some("Ctrl+Alt+M"),
            Self::Alternate => Some("Ctrl+Alt+Shift+M"),
            Self::Unavailable | Self::Unsupported => None,
        }
    }
}

/// 后台线程托管的全局快捷键守卫（`Drop` 时向线程发送 `WM_QUIT` 并等待 `UnregisterHotKey` 完成）。
pub struct GlobalHotkey {
    #[cfg(windows)]
    inner: native::Win32GlobalHotkey,
    #[cfg(not(windows))]
    _unsupported: (),
}

impl GlobalHotkey {
    /// 注册全局快捷键并在触发时调用 `on_trigger`。
    ///
    /// 调用会同步等待注册结果（无启动竞态），因此创建返回后立即调用 [`Self::status`] 即可拿到准确结果。
    pub fn register(on_trigger: impl FnMut() + Send + 'static) -> Self {
        #[cfg(windows)]
        {
            Self {
                inner: native::Win32GlobalHotkey::register(on_trigger),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = on_trigger;
            Self { _unsupported: () }
        }
    }

    /// 返回当前实际注册成功的快捷键档位。
    pub fn status(&self) -> HotkeyStatus {
        #[cfg(windows)]
        {
            self.inner.status()
        }
        #[cfg(not(windows))]
        {
            HotkeyStatus::Unsupported
        }
    }

    /// 显式停止监听并卸载全局快捷键（幂等，可安全重复调用）。
    pub fn stop(&mut self) {
        #[cfg(windows)]
        {
            self.inner.stop();
        }
    }
}

/// 直接绑定到现有 UI 线程 `HWND` 的 RAII 快捷键守卫（适合已在主消息循环处理 `WM_HOTKEY` 的桌面壳）。
pub struct WindowHotkeyGuard {
    status: HotkeyStatus,
    #[cfg(windows)]
    hwnd: isize,
    #[cfg(windows)]
    id: i32,
}

impl WindowHotkeyGuard {
    /// 在指定窗口句柄上注册全局快捷键；`Drop` 自动调用 `UnregisterHotKey`。
    pub fn register_for_hwnd(hwnd: isize) -> Self {
        #[cfg(windows)]
        {
            let status = native::register_on_hwnd(hwnd, SESSION_HOTKEY_ID);
            Self {
                status,
                hwnd,
                id: SESSION_HOTKEY_ID,
            }
        }
        #[cfg(not(windows))]
        {
            let _ = hwnd;
            Self {
                status: HotkeyStatus::Unsupported,
            }
        }
    }

    /// 返回已注册的快捷键状态。
    pub const fn status(&self) -> HotkeyStatus {
        self.status
    }
}

impl Drop for WindowHotkeyGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        if matches!(self.status, HotkeyStatus::Primary | HotkeyStatus::Alternate) {
            native::unregister_on_hwnd(self.hwnd, self.id);
        }
    }
}

#[cfg(windows)]
mod native {
    use super::{HotkeyStatus, SESSION_HOTKEY_ID, VK_M};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{mpsc, Arc};
    use std::thread::JoinHandle;
    use windows::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, HWND, LPARAM, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
        MOD_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_HOTKEY, WM_QUIT,
    };

    /// 纯注册策略：主键 `Ctrl+Alt+M`，仅在 `ERROR_HOTKEY_ALREADY_REGISTERED` 时回退 `Ctrl+Alt+Shift+M`。
    pub(super) fn resolve_registration(
        mut attempt: impl FnMut(HOT_KEY_MODIFIERS) -> windows::core::Result<()>,
    ) -> HotkeyStatus {
        let base = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
        match attempt(base) {
            Ok(()) => HotkeyStatus::Primary,
            Err(error)
                if error.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult()
                    && attempt(base | MOD_SHIFT).is_ok() =>
            {
                HotkeyStatus::Alternate
            }
            Err(_) => HotkeyStatus::Unavailable,
        }
    }

    pub(super) fn register_on_hwnd(raw_hwnd: isize, id: i32) -> HotkeyStatus {
        let hwnd = (raw_hwnd != 0).then_some(HWND(raw_hwnd as *mut c_void));
        // SAFETY: 仅按文档约定的组合键注册全局快捷键，不修改其他程序键位。
        resolve_registration(|mods| unsafe { RegisterHotKey(hwnd, id, mods, VK_M) })
    }

    pub(super) fn unregister_on_hwnd(raw_hwnd: isize, id: i32) {
        let hwnd = (raw_hwnd != 0).then_some(HWND(raw_hwnd as *mut c_void));
        // SAFETY: 卸载由本守卫注册的同一快捷键 ID。
        unsafe {
            let _ = UnregisterHotKey(hwnd, id);
        }
    }

    pub(super) struct Win32GlobalHotkey {
        status: HotkeyStatus,
        thread_id: Arc<AtomicU32>,
        worker: Option<JoinHandle<()>>,
    }

    impl Win32GlobalHotkey {
        pub(super) fn register(mut on_trigger: impl FnMut() + Send + 'static) -> Self {
            let thread_id = Arc::new(AtomicU32::new(0));
            let worker_tid = Arc::clone(&thread_id);
            let (tx, rx) = mpsc::sync_channel::<HotkeyStatus>(1);

            let handle = std::thread::Builder::new()
                .name("maneki-hotkey".into())
                .spawn(move || {
                    // SAFETY: 在独立 Win32 消息线程上注册、泵送并注销全局快捷键。
                    unsafe {
                        // 预先确保线程消息队列已建立，使外部立即 `PostThreadMessageW(WM_QUIT)` 不会丢消息。
                        let mut dummy = MSG::default();
                        let _ = PeekMessageW(&mut dummy, None, 0, 0, PM_NOREMOVE);

                        let status = resolve_registration(|mods| {
                            RegisterHotKey(None, SESSION_HOTKEY_ID, mods, VK_M)
                        });
                        if status == HotkeyStatus::Unavailable {
                            let _ = tx.send(status);
                            return;
                        }
                        worker_tid.store(GetCurrentThreadId(), Ordering::Release);
                        let _ = tx.send(status);

                        struct ThreadHotkeyGuard(i32);
                        impl Drop for ThreadHotkeyGuard {
                            fn drop(&mut self) {
                                // SAFETY: 确保即便回调发生 panic 也必然注销已注册的全局快捷键。
                                unsafe {
                                    let _ = UnregisterHotKey(None, self.0);
                                }
                            }
                        }
                        let _guard = ThreadHotkeyGuard(SESSION_HOTKEY_ID);

                        let mut msg = MSG::default();
                        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                            if msg.message == WM_HOTKEY
                                && msg.wParam == WPARAM(SESSION_HOTKEY_ID as usize)
                            {
                                on_trigger();
                            }
                        }
                        drop(_guard);
                        worker_tid.store(0, Ordering::SeqCst);
                    }
                });

            match handle {
                Ok(join_handle) => {
                    let status = rx.recv().unwrap_or(HotkeyStatus::Unavailable);
                    let worker = if status == HotkeyStatus::Unavailable {
                        let _ = join_handle.join();
                        None
                    } else {
                        Some(join_handle)
                    };
                    Self {
                        status,
                        thread_id,
                        worker,
                    }
                }
                Err(_) => Self {
                    status: HotkeyStatus::Unavailable,
                    thread_id,
                    worker: None,
                },
            }
        }

        pub(super) fn status(&self) -> HotkeyStatus {
            if self.worker.is_none() || self.thread_id.load(Ordering::Acquire) == 0 {
                HotkeyStatus::Unavailable
            } else {
                self.status
            }
        }

        pub(super) fn stop(&mut self) {
            let tid = self.thread_id.swap(0, Ordering::SeqCst);
            if tid != 0 {
                // SAFETY: 向仍存活的快捷键线程投递退出消息，触发循环退出并执行 `UnregisterHotKey`。
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(handle) = self.worker.take() {
                if std::thread::current().id() != handle.thread().id() {
                    let _ = handle.join();
                }
            }
        }
    }

    impl Drop for Win32GlobalHotkey {
        fn drop(&mut self) {
            self.stop();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::core::Error;
        use windows::Win32::Foundation::ERROR_ACCESS_DENIED;

        #[test]
        fn selects_primary_or_falls_back_to_alternate_only_on_already_registered() {
            let base = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
            let mut calls = Vec::new();
            let status = resolve_registration(|mods| {
                calls.push(mods);
                Ok(())
            });
            assert_eq!(status, HotkeyStatus::Primary);
            assert_eq!(calls, [base]);

            calls.clear();
            let status = resolve_registration(|mods| {
                calls.push(mods);
                if mods == base {
                    Err(Error::from_hresult(
                        ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult(),
                    ))
                } else {
                    Ok(())
                }
            });
            assert_eq!(status, HotkeyStatus::Alternate);
            assert_eq!(calls, [base, base | MOD_SHIFT]);
        }

        #[test]
        fn returns_unavailable_when_both_taken_or_non_conflict_error_occurs() {
            for (error, expected_attempts) in [
                (ERROR_HOTKEY_ALREADY_REGISTERED, 2),
                (ERROR_ACCESS_DENIED, 1),
            ] {
                let mut attempts = 0usize;
                let status = resolve_registration(|_| {
                    attempts += 1;
                    Err(Error::from_hresult(error.to_hresult()))
                });
                assert_eq!(status, HotkeyStatus::Unavailable);
                assert_eq!(attempts, expected_attempts);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_status_labels_and_json_names_match_contract() {
        assert_eq!(HotkeyStatus::Primary.shortcut_label(), Some("Ctrl+Alt+M"));
        assert_eq!(
            HotkeyStatus::Alternate.shortcut_label(),
            Some("Ctrl+Alt+Shift+M")
        );
        assert_eq!(HotkeyStatus::Unavailable.shortcut_label(), None);
        assert_eq!(HotkeyStatus::Unsupported.shortcut_label(), None);

        assert_eq!(
            serde_json::to_string(&HotkeyStatus::Primary).unwrap(),
            "\"primary\""
        );
        assert_eq!(
            serde_json::to_string(&HotkeyStatus::Alternate).unwrap(),
            "\"alternate\""
        );
        assert_eq!(
            serde_json::to_string(&HotkeyStatus::Unavailable).unwrap(),
            "\"unavailable\""
        );
        assert_eq!(
            serde_json::to_string(&HotkeyStatus::Unsupported).unwrap(),
            "\"unsupported\""
        );
    }
}
