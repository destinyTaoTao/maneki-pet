//! Windows 全局快捷键：尽力注册 Ctrl+Alt+M 跳回最近一条待答，被占用或非 Windows 时静默降级。

#[cfg(windows)]
mod native {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;
    use tauri::{AppHandle, Emitter};
    use windows::Win32::Foundation::WPARAM;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetMessageW, PostThreadMessageW, MSG, WM_HOTKEY, WM_QUIT,
    };

    const HOTKEY_ID: i32 = 0x4D4B; // "MK"
    const VK_M: u32 = b'M' as u32;

    pub struct GlobalHotkey {
        thread_id: Arc<AtomicU32>,
    }

    impl GlobalHotkey {
        pub fn start(app: AppHandle) -> Self {
            let thread_id = Arc::new(AtomicU32::new(0));
            let worker_tid = Arc::clone(&thread_id);
            let _ = std::thread::Builder::new()
                .name("maneki-hotkey".into())
                .spawn(move || unsafe {
                    if RegisterHotKey(None, HOTKEY_ID, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_M)
                        .is_err()
                    {
                        return;
                    }
                    worker_tid.store(GetCurrentThreadId(), Ordering::SeqCst);
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        if msg.message == WM_HOTKEY && msg.wParam == WPARAM(HOTKEY_ID as usize) {
                            let _ = app.emit_to("main", "maneki://focus-latest-waiting", ());
                        }
                    }
                    let _ = UnregisterHotKey(None, HOTKEY_ID);
                    worker_tid.store(0, Ordering::SeqCst);
                });
            Self { thread_id }
        }

        pub fn stop(&self) {
            let tid = self.thread_id.swap(0, Ordering::SeqCst);
            if tid != 0 {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), Default::default());
                }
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

        pub fn stop(&self) {}
    }
}

pub use native::GlobalHotkey;
