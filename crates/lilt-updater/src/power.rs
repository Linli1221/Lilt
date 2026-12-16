//! Windows `WM_POWERBROADCAST` resume listener for update checks.

/// `WM_POWERBROADCAST` message id.
pub const WM_POWERBROADCAST: u32 = 0x0218;
/// `PBT_APMRESUMESUSPEND`: system resumed from sleep/hibernation.
pub const PBT_APMRESUMESUSPEND: usize = 0x0007;
/// `PBT_APMRESUMEAUTOMATIC`: system resumed automatically to handle an event.
pub const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;

/// Returns true when a `WM_POWERBROADCAST` `wParam` represents a system resume event.
pub fn is_power_resume_wparam(wparam: usize) -> bool {
    matches!(wparam, PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC)
}

#[cfg(target_os = "windows")]
mod imp {
    use std::sync::{Arc, OnceLock};
    use std::thread::{self, JoinHandle};

    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetWindowLongPtrW, PostMessageW, PostQuitMessage, RegisterClassW, SetWindowLongPtrW,
        TranslateMessage, GWLP_USERDATA, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE,
        WM_CLOSE, WM_DESTROY, WM_NCDESTROY, WNDCLASSW,
    };

    use super::{is_power_resume_wparam, WM_POWERBROADCAST};

    struct ListenerState {
        on_resume: Arc<dyn Fn() + Send + Sync>,
    }

    pub struct PowerResumeWatcher {
        hwnd_raw: isize,
        join: Option<JoinHandle<()>>,
    }

    impl PowerResumeWatcher {
        pub fn start(on_resume: Arc<dyn Fn() + Send + Sync>) -> std::io::Result<Self> {
            let (tx, rx) = std::sync::mpsc::channel::<std::result::Result<isize, String>>();
            let join = thread::Builder::new()
                .name("lilt-power-resume-watcher".into())
                .spawn(move || {
                    if let Err(err) = run_message_loop(on_resume, &tx) {
                        let _ = tx.send(Err(err));
                    }
                })?;

            match rx.recv() {
                Ok(Ok(hwnd_raw)) => Ok(Self {
                    hwnd_raw,
                    join: Some(join),
                }),
                Ok(Err(err)) => {
                    let _ = join.join();
                    Err(std::io::Error::other(err))
                }
                Err(_) => {
                    let _ = join.join();
                    Err(std::io::Error::other("power resume watcher exited early"))
                }
            }
        }

        pub fn stop(mut self) {
            self.shutdown_inner();
        }

        fn shutdown_inner(&mut self) {
            if self.hwnd_raw != 0 {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(self.hwnd_raw as *mut _)),
                        WM_CLOSE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
                self.hwnd_raw = 0;
            }
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    impl Drop for PowerResumeWatcher {
        fn drop(&mut self) {
            self.shutdown_inner();
        }
    }

    fn ensure_class_registered() -> std::result::Result<(), String> {
        static REGISTERED: OnceLock<std::result::Result<(), String>> = OnceLock::new();
        REGISTERED
            .get_or_init(|| unsafe {
                let hinstance = GetModuleHandleW(None)
                    .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinstance.into(),
                    lpszClassName: w!("LiltPowerResumeWatcher"),
                    ..Default::default()
                };
                if RegisterClassW(&wc) == 0 {
                    let err = windows::Win32::Foundation::GetLastError();
                    // ERROR_CLASS_ALREADY_EXISTS = 1410
                    if err.0 != 1410 {
                        return Err(format!("RegisterClassW failed: {err:?}"));
                    }
                }
                Ok(())
            })
            .clone()
    }

    fn run_message_loop(
        on_resume: Arc<dyn Fn() + Send + Sync>,
        tx: &std::sync::mpsc::Sender<std::result::Result<isize, String>>,
    ) -> std::result::Result<(), String> {
        ensure_class_registered()?;
        let state = Box::new(ListenerState { on_resume });
        let state_ptr = Box::into_raw(state);
        unsafe {
            let hinstance = GetModuleHandleW(None)
                .map_err(|e| format!("GetModuleHandleW failed: {e}"))?;
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("LiltPowerResumeWatcher"),
                w!("LiltPowerResumeWatcher"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinstance.into()),
                None,
            );
            let hwnd = match hwnd {
                Ok(h) => h,
                Err(e) => {
                    drop(Box::from_raw(state_ptr));
                    return Err(format!("CreateWindowExW failed: {e}"));
                }
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            let _ = tx.send(Ok(hwnd.0 as isize));

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        Ok(())
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_POWERBROADCAST => {
                if is_power_resume_wparam(wparam.0) {
                    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ListenerState;
                    if !ptr.is_null() {
                        ((*ptr).on_resume)();
                    }
                }
                LRESULT(1)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut ListenerState;
                if !ptr.is_null() {
                    drop(Box::from_raw(ptr));
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use std::sync::Arc;

    pub struct PowerResumeWatcher;

    impl PowerResumeWatcher {
        pub fn start(_on_resume: Arc<dyn Fn() + Send + Sync>) -> std::io::Result<Self> {
            Ok(Self)
        }

        pub fn stop(self) {}
    }
}

pub use imp::PowerResumeWatcher;
