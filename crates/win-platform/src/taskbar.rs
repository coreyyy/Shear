#[cfg(windows)]
mod win_impl {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::UI::Shell::{
        ITaskbarList3, TBPF_ERROR, TBPF_NOPROGRESS, TBPF_NORMAL, TaskbarList,
    };

    /// Wraps Windows `ITaskbarList3` to display lossless export progress on the Win11 taskbar icon.
    pub struct TaskbarProgress {
        hwnd: HWND,
        list: Option<ITaskbarList3>,
    }

    impl TaskbarProgress {
        #[must_use]
        pub fn new(hwnd_raw: isize) -> Self {
            let hwnd = HWND(hwnd_raw as *mut _);
            // SAFETY: Initializes COM if needed and instantiates standard Explorer `TaskbarList`.
            let list = unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let list: Result<ITaskbarList3, _> =
                    CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER);
                if let Ok(l) = list
                    && l.HrInit().is_ok()
                {
                    Some(l)
                } else {
                    None
                }
            };
            Self { hwnd, list }
        }

        pub fn set_progress(&self, fraction: f64) {
            let Some(list) = &self.list else { return };
            let pct = (fraction.clamp(0.0, 1.0) * 1000.0).round() as u64;
            // SAFETY: `self.list` was initialized with `HrInit` and `self.hwnd` is our app HWND.
            unsafe {
                let _ = list.SetProgressState(self.hwnd, TBPF_NORMAL);
                let _ = list.SetProgressValue(self.hwnd, pct, 1000);
            }
        }

        pub fn clear(&self) {
            let Some(list) = &self.list else { return };
            // SAFETY: Resets taskbar indicator to idle state.
            unsafe {
                let _ = list.SetProgressState(self.hwnd, TBPF_NOPROGRESS);
            }
        }

        pub fn set_error(&self) {
            let Some(list) = &self.list else { return };
            // SAFETY: Displays red error indicator on taskbar icon.
            unsafe {
                let _ = list.SetProgressState(self.hwnd, TBPF_ERROR);
            }
        }
    }
}

#[cfg(windows)]
pub use win_impl::TaskbarProgress;

#[cfg(not(windows))]
pub struct TaskbarProgress;
#[cfg(not(windows))]
impl TaskbarProgress {
    pub fn new(_: isize) -> Self {
        Self
    }
    pub fn set_progress(&self, _: f64) {}
    pub fn clear(&self) {}
    pub fn set_error(&self) {}
}
