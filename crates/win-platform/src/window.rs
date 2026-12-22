#[cfg(windows)]
mod win_impl {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    use windows::Win32::UI::WindowsAndMessaging::{GWLP_HWNDPARENT, IsWindow, SetWindowLongPtrW};
    use windows::core::BOOL;

    /// Makes `window_raw` an owned window of `owner_raw`: it stays above its owner, hides when the
    /// owner is minimized and is destroyed with it. The owner stays usable.
    pub fn set_window_owner(window_raw: isize, owner_raw: isize) {
        let window = HWND(window_raw as *mut _);
        let owner = HWND(owner_raw as *mut _);
        // SAFETY: `IsWindow` only checks whether each handle names a window. Both are then live
        // top-level windows, for which GWLP_HWNDPARENT sets the owner.
        unsafe {
            if IsWindow(Some(window)).as_bool() && IsWindow(Some(owner)).as_bool() {
                SetWindowLongPtrW(window, GWLP_HWNDPARENT, owner_raw);
            }
        }
    }

    /// Draws a window's native frame dark or light, whatever Windows itself is set to. Does
    /// nothing on Windows versions without dark frames.
    pub fn set_dark_frame(window_raw: isize, dark: bool) {
        let window = HWND(window_raw as *mut _);
        let dark = BOOL::from(dark);
        // SAFETY: DWM rejects a handle that is not a window. The attribute is one `BOOL`, read
        // during the call.
        unsafe {
            let _ = DwmSetWindowAttribute(
                window,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                std::ptr::from_ref(&dark).cast(),
                std::mem::size_of::<BOOL>() as u32,
            );
        }
    }
}

#[cfg(windows)]
pub use win_impl::{set_dark_frame, set_window_owner};

#[cfg(not(windows))]
pub fn set_window_owner(_: isize, _: isize) {}
#[cfg(not(windows))]
pub fn set_dark_frame(_: isize, _: bool) {}

#[cfg(all(test, windows))]
mod tests {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmGetWindowAttribute};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GW_OWNER, GetWindow, IsWindow, WINDOW_EX_STYLE, WS_POPUP,
    };
    use windows::core::{BOOL, w};

    use super::{set_dark_frame, set_window_owner};

    fn hidden_window() -> HWND {
        // SAFETY: Creates a hidden top-level window of a system class on this thread.
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                None,
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                None,
                None,
            )
        }
        .expect("CreateWindowExW")
    }

    #[test]
    fn an_owned_window_goes_with_its_owner() {
        let (owner, window) = (hidden_window(), hidden_window());
        set_window_owner(window.0 as isize, 0);
        // SAFETY: Reads the owner of a live window, then destroys the owner this test created.
        unsafe {
            assert!(GetWindow(window, GW_OWNER).is_err(), "no owner to set");
            set_window_owner(window.0 as isize, owner.0 as isize);
            assert_eq!(GetWindow(window, GW_OWNER).ok(), Some(owner));
            DestroyWindow(owner).unwrap();
            assert!(!IsWindow(Some(window)).as_bool());
        }
    }

    #[test]
    fn a_frame_can_change_between_dark_and_light() {
        let window = hidden_window();
        for dark in [true, false, true] {
            set_dark_frame(window.0 as isize, dark);
            let mut drawn = BOOL::default();
            // SAFETY: Reads one `BOOL` attribute of a live window into `drawn`.
            unsafe {
                DwmGetWindowAttribute(
                    window,
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    std::ptr::from_mut(&mut drawn).cast(),
                    std::mem::size_of::<BOOL>() as u32,
                )
            }
            .unwrap();
            assert_eq!(drawn.as_bool(), dark);
        }
        // SAFETY: Destroys the window this test created.
        unsafe { DestroyWindow(window) }.unwrap();
    }
}
