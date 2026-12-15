use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuAdapterInfo {
    pub description: String,
    pub vendor_id: u32,
    pub device_id: u32,
    pub dedicated_vram_mib: u64,
    pub is_software_warp: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleImageInfo {
    pub module_name: String,
    pub base_addr: usize,
    pub time_date_stamp: u32,
    pub size_of_image: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemDiagnostics {
    pub os_display: String,
    pub arch: String,
    pub adapters: Vec<GpuAdapterInfo>,
    pub primary_module: Option<ModuleImageInfo>,
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::sync::OnceLock;
    use windows::Win32::Foundation::{CloseHandle, HMODULE, INVALID_HANDLE_VALUE};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
    };
    use windows::Win32::Storage::FileSystem::{
        CREATE_ALWAYS, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_ALWAYS, SetFilePointerEx, WriteFile,
    };
    use windows::Win32::System::Diagnostics::Debug::{
        EXCEPTION_POINTERS, RtlCaptureStackBackTrace, SetUnhandledExceptionFilter,
    };
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW,
    };
    use windows::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegGetValueW,
    };
    use windows::core::{PCWSTR, w};

    const EXCEPTION_CONTINUE_SEARCH: i32 = 0;
    const MAX_CRASH_LOG_BYTES: usize = 128 * 1024;
    const FILE_END_METHOD: u32 = 2;

    struct SehCrashContext {
        log_path_wide: Vec<u16>,
        header_bytes: Vec<u8>,
    }

    static SEH_CONTEXT: OnceLock<SehCrashContext> = OnceLock::new();

    fn to_wide_nul(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn reg_read_string(subkey: PCWSTR, value_name: PCWSTR) -> Option<String> {
        let mut len_bytes: u32 = 0;
        // SAFETY: Queries size of a NUL-terminated registry string under HKLM.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                subkey,
                value_name,
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut len_bytes),
            )
        };
        if status.is_err() || len_bytes < 2 {
            return None;
        }
        let mut buf = vec![0u16; (len_bytes as usize).div_ceil(2)];
        // SAFETY: Reads into `buf` bounded by `len_bytes`.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                subkey,
                value_name,
                RRF_RT_REG_SZ,
                None,
                Some(buf.as_mut_ptr().cast::<c_void>()),
                Some(&mut len_bytes),
            )
        };
        if status.is_err() {
            return None;
        }
        let nul = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = OsString::from_wide(&buf[..nul])
            .to_string_lossy()
            .into_owned();
        if s.is_empty() { None } else { Some(s) }
    }

    fn reg_read_u32(subkey: PCWSTR, value_name: PCWSTR) -> Option<u32> {
        let mut val: u32 = 0;
        let mut len: u32 = std::mem::size_of::<u32>() as u32;
        // SAFETY: Reads a single REG_DWORD into `val`.
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                subkey,
                value_name,
                RRF_RT_REG_DWORD,
                None,
                Some((&mut val as *mut u32).cast::<c_void>()),
                Some(&mut len),
            )
        };
        if status.is_ok() { Some(val) } else { None }
    }

    fn query_os_display() -> String {
        let subkey = w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
        let product =
            reg_read_string(subkey, w!("ProductName")).unwrap_or_else(|| "Windows".to_owned());
        let display_ver = reg_read_string(subkey, w!("DisplayVersion")).unwrap_or_default();
        let build = reg_read_string(subkey, w!("CurrentBuildNumber"))
            .unwrap_or_else(|| "unknown".to_owned());
        let ubr = reg_read_u32(subkey, w!("UBR"));
        let normalized_product =
            if build.parse::<u32>().is_ok_and(|b| b >= 22000) && product.contains("Windows 10") {
                product.replace("Windows 10", "Windows 11")
            } else {
                product
            };
        match (display_ver.is_empty(), ubr) {
            (false, Some(u)) => format!("{normalized_product} {display_ver} (Build {build}.{u})"),
            (false, None) => format!("{normalized_product} {display_ver} (Build {build})"),
            (true, Some(u)) => format!("{normalized_product} (Build {build}.{u})"),
            (true, None) => format!("{normalized_product} (Build {build})"),
        }
    }

    fn query_dxgi_adapters() -> Vec<GpuAdapterInfo> {
        let mut out = Vec::new();
        // SAFETY: Standard DXGI 1.1 factory creation and adapter enumeration.
        let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
            return out;
        };
        for idx in 0..16 {
            // SAFETY: Enumerating adapters until DXGI_ERROR_NOT_FOUND.
            let Ok(adapter) = (unsafe { factory.EnumAdapters1(idx) }) else {
                break;
            };
            // SAFETY: Queries DXGI_ADAPTER_DESC1 on a live adapter.
            if let Ok(desc) = unsafe { adapter.GetDesc1() } {
                let nul = desc
                    .Description
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.Description.len());
                let name = String::from_utf16_lossy(&desc.Description[..nul]);
                let is_sw = (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
                out.push(GpuAdapterInfo {
                    description: name,
                    vendor_id: desc.VendorId,
                    device_id: desc.DeviceId,
                    dedicated_vram_mib: (desc.DedicatedVideoMemory as u64) / (1024 * 1024),
                    is_software_warp: is_sw,
                });
            }
        }
        out
    }

    fn module_basename(hmod: HMODULE) -> Option<String> {
        let mut buf = [0u16; 512];
        // SAFETY: Retrieves module filename into fixed stack buffer.
        let len = unsafe { GetModuleFileNameW(Some(hmod), &mut buf) } as usize;
        if len == 0 || len >= buf.len() {
            return None;
        }
        let full = OsString::from_wide(&buf[..len]);
        let path = Path::new(&full);
        Some(
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "unknown".to_owned()),
        )
    }

    const PE_E_LFANEW_OFFSET: usize = 0x3C;
    const PE_SIGNATURE_LEN: usize = 4;
    const COFF_TIMEDATESTAMP_OFFSET: usize = 4;
    const COFF_HEADER_LEN: usize = 20;
    const OPTIONAL_SIZE_OF_IMAGE_OFFSET: usize = 56;

    fn query_primary_module() -> Option<ModuleImageInfo> {
        // SAFETY: NULL module name retrieves the current executable HMODULE.
        let hmod = unsafe { GetModuleHandleW(None) }.ok()?;
        let base = hmod.0 as usize;
        let name = module_basename(hmod).unwrap_or_else(|| "shear.exe".to_owned());
        // SAFETY: `base` is the loader-mapped PE image base of the running executable.
        let (ts, size_of_image) = unsafe {
            let ptr = base as *const u8;
            if *ptr == b'M' && *ptr.add(1) == b'Z' {
                let e_lfanew = u32::from_le_bytes([
                    *ptr.add(PE_E_LFANEW_OFFSET),
                    *ptr.add(PE_E_LFANEW_OFFSET + 1),
                    *ptr.add(PE_E_LFANEW_OFFSET + 2),
                    *ptr.add(PE_E_LFANEW_OFFSET + 3),
                ]) as usize;
                let pe = ptr.add(e_lfanew);
                if *pe == b'P' && *pe.add(1) == b'E' && *pe.add(2) == 0 && *pe.add(3) == 0 {
                    let coff = pe.add(PE_SIGNATURE_LEN);
                    let stamp = u32::from_le_bytes([
                        *coff.add(COFF_TIMEDATESTAMP_OFFSET),
                        *coff.add(COFF_TIMEDATESTAMP_OFFSET + 1),
                        *coff.add(COFF_TIMEDATESTAMP_OFFSET + 2),
                        *coff.add(COFF_TIMEDATESTAMP_OFFSET + 3),
                    ]);
                    let opt = coff.add(COFF_HEADER_LEN);
                    let img_sz = u32::from_le_bytes([
                        *opt.add(OPTIONAL_SIZE_OF_IMAGE_OFFSET),
                        *opt.add(OPTIONAL_SIZE_OF_IMAGE_OFFSET + 1),
                        *opt.add(OPTIONAL_SIZE_OF_IMAGE_OFFSET + 2),
                        *opt.add(OPTIONAL_SIZE_OF_IMAGE_OFFSET + 3),
                    ]);
                    (stamp, img_sz)
                } else {
                    (0, 0)
                }
            } else {
                (0, 0)
            }
        };
        Some(ModuleImageInfo {
            module_name: name,
            base_addr: base,
            time_date_stamp: ts,
            size_of_image,
        })
    }

    pub fn collect_system_diagnostics() -> SystemDiagnostics {
        SystemDiagnostics {
            os_display: query_os_display(),
            arch: std::env::consts::ARCH.to_owned(),
            adapters: query_dxgi_adapters(),
            primary_module: query_primary_module(),
        }
    }

    /// Formats a raw instruction address as `<module_basename>+0x<RVA>` with zero directory PII.
    pub fn format_address_as_module_rva(addr: usize) -> String {
        let mut hmod = HMODULE::default();
        // SAFETY: Queries owning module for `addr` without incrementing refcount.
        let ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(addr as *const u16),
                &mut hmod,
            )
        };
        if ok.is_ok() && !hmod.0.is_null() {
            let base = hmod.0 as usize;
            let rva = addr.saturating_sub(base);
            let name = module_basename(hmod).unwrap_or_else(|| "<module>".to_owned());
            format!("{name}+0x{rva:x}")
        } else {
            format!("<unmapped>+0x{addr:x}")
        }
    }

    /// Captures up to `max_frames` native return addresses formatted as `<module>+0x<RVA>`.
    pub fn capture_module_rva_frames(skip_frames: u32, max_frames: usize) -> Vec<String> {
        let cap = max_frames.min(62);
        let mut addrs = vec![std::ptr::null_mut::<c_void>(); cap];
        // SAFETY: `addrs` has room for `cap` pointers.
        let count = unsafe { RtlCaptureStackBackTrace(skip_frames, &mut addrs, None) } as usize;
        addrs[..count.min(cap)]
            .iter()
            .filter(|p| !p.is_null())
            .map(|&p| format_address_as_module_rva(p as usize))
            .collect()
    }

    fn write_hex_u64(buf: &mut [u8], pos: &mut usize, mut val: u64, min_digits: usize) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut tmp = [0u8; 16];
        let mut n = 0usize;
        loop {
            tmp[n] = HEX[(val & 0xF) as usize];
            val >>= 4;
            n += 1;
            if val == 0 && n >= min_digits {
                break;
            }
        }
        while n > 0 {
            n -= 1;
            if *pos < buf.len() {
                buf[*pos] = tmp[n];
                *pos += 1;
            }
        }
    }

    fn write_bytes(buf: &mut [u8], pos: &mut usize, src: &[u8]) {
        let avail = buf.len().saturating_sub(*pos);
        let n = avail.min(src.len());
        buf[*pos..*pos + n].copy_from_slice(&src[..n]);
        *pos += n;
    }

    fn write_module_rva_noalloc(buf: &mut [u8], pos: &mut usize, addr: usize) {
        let mut hmod = HMODULE::default();
        // SAFETY: Read-only module lookup for crash address.
        let ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(addr as *const u16),
                &mut hmod,
            )
        };
        if ok.is_ok() && !hmod.0.is_null() {
            let mut wname = [0u16; 260];
            // SAFETY: Stack buffer module basename lookup with zero heap allocation.
            let len = unsafe { GetModuleFileNameW(Some(hmod), &mut wname) } as usize;
            let len = len.min(wname.len());
            let mut start = 0usize;
            for (i, &ch) in wname[..len].iter().enumerate() {
                if ch == b'\\' as u16 || ch == b'/' as u16 {
                    start = i + 1;
                }
            }
            for &ch in &wname[start..len] {
                let b = if ch < 0x80 { ch as u8 } else { b'?' };
                write_bytes(buf, pos, &[b]);
            }
            write_bytes(buf, pos, b"+0x");
            write_hex_u64(buf, pos, addr.saturating_sub(hmod.0 as usize) as u64, 1);
        } else {
            write_bytes(buf, pos, b"<unmapped>+0x");
            write_hex_u64(buf, pos, addr as u64, 1);
        }
    }

    unsafe extern "system" fn seh_unhandled_filter(info: *const EXCEPTION_POINTERS) -> i32 {
        let Some(ctx) = SEH_CONTEXT.get() else {
            return EXCEPTION_CONTINUE_SEARCH;
        };
        let mut out = [0u8; 8192];
        let mut pos = 0usize;

        write_bytes(&mut out, &mut pos, b"=== Shear native SEH exception ===\n");
        write_bytes(&mut out, &mut pos, &ctx.header_bytes);

        if !info.is_null() {
            // SAFETY: `info` and `ExceptionRecord` are provided by Windows SEH dispatcher.
            let rec = unsafe { (*info).ExceptionRecord };
            if !rec.is_null() {
                // SAFETY: `rec` is a non-null `EXCEPTION_RECORD` owned by the SEH dispatcher.
                let (code, addr) = unsafe {
                    (
                        (*rec).ExceptionCode.0 as u32,
                        (*rec).ExceptionAddress as usize,
                    )
                };
                write_bytes(&mut out, &mut pos, b"exception_code: 0x");
                write_hex_u64(&mut out, &mut pos, u64::from(code), 8);
                write_bytes(&mut out, &mut pos, b"\nexception_location: ");
                write_module_rva_noalloc(&mut out, &mut pos, addr);
                write_bytes(&mut out, &mut pos, b"\n");
            }
        }

        write_bytes(&mut out, &mut pos, b"native_frames:\n");
        let mut frames = [std::ptr::null_mut::<c_void>(); 32];
        // SAFETY: Stack-allocated capture during unhandled exception.
        let count = unsafe { RtlCaptureStackBackTrace(0, &mut frames, None) } as usize;
        for (idx, &f) in frames[..count.min(32)].iter().enumerate() {
            if f.is_null() {
                continue;
            }
            write_bytes(&mut out, &mut pos, b"  #");
            let tens = (idx / 10) as u8;
            let ones = (idx % 10) as u8;
            if tens > 0 {
                write_bytes(&mut out, &mut pos, &[b'0' + tens]);
            }
            write_bytes(&mut out, &mut pos, &[b'0' + ones, b' ']);
            write_module_rva_noalloc(&mut out, &mut pos, f as usize);
            write_bytes(&mut out, &mut pos, b"\n");
        }
        write_bytes(&mut out, &mut pos, b"\n");

        // SAFETY: `log_path_wide` is static NUL-terminated UTF-16 stored in OnceLock.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(ctx.log_path_wide.as_ptr()),
                FILE_GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        if let Ok(h) = handle
            && h != INVALID_HANDLE_VALUE
        {
            let mut end_pos: i64 = 0;
            // SAFETY: Moves file pointer to EOF to inspect current size.
            let _ = unsafe {
                SetFilePointerEx(
                    h,
                    0,
                    Some(&mut end_pos),
                    windows::Win32::Storage::FileSystem::SET_FILE_POINTER_MOVE_METHOD(
                        FILE_END_METHOD,
                    ),
                )
            };
            let target = if end_pos >= 0 && (end_pos as usize) + pos > MAX_CRASH_LOG_BYTES {
                // SAFETY: Reopen truncated so crash log stays strictly bounded.
                unsafe {
                    let _ = CloseHandle(h);
                    CreateFileW(
                        PCWSTR(ctx.log_path_wide.as_ptr()),
                        FILE_GENERIC_WRITE.0,
                        FILE_SHARE_READ | FILE_SHARE_WRITE,
                        None,
                        CREATE_ALWAYS,
                        FILE_ATTRIBUTE_NORMAL,
                        None,
                    )
                    .ok()
                }
            } else {
                Some(h)
            };
            if let Some(wh) = target
                && wh != INVALID_HANDLE_VALUE
            {
                let mut written: u32 = 0;
                // SAFETY: Writes fixed stack slice `out[..pos]` directly to file handle.
                unsafe {
                    let _ = WriteFile(wh, Some(&out[..pos]), Some(&mut written), None);
                    let _ = CloseHandle(wh);
                }
            }
        }

        EXCEPTION_CONTINUE_SEARCH
    }

    pub fn install_unhandled_exception_filter(log_path: &Path, header: String) {
        if let Some(parent) = log_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut header_bytes = header.into_bytes();
        if !header_bytes.ends_with(b"\n") {
            header_bytes.push(b'\n');
        }
        let _ = SEH_CONTEXT.set(SehCrashContext {
            log_path_wide: to_wide_nul(log_path.as_os_str()),
            header_bytes,
        });
        // SAFETY: Registers process-wide SEH unhandled exception handler.
        unsafe {
            SetUnhandledExceptionFilter(Some(seh_unhandled_filter));
        }
    }
}

#[cfg(windows)]
pub use win_impl::{
    capture_module_rva_frames, collect_system_diagnostics, format_address_as_module_rva,
    install_unhandled_exception_filter,
};

#[cfg(not(windows))]
pub fn collect_system_diagnostics() -> SystemDiagnostics {
    SystemDiagnostics {
        os_display: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        adapters: Vec::new(),
        primary_module: None,
    }
}

#[cfg(not(windows))]
pub fn format_address_as_module_rva(addr: usize) -> String {
    format!("<non-windows>+0x{addr:x}")
}

#[cfg(not(windows))]
pub fn capture_module_rva_frames(_skip_frames: u32, _max_frames: usize) -> Vec<String> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn install_unhandled_exception_filter(_log_path: &Path, _header: String) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_system_diagnostics_and_module_rva_frames() {
        let info = collect_system_diagnostics();
        assert!(!info.os_display.is_empty());
        assert!(!info.arch.is_empty());
        #[cfg(windows)]
        {
            assert!(info.primary_module.is_some());
            assert!(!info.adapters.is_empty());
            let frames = capture_module_rva_frames(0, 8);
            assert!(!frames.is_empty());
            assert!(
                frames
                    .iter()
                    .all(|f| f.contains("+0x") && !f.contains('\\')),
                "frames must be basename+0xRVA without full directory PII: {frames:?}"
            );
        }
    }
}
