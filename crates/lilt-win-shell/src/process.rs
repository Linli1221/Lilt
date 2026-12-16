#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    use lilt_core::{LiltError, MemoryStats, ProcessCpuStats, Result};
    use parking_lot::Mutex;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, FILETIME, GetLastError, HANDLE, HWND, LPARAM, LRESULT,
        WPARAM,
    };
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcess, GetCurrentProcessId, GetProcessTimes,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, ASFW_ANY, EnumWindows, GetPropW, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsIconic, PostMessageW, RegisterWindowMessageW,
        SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW, WM_USER,
    };

    pub const MAIN_WINDOW_PROP: &str = "LiltMainWindow";
    pub const WAKE_MESSAGE_NAME: &str = "LiltWakeExistingInstance";
    pub const WM_LILT_WAKE: u32 = WM_USER + 0x41;

    static WAKE_MSG: AtomicU64 = AtomicU64::new(0);

    pub fn wake_message_id() -> u32 {
        let cached = WAKE_MSG.load(Ordering::Relaxed);
        if cached != 0 {
            return cached as u32;
        }
        let wide = to_wide(WAKE_MESSAGE_NAME);
        let msg = unsafe { RegisterWindowMessageW(PCWSTR(wide.as_ptr())) };
        if msg != 0 {
            WAKE_MSG.store(msg as u64, Ordering::Relaxed);
        }
        msg
    }

    pub fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    #[derive(Debug)]
    pub struct SingleInstanceGuard {
        handle: HANDLE,
    }

    unsafe impl Send for SingleInstanceGuard {}
    unsafe impl Sync for SingleInstanceGuard {}

    impl Drop for SingleInstanceGuard {
        fn drop(&mut self) {
            if !self.handle.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.handle);
                }
                self.handle = HANDLE::default();
            }
        }
    }

    fn sanitize_mutex_name(app_id: &str) -> String {
        let cleaned: String = app_id
            .chars()
            .map(|c| match c {
                'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' | '.' => c,
                _ => '_',
            })
            .collect();
        let suffix = if cleaned.is_empty() {
            "Lilt".to_string()
        } else {
            cleaned
        };
        format!("Local\\Lilt-SingleInstance-{suffix}")
    }

    pub fn acquire_single_instance(app_id: &str) -> Result<Option<SingleInstanceGuard>> {
        let name = to_wide(&sanitize_mutex_name(app_id));
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) }
            .map_err(|e| LiltError::Other(format!("CreateMutexW failed: {e}")))?;

        let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if already_exists {
            unsafe {
                let _ = CloseHandle(handle);
            }
            wake_existing_instance();
            return Ok(None);
        }
        Ok(Some(SingleInstanceGuard { handle }))
    }

    pub fn wake_existing_instance() {
        let current_pid = unsafe { GetCurrentProcessId() };
        let prop_wide = to_wide(MAIN_WINDOW_PROP);
        let wake_msg = wake_message_id();

        struct SearchState {
            current_pid: u32,
            prop_ptr: *const u16,
            wake_msg: u32,
            found: bool,
        }

        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> windows_core::BOOL {
            let state = &mut *(lparam.0 as *mut SearchState);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == state.current_pid {
                return true.into();
            }

            let has_prop = !GetPropW(hwnd, PCWSTR(state.prop_ptr)).is_invalid();
            let title_matches = if !has_prop {
                let len = GetWindowTextLengthW(hwnd);
                if len > 0 && len < 64 {
                    let mut buf = vec![0u16; (len + 1) as usize];
                    let copied = GetWindowTextW(hwnd, &mut buf);
                    String::from_utf16_lossy(&buf[..copied as usize]) == "Lilt"
                } else {
                    false
                }
            } else {
                false
            };

            if has_prop || title_matches {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                if state.wake_msg != 0 {
                    let _ = PostMessageW(Some(hwnd), state.wake_msg, WPARAM(0), LPARAM(0));
                }
                let _ = PostMessageW(Some(hwnd), WM_LILT_WAKE, WPARAM(0), LPARAM(0));
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                }
                let _ = SetForegroundWindow(hwnd);
                state.found = true;
                return false.into();
            }
            true.into()
        }

        let mut state = SearchState {
            current_pid,
            prop_ptr: prop_wide.as_ptr(),
            wake_msg,
            found: false,
        };
        unsafe {
            let _ = EnumWindows(Some(enum_proc), LPARAM(&mut state as *mut SearchState as isize));
        }
        let _ = LRESULT(0);
    }

    pub fn process_memory_stats() -> Result<MemoryStats> {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        let proc = unsafe { GetCurrentProcess() };
        unsafe {
            GetProcessMemoryInfo(
                proc,
                (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
                pmc.cb,
            )
        }
        .map_err(|e| LiltError::Other(format!("GetProcessMemoryInfo failed: {e}")))?;

        Ok(MemoryStats {
            working_set_bytes: pmc.WorkingSetSize as u64,
            private_bytes: pmc.PrivateUsage as u64,
            peak_working_set_bytes: pmc.PeakWorkingSetSize as u64,
        })
    }

    fn filetime_to_ms(ft: FILETIME) -> u64 {
        let ticks = ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64);
        ticks / 10_000
    }

    struct CpuPrev {
        total_ms: u64,
        at: Instant,
    }

    static CPU_PREV: Mutex<Option<CpuPrev>> = Mutex::new(None);

    pub fn process_cpu_stats() -> Result<ProcessCpuStats> {
        let mut created = FILETIME::default();
        let mut exited = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let proc = unsafe { GetCurrentProcess() };
        unsafe { GetProcessTimes(proc, &mut created, &mut exited, &mut kernel, &mut user) }
            .map_err(|e| LiltError::Other(format!("GetProcessTimes failed: {e}")))?;

        let total_cpu_ms = filetime_to_ms(kernel) + filetime_to_ms(user);
        let now = Instant::now();
        let mut guard = CPU_PREV.lock();
        let cpu_percent = if let Some(prev) = &*guard {
            let elapsed_ms = now.saturating_duration_since(prev.at).as_secs_f64() * 1000.0;
            if elapsed_ms > 1.0 && total_cpu_ms >= prev.total_ms {
                let d_cpu = (total_cpu_ms - prev.total_ms) as f64;
                ((d_cpu / elapsed_ms) * 100.0) as f32
            } else {
                0.0
            }
        } else {
            0.0
        };
        *guard = Some(CpuPrev {
            total_ms: total_cpu_ms,
            at: now,
        });

        Ok(ProcessCpuStats {
            total_cpu_ms,
            cpu_percent,
        })
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use lilt_core::{LiltError, MemoryStats, ProcessCpuStats, Result};

    #[derive(Debug)]
    pub struct SingleInstanceGuard;

    pub fn acquire_single_instance(_app_id: &str) -> Result<Option<SingleInstanceGuard>> {
        Ok(Some(SingleInstanceGuard))
    }

    pub fn process_memory_stats() -> Result<MemoryStats> {
        Err(LiltError::Unsupported("Windows only".into()))
    }

    pub fn process_cpu_stats() -> Result<ProcessCpuStats> {
        Err(LiltError::Unsupported("Windows only".into()))
    }
}

pub use imp::*;
