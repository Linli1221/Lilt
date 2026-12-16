#[cfg(target_os = "windows")]
mod imp {
    use std::mem::size_of;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use lilt_core::{LiltError, Result};
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITORINFO, MONITOR_DEFAULTTONEAREST, MonitorFromWindow,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::System::Ole::{
        SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
    };
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::System::Variant::{VARIANT, VT_ARRAY, VT_BOOL, VT_I4, VT_R8, VariantClear};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationCondition, IUIAutomationElement,
        TreeScope_Children, TreeScope_Descendants, UIA_BoundingRectanglePropertyId,
        UIA_ControlTypePropertyId, UIA_IsOffscreenPropertyId, UIA_ProcessIdPropertyId,
    };
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, FindWindowW, GW_CHILD, GW_HWNDNEXT, GetClientRect, GetWindow,
        GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
    };
    use windows::core::PCWSTR;

    use crate::process::to_wide;
    use crate::taskbar_layout::{
        TASKBAR_LYRICS_EDGE_GAP, TaskbarInterval, TaskbarPlacement, taskbar_lyrics_placement_space,
    };
    use crate::theme::{os_build_number, taskbar_uses_dark_theme, taskbar_uses_left_alignment};

    const UIA_E_ELEMENTNOTAVAILABLE: i32 = 0x8004_0201_u32 as i32;
    const INTERACTIVE_CONTROL_TYPES: [i32; 5] = [50000, 50002, 50013, 50004, 50007];

    fn is_element_gone(err: &windows::core::Error) -> bool {
        err.code().0 == UIA_E_ELEMENTNOTAVAILABLE
    }

    fn make_variant_i4(val: i32) -> VARIANT {
        let mut v = VARIANT::default();
        unsafe {
            let inner = &mut v.Anonymous.Anonymous;
            inner.vt = VT_I4;
            inner.Anonymous.lVal = val;
        }
        v
    }

    fn make_variant_bool(val: bool) -> VARIANT {
        let mut v = VARIANT::default();
        unsafe {
            let inner = &mut v.Anonymous.Anonymous;
            inner.vt = VT_BOOL;
            inner.Anonymous.boolVal = if val {
                windows::Win32::Foundation::VARIANT_TRUE
            } else {
                windows::Win32::Foundation::VARIANT_FALSE
            };
        }
        v
    }

    struct UiaSession {
        automation: Option<IUIAutomation>,
        interactive_visible: Option<IUIAutomationCondition>,
        pid: u32,
        explorer_cond: Option<IUIAutomationCondition>,
        controls_cond: Option<IUIAutomationCondition>,
    }

    impl UiaSession {
        fn new() -> Self {
            Self {
                automation: None,
                interactive_visible: None,
                pid: 0,
                explorer_cond: None,
                controls_cond: None,
            }
        }

        fn reset(&mut self) {
            self.pid = 0;
            self.explorer_cond = None;
            self.controls_cond = None;
            self.interactive_visible = None;
            self.automation = None;
        }

        fn ensure_base(&mut self) -> Result<()> {
            if self.automation.is_some() {
                return Ok(());
            }
            let automation: IUIAutomation =
                unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.map_err(
                    |e| LiltError::Other(format!("CoCreateInstance CUIAutomation failed: {e}")),
                )?;

            let v_false = make_variant_bool(false);
            let visible_cond = unsafe {
                automation.CreatePropertyCondition(UIA_IsOffscreenPropertyId, &v_false)
            }
            .map_err(|e| LiltError::Other(format!("CreatePropertyCondition offscreen: {e}")))?;

            let mut interactive_cond: Option<IUIAutomationCondition> = None;
            for kind in INTERACTIVE_CONTROL_TYPES {
                let v_kind = make_variant_i4(kind);
                let c = unsafe {
                    automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &v_kind)
                }
                .map_err(|e| LiltError::Other(format!("CreatePropertyCondition ctrl: {e}")))?;
                interactive_cond = Some(match interactive_cond {
                    None => c,
                    Some(prev) => unsafe { automation.CreateOrCondition(&prev, &c) }
                        .map_err(|e| LiltError::Other(format!("CreateOrCondition: {e}")))?,
                });
            }

            let interactive_visible = unsafe {
                automation.CreateAndCondition(
                    interactive_cond.as_ref().expect("non-empty"),
                    &visible_cond,
                )
            }
            .map_err(|e| LiltError::Other(format!("CreateAndCondition: {e}")))?;

            self.automation = Some(automation);
            self.interactive_visible = Some(interactive_visible);
            Ok(())
        }

        fn ensure_process(&mut self, pid: u32) -> Result<()> {
            if self.pid == pid && self.explorer_cond.is_some() && self.controls_cond.is_some() {
                return Ok(());
            }
            self.pid = 0;
            self.explorer_cond = None;
            self.controls_cond = None;

            let automation = self
                .automation
                .as_ref()
                .ok_or_else(|| LiltError::Other("UIA automation uninitialized".into()))?;
            let iv = self
                .interactive_visible
                .as_ref()
                .ok_or_else(|| LiltError::Other("UIA condition uninitialized".into()))?;

            let v_pid = make_variant_i4(pid as i32);
            let explorer_cond =
                unsafe { automation.CreatePropertyCondition(UIA_ProcessIdPropertyId, &v_pid) }
                    .map_err(|e| LiltError::Other(format!("CreatePropertyCondition pid: {e}")))?;
            let controls_cond = unsafe { automation.CreateAndCondition(iv, &explorer_cond) }
                .map_err(|e| LiltError::Other(format!("CreateAndCondition controls: {e}")))?;

            self.pid = pid;
            self.explorer_cond = Some(explorer_cond);
            self.controls_cond = Some(controls_cond);
            Ok(())
        }

        fn occupied_bounds(
            &mut self,
            taskbar: HWND,
            bounds: RECT,
        ) -> Result<Vec<TaskbarInterval>> {
            self.ensure_base()?;
            let mut process = 0u32;
            unsafe {
                GetWindowThreadProcessId(taskbar, Some(&mut process));
            }
            if process == 0 {
                return Err(LiltError::Other("taskbar process unavailable".into()));
            }
            self.ensure_process(process)?;

            let automation = self.automation.as_ref().expect("base");
            let explorer_cond = self.explorer_cond.as_ref().expect("process");
            let controls_cond = self.controls_cond.as_ref().expect("process");

            let root = unsafe { automation.ElementFromHandle(taskbar) }
                .map_err(|e| LiltError::Other(format!("ElementFromHandle failed: {e}")))?;
            let hosts = unsafe { root.FindAll(TreeScope_Children, explorer_cond) }
                .map_err(|e| LiltError::Other(format!("FindAll hosts failed: {e}")))?;

            let mut occupied = Vec::new();
            let host_len = unsafe { hosts.Length() }.unwrap_or(0);
            for i in 0..host_len {
                let host = match unsafe { hosts.GetElement(i) } {
                    Ok(h) => h,
                    Err(e) if is_element_gone(&e) => continue,
                    Err(e) => return Err(LiltError::Other(format!("GetElement host: {e}"))),
                };

                match read_i4_property(&host, UIA_ControlTypePropertyId) {
                    Ok(Some(ct)) if INTERACTIVE_CONTROL_TYPES.contains(&ct) => {
                        match read_bool_property(&host, UIA_IsOffscreenPropertyId) {
                            Ok(Some(false)) => {
                                if let Err(e) =
                                    collect_bounding_rect(&host, bounds, &mut occupied)
                                {
                                    if !is_win_err_gone(&e) {
                                        return Err(e);
                                    }
                                }
                            }
                            Ok(_) => {}
                            Err(e) if is_win_err_gone(&e) => continue,
                            Err(e) => return Err(e),
                        }
                    }
                    Ok(_) => {}
                    Err(e) if is_win_err_gone(&e) => continue,
                    Err(e) => return Err(e),
                }

                let children = match unsafe { host.FindAll(TreeScope_Descendants, controls_cond) }
                {
                    Ok(c) => c,
                    Err(e) if is_element_gone(&e) => continue,
                    Err(e) => return Err(LiltError::Other(format!("FindAll children: {e}"))),
                };
                let child_len = unsafe { children.Length() }.unwrap_or(0);
                for j in 0..child_len {
                    let child = match unsafe { children.GetElement(j) } {
                        Ok(c) => c,
                        Err(e) if is_element_gone(&e) => continue,
                        Err(e) => return Err(LiltError::Other(format!("GetElement child: {e}"))),
                    };
                    if let Err(e) = collect_bounding_rect(&child, bounds, &mut occupied) {
                        if !is_win_err_gone(&e) {
                            return Err(e);
                        }
                    }
                }
            }

            if occupied.is_empty() {
                return Err(LiltError::Other(
                    "taskbar automation tree has no occupied controls".into(),
                ));
            }
            occupied.extend(taskbar_foreign_occupied_bounds(taskbar, bounds, process));
            Ok(occupied)
        }
    }

    fn is_win_err_gone(err: &LiltError) -> bool {
        matches!(err, LiltError::Other(msg) if msg.contains("0x80040201"))
    }

    fn read_i4_property(
        el: &IUIAutomationElement,
        prop: windows::Win32::UI::Accessibility::UIA_PROPERTY_ID,
    ) -> Result<Option<i32>> {
        let mut val = unsafe { el.GetCurrentPropertyValue(prop) }
            .map_err(|e| LiltError::Other(format!("GetCurrentPropertyValue(0x{:X}): {e}", e.code().0 as u32)))?;
        let out = unsafe {
            let inner = &val.Anonymous.Anonymous;
            if inner.vt == VT_I4 {
                Some(inner.Anonymous.lVal)
            } else {
                None
            }
        };
        unsafe {
            let _ = VariantClear(&mut val);
        }
        Ok(out)
    }

    fn read_bool_property(
        el: &IUIAutomationElement,
        prop: windows::Win32::UI::Accessibility::UIA_PROPERTY_ID,
    ) -> Result<Option<bool>> {
        let mut val = unsafe { el.GetCurrentPropertyValue(prop) }
            .map_err(|e| LiltError::Other(format!("GetCurrentPropertyValue(0x{:X}): {e}", e.code().0 as u32)))?;
        let out = unsafe {
            let inner = &val.Anonymous.Anonymous;
            if inner.vt == VT_BOOL {
                Some(inner.Anonymous.boolVal.as_bool())
            } else {
                None
            }
        };
        unsafe {
            let _ = VariantClear(&mut val);
        }
        Ok(out)
    }

    fn collect_bounding_rect(
        el: &IUIAutomationElement,
        bounds: RECT,
        occupied: &mut Vec<TaskbarInterval>,
    ) -> Result<()> {
        let mut val = unsafe { el.GetCurrentPropertyValue(UIA_BoundingRectanglePropertyId) }
            .map_err(|e| LiltError::Other(format!("GetCurrentPropertyValue rect(0x{:X}): {e}", e.code().0 as u32)))?;

        let result = (|| -> Result<()> {
            unsafe {
                let inner = &val.Anonymous.Anonymous;
                if inner.vt.0 != (VT_ARRAY.0 | VT_R8.0) || inner.Anonymous.parray.is_null() {
                    return Ok(());
                }
                let psa = inner.Anonymous.parray;
                if SafeArrayGetDim(psa) != 1 {
                    return Err(LiltError::Other("invalid taskbar rectangle dim".into()));
                }
                let lo = SafeArrayGetLBound(psa, 1)
                    .map_err(|e| LiltError::Other(format!("SafeArrayGetLBound: {e}")))?;
                let hi = SafeArrayGetUBound(psa, 1)
                    .map_err(|e| LiltError::Other(format!("SafeArrayGetUBound: {e}")))?;
                if hi - lo != 3 {
                    return Err(LiltError::Other("invalid taskbar rectangle length".into()));
                }
                let mut coords = [0.0f64; 4];
                for (i, slot) in coords.iter_mut().enumerate() {
                    let idx = lo + i as i32;
                    SafeArrayGetElement(psa, &idx, (slot as *mut f64).cast())
                        .map_err(|e| LiltError::Other(format!("SafeArrayGetElement: {e}")))?;
                }
                if coords.iter().any(|n| !n.is_finite()) {
                    return Err(LiltError::Other("nonfinite taskbar rectangle".into()));
                }
                let [x, y, width, height] = coords;
                if width > 0.0
                    && height > 0.0
                    && x < bounds.right as f64
                    && x + width > bounds.left as f64
                    && y < bounds.bottom as f64
                    && y + height > bounds.top as f64
                {
                    occupied.push(TaskbarInterval {
                        start: x.floor() as i32 - bounds.left,
                        end: (x + width).ceil() as i32 - bounds.left,
                    });
                }
            }
            Ok(())
        })();

        unsafe {
            let _ = VariantClear(&mut val);
        }
        result
    }

    fn taskbar_rect(hwnd: HWND) -> Option<RECT> {
        let mut r = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut r) }.is_ok()
            && r.right > r.left
            && r.bottom > r.top
        {
            Some(r)
        } else {
            None
        }
    }

    fn taskbar_find_child(parent: HWND, class_name: &str) -> Option<HWND> {
        let wide = to_wide(class_name);
        let h = unsafe { FindWindowExW(Some(parent), None, PCWSTR(wide.as_ptr()), None) }.ok()?;
        if h.is_invalid() { None } else { Some(h) }
    }

    fn taskbar_foreign_occupied_bounds(
        taskbar: HWND,
        bounds: RECT,
        explorer_pid: u32,
    ) -> Vec<TaskbarInterval> {
        let current_pid = unsafe { GetCurrentProcessId() };
        let mut occupied = Vec::new();
        let mut stack = vec![taskbar];
        while let Some(parent) = stack.pop() {
            let mut child = unsafe { GetWindow(parent, GW_CHILD) }.unwrap_or_default();
            while !child.is_invalid() {
                stack.push(child);
                let mut pid = 0u32;
                unsafe {
                    GetWindowThreadProcessId(child, Some(&mut pid));
                }
                let visible = unsafe { IsWindowVisible(child) }.as_bool();
                if visible && pid != 0 && pid != explorer_pid && pid != current_pid {
                    if let Some(rect) = taskbar_rect(child) {
                        if rect.left < bounds.right
                            && rect.right > bounds.left
                            && rect.top < bounds.bottom
                            && rect.bottom > bounds.top
                        {
                            occupied.push(TaskbarInterval {
                                start: rect.left - bounds.left,
                                end: rect.right - bounds.left,
                            });
                        }
                    }
                }
                child = unsafe { GetWindow(child, GW_HWNDNEXT) }.unwrap_or_default();
            }
        }
        occupied
    }

    fn read_taskbar_placement_with(session: &mut UiaSession) -> Result<TaskbarPlacement> {
        let shell_tray = to_wide("Shell_TrayWnd");
        let root = unsafe { FindWindowW(PCWSTR(shell_tray.as_ptr()), None) }
            .map_err(|_| LiltError::Other("Explorer taskbar unavailable".into()))?;
        if root.is_invalid() {
            session.reset();
            return Err(LiltError::Other("Explorer taskbar unavailable".into()));
        }

        let visible = unsafe { IsWindowVisible(root) }.as_bool();
        let root_rect = taskbar_rect(root);
        let monitor = unsafe { MonitorFromWindow(root, MONITOR_DEFAULTTONEAREST) };
        let mut mi = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let has_mon = unsafe { GetMonitorInfoW(monitor, &mut mi) }.as_bool();

        let Some(rr) = root_rect else {
            return Err(LiltError::Other("taskbar is hidden or collapsed".into()));
        };
        let overlap = (rr.bottom.min(mi.rcMonitor.bottom) - rr.top.max(mi.rcMonitor.top)).max(0);
        if !visible || !has_mon || overlap * 2 < (rr.bottom - rr.top) {
            return Err(LiltError::Other("taskbar is hidden or collapsed".into()));
        }

        let build = os_build_number()
            .ok_or_else(|| LiltError::Other("cannot identify taskbar version".into()))?;
        let parent = if build < 22000 {
            taskbar_find_child(root, "ReBarWindow32")
                .or_else(|| taskbar_find_child(root, "WorkerW"))
                .ok_or_else(|| LiltError::Other("classic taskbar container unavailable".into()))?
        } else {
            root
        };

        let rect = taskbar_rect(parent)
            .filter(|r| (r.right - r.left) > (r.bottom - r.top))
            .ok_or_else(|| LiltError::Other("horizontal taskbar unavailable".into()))?;

        let mut client = RECT::default();
        if unsafe { GetClientRect(parent, &mut client) }.is_err()
            || client.right <= 0
            || client.bottom <= 0
        {
            return Err(LiltError::Other("taskbar has no client area".into()));
        }

        let mut dpi = unsafe { GetDpiForWindow(parent) };
        if dpi == 0 {
            dpi = 96;
        }

        let occupied = match session.occupied_bounds(root, rect) {
            Ok(occ) => occ,
            Err(e) => {
                session.reset();
                return Err(e);
            }
        };

        let right_aligned = taskbar_uses_left_alignment(build);
        let scale = dpi as i32;
        let (x, width) = taskbar_lyrics_placement_space(
            client.right,
            280 * scale / 96,
            100 * scale / 96,
            TASKBAR_LYRICS_EDGE_GAP * scale / 96,
            &occupied,
            right_aligned,
        );
        if width == 0 {
            return Err(LiltError::Other("taskbar has insufficient free space".into()));
        }
        let height = client.bottom.min(42 * scale / 96);
        Ok(TaskbarPlacement {
            parent: parent.0 as isize,
            taskbar: root.0 as isize,
            x,
            y: (client.bottom - height) / 2,
            width,
            height,
            dpi,
            dark: taskbar_uses_dark_theme(),
            right_aligned,
        })
    }

    pub fn read_taskbar_placement_once() -> Result<TaskbarPlacement> {
        let mut session = UiaSession::new();
        read_taskbar_placement_with(&mut session)
    }

    pub struct TaskbarMonitor {
        stopped: Arc<AtomicBool>,
        wake_tx: mpsc::Sender<()>,
        join: Option<JoinHandle<()>>,
    }

    impl TaskbarMonitor {
        pub fn start<F>(deliver: F) -> Self
        where
            F: Fn(TaskbarPlacement) + Send + 'static,
        {
            let stopped = Arc::new(AtomicBool::new(false));
            let stopped_thread = Arc::clone(&stopped);
            let (wake_tx, wake_rx) = mpsc::channel::<()>();

            let join = std::thread::Builder::new()
                .name("lilt-taskbar-uia".into())
                .spawn(move || {
                    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                    if hr.is_err() {
                        return;
                    }
                    let mut session = UiaSession::new();

                    while !stopped_thread.load(Ordering::Acquire) {
                        let started = Instant::now();
                        let res = read_taskbar_placement_with(&mut session);
                        let timed_out = started.elapsed() > Duration::from_secs(2);
                        let placement = match res {
                            Ok(p) if !timed_out => p,
                            _ => {
                                if timed_out {
                                    session.reset();
                                }
                                TaskbarPlacement::default()
                            }
                        };
                        if stopped_thread.load(Ordering::Acquire) {
                            break;
                        }
                        deliver(placement);

                        match wake_rx.recv_timeout(Duration::from_secs(1)) {
                            Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                    }

                    session.reset();
                    unsafe {
                        CoUninitialize();
                    }
                })
                .ok();

            Self {
                stopped,
                wake_tx,
                join,
            }
        }

        pub fn trigger(&self) {
            let _ = self.wake_tx.send(());
        }

        pub fn stop(mut self) {
            self.stopped.store(true, Ordering::Release);
            let _ = self.wake_tx.send(());
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }

    impl Drop for TaskbarMonitor {
        fn drop(&mut self) {
            self.stopped.store(true, Ordering::Release);
            let _ = self.wake_tx.send(());
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::*;
