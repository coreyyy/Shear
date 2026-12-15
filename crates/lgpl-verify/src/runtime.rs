use std::path::{Path, PathBuf};

use crate::bundle::BundleAudit;
use crate::pe::ImportAudit;
use crate::policy::{FfmpegLicenseCheck, MpvConfigCheck};

#[derive(Debug, Clone)]
pub struct ClipSmokeResult {
    pub file_name: String,
    pub current_vo: String,
    pub hwdec_current: String,
    pub passed: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct VerificationReport {
    pub bin_dir: String,
    pub total_dll_bytes: u64,
    pub missing_dlls: Vec<String>,
    pub import_audits: Vec<ImportAudit>,
    pub ffmpeg_checks: Vec<FfmpegLicenseCheck>,
    pub mpv_check: Option<MpvConfigCheck>,
    pub mpv_error: Option<String>,
    pub clip_smoke_results: Vec<ClipSmokeResult>,
    pub bundle_audit: Option<BundleAudit>,
}

impl VerificationReport {
    pub fn all_gates_passed(&self) -> bool {
        self.missing_dlls.is_empty()
            && self.import_audits.iter().all(ImportAudit::passed)
            && self.ffmpeg_checks.len() == 6
            && self.ffmpeg_checks.iter().all(|c| c.passed)
            && self.mpv_check.as_ref().is_some_and(|m| m.passed)
            && self.mpv_error.is_none()
            && self.clip_smoke_results.iter().all(|c| c.passed)
            && self
                .bundle_audit
                .as_ref()
                .is_none_or(|b| b.licenses.passed && b.crt.passed)
    }

    pub fn to_json(&self) -> String {
        let mut out = String::new();
        out.push_str("{\n");
        push_kv_bool(&mut out, "all_gates_passed", self.all_gates_passed(), true);
        push_kv_str(&mut out, "bin_dir", &self.bin_dir, true);
        push_kv_u64(&mut out, "total_dll_bytes", self.total_dll_bytes, true);

        out.push_str("  \"missing_dlls\": [");
        for (i, name) in self.missing_dlls.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            push_escaped(&mut out, name);
        }
        out.push_str("],\n");

        out.push_str("  \"import_audits\": [\n");
        for (i, a) in self.import_audits.iter().enumerate() {
            out.push_str("    {\"dll\": ");
            push_escaped(&mut out, &a.dll_name);
            out.push_str(", \"passed\": ");
            out.push_str(if a.passed() { "true" } else { "false" });
            out.push_str(", \"import_count\": ");
            out.push_str(&a.imports.len().to_string());
            out.push_str(", \"disallowed\": [");
            for (j, d) in a.disallowed_imports.iter().enumerate() {
                if j > 0 {
                    out.push_str(", ");
                }
                push_escaped(&mut out, d);
            }
            out.push_str("], \"missing_ffmpeg\": [");
            for (j, m) in a.missing_required_ffmpeg_imports.iter().enumerate() {
                if j > 0 {
                    out.push_str(", ");
                }
                push_escaped(&mut out, m);
            }
            out.push_str("]}");
            if i + 1 < self.import_audits.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  ],\n");

        out.push_str("  \"ffmpeg_checks\": [\n");
        for (i, c) in self.ffmpeg_checks.iter().enumerate() {
            out.push_str("    {\"dll\": ");
            push_escaped(&mut out, &c.dll_name);
            out.push_str(", \"license\": ");
            push_escaped(&mut out, &c.license);
            out.push_str(", \"passed\": ");
            out.push_str(if c.passed { "true" } else { "false" });
            out.push('}');
            if i + 1 < self.ffmpeg_checks.len() {
                out.push(',');
            }
            out.push('\n');
        }
        out.push_str("  ],\n");

        out.push_str("  \"mpv_check\": ");
        match &self.mpv_check {
            Some(m) => {
                out.push_str("{\"version\": ");
                push_escaped(&mut out, &m.mpv_version);
                out.push_str(", \"client_api_version\": ");
                out.push_str(&m.client_api_version.to_string());
                out.push_str(", \"gpl_false\": ");
                out.push_str(if m.has_gpl_false { "true" } else { "false" });
                out.push_str(", \"passed\": ");
                out.push_str(if m.passed { "true" } else { "false" });
                out.push_str("},\n");
            }
            None => out.push_str("null,\n"),
        }

        out.push_str("  \"mpv_error\": ");
        match &self.mpv_error {
            Some(e) => {
                push_escaped(&mut out, e);
                out.push_str(",\n");
            }
            None => out.push_str("null,\n"),
        }

        out.push_str("  \"clip_smoke_results\": [\n");
        for (i, s) in self.clip_smoke_results.iter().enumerate() {
            out.push_str("    {\"file\": ");
            push_escaped(&mut out, &s.file_name);
            out.push_str(", \"current_vo\": ");
            push_escaped(&mut out, &s.current_vo);
            out.push_str(", \"hwdec_current\": ");
            push_escaped(&mut out, &s.hwdec_current);
            out.push_str(", \"passed\": ");
            out.push_str(if s.passed { "true" } else { "false" });
            out.push_str(", \"error\": ");
            match &s.error {
                Some(e) => push_escaped(&mut out, e),
                None => out.push_str("null"),
            }
            out.push('}');
            if i + 1 < self.clip_smoke_results.len() {
                out.push(',');
            }
            out.push('\n');
        }
        if let Some(bundle) = &self.bundle_audit {
            out.push_str("  ],\n");
            push_kv_str(&mut out, "bundle_dir", &bundle.stage_dir, true);
            push_kv_bool(
                &mut out,
                "bundle_licenses_passed",
                bundle.licenses.passed,
                true,
            );
            push_kv_bool(&mut out, "bundle_crt_passed", bundle.crt.passed, true);

            out.push_str("  \"bundle_missing_licenses\": [");
            for (i, missing) in bundle.licenses.missing_requirements.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                push_escaped(&mut out, missing);
            }
            out.push_str("],\n");

            out.push_str("  \"bundle_crt_audits\": [\n");
            for (i, bin) in bundle.crt.binaries.iter().enumerate() {
                out.push_str("    {\"binary\": ");
                push_escaped(&mut out, &bin.binary_name);
                out.push_str(", \"passed\": ");
                out.push_str(if bin.passed { "true" } else { "false" });
                out.push_str(", \"forbidden_crt_imports\": [");
                for (j, imp) in bin.forbidden_crt_imports.iter().enumerate() {
                    if j > 0 {
                        out.push_str(", ");
                    }
                    push_escaped(&mut out, imp);
                }
                out.push_str("], \"error\": ");
                match &bin.error {
                    Some(e) => push_escaped(&mut out, e),
                    None => out.push_str("null"),
                }
                out.push('}');
                if i + 1 < bundle.crt.binaries.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            out.push_str("  ]\n");
        } else {
            out.push_str("  ]\n");
        }
        out.push_str("}\n");
        out
    }
}

fn push_escaped(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_kv_str(out: &mut String, k: &str, v: &str, comma: bool) {
    out.push_str("  \"");
    out.push_str(k);
    out.push_str("\": ");
    push_escaped(out, v);
    if comma {
        out.push(',');
    }
    out.push('\n');
}

fn push_kv_u64(out: &mut String, k: &str, v: u64, comma: bool) {
    out.push_str("  \"");
    out.push_str(k);
    out.push_str("\": ");
    out.push_str(&v.to_string());
    if comma {
        out.push(',');
    }
    out.push('\n');
}

fn push_kv_bool(out: &mut String, k: &str, v: bool, comma: bool) {
    out.push_str("  \"");
    out.push_str(k);
    out.push_str("\": ");
    out.push_str(if v { "true" } else { "false" });
    if comma {
        out.push(',');
    }
    out.push('\n');
}

pub fn normalize_win_path_str(raw: &str) -> PathBuf {
    let normalized = raw.replace('/', "\\");
    let cleaned = if let Some(rest) = normalized.strip_prefix(r"\\?\") {
        if rest.len() >= 4 && rest[..4].eq_ignore_ascii_case(r"UNC\") {
            format!(r"\\{}", &rest[4..])
        } else {
            rest.to_owned()
        }
    } else {
        normalized
    };
    PathBuf::from(cleaned)
}

#[cfg(windows)]
pub fn run_verification(
    bin_dir: &Path,
    fixtures_dir: Option<&Path>,
    bundle_dir: Option<&Path>,
) -> VerificationReport {
    win_impl::run(bin_dir, fixtures_dir, bundle_dir)
}

#[cfg(not(windows))]
pub fn run_verification(
    bin_dir: &Path,
    _fixtures_dir: Option<&Path>,
    bundle_dir: Option<&Path>,
) -> VerificationReport {
    VerificationReport {
        bin_dir: bin_dir.display().to_string(),
        total_dll_bytes: 0,
        missing_dlls: vec!["runtime verification requires Windows x86_64".to_owned()],
        import_audits: Vec::new(),
        ffmpeg_checks: Vec::new(),
        mpv_check: None,
        mpv_error: Some("unsupported non-Windows host".to_owned()),
        clip_smoke_results: Vec::new(),
        bundle_audit: bundle_dir.map(crate::bundle::verify_bundle),
    }
}

#[cfg(windows)]
mod win_impl {
    use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_ulong, c_void};
    use std::fs;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr;
    use std::time::{Duration, Instant};

    use crate::bundle::verify_bundle;
    use crate::pe::{REQUIRED_FFMPEG_DLLS, REQUIRED_MPV_DLL, audit_imports, parse_pe64_imports};
    use crate::policy::{check_ffmpeg_license, check_mpv_config};
    use crate::runtime::{ClipSmokeResult, VerificationReport, normalize_win_path_str};

    type Hmodule = *mut c_void;
    type Hwnd = *mut c_void;
    type Hinstance = *mut c_void;
    type FarProc = *const c_void;
    type WndProc = unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize;

    const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    const PM_REMOVE: u32 = 0x0001;

    #[repr(C)]
    struct WndClassW {
        style: u32,
        lpfn_wnd_proc: WndProc,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: Hinstance,
        h_icon: *mut c_void,
        h_cursor: *mut c_void,
        hbr_background: *mut c_void,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt: Point,
        l_private: u32,
    }

    #[repr(C)]
    struct MpvEvent {
        event_id: c_int,
        error: c_int,
        reply_userdata: u64,
        data: *mut c_void,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetDllDirectoryW(path: *const u16) -> c_int;
        fn LoadLibraryW(path: *const u16) -> Hmodule;
        fn GetProcAddress(module: Hmodule, name: *const c_char) -> FarProc;
        fn FreeLibrary(module: Hmodule) -> c_int;
        fn GetModuleHandleW(name: *const u16) -> Hinstance;
        fn GetLastError() -> u32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassW(wc: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            parent: Hwnd,
            menu: *mut c_void,
            instance: Hinstance,
            param: *mut c_void,
        ) -> Hwnd;
        fn DestroyWindow(hwnd: Hwnd) -> c_int;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
        fn PeekMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32, remove: u32) -> c_int;
        fn TranslateMessage(msg: *const Msg) -> c_int;
        fn DispatchMessageW(msg: *const Msg) -> isize;
    }

    fn to_wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    struct DynLib(Hmodule);

    impl DynLib {
        fn load(path: &Path) -> Result<Self, String> {
            let wide = to_wide(path.as_os_str());
            // SAFETY: `wide` is a valid NUL-terminated UTF-16 path string.
            let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
            if handle.is_null() {
                // SAFETY: `GetLastError` reads thread-local Win32 error state.
                let err = unsafe { GetLastError() };
                return Err(format!(
                    "LoadLibraryW({}) failed with Win32 error {err}",
                    path.display()
                ));
            }
            Ok(Self(handle))
        }

        fn symbol(&self, name: &str) -> Result<FarProc, String> {
            let cname = CString::new(name).map_err(|_| format!("invalid symbol name {name}"))?;
            // SAFETY: `self.0` is a live HMODULE and `cname` is NUL-terminated ASCII.
            let ptr = unsafe { GetProcAddress(self.0, cname.as_ptr()) };
            if ptr.is_null() {
                return Err(format!("missing exported symbol {name}"));
            }
            Ok(ptr)
        }
    }

    impl Drop for DynLib {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was obtained from `LoadLibraryW` and is freed once on drop.
                unsafe {
                    FreeLibrary(self.0);
                }
            }
        }
    }

    unsafe extern "system" fn smoke_wnd_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
        // SAFETY: Delegates unhandled window messages to the standard Win32 handler.
        unsafe { DefWindowProcW(hwnd, msg, w, l) }
    }

    struct HiddenWindow(Hwnd);

    impl HiddenWindow {
        fn create() -> Result<Self, String> {
            let class_name = to_wide(OsStr::new("ShearLgplVerifyWindow"));
            let title = to_wide(OsStr::new("Shear LGPL Verify"));
            // SAFETY: Passing NULL returns the current executable's HINSTANCE.
            let hinst = unsafe { GetModuleHandleW(ptr::null()) };
            let wc = WndClassW {
                style: 0,
                lpfn_wnd_proc: smoke_wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: hinst,
                h_icon: ptr::null_mut(),
                h_cursor: ptr::null_mut(),
                hbr_background: ptr::null_mut(),
                lpsz_menu_name: ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
            };
            // SAFETY: `wc` is a valid WNDCLASSW with a valid NUL-terminated class name.
            unsafe {
                RegisterClassW(&wc);
            }
            // SAFETY: Creating a hidden top-level 640x360 HWND for D3D11 swapchain verification.
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    WS_OVERLAPPEDWINDOW,
                    -2000,
                    -2000,
                    640,
                    360,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    hinst,
                    ptr::null_mut(),
                )
            };
            if hwnd.is_null() {
                return Err("CreateWindowExW returned NULL".to_owned());
            }
            Ok(Self(hwnd))
        }

        fn pump_messages(&self) {
            let mut msg = Msg {
                hwnd: ptr::null_mut(),
                message: 0,
                w_param: 0,
                l_param: 0,
                time: 0,
                pt: Point { x: 0, y: 0 },
                l_private: 0,
            };
            // SAFETY: Pumps queued messages for this thread's hidden window without blocking.
            unsafe {
                while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
    }

    impl Drop for HiddenWindow {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `self.0` was created by `CreateWindowExW` on this thread.
                unsafe {
                    DestroyWindow(self.0);
                }
            }
        }
    }

    fn normalize_win_path(p: &Path) -> std::path::PathBuf {
        let abs = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        normalize_win_path_str(&abs.to_string_lossy())
    }

    pub fn run(
        bin_dir: &Path,
        fixtures_dir: Option<&Path>,
        bundle_dir: Option<&Path>,
    ) -> VerificationReport {
        let bin_dir = normalize_win_path(bin_dir);
        let fixtures_dir_buf = fixtures_dir.map(normalize_win_path);
        let fixtures_dir = fixtures_dir_buf.as_deref();
        let bundle_dir_buf = bundle_dir.map(normalize_win_path);
        let bundle_audit = bundle_dir_buf.as_deref().map(verify_bundle);

        let mut all_dlls: Vec<&str> = REQUIRED_FFMPEG_DLLS.to_vec();
        all_dlls.push(REQUIRED_MPV_DLL);

        let mut missing_dlls = Vec::new();
        let mut total_dll_bytes = 0u64;
        let mut import_audits = Vec::new();

        for dll in &all_dlls {
            let p = bin_dir.join(dll);
            match fs::read(&p) {
                Ok(bytes) => {
                    total_dll_bytes += bytes.len() as u64;
                    match parse_pe64_imports(&bytes) {
                        Ok(imports) => import_audits.push(audit_imports(dll, imports)),
                        Err(e) => {
                            let mut audit = audit_imports(dll, Vec::new());
                            audit
                                .disallowed_imports
                                .push(format!("PE parse error: {e}"));
                            import_audits.push(audit);
                        }
                    }
                }
                Err(_) => missing_dlls.push((*dll).to_owned()),
            }
        }

        // Pin DLL search path to `bin_dir` so system PATH FFmpeg DLLs never shadow our build.
        let wide_dir = to_wide(bin_dir.as_os_str());
        // SAFETY: `wide_dir` is NUL-terminated UTF-16.
        unsafe {
            SetDllDirectoryW(wide_dir.as_ptr());
        }

        let ffmpeg_specs: [(&str, &str, &str); 6] = [
            ("avutil-61.dll", "avutil_license", "avutil_configuration"),
            ("avcodec-63.dll", "avcodec_license", "avcodec_configuration"),
            (
                "avformat-63.dll",
                "avformat_license",
                "avformat_configuration",
            ),
            (
                "avfilter-12.dll",
                "avfilter_license",
                "avfilter_configuration",
            ),
            ("swscale-10.dll", "swscale_license", "swscale_configuration"),
            (
                "swresample-7.dll",
                "swresample_license",
                "swresample_configuration",
            ),
        ];

        let mut ffmpeg_checks = Vec::new();
        for (dll, lic_sym, cfg_sym) in ffmpeg_specs {
            let path = bin_dir.join(dll);
            if !path.exists() {
                continue;
            }
            match inspect_ffmpeg_dll(&path, dll, lic_sym, cfg_sym) {
                Ok(check) => ffmpeg_checks.push(check),
                Err(err) => ffmpeg_checks.push(crate::policy::FfmpegLicenseCheck {
                    dll_name: dll.to_owned(),
                    license: err,
                    forbidden_flags_found: vec!["load_error".to_owned()],
                    passed: false,
                }),
            }
        }

        let (mpv_check, mpv_error, clip_smoke_results) = inspect_mpv(&bin_dir, fixtures_dir);

        VerificationReport {
            bin_dir: bin_dir.display().to_string(),
            total_dll_bytes,
            missing_dlls,
            import_audits,
            ffmpeg_checks,
            mpv_check,
            mpv_error,
            clip_smoke_results,
            bundle_audit,
        }
    }

    fn inspect_ffmpeg_dll(
        path: &Path,
        dll: &str,
        lic_sym: &str,
        cfg_sym: &str,
    ) -> Result<crate::policy::FfmpegLicenseCheck, String> {
        let lib = DynLib::load(path)?;
        let lic_ptr = lib.symbol(lic_sym)?;
        let cfg_ptr = lib.symbol(cfg_sym)?;
        // SAFETY: FFmpeg's `*_license()` and `*_configuration()` functions take no args and return static NUL-terminated C strings.
        let (license, config) = unsafe {
            let lic_fn: extern "C" fn() -> *const c_char = std::mem::transmute(lic_ptr);
            let cfg_fn: extern "C" fn() -> *const c_char = std::mem::transmute(cfg_ptr);
            let lic = CStr::from_ptr(lic_fn()).to_string_lossy().into_owned();
            let cfg = CStr::from_ptr(cfg_fn()).to_string_lossy().into_owned();
            (lic, cfg)
        };
        Ok(check_ffmpeg_license(dll, &license, &config))
    }

    struct MpvApi {
        _lib: DynLib,
        client_api_version: extern "C" fn() -> c_ulong,
        create: extern "C" fn() -> *mut c_void,
        set_option_string: extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
        initialize: extern "C" fn(*mut c_void) -> c_int,
        get_property_string: extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
        free: extern "C" fn(*mut c_void),
        command: extern "C" fn(*mut c_void, *const *const c_char) -> c_int,
        wait_event: extern "C" fn(*mut c_void, f64) -> *const MpvEvent,
        terminate_destroy: extern "C" fn(*mut c_void),
    }

    impl MpvApi {
        fn load(path: &Path) -> Result<Self, String> {
            let lib = DynLib::load(path)?;
            let s_ver = lib.symbol("mpv_client_api_version")?;
            let s_create = lib.symbol("mpv_create")?;
            let s_set_opt = lib.symbol("mpv_set_option_string")?;
            let s_init = lib.symbol("mpv_initialize")?;
            let s_get_prop = lib.symbol("mpv_get_property_string")?;
            let s_free = lib.symbol("mpv_free")?;
            let s_cmd = lib.symbol("mpv_command")?;
            let s_wait = lib.symbol("mpv_wait_event")?;
            let s_destroy = lib.symbol("mpv_terminate_destroy")?;
            // SAFETY: Signatures match `include/mpv/client.h` from libmpv API 2.x.
            unsafe {
                Ok(Self {
                    _lib: lib,
                    client_api_version: std::mem::transmute::<FarProc, extern "C" fn() -> c_ulong>(
                        s_ver,
                    ),
                    create: std::mem::transmute::<FarProc, extern "C" fn() -> *mut c_void>(
                        s_create,
                    ),
                    set_option_string: std::mem::transmute::<
                        FarProc,
                        extern "C" fn(*mut c_void, *const c_char, *const c_char) -> c_int,
                    >(s_set_opt),
                    initialize: std::mem::transmute::<FarProc, extern "C" fn(*mut c_void) -> c_int>(
                        s_init,
                    ),
                    get_property_string: std::mem::transmute::<
                        FarProc,
                        extern "C" fn(*mut c_void, *const c_char) -> *mut c_char,
                    >(s_get_prop),
                    free: std::mem::transmute::<FarProc, extern "C" fn(*mut c_void)>(s_free),
                    command: std::mem::transmute::<
                        FarProc,
                        extern "C" fn(*mut c_void, *const *const c_char) -> c_int,
                    >(s_cmd),
                    wait_event: std::mem::transmute::<
                        FarProc,
                        extern "C" fn(*mut c_void, f64) -> *const MpvEvent,
                    >(s_wait),
                    terminate_destroy: std::mem::transmute::<FarProc, extern "C" fn(*mut c_void)>(
                        s_destroy,
                    ),
                })
            }
        }

        fn set_opt(&self, ctx: *mut c_void, k: &str, v: &str) -> Result<(), String> {
            let ck = CString::new(k).map_err(|_| format!("invalid option key {k}"))?;
            let cv = CString::new(v).map_err(|_| format!("invalid option value {v}"))?;
            let rc = (self.set_option_string)(ctx, ck.as_ptr(), cv.as_ptr());
            if rc < 0 {
                return Err(format!("mpv_set_option_string({k}={v}) failed: {rc}"));
            }
            Ok(())
        }

        fn get_prop(&self, ctx: *mut c_void, k: &str) -> Option<String> {
            let ck = CString::new(k).ok()?;
            let ptr = (self.get_property_string)(ctx, ck.as_ptr());
            if ptr.is_null() {
                return None;
            }
            // SAFETY: `mpv_get_property_string` returns a heap-allocated NUL-terminated string owned by caller until `mpv_free`.
            let s = unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() };
            (self.free)(ptr.cast());
            Some(s)
        }
    }

    fn inspect_mpv(
        bin_dir: &Path,
        fixtures_dir: Option<&Path>,
    ) -> (
        Option<crate::policy::MpvConfigCheck>,
        Option<String>,
        Vec<ClipSmokeResult>,
    ) {
        let mpv_path = bin_dir.join(REQUIRED_MPV_DLL);
        if !mpv_path.exists() {
            return (None, Some("libmpv-2.dll not found".to_owned()), Vec::new());
        }

        let api = match MpvApi::load(&mpv_path) {
            Ok(a) => a,
            Err(e) => return (None, Some(e), Vec::new()),
        };

        let api_ver = (api.client_api_version)() as u64;
        let ctx = (api.create)();
        if ctx.is_null() {
            return (
                None,
                Some("mpv_create returned NULL".to_owned()),
                Vec::new(),
            );
        }

        let init_res = (|| -> Result<crate::policy::MpvConfigCheck, String> {
            api.set_opt(ctx, "vo", "null")?;
            api.set_opt(ctx, "ao", "null")?;
            api.set_opt(ctx, "config", "no")?;
            api.set_opt(ctx, "terminal", "no")?;
            let rc = (api.initialize)(ctx);
            if rc < 0 {
                return Err(format!("mpv_initialize failed: {rc}"));
            }
            let version = api.get_prop(ctx, "mpv-version").unwrap_or_default();
            let config = api.get_prop(ctx, "mpv-configuration").unwrap_or_default();
            Ok(check_mpv_config(&version, api_ver, &config))
        })();

        (api.terminate_destroy)(ctx);

        let mpv_check = match init_res {
            Ok(c) => c,
            Err(e) => return (None, Some(e), Vec::new()),
        };

        let mut smoke = Vec::new();
        if let Some(dir) = fixtures_dir
            && let Ok(entries) = fs::read_dir(dir)
        {
            let mut clips: Vec<_> = entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| {
                    matches!(
                        p.extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.to_ascii_lowercase())
                            .as_deref(),
                        Some("mp4" | "mkv" | "mov" | "ts")
                    )
                })
                .collect();
            clips.sort();
            for clip in clips {
                smoke.push(run_clip_smoke(&api, &clip));
            }
        }

        (Some(mpv_check), None, smoke)
    }

    fn run_clip_smoke(api: &MpvApi, clip: &Path) -> ClipSmokeResult {
        let file_name = clip
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| clip.display().to_string());

        let win = match HiddenWindow::create() {
            Ok(w) => w,
            Err(e) => {
                return ClipSmokeResult {
                    file_name,
                    current_vo: String::new(),
                    hwdec_current: String::new(),
                    passed: false,
                    error: Some(e),
                };
            }
        };

        let ctx = (api.create)();
        if ctx.is_null() {
            return ClipSmokeResult {
                file_name,
                current_vo: String::new(),
                hwdec_current: String::new(),
                passed: false,
                error: Some("mpv_create failed for clip smoke".to_owned()),
            };
        }

        let wid_str = (win.0 as isize).to_string();
        let outcome = (|| -> Result<(String, String), String> {
            api.set_opt(ctx, "wid", &wid_str)?;
            api.set_opt(ctx, "vo", "gpu-next")?;
            api.set_opt(ctx, "gpu-api", "d3d11")?;
            api.set_opt(ctx, "hwdec", "d3d11va")?;
            api.set_opt(ctx, "ao", "null")?;
            api.set_opt(ctx, "pause", "yes")?;
            api.set_opt(ctx, "keep-open", "yes")?;
            api.set_opt(ctx, "config", "no")?;
            api.set_opt(ctx, "terminal", "no")?;
            let rc = (api.initialize)(ctx);
            if rc < 0 {
                return Err(format!("mpv_initialize(gpu-next) failed: {rc}"));
            }

            let c_cmd = CString::new("loadfile").unwrap();
            let c_path = CString::new(clip.to_string_lossy().as_ref())
                .map_err(|_| "clip path contains NUL".to_owned())?;
            let args = [c_cmd.as_ptr(), c_path.as_ptr(), ptr::null()];
            let lrc = (api.command)(ctx, args.as_ptr());
            if lrc < 0 {
                return Err(format!("loadfile failed: {lrc}"));
            }

            let deadline = Instant::now() + Duration::from_secs(6);
            let mut vo = String::new();
            let mut hwdec = String::new();
            while Instant::now() < deadline {
                win.pump_messages();
                let ev = (api.wait_event)(ctx, 0.02);
                if !ev.is_null() {
                    // SAFETY: `mpv_wait_event` returns a valid pointer until the next call.
                    let event_id = unsafe { (*ev).event_id };
                    if event_id == 8 || event_id == 21 {
                        vo = api.get_prop(ctx, "current-vo").unwrap_or_default();
                        hwdec = api.get_prop(ctx, "hwdec-current").unwrap_or_default();
                        if vo == "gpu-next" && !hwdec.is_empty() && hwdec != "no" {
                            break;
                        }
                    }
                }
            }

            if vo.is_empty() {
                vo = api.get_prop(ctx, "current-vo").unwrap_or_default();
            }
            if hwdec.is_empty() {
                hwdec = api.get_prop(ctx, "hwdec-current").unwrap_or_default();
            }
            Ok((vo, hwdec))
        })();

        (api.terminate_destroy)(ctx);

        match outcome {
            Ok((current_vo, hwdec_current)) => {
                let passed =
                    current_vo == "gpu-next" && !hwdec_current.is_empty() && hwdec_current != "no";
                ClipSmokeResult {
                    file_name,
                    current_vo,
                    hwdec_current,
                    passed,
                    error: if passed {
                        None
                    } else {
                        Some("expected current-vo=gpu-next and active hwdec".to_owned())
                    },
                }
            }
            Err(e) => ClipSmokeResult {
                file_name,
                current_vo: String::new(),
                hwdec_current: String::new(),
                passed: false,
                error: Some(e),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle::{BundleAudit, BundleBinaryCrtAudit, BundleCrtCheck, BundleLicenseCheck};

    #[test]
    fn normalize_win_path_preserves_unc_shares() {
        assert_eq!(
            normalize_win_path_str(r"\\?\UNC\server\share\Shear\bin"),
            PathBuf::from(r"\\server\share\Shear\bin")
        );
        assert_eq!(
            normalize_win_path_str(r"\\?\unc\fileserver\builds/dist"),
            PathBuf::from(r"\\fileserver\builds\dist")
        );
        assert_eq!(
            normalize_win_path_str(r"\\?\C:\Users\alice\Shear\bin"),
            PathBuf::from(r"C:\Users\alice\Shear\bin")
        );
        assert_eq!(
            normalize_win_path_str("C:/Users/alice/Shear/bin"),
            PathBuf::from(r"C:\Users\alice\Shear\bin")
        );
    }

    #[test]
    fn report_json_includes_bundle_gates_only_when_present() {
        let mut report = VerificationReport {
            bin_dir: r"C:\stage\bin".to_owned(),
            total_dll_bytes: 1024,
            missing_dlls: Vec::new(),
            import_audits: Vec::new(),
            ffmpeg_checks: (0..6)
                .map(|i| FfmpegLicenseCheck {
                    dll_name: format!("av{i}.dll"),
                    license: "LGPL version 2.1 or later".to_owned(),
                    forbidden_flags_found: Vec::new(),
                    passed: true,
                })
                .collect(),
            mpv_check: Some(MpvConfigCheck {
                mpv_version: "mpv v0.42.0".to_owned(),
                client_api_version: (2 << 16) | 6,
                has_gpl_false: true,
                has_gpl_true: false,
                passed: true,
            }),
            mpv_error: None,
            clip_smoke_results: Vec::new(),
            bundle_audit: None,
        };

        assert!(report.all_gates_passed());
        let json_without_bundle = report.to_json();
        assert!(!json_without_bundle.contains("bundle_licenses_passed"));
        assert!(!json_without_bundle.contains("bundle_crt_passed"));

        report.bundle_audit = Some(BundleAudit {
            stage_dir: r"C:\stage".to_owned(),
            licenses: BundleLicenseCheck {
                licenses_dir: r"C:\stage\licenses".to_owned(),
                missing_requirements: Vec::new(),
                passed: true,
            },
            crt: BundleCrtCheck {
                binaries: vec![BundleBinaryCrtAudit {
                    binary_name: "shear.exe".to_owned(),
                    forbidden_crt_imports: vec!["vcruntime140.dll".to_owned()],
                    error: None,
                    passed: false,
                }],
                passed: false,
            },
        });

        assert!(!report.all_gates_passed());
        let json_with_bundle = report.to_json();
        assert!(json_with_bundle.contains("\"bundle_licenses_passed\": true"));
        assert!(json_with_bundle.contains("\"bundle_crt_passed\": false"));
        assert!(json_with_bundle.contains("\"vcruntime140.dll\""));
    }
}
