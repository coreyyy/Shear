use std::ffi::{CStr, CString, c_char, c_int, c_ulong, c_void};
use std::path::Path;
use std::ptr;

#[repr(C)]
pub struct MpvEvent {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvEventProperty {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvEventStartFile {
    pub playlist_entry_id: i64,
}

/// The leading fields of `mpv_event_end_file`.
#[repr(C)]
pub struct MpvEventEndFile {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
}

pub const MPV_END_FILE_REASON_ERROR: c_int = 4;

pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;

pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_START_FILE: c_int = 6;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_SEEK: c_int = 20;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

#[cfg(windows)]
mod win_loader {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    type Hmodule = *mut c_void;
    type FarProc = *const c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LoadLibraryW(path: *const u16) -> Hmodule;
        fn GetProcAddress(module: Hmodule, name: *const c_char) -> FarProc;
        fn FreeLibrary(module: Hmodule) -> c_int;
        fn GetLastError() -> u32;
    }

    pub struct LoadedMpv {
        pub client_api_version: extern "C" fn() -> c_ulong,
        pub create: extern "C" fn() -> *mut c_void,
        pub set_option_string: extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
        pub initialize: extern "C" fn(*mut c_void) -> c_int,
        pub command: extern "C" fn(*mut c_void, *const *const c_char) -> c_int,
        pub set_property_string: extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
        pub set_property: extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int,
        pub get_property_string: extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
        pub get_property: extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int,
        pub observe_property: extern "C" fn(*mut c_void, u64, *const c_char, c_int) -> c_int,
        pub wait_event: extern "C" fn(*mut c_void, f64) -> *const MpvEvent,
        pub wakeup: extern "C" fn(*mut c_void),
        pub error_string: extern "C" fn(c_int) -> *const c_char,
        pub free: extern "C" fn(*mut c_void),
        pub terminate_destroy: extern "C" fn(*mut c_void),
    }

    // SAFETY: `LoadedMpv` holds immutable function pointers into a process-pinned DLL module.
    unsafe impl Send for LoadedMpv {}
    // SAFETY: Function pointers into a process-pinned DLL are safe to share across threads.
    unsafe impl Sync for LoadedMpv {}

    impl LoadedMpv {
        /// Loads `libmpv-2.dll` for the lifetime of the process.
        ///
        /// Intentionally does not call `FreeLibrary` on drop: `libmpv` (`libplacebo`/`shaderc`/
        /// `D3D11`) registers process-lifetime C++/DXGI teardown handlers that fault with
        /// `0xC0000005` (`libmpv-2.dll_unloaded`) if the DLL is unmapped before `ExitProcess`.
        pub fn load(dll_path: &Path) -> Result<Self, String> {
            let norm = crate::normalize_win_path(dll_path);
            let wide: Vec<u16> = OsStr::new(&norm)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            // SAFETY: `wide` is a valid NUL-terminated UTF-16 DLL path.
            let module = unsafe { LoadLibraryW(wide.as_ptr()) };
            if module.is_null() {
                // SAFETY: Reads thread-local Win32 error code immediately after failed call.
                let err = unsafe { GetLastError() };
                return Err(format!(
                    "LoadLibraryW({}) failed with Win32 error {err}",
                    norm.display()
                ));
            }

            let sym = |name: &str| -> Result<FarProc, String> {
                let c = CString::new(name).map_err(|_| format!("invalid symbol {name}"))?;
                // SAFETY: `module` is live and `c` is NUL-terminated ASCII.
                let p = unsafe { GetProcAddress(module, c.as_ptr()) };
                if p.is_null() {
                    return Err(format!("libmpv missing symbol {name}"));
                }
                Ok(p)
            };

            let result = (|| -> Result<Self, String> {
                let s_ver = sym("mpv_client_api_version")?;
                let s_create = sym("mpv_create")?;
                let s_set_opt = sym("mpv_set_option_string")?;
                let s_init = sym("mpv_initialize")?;
                let s_cmd = sym("mpv_command")?;
                let s_set_prop_s = sym("mpv_set_property_string")?;
                let s_set_prop = sym("mpv_set_property")?;
                let s_get_prop_s = sym("mpv_get_property_string")?;
                let s_get_prop = sym("mpv_get_property")?;
                let s_obs = sym("mpv_observe_property")?;
                let s_wait = sym("mpv_wait_event")?;
                let s_wake = sym("mpv_wakeup")?;
                let s_err = sym("mpv_error_string")?;
                let s_free = sym("mpv_free")?;
                let s_destroy = sym("mpv_terminate_destroy")?;

                // SAFETY: Function signatures match `include/mpv/client.h` in libmpv API 2.x.
                unsafe {
                    Ok(Self {
                        client_api_version: std::mem::transmute::<
                            FarProc,
                            extern "C" fn() -> c_ulong,
                        >(s_ver),
                        create: std::mem::transmute::<FarProc, extern "C" fn() -> *mut c_void>(
                            s_create,
                        ),
                        set_option_string: std::mem::transmute::<
                            FarProc,
                            extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
                        >(s_set_opt),
                        initialize: std::mem::transmute::<
                            FarProc,
                            extern "C" fn(*mut c_void) -> c_int,
                        >(s_init),
                        command: std::mem::transmute::<
                            FarProc,
                            extern "C" fn(*mut c_void, *const *const c_char) -> c_int,
                        >(s_cmd),
                        set_property_string: std::mem::transmute::<
                            FarProc,
                            extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
                        >(s_set_prop_s),
                        set_property: std::mem::transmute::<
                            FarProc,
                            extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int,
                        >(s_set_prop),
                        get_property_string: std::mem::transmute::<
                            FarProc,
                            extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
                        >(s_get_prop_s),
                        get_property: std::mem::transmute::<
                            FarProc,
                            extern "C" fn(*mut c_void, *const c_char, c_int, *mut c_void) -> c_int,
                        >(s_get_prop),
                        observe_property: std::mem::transmute::<
                            FarProc,
                            extern "C" fn(*mut c_void, u64, *const c_char, c_int) -> c_int,
                        >(s_obs),
                        wait_event: std::mem::transmute::<
                            FarProc,
                            extern "C" fn(*mut c_void, f64) -> *const MpvEvent,
                        >(s_wait),
                        wakeup: std::mem::transmute::<FarProc, extern "C" fn(*mut c_void)>(s_wake),
                        error_string: std::mem::transmute::<
                            FarProc,
                            extern "C" fn(c_int) -> *const c_char,
                        >(s_err),
                        free: std::mem::transmute::<FarProc, extern "C" fn(*mut c_void)>(s_free),
                        terminate_destroy: std::mem::transmute::<FarProc, extern "C" fn(*mut c_void)>(
                            s_destroy,
                        ),
                    })
                }
            })();

            if result.is_err() {
                // SAFETY: Free module handle if symbol lookup failed partway.
                unsafe {
                    FreeLibrary(module);
                }
            }
            result
        }

        pub fn set_option(&self, handle: *mut c_void, key: &str, val: &str) -> Result<(), String> {
            let ck = CString::new(key).map_err(|_| format!("invalid option {key}"))?;
            let cv = CString::new(val).map_err(|_| format!("invalid value for {key}"))?;
            let rc = (self.set_option_string)(handle, ck.as_ptr(), cv.as_ptr());
            if rc < 0 {
                return Err(format!("mpv_set_option_string({key}={val}) failed: {rc}"));
            }
            Ok(())
        }

        pub fn command_strs(&self, handle: *mut c_void, args: &[&str]) -> Result<(), String> {
            let cstrings: Vec<CString> = args
                .iter()
                .map(|s| CString::new(*s).map_err(|_| format!("NUL byte in command arg {s}")))
                .collect::<Result<_, _>>()?;
            let mut ptrs: Vec<*const c_char> = cstrings.iter().map(|c| c.as_ptr()).collect();
            ptrs.push(ptr::null());
            let rc = (self.command)(handle, ptrs.as_ptr());
            if rc < 0 {
                return Err(format!("mpv_command({args:?}) failed: {rc}"));
            }
            Ok(())
        }

        pub fn error_text(&self, code: c_int) -> String {
            // SAFETY: `mpv_error_string` returns a static NUL-terminated string for every code.
            unsafe { CStr::from_ptr((self.error_string)(code)) }
                .to_string_lossy()
                .into_owned()
        }

        pub fn get_string(&self, handle: *mut c_void, name: &str) -> Option<String> {
            let cn = CString::new(name).ok()?;
            let p = (self.get_property_string)(handle, cn.as_ptr());
            if p.is_null() {
                return None;
            }
            // SAFETY: `p` is a NUL-terminated string owned by libmpv until `mpv_free`.
            let s = unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() };
            (self.free)(p.cast());
            Some(s)
        }

        pub fn get_f64(&self, handle: *mut c_void, name: &str) -> Option<f64> {
            let cn = CString::new(name).ok()?;
            let mut out: f64 = 0.0;
            let rc = (self.get_property)(
                handle,
                cn.as_ptr(),
                MPV_FORMAT_DOUBLE,
                std::ptr::addr_of_mut!(out).cast(),
            );
            if rc == 0 { Some(out) } else { None }
        }

        pub fn set_flag(&self, handle: *mut c_void, name: &str, value: bool) -> Result<(), String> {
            let cn = CString::new(name).map_err(|_| format!("invalid prop {name}"))?;
            let mut flag: c_int = i32::from(value);
            let rc = (self.set_property)(
                handle,
                cn.as_ptr(),
                MPV_FORMAT_FLAG,
                std::ptr::addr_of_mut!(flag).cast(),
            );
            if rc < 0 {
                return Err(format!("mpv_set_property({name}={value}) failed: {rc}"));
            }
            Ok(())
        }

        pub fn set_string(
            &self,
            handle: *mut c_void,
            name: &str,
            value: &str,
        ) -> Result<(), String> {
            let cn = CString::new(name).map_err(|_| format!("invalid prop {name}"))?;
            let cv = CString::new(value).map_err(|_| format!("invalid prop value {name}"))?;
            let rc = (self.set_property_string)(handle, cn.as_ptr(), cv.as_ptr());
            if rc < 0 {
                return Err(format!(
                    "mpv_set_property_string({name}={value}) failed: {rc}"
                ));
            }
            Ok(())
        }

        pub fn observe(
            &self,
            handle: *mut c_void,
            userdata: u64,
            name: &str,
            format: c_int,
        ) -> Result<(), String> {
            let cn = CString::new(name).map_err(|_| format!("invalid prop {name}"))?;
            let rc = (self.observe_property)(handle, userdata, cn.as_ptr(), format);
            if rc < 0 {
                return Err(format!("mpv_observe_property({name}) failed: {rc}"));
            }
            Ok(())
        }
    }
}

#[cfg(windows)]
pub use win_loader::LoadedMpv;
