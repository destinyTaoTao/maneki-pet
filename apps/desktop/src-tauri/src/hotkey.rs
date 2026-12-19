//! 全局快捷键只在主键已被占用时尝试备用键。实际注册结果可从守夜看板查看。
#[derive(serde::Serialize, Debug, Clone, Copy, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SessionHotkey {
    #[cfg(windows)]
    Primary,
    #[cfg(windows)]
    Alternate,
    #[cfg(windows)]
    Unavailable,
    #[cfg(not(windows))]
    Unsupported,
}

#[tauri::command]
pub(crate) fn session_hotkey(state: tauri::State<'_, GlobalHotkey>) -> SessionHotkey {
    state.registered()
}

#[cfg(windows)]
mod native {
    use super::SessionHotkey;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::Arc;
    use tauri::{AppHandle, Emitter};
    use windows::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
        MOD_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, PostThreadMessageW, MSG, WM_HOTKEY, WM_QUIT,
    };

    const HOTKEY_ID: i32 = 0x4D4B; // "MK"
    const VK_M: u32 = b'M' as u32;

    fn register(
        mut attempt: impl FnMut(HOT_KEY_MODIFIERS) -> windows::core::Result<()>,
    ) -> SessionHotkey {
        let base = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
        match attempt(base) {
            Ok(()) => SessionHotkey::Primary,
            Err(error)
                if error.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult()
                    && attempt(base | MOD_SHIFT).is_ok() =>
            {
                SessionHotkey::Alternate
            }
            Err(_) => SessionHotkey::Unavailable,
        }
    }

    #[derive(Default)]
    struct Registration {
        thread_id: AtomicU32,
        alternate: AtomicBool,
    }

    pub struct GlobalHotkey {
        active: Arc<Registration>,
    }

    impl GlobalHotkey {
        pub fn start(app: AppHandle) -> Self {
            let active = Arc::new(Registration::default());
            let worker = Arc::clone(&active);
            let _ = std::thread::Builder::new()
                .name("maneki-hotkey".into())
                .spawn(move || unsafe {
                    let key = register(|mods| RegisterHotKey(None, HOTKEY_ID, mods, VK_M));
                    if key == SessionHotkey::Unavailable {
                        return;
                    }
                    worker
                        .alternate
                        .store(key == SessionHotkey::Alternate, Ordering::Relaxed);
                    worker
                        .thread_id
                        .store(GetCurrentThreadId(), Ordering::Release);
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        if msg.message == WM_HOTKEY && msg.wParam == WPARAM(HOTKEY_ID as usize) {
                            let _ = app.emit_to("main", "maneki://focus-latest-waiting", ());
                        }
                    }
                    let _ = UnregisterHotKey(None, HOTKEY_ID);
                    worker.thread_id.store(0, Ordering::SeqCst);
                });
            Self { active }
        }

        pub(super) fn registered(&self) -> SessionHotkey {
            if self.active.thread_id.load(Ordering::Acquire) == 0 {
                SessionHotkey::Unavailable
            } else if self.active.alternate.load(Ordering::Relaxed) {
                SessionHotkey::Alternate
            } else {
                SessionHotkey::Primary
            }
        }

        pub fn stop(&self) {
            let tid = self.active.thread_id.swap(0, Ordering::SeqCst);
            if tid != 0 {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), Default::default());
                }
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::core::Error;
        use windows::Win32::Foundation::ERROR_ACCESS_DENIED;

        #[test]
        fn first_choice_or_conflict_only_alternate() {
            let base = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
            let mut calls = Vec::new();
            let key = register(|mods| {
                calls.push(mods);
                Ok(())
            });
            assert_eq!(key, SessionHotkey::Primary);
            assert_eq!(calls, [base]);

            calls.clear();
            let key = register(|mods| {
                calls.push(mods);
                if mods == base {
                    Err(Error::from_hresult(
                        ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult(),
                    ))
                } else {
                    Ok(())
                }
            });
            assert_eq!(key, SessionHotkey::Alternate);
            assert_eq!(calls, [base, base | MOD_SHIFT]);
        }

        #[test]
        fn no_shortcut_when_both_reserved_or_registration_denied() {
            for (error, expected) in [
                (ERROR_HOTKEY_ALREADY_REGISTERED, 2),
                (ERROR_ACCESS_DENIED, 1),
            ] {
                let mut count = 0;
                let key = register(|_| {
                    count += 1;
                    Err(Error::from_hresult(error.to_hresult()))
                });
                assert_eq!(key, SessionHotkey::Unavailable);
                assert_eq!(count, expected);
            }
        }
    }

    impl Drop for GlobalHotkey {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(not(windows))]
mod native {
    use tauri::AppHandle;

    pub struct GlobalHotkey;

    impl GlobalHotkey {
        pub fn start(_app: AppHandle) -> Self {
            Self
        }

        pub(super) fn registered(&self) -> super::SessionHotkey {
            super::SessionHotkey::Unsupported
        }

        pub fn stop(&self) {}
    }
}

pub use native::GlobalHotkey;
