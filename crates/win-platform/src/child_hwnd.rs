#[cfg(not(windows))]
use crate::PlatformError;

impl FullScreenInput {
    /// A key pressed with no modifiers.
    #[must_use]
    pub const fn plain_key(vk: u16) -> Self {
        Self::Key {
            vk,
            ctrl: false,
            shift: false,
            alt: false,
        }
    }
}

/// Non-client space around a window's client area, in physical pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameInsets {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// The window rect `(x, y, width, height)` whose client area is `client_h` tall and spans the
/// monitor `(left, top, right, bottom)` flush with its bottom edge, given the window's insets.
#[must_use]
pub fn bottom_docked_window_rect(
    (left, _top, right, bottom): (i32, i32, i32, i32),
    client_h: i32,
    insets: FrameInsets,
) -> (i32, i32, i32, i32) {
    let client_top = bottom - client_h;
    (
        left - insets.left,
        client_top - insets.top,
        (right - left) + insets.left + insets.right,
        client_h + insets.top + insets.bottom,
    )
}

/// A length in logical pixels at `dpi`, rounded to physical pixels.
#[must_use]
pub fn physical_px(logical: f32, dpi: u32) -> i32 {
    (logical * dpi.max(96) as f32 / 96.0).round() as i32
}

/// Whether a point at screen `y` lies in the click-through band: above the bottom `strip_px` of
/// a client area ending at `client_bottom`. Docking uses the same client bottom.
#[must_use]
pub fn in_click_through_band(y: i32, client_bottom: i32, strip_px: i32) -> bool {
    y < client_bottom - strip_px
}

/// The rect to move a window to so its client is docked, or `None` when it already is.
#[must_use]
pub fn redock_rect(
    current: (i32, i32, i32, i32),
    monitor: (i32, i32, i32, i32),
    client_h: i32,
    insets: FrameInsets,
) -> Option<(i32, i32, i32, i32)> {
    let docked = bottom_docked_window_rect(monitor, client_h, insets);
    (docked != current).then_some(docked)
}

/// Input the full screen video popup received. The app polls these, since the popup is a
/// native window outside GPUI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FullScreenInput {
    /// A Win32 virtual-key code and the modifiers held with it.
    Key {
        vk: u16,
        ctrl: bool,
        shift: bool,
        alt: bool,
    },
    /// The pointer moved over the video, stamped when the popup received it so a stale move
    /// drained late cannot undo something newer.
    MouseMoved(std::time::Instant),
    Clicked,
    DoubleClicked,
    CloseRequested,
}

/// How far the pointer may drift, in logical pixels on either axis, before the hidden cursor and
/// player bar come back.
#[cfg(any(windows, test))]
const REVEAL_DISTANCE: f32 = 2.0;

/// Tells real pointer movement from the moves Windows sends when a window appears or disappears
/// under a still pointer, and from jitter while the cursor is hidden. Screen positions, in
/// physical pixels, so the popup and the player bar share one view of the pointer.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, Default)]
struct PointerTracker {
    last: Option<(i32, i32)>,
    /// Where the pointer was when the cursor was hidden, and how far it may drift from there.
    hidden: Option<((i32, i32), i32)>,
}

#[cfg(any(windows, test))]
impl PointerTracker {
    fn is_hidden(&self) -> bool {
        self.hidden.is_some()
    }

    fn hide(&mut self, at: Option<(i32, i32)>, reveal_px: i32) {
        self.last = at.or(self.last);
        self.hidden = Some((self.last.unwrap_or_default(), reveal_px));
    }

    fn show(&mut self, at: Option<(i32, i32)>) {
        self.last = at.or(self.last);
        self.hidden = None;
    }

    /// Records a move to `at` and returns whether it counts. While hidden, only a move past the
    /// reveal distance does, and it ends the hiding.
    fn moved(&mut self, at: (i32, i32)) -> bool {
        let previous = self.last.replace(at);
        if let Some(((x, y), reveal_px)) = self.hidden {
            if (at.0 - x).abs().max((at.1 - y).abs()) <= reveal_px {
                return false;
            }
            self.hidden = None;
            return true;
        }
        previous != Some(at)
    }
}

#[cfg(windows)]
mod win_impl {
    use std::cell::{Cell, RefCell};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Once;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWMNCRP_DISABLED, DWMWA_NCRENDERING_POLICY, DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        BLACK_BRUSH, ClientToScreen, GetMonitorInfoW, GetStockObject, HBRUSH,
        MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, SetFocus, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT,
    };
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, GW_OWNER, GWLP_HWNDPARENT,
        GetClientRect, GetCursorPos, GetForegroundWindow, GetWindow, GetWindowRect, HTCLIENT,
        HTTRANSPARENT, HWND_NOTOPMOST, IDC_ARROW, IsWindow, LoadCursorW, RegisterClassW,
        SPI_GETCLIENTAREAANIMATION, SW_HIDE, SW_SHOW, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetCursor,
        SetForegroundWindow, SetParent, SetWindowLongPtrW, SetWindowPos, ShowWindow,
        SystemParametersInfoW, WINDOW_EX_STYLE, WM_CLOSE, WM_DPICHANGED, WM_KEYDOWN,
        WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_MOUSEMOVE, WM_NCDESTROY, WM_NCHITTEST, WM_SETCURSOR,
        WM_SYSKEYDOWN, WM_WINDOWPOSCHANGED, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
        WS_DISABLED, WS_POPUP, WS_VISIBLE, WindowFromPoint,
    };
    use windows::core::{BOOL, PCWSTR};

    use super::{FullScreenInput, PointerTracker};
    use crate::PlatformError;

    thread_local! {
        // The popup lives on the UI thread, so its window procedure and the app share this queue.
        static POPUP_INPUT: RefCell<Vec<FullScreenInput>> = const { RefCell::new(Vec::new()) };
        // Fed by the popup and the player bar, which take turns under the pointer.
        static POINTER: Cell<PointerTracker> = const {
            Cell::new(PointerTracker {
                last: None,
                hidden: None,
            })
        };
    }

    fn with_pointer<R>(f: impl FnOnce(&mut PointerTracker) -> R) -> R {
        let mut pointer = POINTER.get();
        let result = f(&mut pointer);
        POINTER.set(pointer);
        result
    }

    /// The pointer's screen position now, or the last one a mouse message reported if Windows
    /// refuses to say, as it does while another desktop such as a UAC prompt has the input.
    fn pointer_position() -> Option<POINT> {
        let mut at = POINT::default();
        // SAFETY: Reads the cursor position into a live local.
        match unsafe { GetCursorPos(&mut at) } {
            Ok(()) => Some(at),
            Err(_) => with_pointer(|p| p.last).map(|(x, y)| POINT { x, y }),
        }
    }

    /// The screen position a client mouse message reports.
    fn message_position(hwnd: HWND, lparam: LPARAM) -> (i32, i32) {
        let mut at = POINT {
            x: i32::from(lparam.0 as i16),
            y: i32::from((lparam.0 >> 16) as i16),
        };
        // SAFETY: Converts a point with a live window's origin.
        unsafe {
            let _ = ClientToScreen(hwnd, &mut at);
        }
        (at.x, at.y)
    }

    /// Draws the cursor the popup wants: an arrow, or none while hidden. `SetCursor` only
    /// changes what is drawn until another window sets its own, so nothing outlives the popup.
    fn apply_popup_cursor() {
        // SAFETY: Loads a shared system cursor, which is never freed, and sets it.
        unsafe {
            let cursor = if with_pointer(|p| p.is_hidden()) {
                None
            } else {
                LoadCursorW(None, IDC_ARROW).ok()
            };
            SetCursor(cursor);
        }
    }

    /// Updates the cursor without waiting for a mouse move, if the pointer is over the popup.
    fn refresh_popup_cursor(popup: HWND) {
        // SAFETY: Hit-tests a screen point.
        if pointer_position().is_some_and(|at| unsafe { WindowFromPoint(at) } == popup) {
            apply_popup_cursor();
        }
    }

    /// Whether Windows is set to animate controls and elements inside windows.
    #[must_use]
    pub fn animations_enabled() -> bool {
        let mut enabled = BOOL(1);
        // SAFETY: Reads one BOOL setting into a live local.
        let read = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some(std::ptr::from_mut(&mut enabled).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        read.is_err() || enabled.as_bool()
    }

    static REGISTER_CLASS: Once = Once::new();
    static REGISTER_POPUP_CLASS: Once = Once::new();
    const CLASS_NAME: &str = "ShearChildVideoHost";
    const POPUP_CLASS_NAME: &str = "ShearFullScreenVideo";

    unsafe extern "system" fn host_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: Delegates standard window messages to DefWindowProcW.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    unsafe extern "system" fn popup_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let held = |vk: VIRTUAL_KEY| {
            // SAFETY: Reads the calling thread's keyboard state.
            unsafe { GetKeyState(i32::from(vk.0)) < 0 }
        };
        // Without this the popup would keep whatever cursor the last window left, such as the
        // hidden one GPUI leaves after a typed F.
        if msg == WM_SETCURSOR && (lparam.0 & 0xFFFF) as u32 == HTCLIENT {
            apply_popup_cursor();
            return LRESULT(1);
        }
        let input = match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(FullScreenInput::Key {
                vk: wparam.0 as u16,
                ctrl: held(VK_CONTROL),
                shift: held(VK_SHIFT),
                // Bit 29 of lParam is the context code: set when Alt is down.
                alt: (lparam.0 >> 29) & 1 == 1 || held(VK_MENU),
            }),
            WM_MOUSEMOVE => {
                let at = message_position(hwnd, lparam);
                if !with_pointer(|p| p.moved(at)) {
                    return LRESULT(0);
                }
                // This move's `WM_SETCURSOR` came first, while the cursor was still hidden.
                apply_popup_cursor();
                Some(FullScreenInput::MouseMoved(std::time::Instant::now()))
            }
            WM_LBUTTONDOWN => Some(FullScreenInput::Clicked),
            WM_LBUTTONDBLCLK => Some(FullScreenInput::DoubleClicked),
            WM_CLOSE => Some(FullScreenInput::CloseRequested),
            _ => None,
        };
        match input {
            // System keys still reach the default procedure, so Alt+F4 closes as before.
            Some(input) if msg == WM_SYSKEYDOWN => {
                POPUP_INPUT.with_borrow_mut(|queue| queue.push(input));
                // SAFETY: Delegates the system key to DefWindowProcW.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            Some(input) => {
                POPUP_INPUT.with_borrow_mut(|queue| {
                    // Consecutive moves collapse into the newest one.
                    if let (
                        Some(FullScreenInput::MouseMoved(last)),
                        FullScreenInput::MouseMoved(at),
                    ) = (queue.last_mut(), input)
                    {
                        *last = at;
                    } else {
                        queue.push(input);
                    }
                });
                LRESULT(0)
            }
            // SAFETY: Delegates standard window messages to DefWindowProcW.
            None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn wide_str(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Creates the full screen popup over `rect`, not shown yet.
    fn create_popup(owner: Option<HWND>, rect: RECT) -> Result<HWND, PlatformError> {
        let RECT {
            left,
            top,
            right,
            bottom,
        } = rect;
        let class_w = wide_str(POPUP_CLASS_NAME);
        // SAFETY: NULL module handle retrieves the current executable HINSTANCE.
        let hinst = unsafe { GetModuleHandleW(None) }
            .map_err(|e| PlatformError::Win32(format!("GetModuleHandleW: {e}")))?;
        REGISTER_POPUP_CLASS.call_once(|| {
            // SAFETY: Registers the black full screen popup class once per process.
            unsafe {
                let wc = WNDCLASSW {
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(popup_wnd_proc),
                    hInstance: hinst.into(),
                    hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                    lpszClassName: PCWSTR(class_w.as_ptr()),
                    ..Default::default()
                };
                RegisterClassW(&wc);
            }
        });
        let title = wide_str("Shear");
        // SAFETY: Creates a popup owned by the app window so it shares its taskbar entry.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_w.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_POPUP | WS_CLIPCHILDREN,
                left,
                top,
                right - left,
                bottom - top,
                owner,
                None,
                Some(hinst.into()),
                None,
            )
        }
        .map_err(|e| PlatformError::Win32(format!("CreateWindowExW(popup): {e}")))
    }

    /// Borderless Win32 child HWND hosting `libmpv` D3D11 (`vo=gpu-next`, `--wid`) over a GPUI window.
    ///
    /// Full screen reparents this HWND into a monitor-sized popup, so mpv keeps its window,
    /// swapchain, and playback state while the GPUI window keeps its own size and layout.
    pub struct ChildVideoHost {
        hwnd: HWND,
        parent: HWND,
        popup: Cell<Option<HWND>>,
    }

    impl ChildVideoHost {
        pub fn create(
            parent_hwnd_raw: isize,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
        ) -> Result<Self, PlatformError> {
            let class_w = wide_str(CLASS_NAME);
            // SAFETY: NULL module handle retrieves the current executable HINSTANCE.
            let hinst = unsafe { GetModuleHandleW(None) }
                .map_err(|e| PlatformError::Win32(format!("GetModuleHandleW: {e}")))?;

            REGISTER_CLASS.call_once(|| {
                // SAFETY: Registers a standard Win32 window class with black brush once per process.
                unsafe {
                    let brush = HBRUSH(GetStockObject(BLACK_BRUSH).0);
                    let wc = WNDCLASSW {
                        lpfnWndProc: Some(host_wnd_proc),
                        hInstance: hinst.into(),
                        hbrBackground: brush,
                        lpszClassName: PCWSTR(class_w.as_ptr()),
                        ..Default::default()
                    };
                    RegisterClassW(&wc);
                }
            });

            let parent = HWND(parent_hwnd_raw as *mut _);
            // `WS_DISABLED` routes all mouse, wheel, and OLE drop events directly to the parent
            // GPUI window while `libmpv` (`vo=gpu-next`) still presents D3D11/DirectComposition
            // frames into this visible child HWND at full framerate.
            let style = WS_CHILD | WS_VISIBLE | WS_DISABLED | WS_CLIPSIBLINGS | WS_CLIPCHILDREN;
            // SAFETY: Creates a child HWND owned by `parent` with exact initial physical coordinates.
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    PCWSTR(class_w.as_ptr()),
                    PCWSTR::null(),
                    style,
                    x,
                    y,
                    width.max(1),
                    height.max(1),
                    Some(parent),
                    None,
                    Some(hinst.into()),
                    None,
                )
            }
            .map_err(|e| PlatformError::Win32(format!("CreateWindowExW(child): {e}")))?;

            Ok(Self {
                hwnd,
                parent,
                popup: Cell::new(None),
            })
        }

        #[must_use]
        pub fn is_full_screen(&self) -> bool {
            self.popup.get().is_some()
        }

        /// Moves the video into a borderless popup covering the monitor the app window is on.
        pub fn enter_full_screen(&self) -> Result<(), PlatformError> {
            if self.is_full_screen() {
                return Ok(());
            }
            // SAFETY: Queries the monitor nearest our live parent window.
            let rc = unsafe {
                let monitor = MonitorFromWindow(self.parent, MONITOR_DEFAULTTONEAREST);
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                    return Err(PlatformError::Win32("GetMonitorInfoW failed".to_owned()));
                }
                info.rcMonitor
            };
            let RECT {
                left,
                top,
                right,
                bottom,
            } = rc;
            let popup = create_popup(Some(self.parent), rc)?;
            POPUP_INPUT.with_borrow_mut(Vec::clear);
            // SAFETY: Reparents our live child into the popup. It stays disabled, so mouse input
            // reaches the popup, and the popup takes the keyboard. A failed reparent leaves the
            // child in the stage, so only the empty popup needs undoing.
            unsafe {
                if SetParent(self.hwnd, Some(popup)).is_err() {
                    let _ = DestroyWindow(popup);
                    return Err(PlatformError::Win32("SetParent(popup) failed".to_owned()));
                }
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    right - left,
                    bottom - top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let _ = ShowWindow(popup, SW_SHOW);
                let _ = SetForegroundWindow(popup);
                let _ = SetFocus(Some(popup));
            }
            self.popup.set(Some(popup));
            self.show_cursor();
            Ok(())
        }

        /// Returns the video to the app window. The caller lays it out in the stage again.
        /// On failure the video stays visible in the popup, still full screen.
        pub fn exit_full_screen(&self) -> Result<(), PlatformError> {
            self.show_cursor();
            let Some(popup) = self.popup.take() else {
                return Ok(());
            };
            // SAFETY: Returns our live child to its parent before the popup goes, so destroying
            // the popup never destroys the video HWND with it.
            unsafe {
                if SetParent(self.hwnd, Some(self.parent)).is_err() {
                    // The popup must not take the child down, so it stays until Drop.
                    self.popup.set(Some(popup));
                    return Err(PlatformError::Win32(
                        "SetParent(app window) failed".to_owned(),
                    ));
                }
                let _ = DestroyWindow(popup);
                let _ = SetForegroundWindow(self.parent);
            }
            POPUP_INPUT.with_borrow_mut(Vec::clear);
            Ok(())
        }

        /// Keeps a separate overlay window (the player bar) above the popup without making it
        /// topmost, so it follows the popup through Alt+Tab and minimize.
        pub fn own_overlay(&self, overlay_raw: isize) {
            let Some(popup) = self.popup.get() else {
                return;
            };
            let overlay = HWND(overlay_raw as *mut _);
            // SAFETY: `IsWindow` only checks whether the handle still names a window.
            if !unsafe { IsWindow(Some(overlay)) }.as_bool() {
                return;
            }
            // SAFETY: Sets the owner of a live top-level window, drops its topmost flag, and turns
            // off DWM's frame drawing, which would otherwise draw a line across a transparent edge.
            unsafe {
                let no_frame = DWMNCRP_DISABLED;
                let _ = DwmSetWindowAttribute(
                    overlay,
                    DWMWA_NCRENDERING_POLICY,
                    std::ptr::from_ref(&no_frame).cast(),
                    std::mem::size_of_val(&no_frame) as u32,
                );
                SetWindowLongPtrW(overlay, GWLP_HWNDPARENT, popup.0 as isize);
                let _ = SetWindowPos(
                    overlay,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            dock_to_bottom(overlay, popup);
        }

        /// Shows or hides the overlay without activating it. Hiding it while it has the keyboard
        /// hands the keyboard back to the popup, so shortcuts keep working.
        pub fn show_overlay(&self, overlay_raw: isize, visible: bool) {
            let Some(popup) = self.popup.get() else {
                return;
            };
            let overlay = HWND(overlay_raw as *mut _);
            // SAFETY: `IsWindow` only checks whether the handle still names a window.
            if !unsafe { IsWindow(Some(overlay)) }.as_bool() {
                return;
            }
            // SAFETY: Toggles a live top-level window and refocuses our live popup.
            unsafe {
                let had_keyboard = GetForegroundWindow() == overlay;
                let _ = ShowWindow(overlay, if visible { SW_SHOWNA } else { SW_HIDE });
                if !visible && had_keyboard {
                    let _ = SetForegroundWindow(popup);
                    let _ = SetFocus(Some(popup));
                }
            }
        }

        /// Hides the cursor over the full screen video until the pointer really moves.
        pub fn hide_cursor(&self) {
            let Some(popup) = self.popup.get() else {
                return;
            };
            // SAFETY: Reads our live popup's DPI.
            let reveal_px =
                super::physical_px(super::REVEAL_DISTANCE, unsafe { GetDpiForWindow(popup) });
            with_pointer(|p| p.hide(pointer_position().map(|at| (at.x, at.y)), reveal_px));
            refresh_popup_cursor(popup);
        }

        /// Shows the arrow over the full screen video.
        pub fn show_cursor(&self) {
            with_pointer(|p| p.show(pointer_position().map(|at| (at.x, at.y))));
            if let Some(popup) = self.popup.get() {
                refresh_popup_cursor(popup);
            }
        }

        /// Takes the input the full screen popup received since the last call.
        #[must_use]
        pub fn drain_full_screen_input(&self) -> Vec<FullScreenInput> {
            POPUP_INPUT.with_borrow_mut(std::mem::take)
        }

        #[must_use]
        pub fn hwnd_raw(&self) -> isize {
            self.hwnd.0 as isize
        }

        pub fn set_bounds(&self, x: i32, y: i32, width: i32, height: i32) {
            // SAFETY: Repositions our live child HWND without stealing keyboard focus.
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    x,
                    y,
                    width.max(1),
                    height.max(1),
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }

        pub fn set_visible(&self, visible: bool) {
            // SAFETY: Toggles child HWND visibility without activating it.
            unsafe {
                let _ = ShowWindow(self.hwnd, if visible { SW_SHOWNA } else { SW_HIDE });
            }
        }
    }

    impl Drop for ChildVideoHost {
        fn drop(&mut self) {
            let _ = self.exit_full_screen();
            if !self.hwnd.0.is_null() {
                // SAFETY: Destroys our owned child HWND on shutdown.
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
            if let Some(popup) = self.popup.take() {
                // SAFETY: Destroys the popup a failed reparent left behind, now that it is empty.
                unsafe {
                    let _ = DestroyWindow(popup);
                }
            }
        }
    }

    /// Places `overlay` so its client area spans the bottom of the monitor `popup` covers, in
    /// physical pixels. GPUI positions windows in logical pixels and adds frame insets, which can
    /// leave the client a few pixels off the monitor's bottom edge at fractional scales.
    /// The window's outer rect and its client area's screen rect, the one model docking, hit
    /// testing and the fallback size all use.
    fn window_and_client(hwnd: HWND) -> Option<(RECT, RECT)> {
        let mut window = RECT::default();
        let mut client = RECT::default();
        let mut origin = POINT::default();
        // SAFETY: Reads the rects of a live window.
        unsafe {
            if GetWindowRect(hwnd, &mut window).is_err()
                || GetClientRect(hwnd, &mut client).is_err()
                || !ClientToScreen(hwnd, &mut origin).as_bool()
            {
                return None;
            }
        }
        Some((
            window,
            RECT {
                left: origin.x,
                top: origin.y,
                right: origin.x + client.right,
                bottom: origin.y + client.bottom,
            },
        ))
    }

    fn insets_of(window: RECT, client: RECT) -> super::FrameInsets {
        super::FrameInsets {
            left: client.left - window.left,
            top: client.top - window.top,
            right: window.right - client.right,
            bottom: window.bottom - client.bottom,
        }
    }

    /// Docks `overlay` so its client area, `client_h` tall (or its current height), spans the
    /// bottom of the monitor `popup` covers. Moves it only when it is not already there.
    fn dock_to_bottom_with(overlay: HWND, popup: HWND, client_h: Option<i32>) {
        let mut monitor = RECT::default();
        // SAFETY: Reads a live window's rect.
        if unsafe { GetWindowRect(popup, &mut monitor) }.is_err() {
            return;
        }
        let Some((window, client)) = window_and_client(overlay) else {
            return;
        };
        let current = (
            window.left,
            window.top,
            window.right - window.left,
            window.bottom - window.top,
        );
        if let Some((x, y, w, h)) = super::redock_rect(
            current,
            (monitor.left, monitor.top, monitor.right, monitor.bottom),
            client_h.unwrap_or(client.bottom - client.top),
            insets_of(window, client),
        ) {
            // SAFETY: Moves a live window owned by this thread.
            unsafe {
                let _ = SetWindowPos(overlay, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }

    fn dock_to_bottom(overlay: HWND, popup: HWND) {
        dock_to_bottom_with(overlay, popup, None);
    }

    const PASS_THROUGH_ID: usize = 1;

    unsafe extern "system" fn pass_through_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        strip_logical_px: usize,
    ) -> LRESULT {
        match msg {
            WM_NCDESTROY => {
                // SAFETY: Removes our subclass from the window being destroyed.
                unsafe {
                    let _ = RemoveWindowSubclass(hwnd, Some(pass_through_proc), PASS_THROUGH_ID);
                }
            }
            WM_NCHITTEST => {
                // SAFETY: Reads the live window's DPI for the hit test.
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                let y = i32::from((lparam.0 >> 16) as i16);
                if let Some((_, client)) = window_and_client(hwnd)
                    && super::in_click_through_band(
                        y,
                        client.bottom,
                        super::physical_px(strip_logical_px as f32, dpi),
                    )
                {
                    return LRESULT(HTTRANSPARENT as isize);
                }
            }
            // While the bar fades out, jitter over it must not bring it back.
            WM_MOUSEMOVE => {
                let at = message_position(hwnd, lparam);
                if !with_pointer(|p| p.moved(at) || !p.is_hidden()) {
                    return LRESULT(0);
                }
            }
            // A DPI change or any resize (GPUI re-laying out the band, say) moves the window
            // in logical pixels; dock it back to the monitor's bottom edge afterwards.
            WM_DPICHANGED | WM_WINDOWPOSCHANGED => {
                // SAFETY: Lets GPUI handle the message first.
                let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
                // SAFETY: Reads the owner of a live window: the full screen popup.
                if let Ok(popup) = unsafe { GetWindow(hwnd, GW_OWNER) } {
                    dock_to_bottom(hwnd, popup);
                }
                return result;
            }
            _ => {}
        }
        // SAFETY: Hands every other message to the window's own procedure.
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    /// Whether the cursor is over the bottom `strip_logical_px` of `overlay_raw` right now. The
    /// overlay cannot rely on hearing the pointer leave through its click-through band.
    #[must_use]
    pub fn cursor_over_bottom_strip(overlay_raw: isize, strip_logical_px: f32) -> bool {
        let overlay = HWND(overlay_raw as *mut _);
        let mut pt = POINT::default();
        // SAFETY: Reads the cursor position and a live window's DPI.
        let (ok, dpi) = unsafe {
            (
                IsWindow(Some(overlay)).as_bool() && GetCursorPos(&mut pt).is_ok(),
                GetDpiForWindow(overlay),
            )
        };
        let Some((_, client)) = window_and_client(overlay).filter(|_| ok) else {
            return false;
        };
        pt.x >= client.left
            && pt.x < client.right
            && pt.y < client.bottom
            && !super::in_click_through_band(
                pt.y,
                client.bottom,
                super::physical_px(strip_logical_px, dpi),
            )
    }

    /// Lets mouse input above the bottom `strip_logical_px` of `overlay_raw` fall through to the
    /// window below it on the same thread, so a transparent band never takes clicks.
    ///
    /// Returns false if the band could not be made click-through. The overlay is then shrunk to
    /// the strip itself, so the band never swallows clicks meant for the video.
    pub fn pass_mouse_through_above(overlay_raw: isize, strip_logical_px: f32) -> bool {
        let overlay = HWND(overlay_raw as *mut _);
        // SAFETY: Subclasses a live window owned by this thread; the subclass removes itself on
        // WM_NCDESTROY.
        unsafe {
            if !IsWindow(Some(overlay)).as_bool() {
                return false;
            }
            let subclassed = SetWindowSubclass(
                overlay,
                Some(pass_through_proc),
                PASS_THROUGH_ID,
                strip_logical_px.max(0.0) as usize,
            )
            .as_bool();
            if !subclassed && let Ok(popup) = GetWindow(overlay, GW_OWNER) {
                // The client area shrinks to the strip itself, still docked to the bottom.
                let strip_px = super::physical_px(strip_logical_px, GetDpiForWindow(overlay));
                dock_to_bottom_with(overlay, popup, Some(strip_px));
            }
            subclassed
        }
    }

    #[must_use]
    pub fn window_dpi_scale(hwnd_raw: isize) -> f32 {
        let hwnd = HWND(hwnd_raw as *mut _);
        // SAFETY: `GetDpiForWindow` safely queries DPI for a live HWND.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    }

    #[cfg(test)]
    mod tests {
        use windows::Win32::UI::WindowsAndMessaging::{GetCursor, HCURSOR, IDC_HAND, SendMessageW};

        use super::*;

        fn popup() -> HWND {
            let rect = RECT {
                left: 0,
                top: 0,
                right: 800,
                bottom: 600,
            };
            create_popup(None, rect).expect("the popup is created, never shown")
        }

        fn arrow() -> HCURSOR {
            // SAFETY: Loads a shared system cursor.
            unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap()
        }

        fn cursor() -> HCURSOR {
            // SAFETY: Reads this thread's cursor.
            unsafe { GetCursor() }
        }

        /// What Windows sends for one mouse move, in its order.
        fn move_over(popup: HWND, x: i32, y: i32) {
            let set_cursor = LPARAM((HTCLIENT | (WM_MOUSEMOVE << 16)) as isize);
            let at = LPARAM(((y << 16) | (x & 0xFFFF)) as isize);
            // SAFETY: Sends messages to a live window on this thread.
            unsafe {
                SendMessageW(
                    popup,
                    WM_SETCURSOR,
                    Some(WPARAM(popup.0 as usize)),
                    Some(set_cursor),
                );
                SendMessageW(popup, WM_MOUSEMOVE, None, Some(at));
            }
        }

        fn moves() -> usize {
            POPUP_INPUT.with_borrow_mut(std::mem::take).len()
        }

        #[test]
        fn a_move_over_the_video_replaces_the_cursor_another_window_left() {
            let popup = popup();
            // SAFETY: Sets this thread's cursor, as GPUI does after a typed key or over a button.
            let hand = unsafe { LoadCursorW(None, IDC_HAND) }.unwrap();
            for (step, left_behind) in [None, Some(hand)].into_iter().enumerate() {
                // SAFETY: As above.
                unsafe { SetCursor(left_behind) };
                assert_ne!(cursor(), arrow());
                move_over(popup, 100 + step as i32, 100);
                assert_eq!(cursor(), arrow(), "over a leftover {left_behind:?}");
            }
            // SAFETY: Destroys the window this test made.
            unsafe { DestroyWindow(popup) }.unwrap();
        }

        #[test]
        fn a_hidden_cursor_returns_with_the_first_real_move() {
            let popup = popup();
            move_over(popup, 100, 100);
            assert_eq!(moves(), 1);
            with_pointer(|p| p.hide(None, 2));

            for (x, y) in [(100, 100), (102, 98)] {
                move_over(popup, x, y);
                assert!(cursor().is_invalid(), "jitter to {x},{y} keeps it hidden");
                assert_eq!(moves(), 0, "and is no activity");
            }
            move_over(popup, 103, 98);
            assert_eq!(cursor(), arrow(), "slow movement adds up");
            assert_eq!(moves(), 1);
            // SAFETY: Destroys the window this test made.
            unsafe { DestroyWindow(popup) }.unwrap();
        }
    }
}

#[cfg(windows)]
pub use win_impl::{
    ChildVideoHost, animations_enabled, cursor_over_bottom_strip, pass_mouse_through_above,
    window_dpi_scale,
};

#[cfg(not(windows))]
pub fn pass_mouse_through_above(_: isize, _: f32) -> bool {
    false
}
#[cfg(not(windows))]
#[must_use]
pub fn animations_enabled() -> bool {
    true
}
#[cfg(not(windows))]
#[must_use]
pub fn cursor_over_bottom_strip(_: isize, _: f32) -> bool {
    false
}
#[cfg(not(windows))]
pub struct ChildVideoHost;
#[cfg(not(windows))]
impl ChildVideoHost {
    pub fn create(_: isize, _: i32, _: i32, _: i32, _: i32) -> Result<Self, PlatformError> {
        Err(PlatformError::Win32("Windows only".to_owned()))
    }
    pub fn hwnd_raw(&self) -> isize {
        0
    }
    pub fn set_bounds(&self, _: i32, _: i32, _: i32, _: i32) {}
    pub fn set_visible(&self, _: bool) {}
    #[must_use]
    pub fn is_full_screen(&self) -> bool {
        false
    }
    pub fn enter_full_screen(&self) -> Result<(), PlatformError> {
        Err(PlatformError::Win32("Windows only".to_owned()))
    }
    pub fn exit_full_screen(&self) -> Result<(), PlatformError> {
        Ok(())
    }
    pub fn own_overlay(&self, _: isize) {}
    pub fn show_overlay(&self, _: isize, _: bool) {}
    pub fn hide_cursor(&self) {}
    pub fn show_cursor(&self) {}
    #[must_use]
    pub fn drain_full_screen_input(&self) -> Vec<FullScreenInput> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FrameInsets, PointerTracker, REVEAL_DISTANCE, bottom_docked_window_rect,
        in_click_through_band, physical_px, redock_rect,
    };

    #[test]
    fn only_movement_away_from_the_hide_point_counts_while_hidden() {
        let mut pointer = PointerTracker::default();
        assert!(pointer.moved((500, 1400)), "the first position is a move");
        assert!(
            !pointer.moved((500, 1400)),
            "a repeat is Windows, not a hand"
        );
        assert!(pointer.moved((501, 1400)), "while visible one pixel counts");

        // The pointer rested somewhere else, such as over the bar, when both hid. Windows then
        // tells the popup about that position, which it never saw before.
        pointer.hide(Some((900, 1430)), 2);
        assert!(!pointer.moved((900, 1430)));
        for at in [(901, 1430), (902, 1428), (898, 1432)] {
            assert!(!pointer.moved(at), "{at:?} is within the reveal distance");
        }
        assert!(pointer.is_hidden());
        assert!(pointer.moved((903, 1430)), "3 px from where it hid");
        assert!(!pointer.is_hidden());

        // Shown again without a move, as pausing does.
        pointer.hide(Some((10, 10)), 2);
        pointer.show(Some((10, 10)));
        assert!(!pointer.moved((10, 10)));
        assert!(pointer.moved((11, 10)));
    }

    #[test]
    fn the_reveal_distance_grows_with_the_display_scale() {
        let px = |dpi| physical_px(REVEAL_DISTANCE, dpi);
        assert_eq!([px(96), px(144), px(192)], [2, 3, 4]);
    }

    #[test]
    fn the_bar_client_area_is_flush_with_the_monitor_bottom_at_common_scales() {
        let monitors = [(0, 0, 1920, 1080), (0, 0, 2560, 1440), (-1920, 0, 0, 1080)];
        // GPUI's PopUp frame: 9px invisible borders on the sides and bottom, none on top.
        let insets = FrameInsets {
            left: 9,
            top: 0,
            right: 9,
            bottom: 9,
        };
        for monitor in monitors {
            for scale in [1.0_f32, 1.25, 1.5] {
                let client_h = (324.3_f32 * scale).round() as i32;
                let (x, y, w, h) = bottom_docked_window_rect(monitor, client_h, insets);
                let client = (
                    x + insets.left,
                    y + insets.top,
                    x + w - insets.right,
                    y + h - insets.bottom,
                );
                assert_eq!(
                    client.3, monitor.3,
                    "client bottom at {scale}x on {monitor:?}"
                );
                assert_eq!((client.0, client.2), (monitor.0, monitor.2), "full width");
                assert_eq!(client.3 - client.1, client_h, "height kept");
            }
        }
    }

    #[test]
    fn the_click_through_band_ends_where_the_docked_bar_begins() {
        let monitor = (0, 0, 2560, 1440);
        let insets = FrameInsets {
            left: 9,
            top: 0,
            right: 9,
            bottom: 9,
        };
        for dpi in [96, 120, 144] {
            let strip = physical_px(118.0, dpi);
            let client_h = strip + physical_px(248.0, dpi);
            let (_, y, _, h) = bottom_docked_window_rect(monitor, client_h, insets);
            let client_bottom = y + h - insets.bottom;
            assert_eq!(client_bottom, monitor.3);
            let bar_top = client_bottom - strip;
            assert!(
                !in_click_through_band(bar_top, client_bottom, strip),
                "bar's top row clicks"
            );
            assert!(
                in_click_through_band(bar_top - 1, client_bottom, strip),
                "band above passes"
            );
            // The outer bottom, which the old hit test used, is 9px lower and would have
            // passed the bar's top 9 rows through.
            let outer_bottom = y + h;
            assert!(in_click_through_band(bar_top, outer_bottom, strip));
        }
    }

    #[test]
    fn a_dpi_change_re_docks_once_and_then_stays() {
        let monitor = (0, 0, 2560, 1440);
        let insets = FrameInsets {
            left: 9,
            top: 0,
            right: 9,
            bottom: 9,
        };
        let docked_125 = bottom_docked_window_rect(monitor, physical_px(366.0, 120), insets);
        assert_eq!(
            redock_rect(docked_125, monitor, physical_px(366.0, 120), insets),
            None
        );
        // At 150% GPUI resizes the client in place; the window must move back down.
        let moved = redock_rect(docked_125, monitor, physical_px(366.0, 144), insets)
            .expect("a DPI change re-docks");
        let (_, y, _, h) = moved;
        assert_eq!(y + h - insets.bottom, monitor.3);
        assert_eq!(
            redock_rect(moved, monitor, physical_px(366.0, 144), insets),
            None
        );
    }
}
