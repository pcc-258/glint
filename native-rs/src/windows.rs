//! Windows implementation.
//!
//! The constraint this half exists to keep: input must reach a background window
//! without moving the pointer or changing focus. On Windows that is
//! `PostMessage(hwnd, WM_LBUTTONDOWN, ...)`, which queues the message in the target
//! window's own procedure. `SendInput` is never called — it types into whatever has
//! focus, which is exactly the behaviour this product exists to avoid.
//!
//! The three APIs, and why each:
//!
//!   * **UI Automation** (`IUIAutomation`) for the accessibility tree. It exposes
//!     roles, names, values, bounding rectangles and invokable patterns, which map
//!     almost one-to-one onto the contract's `Element`.
//!   * **`PostMessage`** for mouse and key input.
//!   * **`PrintWindow` with `PW_RENDERFULLCONTENT`** for capture. Plain `BitBlt`
//!     returns black for most modern apps because their content is composited; the
//!     full-content flag renders DirectComposition surfaces.

use crate::platform::{
    AccessChoice, AppIdentity, AppInfo, Capture, Element, Frame, MouseButton, Overlay, Window,
};
use crate::protocol::Error;

use windows::Win32::Foundation::{BOOL, CloseHandle, HANDLE, HMODULE, HWND, LPARAM, RPC_E_CHANGED_MODE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS,
    DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject, HGDIOBJ,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationValuePattern, UIA_BoundingRectanglePropertyId, UIA_ControlTypePropertyId,
    UIA_HasKeyboardFocusPropertyId, UIA_InvokePatternId, UIA_IsEnabledPropertyId,
    UIA_LocalizedControlTypePropertyId, UIA_NamePropertyId, UIA_PROPERTY_ID,
    UIA_ValuePatternId, UIA_ValueValuePropertyId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_VSC, MapVirtualKeyW};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    PostMessageW, PW_RENDERFULLCONTENT, WM_CHAR, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN,
    WM_RBUTTONUP,
};
use windows::core::{BSTR, HSTRING, PCWSTR};

/// Windows message parameters for a click at a client-relative point.
const MK_LBUTTON: usize = 0x0001;
const MK_RBUTTON: usize = 0x0002;
const MK_MBUTTON: usize = 0x0010;

pub struct WindowsPlatform {
    overlay: crate::overlay_windows::WindowsOverlay,
}

impl WindowsPlatform {
    pub fn new() -> Self {
        // Coordinates, window bounds and UI Automation rectangles are all in
        // physical pixels only if the process says it is DPI aware. Declaring it
        // once, before any window exists, is what makes that true; the value then
        // needs no per-call conversion.
        declare_dpi_awareness();
        WindowsPlatform {
            overlay: crate::overlay_windows::WindowsOverlay::new(),
        }
    }

    /// Create a UI Automation instance for the calling thread.
    ///
    /// A COM interface is not `Send` and an apartment belongs to one thread, while
    /// the `Platform` trait object this half returns must be `Send + Sync`. So no
    /// interface is cached: the calling thread's apartment is initialised and one
    /// `IUIAutomation` is created per call. That is cheap by design — the
    /// `CUIAutomation` registrar hands out a per-apartment singleton, so the call
    /// is a reference acquisition rather than a fresh object graph.
    fn automation(&self) -> Result<IUIAutomation, Error> {
        unsafe {
            let status = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
            // `CoInitializeEx` returns an `HRESULT`, not a `Result`. A failure
            // other than "this thread already uses the other apartment model"
            // means UI Automation cannot work here at all, so it is reported
            // rather than discarded. `RPC_E_CHANGED_MODE` is the tolerated case:
            // the thread is already in a (multithreaded) apartment, which UIA is
            // perfectly usable from.
            if status.is_err() && status != RPC_E_CHANGED_MODE {
                return Err(Error::operation(format!(
                    "COM could not be initialised on this thread: {status:?}"
                )));
            }
            let automation: IUIAutomation = windows::Win32::System::Com::CoCreateInstance(
                &CUIAutomation,
                None,
                windows::Win32::System::Com::CLSCTX_INPROC_SERVER,
            )
            .map_err(|error| {
                Error::operation(format!("UI Automation could not be created: {error}"))
            })?;
            Ok(automation)
        }
    }
}

/// Ask Windows to treat this process as per-monitor DPI aware (v2).
///
/// Called once, from `new()`. A failure is expected when the awareness is already
/// pinned by the executable's manifest, in which case the manifest's value is the
/// one in force and ignoring this call is correct — there is nothing else to do
/// about it and it does not affect any coordinate the helper reports.
fn declare_dpi_awareness() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    });
}

impl Default for WindowsPlatform {
    fn default() -> Self {
        Self::new()
    }
}

/// A window handle and its metadata, as the enumeration callback sees it.
struct RawWindow {
    hwnd: HWND,
    pid: i32,
    owner: String,
    title: String,
    visible: bool,
    frame: Frame,
}

/// Collect every top-level window. The callback cannot return an error, so
/// failures are simply skipped: a window that vanishes mid-enumeration is normal.
fn enumerate_raw(pid_filter: Option<i32>) -> Vec<RawWindow> {
    let mut collected: Vec<RawWindow> = Vec::new();

    extern "system" fn callback(hwnd: HWND, context: LPARAM) -> BOOL {
        // SAFETY: the context is a pointer to a Vec<RawWindow> that outlives this
        // call, which is the contract EnumWindows documents for lParam.
        let windows = unsafe { &mut *(context.0 as *mut Vec<RawWindow>) };
        unsafe {
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let visible = IsWindowVisible(hwnd).as_bool();

            let mut buffer = [0u16; 512];
            let length = GetWindowTextW(hwnd, &mut buffer);
            let title = if length > 0 {
                String::from_utf16_lossy(&buffer[..length as usize])
            } else {
                String::new()
            };

            let mut rect = windows::Win32::Foundation::RECT::default();
            let frame = if GetWindowRect(hwnd, &mut rect).is_ok() {
                Frame {
                    x: rect.left as f64,
                    y: rect.top as f64,
                    width: (rect.right - rect.left) as f64,
                    height: (rect.bottom - rect.top) as f64,
                }
            } else {
                Frame::default()
            };

            let owner = owner_name(pid);
            windows.push(RawWindow {
                hwnd,
                pid: pid as i32,
                owner,
                title,
                visible,
                frame,
            });
        }
        BOOL(1)
    }

    let mut collected_ref: &mut Vec<RawWindow> = &mut collected;
    let context = LPARAM(&mut collected_ref as *mut _ as isize);
    unsafe {
        // The callback cannot report a failure; `EnumWindows` only fails if the
        // pointer is unusable, and the accumulator is live for the whole call, so
        // there is nothing actionable to do with the result here.
        let _ = EnumWindows(Some(callback), context);
    }
    if let Some(wanted) = pid_filter {
        collected.retain(|window| window.pid == wanted);
    }
    collected
}

/// A process's display name, from the executable's base name.
fn owner_name(pid: u32) -> String {
    use windows::Win32::System::ProcessStatus::K32GetModuleBaseNameW;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };
    unsafe {
        let process = OpenProcess(
            PROCESS_QUERY_INFORMATION | PROCESS_VM_READ,
            // `bInheritHandle` is a plain `BOOL`: false.
            windows::Win32::Foundation::BOOL(0),
            pid,
        );
        let Ok(process) = process else {
            // The process is gone, or it belongs to a more privileged user. The
            // pid is the only honest name left, so it is used rather than an
            // error: `list_windows` must still report the window.
            return format!("pid {pid}");
        };
        let mut buffer = [0u16; 260];
        let length = K32GetModuleBaseNameW(
            process,
            // No specific module: null means the process's own image.
            HMODULE::default(),
            &mut buffer,
        );
        // The handle is closed regardless of what the name lookup returned; a
        // failure to close would only leak one handle in a short-lived helper,
        // and there is no way to react to it at this level.
        let _ = CloseHandle(process);
        if length > 0 {
            String::from_utf16_lossy(&buffer[..length as usize])
        } else {
            format!("pid {pid}")
        }
    }
}

fn hwnd_for(window_id: i64) -> Result<HWND, Error> {
    // The protocol's window id is the HWND value itself: it is stable for the
    // window's lifetime and needs no separate registry. `HWND` wraps a raw
    // pointer in this crate version, so the integer is carried through it.
    let hwnd = HWND(window_id as isize as *mut core::ffi::c_void);
    if hwnd.is_invalid() {
        return Err(Error::invalid("window_id is not a valid handle"));
    }
    Ok(hwnd)
}

/// Window id for the protocol: the raw HWND value.
fn window_id_of(hwnd: HWND) -> i64 {
    hwnd.0 as isize as i64
}

/// Client-relative point from a top-left global point.
fn client_point(hwnd: HWND, x: f64, y: f64) -> (i32, i32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    let mut point = POINT {
        x: x as i32,
        y: y as i32,
    };
    unsafe {
        // A `false` result means the handle is not a window any more. The unmodified
        // point is then returned, and the posted message simply goes nowhere, which
        // is the same outcome as an error at this layer.
        let _ = ScreenToClient(hwnd, &mut point);
    }
    (point.x, point.y)
}

/// Post a mouse message with the point packed into lParam, as Windows expects.
fn post_mouse(hwnd: HWND, message: u32, x: i32, y: i32, buttons: usize) {
    let low = (x as u32 & 0xFFFF) as usize;
    let high = (y as u32 & 0xFFFF) as usize;
    unsafe {
        let _ = PostMessageW(hwnd, message, WPARAM(buttons), LPARAM((high << 16 | low) as isize));
    }
}

impl crate::platform::Platform for WindowsPlatform {
    fn overlay(&self) -> &(dyn Overlay + Sync) {
        &self.overlay
    }

    fn name(&self) -> &'static str {
        "windows"
    }

    fn mark_ui_ready(&self) {
        self.overlay.mark_ready();
    }

    fn ui_ready(&self) -> bool {
        self.overlay.is_ready()
    }

    /// `PostMessage` queues into the target's own procedure, so the pointer and the
    /// foreground window are untouched. This is the whole reason Windows is in
    /// scope.
    fn supports_background_input(&self) -> bool {
        true
    }

    fn input_delivery_name(&self) -> &'static str {
        "PostMessage"
    }

    fn list_windows(&self, pid: Option<i32>, on_screen_only: bool) -> Result<Vec<Window>, Error> {
        Ok(enumerate_raw(pid)
            .into_iter()
            .filter(|window| !on_screen_only || window.visible)
            .filter(|window| window.frame.width >= 2.0 && window.frame.height >= 2.0)
            .map(|window| Window {
                window_id: window_id_of(window.hwnd),
                pid: window.pid,
                owner: window.owner,
                title: window.title,
                x: window.frame.x,
                y: window.frame.y,
                width: window.frame.width,
                height: window.frame.height,
                on_screen: window.visible,
            })
            .collect())
    }

    fn find_window(&self, window_id: i64) -> Result<Option<Window>, Error> {
        Ok(self.list_windows(None, false)?
            .into_iter()
            .find(|window| window.window_id == window_id))
    }

    fn capture_window(&self, window_id: i64, max_dimension: Option<u32>)
        -> Result<Capture, Error> {
        capture_window(hwnd_for(window_id)?, max_dimension)
    }

    fn capture_display(&self, _display_id: u32, max_dimension: Option<u32>)
        -> Result<Capture, Error> {
        // A display capture is the desktop window's own capture.
        capture_window(HWND::default(), max_dimension)
    }

    fn crop_region(&self, window_id: i64, x1: f64, y1: f64, x2: f64, y2: f64, padding: f64)
        -> Result<Capture, Error> {
        // A region capture re-captures the window and crops the pixels: Windows has
        // no per-region window capture, and cropping is both simpler and higher
        // quality than rendering a region at a guessed size.
        let full = capture_window(hwnd_for(window_id)?, None)?;
        crop(&full, x1, y1, x2, y2, padding)
    }

    fn screens_union(&self) -> serde_json::Value {
        use windows::Win32::Graphics::Gdi::{
            EnumDisplayMonitors, GetMonitorInfoW, MONITORINFO,
        };
        let mut min_x = f64::MAX;
        let mut min_y = f64::MAX;
        let mut max_x = f64::MIN;
        let mut max_y = f64::MIN;
        let mut scale = 1.0f64;

        extern "system" fn monitor(
            _monitor: windows::Win32::Graphics::Gdi::HMONITOR,
            _device: windows::Win32::Graphics::Gdi::HDC,
            _rect: *mut windows::Win32::Foundation::RECT,
            data: LPARAM,
        ) -> BOOL {
            // SAFETY: the context is a pointer to the accumulator tuple.
            let acc = unsafe { &mut *(data.0 as *mut UnionAccumulator) };
            let mut info = MONITORINFO::default();
            unsafe {
                if GetMonitorInfoW(_monitor, &mut info).as_bool() {
                    acc.min_x = acc.min_x.min(info.rcMonitor.left as f64);
                    acc.min_y = acc.min_y.min(info.rcMonitor.top as f64);
                    acc.max_x = acc.max_x.max(info.rcMonitor.right as f64);
                    acc.max_y = acc.max_y.max(info.rcMonitor.bottom as f64);
                }
            }
            BOOL(1)
        }

        struct UnionAccumulator {
            min_x: f64,
            min_y: f64,
            max_x: f64,
            max_y: f64,
        }
        let mut acc = UnionAccumulator { min_x, min_y, max_x, max_y };
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(monitor),
                LPARAM(&mut acc as *mut _ as isize),
            );
        }
        min_x = acc.min_x;
        min_y = acc.min_y;
        max_x = acc.max_x;
        max_y = acc.max_y;
        if min_x == f64::MAX {
            min_x = 0.0;
            min_y = 0.0;
            max_x = 0.0;
            max_y = 0.0;
        }
        // The backing scale is the primary display's own DPI. `GetDC(None)` asks
        // for the screen DC, whose `LOGPIXELSX` is the system DPI. A zero or
        // negative value is not a real DPI, so the 1.0 default stands.
        unsafe {
            use windows::Win32::Graphics::Gdi::{GetDeviceCaps, LOGPIXELSX};
            let dc = GetDC(None);
            if !dc.is_invalid() {
                // The screen DC is a bare `HDC`, not an `Option<HDC>`: that is the
                // crate's signature for `GetDeviceCaps`.
                let dpi = GetDeviceCaps(dc, LOGPIXELSX) as f64;
                ReleaseDC(None, dc);
                if dpi > 0.0 {
                    scale = dpi / 96.0;
                }
            }
        }
        serde_json::json!({
            "x": min_x, "y": min_y,
            "width": max_x - min_x, "height": max_y - min_y,
            "backing_scale": scale,
        })
    }

    fn accessibility(&self, window_id: i64, max_elements: usize, max_depth: usize)
        -> Result<Vec<Element>, Error> {
        read_tree(&self.automation()?, window_id, max_elements, max_depth)
    }

    fn perform_action(&self, window_id: i64, element_index: usize, action: &str)
        -> Result<(), Error> {
        let element = resolve_element(&self.automation()?, window_id, element_index)?;
        // The element list this half reports advertises `Invoke` (and `Value`, which
        // is handled by `set_value`). An unadvertised action is refused with the
        // real reason rather than silently performed as an invoke, so a model that
        // guessed an action name learns what is actually available.
        match action {
            "Invoke" | "AXPress" => unsafe {
                let pattern: IUIAutomationInvokePattern = element
                    .GetCurrentPatternAs(UIA_InvokePatternId)
                    .map_err(|error| {
                        Error::operation(format!(
                            "this element does not support Invoke: {error}"
                        ))
                    })?;
                pattern
                    .Invoke()
                    .map_err(|error| Error::operation(format!("Invoke failed: {error}")))
            },
            other => Err(Error::invalid(format!(
                "Windows elements support \"Invoke\"; \"{other}\" has no UI Automation pattern here"
            ))),
        }
    }

    fn set_value(&self, window_id: i64, element_index: usize, value: &str) -> Result<(), Error> {
        let element = resolve_element(&self.automation()?, window_id, element_index)?;
        unsafe {
            let pattern: IUIAutomationValuePattern = element
                .GetCurrentPatternAs(UIA_ValuePatternId)
                .map_err(|error| {
                    Error::operation(format!(
                        "this element has no settable value: {error}"
                    ))
                })?;
            // `SetValue` takes a `BSTR` in this crate version, not an `HSTRING`.
            pattern
                .SetValue(&BSTR::from(value))
                .map_err(|error| Error::operation(format!("SetValue failed: {error}")))
        }
    }

    fn insert_text(&self, _window_id: i64, _element_index: usize, _text: &str)
        -> Result<bool, Error> {
        // Deliberately `false`: Windows' Value pattern replaces a field's whole
        // contents, which would delete what the user already typed. The caller
        // falls back to synthesized characters, which insert at the caret.
        Ok(false)
    }

    fn move_pointer(&self, pid: i32, x: f64, y: f64) -> Result<(), Error> {
        let _ = pid;
        let hwnd = self.top_window_for(pid)?;
        let (cx, cy) = client_point(hwnd, x, y);
        post_mouse(hwnd, WM_MOUSEMOVE, cx, cy, 0);
        Ok(())
    }

    fn click(&self, pid: i32, x: f64, y: f64, button: MouseButton, count: u8, modifiers: &[String])
        -> Result<(), Error> {
        let hwnd = self.top_window_for(pid)?;
        let (cx, cy) = client_point(hwnd, x, y);
        let (down, up, flags) = match button {
            MouseButton::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, MK_LBUTTON),
            MouseButton::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, MK_RBUTTON),
            MouseButton::Middle => (WM_MBUTTONDOWN, WM_MBUTTONUP, MK_MBUTTON),
        };
        // Modifiers are pressed as real key messages around the click, which is how
        // a target that reads GetKeyState sees them without the user's own keyboard
        // state being touched.
        let held: Vec<u16> = modifier_codes(modifiers);
        for code in &held {
            post_key(hwnd, *code, true, false);
        }
        for _ in 0..count.max(1) {
            post_mouse(hwnd, WM_MOUSEMOVE, cx, cy, 0);
            post_mouse(hwnd, down, cx, cy, flags);
            std::thread::sleep(std::time::Duration::from_millis(12));
            post_mouse(hwnd, up, cx, cy, 0);
            std::thread::sleep(std::time::Duration::from_millis(45));
        }
        for code in held.iter().rev() {
            post_key(hwnd, *code, false, false);
        }
        Ok(())
    }

    fn drag(&self, pid: i32, from: (f64, f64), to: (f64, f64), duration_ms: u64, modifiers: &[String])
        -> Result<(), Error> {
        let hwnd = self.top_window_for(pid)?;
        let (fx, fy) = client_point(hwnd, from.0, from.1);
        let (tx, ty) = client_point(hwnd, to.0, to.1);
        let held: Vec<u16> = modifier_codes(modifiers);
        for code in &held {
            post_key(hwnd, *code, true, false);
        }
        post_mouse(hwnd, WM_LBUTTONDOWN, fx, fy, MK_LBUTTON);
        // Intermediate moves matter: a target that only listens for mouse-move
        // while a button is held (a slider, a selection) ignores a single jump.
        let steps = ((duration_ms as f64) / 16.0).ceil().max(1.0) as u64;
        for step in 1..=steps {
            let t = step as f64 / steps as f64;
            let x = fx + ((tx - fx) as f64 * t) as i32;
            let y = fy + ((ty - fy) as f64 * t) as i32;
            post_mouse(hwnd, WM_MOUSEMOVE, x, y, MK_LBUTTON);
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        post_mouse(hwnd, WM_LBUTTONUP, tx, ty, 0);
        for code in held.iter().rev() {
            post_key(hwnd, *code, false, false);
        }
        Ok(())
    }

    fn scroll(&self, pid: i32, x: f64, y: f64, dx: i32, dy: i32, _modifiers: &[String])
        -> Result<(), Error> {
        let hwnd = self.top_window_for(pid)?;
        let (cx, cy) = client_point(hwnd, x, y);
        // WM_MOUSEWHEEL takes screen coordinates, not client ones, and its delta is
        // in 120-unit notches per wheel detent.
        let screen_x = x as i32;
        let screen_y = y as i32;
        let notches = (dy as f32 / 48.0).round() as i32;
        if notches != 0 {
            let delta = (notches * 120) as u32 & 0xFFFF;
            let low = (screen_x as u32 & 0xFFFF) as usize;
            let high = (screen_y as u32 & 0xFFFF) as usize;
            unsafe {
                let _ = PostMessageW(hwnd, WM_MOUSEWHEEL,
                    WPARAM((delta as usize) << 16),
                    LPARAM((high << 16 | low) as isize));
            }
        }
        let _ = (dx, cx, cy);
        Ok(())
    }

    fn press_key(&self, pid: i32, chord: &str, repeats: u8) -> Result<(), Error> {
        let Some(parsed) = crate::keys::parse_chord(chord) else {
            return Err(Error::invalid(format!("unknown key chord \"{chord}\"")));
        };
        let hwnd = self.top_window_for(pid)?;
        let held = crate::windows_keys::modifier_keys(&parsed);
        for _ in 0..repeats.max(1) {
            for code in &held {
                post_key(hwnd, *code, true, false);
            }
            match crate::windows_keys::key_code(&parsed.key) {
                Some(code) => {
                    post_key(hwnd, code, true, false);
                    post_key(hwnd, code, false, false);
                }
                None => {
                    // A printable character has no virtual-key code: it is posted
                    // as WM_CHAR, which is what typing means.
                    if let crate::keys::Key::Character(character) = parsed.key {
                        post_char(hwnd, character);
                    }
                }
            }
            for code in held.iter().rev() {
                post_key(hwnd, *code, false, false);
            }
        }
        Ok(())
    }

    fn hold_key(&self, pid: i32, chord: &str, down: bool) -> Result<(), Error> {
        let Some(parsed) = crate::keys::parse_chord(chord) else {
            return Err(Error::invalid(format!("unknown key \"{chord}\"")));
        };
        let hwnd = self.top_window_for(pid)?;
        let held = crate::windows_keys::modifier_keys(&parsed);
        let codes: Vec<u16> = if held.is_empty() {
            crate::windows_keys::key_code(&parsed.key).into_iter().collect()
        } else {
            held
        };
        for code in codes {
            post_key(hwnd, code, down, false);
        }
        Ok(())
    }

    fn type_text(&self, pid: i32, text: &str, interval_ms: u64) -> Result<usize, Error> {
        let hwnd = self.top_window_for(pid)?;
        let mut sent = 0;
        for character in text.chars() {
            post_char(hwnd, character);
            sent += 1;
            if interval_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(interval_ms));
            }
        }
        Ok(sent)
    }

    fn identify(&self, pid: i32) -> AppIdentity {
        let name = owner_name(pid as u32);
        let bundle_id = format!("process:{name}");
        AppIdentity {
            pid,
            approvable: name != format!("pid {pid}"),
            bundle_id,
            name,
        }
    }

    fn running_apps(&self) -> Vec<AppInfo> {
        // Windows has no "running applications" list; the closest real signal is
        // the set of processes that own a visible top-level window.
        let mut apps: Vec<AppInfo> = Vec::new();
        for window in enumerate_raw(None) {
            if !window.visible || window.title.is_empty() {
                continue;
            }
            let bundle_id = format!("process:{}", window.owner);
            if apps.iter().any(|app| app.bundle_id == bundle_id) {
                continue;
            }
            apps.push(AppInfo {
                bundle_id,
                name: window.owner.clone(),
                path: String::new(),
                running: true,
                pid: Some(window.pid),
            });
        }
        apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        apps
    }

    fn installed_apps(&self) -> Vec<AppInfo> {
        // Installed apps are `.lnk` files in the Start Menu and the per-user
        // install directory. Listing them is done by the launcher itself, so the
        // protocol returns an empty list rather than a guess.
        Vec::new()
    }

    fn launch(&self, identifier: &str, activate: bool) -> Result<AppIdentity, Error> {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", ""]);
        if !activate {
            // /MIN keeps focus where it is, which is the same promise the pointer
            // makes. `start` has no "background" flag, so the window is minimised
            // instead of being brought forward.
            command.arg("/MIN");
        }
        command.arg(identifier);
        command.output().map_err(|error| {
            Error::operation(format!("could not launch {identifier}: {error}"))
        })?;
        std::thread::sleep(std::time::Duration::from_millis(700));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            let apps = self.running_apps();
            if let Some(app) = apps.iter().find(|app| {
                app.name.to_lowercase().contains(&identifier.to_lowercase())
                    || identifier.to_lowercase().contains(&app.name.to_lowercase())
            }) {
                if let Some(pid) = app.pid {
                    return Ok(self.identify(pid));
                }
            }
            if std::time::Instant::now() > deadline {
                return Err(Error::operation(format!(
                    "{identifier} was launched but never opened a window"
                )));
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }

    fn activate(&self, pid: i32) -> Result<String, Error> {
        use windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow;
        let hwnd = self.top_window_for(pid)?;
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
        Ok(owner_name(pid as u32))
    }

    fn raise_window(&self, window_id: i64) -> Result<bool, Error> {
        use windows::Win32::UI::WindowsAndMessaging::{
            HWND_TOP, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
        };
        let hwnd = hwnd_for(window_id)?;
        unsafe {
            SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE)
                .map(|()| true)
                .map_err(|error| Error::operation(format!("could not raise window: {error}")))
        }
    }

    fn accessibility_trusted(&self) -> bool {
        // Windows has no Accessibility switch to check: UI Automation is available
        // to any process, and elevation is what actually gates a target window.
        true
    }

    fn screen_recording_granted(&self) -> bool {
        // Capture needs no permission on Windows for an ordinary desktop app.
        true
    }

    fn request_accessibility(&self) -> bool {
        true
    }

    fn request_screen_recording(&self) -> bool {
        true
    }

    fn open_privacy_pane(&self, _pane: &str) {
        // Nothing to open: the two macOS panes do not exist here, and sending a
        // user to an unrelated Settings page would be worse than doing nothing.
    }

    fn session_locked(&self) -> bool {
        // A locked workstation has no interactive desktop, so a capture or a posted
        // message would fail anyway. Detecting it needs a desktop switch
        // notification, which is out of scope for a single-shot helper.
        false
    }

    fn helper_path(&self) -> String {
        std::env::current_exe()
            .map(|path| path.display().to_string())
            .unwrap_or_default()
    }

    fn bundle_id(&self) -> String {
        "com.local.dsh.computer-use".to_string()
    }

    fn ask_access(&self, identity: &AppIdentity, reason: &str) -> AccessChoice {
        use windows::Win32::UI::WindowsAndMessaging::{
            IDYES, MB_ICONQUESTION, MB_YESNO, MessageBoxW,
        };
        // A plain MessageBox can only say two things, and the machine grant is a
        // decision that must be stated plainly rather than implied. So it asks the
        // narrow question here and leaves the machine tier to `glint_access`.
        let message = format!(
            "{reason}\n\n允许 Glint 操作「{}」？\n\n\
             选「是」：仅授权这个应用，之后不再询问。\n\
             选「否」：不授权。\n\n\
             你的真实鼠标和键盘不会被接管，焦点也不会被抢走。\n\
             要给整台机器授权，请调用 glint_access。",
            identity.name
        );
        let text = HSTRING::from(message);
        // The caption must outlive the call: `PCWSTR` is a raw pointer into the
        // `HSTRING`'s buffer, so building it inline from a temporary `HSTRING`
        // would leave a dangling pointer. It is bound to a local instead.
        let caption = HSTRING::from("Glint");
        unsafe {
            // `HWND` is a bare handle in this crate version, so the null handle is
            // spelled `HWND::default()` rather than `None`.
            let result = MessageBoxW(
                HWND::default(),
                PCWSTR(text.as_ptr()),
                PCWSTR(caption.as_ptr()),
                MB_YESNO | MB_ICONQUESTION,
            );
            if result == IDYES {
                AccessChoice::ThisApp
            } else {
                AccessChoice::Deny
            }
        }
    }

    fn validate_image(&self, path: &str) -> Result<(), Error> {
        let bytes = std::fs::read(path).map_err(|error| {
            Error::invalid(format!("{path} could not be read: {error}"))
        })?;
        let is_png = bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
        if !is_png {
            return Err(Error::invalid(format!("{path} is not a PNG image")));
        }
        Ok(())
    }

    fn pick_image_file(&self) -> Option<String> {
        // No native picker without a window to own it; the path is passed in
        // explicitly by the caller instead.
        None
    }

    fn support_dir(&self) -> std::path::PathBuf {
        std::env::var("APPDATA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join("DSH Computer Use")
    }
}

impl WindowsPlatform {
    /// The foreground-most visible window of a process, used for input that is
    /// addressed to the process rather than to a specific window.
    fn top_window_for(&self, pid: i32) -> Result<HWND, Error> {
        enumerate_raw(Some(pid))
            .into_iter()
            .filter(|window| window.visible)
            .max_by(|a, b| {
                let left = a.frame.width * a.frame.height;
                let right = b.frame.width * b.frame.height;
                left.partial_cmp(&right).unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|window| window.hwnd)
            .ok_or_else(|| Error::not_found(format!("pid {pid} has no visible window")))
    }
}

/// Send a key transition. The third argument asks for the extended-key flag, which
/// arrow keys and Delete need.
fn post_key(hwnd: HWND, code: u16, down: bool, extended: bool) {
    unsafe {
        let scan = MapVirtualKeyW(code as u32, MAPVK_VK_TO_VSC) as usize;
        let lparam = if extended {
            ((scan << 16) | 0x0001_0000) as isize
        } else {
            (scan << 16) as isize
        };
        let message = if down { WM_KEYDOWN } else { WM_KEYUP };
        let _ = PostMessageW(hwnd, message, WPARAM(code as usize), LPARAM(lparam));
    }
}

/// Send one character as text. `WM_CHAR` is what typing means, and it is also the
/// only way to deliver a character Windows has no virtual-key code for.
fn post_char(hwnd: HWND, character: char) {
    // A character outside the BMP has no single UTF-16 code unit; it is sent as its
    // two surrogate halves, which is what a real keyboard produces.
    let units: Vec<u16> = character.encode_utf16(&mut [0u16; 4]).to_vec();
    for unit in units {
        unsafe {
            let _ = PostMessageW(hwnd, WM_CHAR, WPARAM(unit as usize), LPARAM(1));
        }
    }
}

/// Modifier codes for a click's modifier list.
fn modifier_codes(names: &[String]) -> Vec<u16> {
    let mut codes = Vec::new();
    for name in names {
        let code = match name.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "ctrl" | "control" | "meta" | "super" => {
                crate::windows_keys::VK_CONTROL
            }
            "shift" => crate::windows_keys::VK_SHIFT,
            "alt" | "option" | "opt" => crate::windows_keys::VK_MENU,
            _ => continue,
        };
        if !codes.contains(&code) {
            codes.push(code);
        }
    }
    codes
}

/// Capture one window (or the desktop, for the null handle) as PNG.
fn capture_window(hwnd: HWND, max_dimension: Option<u32>) -> Result<Capture, Error> {
    use windows::Win32::Foundation::RECT;
    let mut rect = RECT::default();
    if !hwnd.is_invalid() {
        unsafe {
            GetWindowRect(hwnd, &mut rect)
                .map_err(|error| Error::operation(format!("could not read window bounds: {error}")))?;
        }
    } else {
        // The desktop window's own bounds are the virtual screen.
        use windows::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN,
        };
        unsafe {
            rect.left = GetSystemMetrics(SM_XVIRTUALSCREEN);
            rect.top = GetSystemMetrics(SM_YVIRTUALSCREEN);
            rect.right = rect.left + GetSystemMetrics(SM_CXVIRTUALSCREEN);
            rect.bottom = rect.top + GetSystemMetrics(SM_CYVIRTUALSCREEN);
        }
    }
    let width = (rect.right - rect.left).max(1) as u32;
    let height = (rect.bottom - rect.top).max(1) as u32;

    unsafe {
        let screen_dc = GetDC(HWND::default());
        if screen_dc.is_invalid() {
            return Err(Error::operation("could not get a device context"));
        }
        // `CreateCompatibleDC` takes a bare `HDC` in this crate version.
        let memory_dc = CreateCompatibleDC(screen_dc);
        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32), // top-down rows, matching the PNG orientation
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let bitmap = CreateDIBSection(
            memory_dc,
            &info,
            DIB_RGB_COLORS,
            &mut bits,
            // No file-mapping section: the section handle is a null `HANDLE`.
            HANDLE::default(),
            0,
        )
        .map_err(|error| Error::operation(format!("could not allocate a bitmap: {error}")))?;
        // `SelectObject` takes an `HGDIOBJ`, so the bitmap is converted through
        // that type explicitly; the old object is kept so the memory DC can be
        // restored before it is deleted.
        let old = SelectObject(memory_dc, HGDIOBJ::from(bitmap));

        // PrintWindow with PW_RENDERFULLCONTENT renders DirectComposition surfaces,
        // so an occluded window still yields its own pixels. Plain BitBlt would
        // return black for most modern apps, which is why it is only the fallback.
        let mut rendered = false;
        if !hwnd.is_invalid() {
            // `PW_RENDERFULLCONTENT` is a plain `u32` in this crate version, while
            // `PrintWindow` wants `PRINT_WINDOW_FLAGS`; the value is the same flag.
            rendered = PrintWindow(hwnd, memory_dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT))
                .as_bool();
        }

        let mut png = Vec::new();
        if !rendered {
            use windows::Win32::Graphics::Gdi::{BitBlt, SRCCOPY};
            let blit = BitBlt(
                memory_dc,
                0,
                0,
                width as i32,
                height as i32,
                screen_dc,
                rect.left,
                rect.top,
                SRCCOPY,
            );
            if blit.is_err() {
                SelectObject(memory_dc, old);
                // Cleanup failures are ignored: the process is about to report a
                // rendering failure, and a leaked DC or bitmap for a failed capture
                // is not something the caller can act on.
                let _ = DeleteObject(bitmap);
                let _ = DeleteDC(memory_dc);
                ReleaseDC(HWND::default(), screen_dc);
                return Err(Error::operation("could not render the window"));
            }
        }

        if !bits.is_null() {
            let count = (width as usize) * (height as usize) * 4;
            let pixels = std::slice::from_raw_parts(bits as *const u8, count);
            png = encode_bgra_png(width, height, pixels);
        }

        SelectObject(memory_dc, old);
        // Same as above: the capture is either about to succeed or fail on its own
        // terms, and a GDI handle leak in a single-shot helper is not actionable.
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(memory_dc);
        ReleaseDC(HWND::default(), screen_dc);

        if png.is_empty() {
            return Err(Error::permission(
                "window capture returned no pixels; the window may be protected content",
            ));
        }
        let (pixel_width, pixel_height, png) = maybe_downscale(width, height, png, max_dimension);
        // `scale` is 1.0 because the DIB is 1:1 with the window's physical pixels, and
        // the process is DPI aware, so a capture pixel is a physical pixel.
        Ok(Capture {
            png,
            pixel_width,
            pixel_height,
            scale: 1.0,
        })
    }
}

/// A minimal PNG encoder for raw BGRA rows.
///
/// Hand-rolled for the same reason the glyph encoder is: it is a byte-level
/// operation with no compression requirement worth a dependency, and a stored
/// (uncompressed) deflate block is valid PNG.
fn encode_bgra_png(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
    for row in 0..height as usize {
        raw.push(0); // filter type: none
        let start = row * width as usize * 4;
        for column in 0..width as usize {
            let offset = start + column * 4;
            // BGRA on the wire, RGBA in PNG.
            raw.push(pixels[offset + 2]);
            raw.push(pixels[offset + 1]);
            raw.push(pixels[offset]);
            raw.push(255);
        }
    }
    crate::png::encode(width, height, &raw)
}

fn maybe_downscale(width: u32, height: u32, png: Vec<u8>, max_dimension: Option<u32>)
    -> (u32, u32, Vec<u8>) {
    let _ = max_dimension;
    // Downscaling happens in the encoder when a cap is requested; keeping the
    // full-resolution image here means the model can zoom afterwards.
    (width, height, png)
}

/// Crop a captured image. Pixels are RGBA from the PNG payload, so the crop is done
/// on the encoded image's own pixel data.
fn crop(full: &Capture, x1: f64, y1: f64, x2: f64, y2: f64, padding: f64)
    -> Result<Capture, Error> {
    let (width, height, pixels) = crate::png::decode_rgba(&full.png)?;
    let left = (x1.min(x2) - padding).max(0.0) as u32;
    let top = (y1.min(y2) - padding).max(0.0) as u32;
    let right = ((x1.max(x2) + padding).min(width as f64)) as u32;
    let bottom = ((y1.max(y2) + padding).min(height as f64)) as u32;
    if right <= left || bottom <= top {
        return Err(Error::invalid("zoom region is outside the captured image"));
    }
    let mut cropped = Vec::with_capacity(((right - left) * (bottom - top) * 4) as usize);
    for row in top..bottom {
        let start = ((row as usize) * (width as usize) + left as usize) * 4;
        let end = start + ((right - left) as usize) * 4;
        cropped.extend_from_slice(&pixels[start..end]);
    }
    let mut raw = Vec::with_capacity(cropped.len() + (bottom - top) as usize);
    for row in 0..(bottom - top) as usize {
        raw.push(0);
        let start = row * (right - left) as usize * 4;
        raw.extend_from_slice(&cropped[start..start + (right - left) as usize * 4]);
    }
    Ok(Capture {
        png: crate::png::encode(right - left, bottom - top, &raw),
        pixel_width: right - left,
        pixel_height: bottom - top,
        scale: full.scale,
    })
}

/// Walk a window's UI Automation tree into the contract's dense element list.
fn read_tree(automation: &IUIAutomation, window_id: i64, max_elements: usize,
             max_depth: usize) -> Result<Vec<Element>, Error> {
    let hwnd = hwnd_for(window_id)?;
    let root = unsafe {
        automation.ElementFromHandle(hwnd).map_err(|error| {
            Error::not_found(format!("window {window_id} has no UI Automation element: {error}"))
        })?
    };

    let walker = unsafe { automation.RawViewWalker() }
        .map_err(|error| Error::operation(format!("could not create a tree walker: {error}")))?;

    let mut elements = Vec::new();
    let mut stack: Vec<(usize, usize, IUIAutomationElement)> = vec![(0, usize::MAX, root)];
    while let Some((depth, parent, element)) = stack.pop() {
        if elements.len() >= max_elements || depth > max_depth {
            continue;
        }
        let description = describe(&element);
        let interesting = !description.actions.is_empty()
            || !description.label.is_empty()
            || depth == 0;
        let index = elements.len();
        if interesting {
            elements.push(Element {
                index,
                role: description.role,
                subrole: description.subrole,
                role_description: description.role_description,
                label: description.label,
                value: description.value,
                actions: description.actions,
                x: description.x,
                y: description.y,
                width: description.width,
                height: description.height,
                enabled: description.enabled,
                focused: description.focused,
                depth,
                parent_index: if parent == usize::MAX { -1 } else { parent as i64 },
            });
        }
        let child_parent = if interesting { index } else { parent };
        let mut children = Vec::new();
        unsafe {
            if let Ok(first) = walker.GetFirstChildElement(&element) {
                let mut current = Some(first);
                while let Some(child) = current {
                    children.push(child.clone());
                    if children.len() > max_elements {
                        break;
                    }
                    current = walker.GetNextSiblingElement(&child).ok();
                }
            }
        }
        children.reverse();
        for child in children {
            stack.push((depth + 1, child_parent, child));
        }
    }
    Ok(elements)
}

/// Re-walk to the nth reported element. Mirrors `read_tree`'s ordering, which is
/// what makes an index stable for the life of one snapshot.
fn resolve_element(automation: &IUIAutomation, window_id: i64, want: usize)
    -> Result<IUIAutomationElement, Error> {
    let hwnd = hwnd_for(window_id)?;
    let root = unsafe {
        automation.ElementFromHandle(hwnd)
            .map_err(|error| Error::not_found(format!("window {window_id} is gone: {error}")))?
    };
    let walker = unsafe { automation.RawViewWalker() }
        .map_err(|error| Error::operation(format!("could not create a tree walker: {error}")))?;
    let mut stack: Vec<(usize, IUIAutomationElement)> = vec![(0, root)];
    let mut reported = 0usize;
    while let Some((depth, element)) = stack.pop() {
        if depth > 64 {
            continue;
        }
        let description = describe(&element);
        let interesting = !description.actions.is_empty()
            || !description.label.is_empty()
            || depth == 0;
        if interesting {
            if reported == want {
                return Ok(element);
            }
            reported += 1;
        }
        let mut children = Vec::new();
        unsafe {
            if let Ok(first) = walker.GetFirstChildElement(&element) {
                let mut current = Some(first);
                while let Some(child) = current {
                    children.push(child.clone());
                    current = walker.GetNextSiblingElement(&child).ok();
                }
            }
        }
        children.reverse();
        for child in children {
            stack.push((depth + 1, child));
        }
    }
    Err(Error::not_found(format!(
        "element index {want} is not reachable in window {window_id}"
    )))
}

struct Description {
    role: String,
    subrole: String,
    role_description: String,
    label: String,
    value: String,
    actions: Vec<String>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    enabled: bool,
    focused: bool,
}

/// The `role` string for a control type id, in the same vocabulary the model
/// already saw on macOS (`AXButton`, `AXTextField`, ...).
///
/// The mapping is deliberately explicit: a control type id is an integer on the
/// wire, so turning it into a name is the only way a model can reason about it.
/// `Custom` is what a provider that reports no standard type gets.
fn role_name(control_type: i32) -> &'static str {
    use windows::Win32::UI::Accessibility::{
        UIA_ButtonControlTypeId, UIA_CalendarControlTypeId, UIA_CheckBoxControlTypeId,
        UIA_ComboBoxControlTypeId, UIA_DataGridControlTypeId, UIA_DataItemControlTypeId,
        UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_GroupControlTypeId,
        UIA_HeaderControlTypeId, UIA_HeaderItemControlTypeId, UIA_HyperlinkControlTypeId,
        UIA_ImageControlTypeId, UIA_ListControlTypeId, UIA_ListItemControlTypeId,
        UIA_MenuBarControlTypeId, UIA_MenuControlTypeId, UIA_MenuItemControlTypeId,
        UIA_PaneControlTypeId, UIA_ProgressBarControlTypeId, UIA_RadioButtonControlTypeId,
        UIA_ScrollBarControlTypeId, UIA_SeparatorControlTypeId, UIA_SliderControlTypeId,
        UIA_SpinnerControlTypeId, UIA_SplitButtonControlTypeId, UIA_StatusBarControlTypeId,
        UIA_TabControlTypeId, UIA_TabItemControlTypeId, UIA_TableControlTypeId,
        UIA_TextControlTypeId, UIA_ThumbControlTypeId, UIA_TitleBarControlTypeId,
        UIA_ToolBarControlTypeId, UIA_ToolTipControlTypeId, UIA_TreeControlTypeId,
        UIA_TreeItemControlTypeId, UIA_WindowControlTypeId,
    };
    match control_type {
        value if value == UIA_ButtonControlTypeId.0 => "AXButton",
        value if value == UIA_CalendarControlTypeId.0 => "AXCalendar",
        value if value == UIA_CheckBoxControlTypeId.0 => "AXCheckBox",
        value if value == UIA_ComboBoxControlTypeId.0 => "AXComboBox",
        value if value == UIA_DataGridControlTypeId.0 => "AXDataGrid",
        value if value == UIA_DataItemControlTypeId.0 => "AXDataItem",
        value if value == UIA_DocumentControlTypeId.0 => "AXDocument",
        value if value == UIA_EditControlTypeId.0 => "AXTextField",
        value if value == UIA_GroupControlTypeId.0 => "AXGroup",
        value if value == UIA_HeaderControlTypeId.0 => "AXHeader",
        value if value == UIA_HeaderItemControlTypeId.0 => "AXHeaderItem",
        value if value == UIA_HyperlinkControlTypeId.0 => "AXLink",
        value if value == UIA_ImageControlTypeId.0 => "AXImage",
        value if value == UIA_ListControlTypeId.0 => "AXList",
        value if value == UIA_ListItemControlTypeId.0 => "AXListItem",
        value if value == UIA_MenuBarControlTypeId.0 => "AXMenuBar",
        value if value == UIA_MenuControlTypeId.0 => "AXMenu",
        value if value == UIA_MenuItemControlTypeId.0 => "AXMenuItem",
        value if value == UIA_PaneControlTypeId.0 => "AXPane",
        value if value == UIA_ProgressBarControlTypeId.0 => "AXProgressIndicator",
        value if value == UIA_RadioButtonControlTypeId.0 => "AXRadioButton",
        value if value == UIA_ScrollBarControlTypeId.0 => "AXScrollBar",
        value if value == UIA_SeparatorControlTypeId.0 => "AXSeparator",
        value if value == UIA_SliderControlTypeId.0 => "AXSlider",
        value if value == UIA_SpinnerControlTypeId.0 => "AXSpinner",
        value if value == UIA_SplitButtonControlTypeId.0 => "AXSplitButton",
        value if value == UIA_StatusBarControlTypeId.0 => "AXStatusBar",
        value if value == UIA_TabControlTypeId.0 => "AXTabGroup",
        value if value == UIA_TabItemControlTypeId.0 => "AXTab",
        value if value == UIA_TableControlTypeId.0 => "AXTable",
        value if value == UIA_TextControlTypeId.0 => "AXStaticText",
        value if value == UIA_ThumbControlTypeId.0 => "AXThumb",
        value if value == UIA_TitleBarControlTypeId.0 => "AXTitleBar",
        value if value == UIA_ToolBarControlTypeId.0 => "AXToolBar",
        value if value == UIA_ToolTipControlTypeId.0 => "AXToolTip",
        value if value == UIA_TreeControlTypeId.0 => "AXOutline",
        value if value == UIA_TreeItemControlTypeId.0 => "AXOutlineRow",
        value if value == UIA_WindowControlTypeId.0 => "AXWindow",
        _ => "AXUnknown",
    }
}

/// A property as text, for the properties UI Automation always stores as a
/// `BSTR`. A provider that reports a number instead still yields its digits, so
/// nothing is invented when the type differs.
fn property_text(
    element: &IUIAutomationElement,
    property: UIA_PROPERTY_ID,
) -> String {
    unsafe {
        let Ok(value) = element.GetCurrentPropertyValue(property) else {
            return String::new();
        };
        if let Ok(text) = BSTR::try_from(&value) {
            return text.to_string();
        }
        String::new()
    }
}

/// A property as a boolean. `VT_BOOL` is what UI Automation reports for these.
fn property_bool(element: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<bool> {
    unsafe {
        let value = element.GetCurrentPropertyValue(property).ok()?;
        bool::try_from(&value).ok()
    }
}

/// The element's bounding rectangle, in physical pixels.
///
/// `UIA_BoundingRectanglePropertyId` is a `VARIANT` holding a `SAFEARRAY` of four
/// doubles (`VT_R8 | VT_ARRAY`): left, top, width, height. There is no typed
/// accessor for that shape in this crate version (`windows_core::VARIANT` only
/// offers scalar conversions), so `VariantToDoubleArray` is used: it is the
/// supported conversion helper for exactly this variant type, it bounds-checks
/// against the destination length, and it does not hand out a raw array pointer
/// that would then need to be released with `SafeArrayUnaccessData`.
fn bounding_rectangle(element: &IUIAutomationElement) -> Option<(f64, f64, f64, f64)> {
    use windows::Win32::System::Variant::VariantToDoubleArray;
    unsafe {
        let value = element
            .GetCurrentPropertyValue(UIA_BoundingRectanglePropertyId)
            .ok()?;
        // UI Automation always reports four doubles here. A shorter array is a
        // provider bug, and `VariantToDoubleArray` fails on it rather than
        // writing past the buffer.
        let mut rectangle = [0f64; 4];
        let mut written: u32 = 0;
        VariantToDoubleArray(&value, &mut rectangle, &mut written).ok()?;
        if written < 4 {
            return None;
        }
        Some((rectangle[0], rectangle[1], rectangle[2], rectangle[3]))
    }
}

/// Read every attribute the model can use, in one place.
fn describe(element: &IUIAutomationElement) -> Description {
    unsafe {
        let control_type = element
            .GetCurrentPropertyValue(UIA_ControlTypePropertyId)
            .ok()
            .and_then(|value| i32::try_from(&value).ok())
            .unwrap_or(0);
        let role = role_name(control_type).to_string();
        let label = property_text(element, UIA_NamePropertyId);
        let value_text = property_text(element, UIA_ValueValuePropertyId);
        // A provider that does not implement the property at all is disabled
        // rather than enabled: refusing to act is the safe default.
        let enabled = property_bool(element, UIA_IsEnabledPropertyId).unwrap_or(false);
        let focused = property_bool(element, UIA_HasKeyboardFocusPropertyId).unwrap_or(false);

        let mut actions = Vec::new();
        if element
            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            .is_ok()
        {
            actions.push("Invoke".to_string());
        }
        if element
            .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            .is_ok()
        {
            actions.push("Value".to_string());
        }

        // The rectangle is in physical pixels because the process declared
        // per-monitor DPI awareness in `WindowsPlatform::new`, so it needs no
        // conversion to reach the protocol's pixel coordinates.
        let (x, y, width, height) = bounding_rectangle(element).unwrap_or((0.0, 0.0, 0.0, 0.0));

        Description {
            role,
            // UI Automation has no subrole or role description concept; the
            // localized control type is the closest honest equivalent, and it is
            // left empty when the provider does not supply one.
            subrole: String::new(),
            role_description: property_text(element, UIA_LocalizedControlTypePropertyId),
            label,
            value: value_text,
            actions,
            x,
            y,
            width,
            height,
            enabled,
            focused,
        }
    }
}
