#[cfg(not(windows))]
use crate::PlatformError;

#[cfg(windows)]
mod win_impl {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Once;

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, IsZoomed, RegisterClassW, SW_HIDE,
        SW_MAXIMIZE, SW_NORMAL, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, ShowWindow,
        ShowWindowAsync, WINDOW_EX_STYLE, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
        WS_DISABLED, WS_VISIBLE,
    };
    use windows::core::PCWSTR;

    use crate::PlatformError;

    static REGISTER_CLASS: Once = Once::new();
    const CLASS_NAME: &str = "ShearChildVideoHost";

    unsafe extern "system" fn host_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: Delegates standard window messages to DefWindowProcW.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn wide_str(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Borderless Win32 child HWND hosting `libmpv` D3D11 (`vo=gpu-next`, `--wid`) over a GPUI window.
    pub struct ChildVideoHost {
        hwnd: HWND,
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

            Ok(Self { hwnd })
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
            if !self.hwnd.0.is_null() {
                // SAFETY: Destroys our owned child HWND on shutdown.
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
        }
    }

    #[must_use]
    pub fn window_dpi_scale(hwnd_raw: isize) -> f32 {
        let hwnd = HWND(hwnd_raw as *mut _);
        // SAFETY: `GetDpiForWindow` safely queries DPI for a live HWND.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
    }

    #[must_use]
    pub fn is_window_maximized(hwnd_raw: isize) -> bool {
        if hwnd_raw == 0 {
            return false;
        }
        let hwnd = HWND(hwnd_raw as *mut _);
        // SAFETY: `IsZoomed` safely queries whether a top-level HWND is maximized.
        unsafe { IsZoomed(hwnd) }.as_bool()
    }

    /// Toggles a top-level Win32 window cleanly between maximized and restored states without
    /// altering titlebar caption buttons or child HWND composition.
    pub fn toggle_window_maximized(hwnd_raw: isize) {
        if hwnd_raw == 0 {
            return;
        }
        let hwnd = HWND(hwnd_raw as *mut _);
        let cmd = if is_window_maximized(hwnd_raw) {
            SW_NORMAL
        } else {
            SW_MAXIMIZE
        };
        // SAFETY: Posts an asynchronous maximize/restore transition to the live top-level HWND.
        unsafe {
            let _ = ShowWindowAsync(hwnd, cmd);
        }
    }
}

#[cfg(windows)]
pub use win_impl::{
    ChildVideoHost, is_window_maximized, toggle_window_maximized, window_dpi_scale,
};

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
}
#[cfg(not(windows))]
#[must_use]
pub fn is_window_maximized(_: isize) -> bool {
    false
}
#[cfg(not(windows))]
pub fn toggle_window_maximized(_: isize) {}
