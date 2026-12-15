#[cfg(windows)]
mod win_com {
    use std::ffi::{OsStr, c_void};
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows::Win32::Foundation::{
        CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, CloseHandle, E_INVALIDARG, E_NOTIMPL,
        E_POINTER, GENERIC_WRITE, HMODULE, MAX_PATH, S_FALSE, S_OK,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING, WriteFile,
    };
    use windows::Win32::System::Com::{
        CoTaskMemAlloc, CoTaskMemFree, IBindCtx, IClassFactory, IClassFactory_Impl,
    };
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
    };
    use windows::Win32::UI::Shell::{
        ECF_DEFAULT, ECS_ENABLED, ECS_HIDDEN, IEnumExplorerCommand, IExplorerCommand,
        IExplorerCommand_Impl, IShellItemArray, SIGDN_FILESYSPATH,
    };
    use windows_core::{
        BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement,
    };

    /// Stable CLSID matching `installer/sparse-pkg/AppxManifest.xml`.
    pub const CLSID_SHEAR_COMMAND: GUID =
        GUID::from_u128(0x4f9c_3a82_7e14_4b6d_9c28_6a5d_1e8f_3b74);
    const IPC_PIPE_NAME: &str = r"\\.\pipe\Shear.OpenFiles.v1";

    const SUPPORTED_EXTS: &[&str] = &[
        "mp4", "mkv", "mov", "ts", "m2ts", "webm", "avi", "m4v", "mp3", "flac", "wav", "m4a",
        "opus",
    ];

    static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
    static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

    fn alloc_com_wide(text: &str) -> Result<PWSTR> {
        let units: Vec<u16> = OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let bytes = units.len() * std::mem::size_of::<u16>();
        // SAFETY: Allocates COM task memory freed by Explorer via `CoTaskMemFree`.
        let ptr = unsafe { CoTaskMemAlloc(bytes) }.cast::<u16>();
        if ptr.is_null() {
            return Err(windows::Win32::Foundation::E_OUTOFMEMORY.into());
        }
        // SAFETY: `ptr` has capacity for `units.len()` UTF-16 code units.
        unsafe {
            std::ptr::copy_nonoverlapping(units.as_ptr(), ptr, units.len());
        }
        Ok(PWSTR(ptr))
    }

    fn current_dll_dir() -> Option<PathBuf> {
        let mut hmod = HMODULE::default();
        let addr = current_dll_dir as *const () as *const u16;
        // SAFETY: Queries the HMODULE owning this code address without incrementing refcount.
        let ok = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(addr),
                &mut hmod,
            )
        };
        if ok.is_err() {
            return None;
        }
        let mut buf = vec![0u16; MAX_PATH as usize * 4];
        // SAFETY: Writes DLL path into `buf`.
        let len = unsafe { GetModuleFileNameW(Some(hmod), &mut buf) } as usize;
        if len == 0 {
            return None;
        }
        let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
        path.parent().map(Path::to_path_buf)
    }

    fn is_supported_media(path: &Path) -> bool {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return false;
        };
        SUPPORTED_EXTS.iter().any(|&s| ext.eq_ignore_ascii_case(s))
    }

    fn extract_paths(items: &IShellItemArray) -> Vec<PathBuf> {
        let mut out = Vec::new();
        // SAFETY: Calls standard COM methods on the Explorer-provided `IShellItemArray`.
        unsafe {
            let Ok(count) = items.GetCount() else {
                return out;
            };
            for i in 0..count {
                if let Ok(item) = items.GetItemAt(i)
                    && let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH)
                {
                    if let Ok(s) = pwstr.to_string() {
                        out.push(PathBuf::from(s));
                    }
                    CoTaskMemFree(Some(pwstr.0.cast()));
                }
            }
        }
        out
    }

    fn try_forward_via_pipe(paths: &[PathBuf]) -> bool {
        let wname: Vec<u16> = OsStr::new(IPC_PIPE_NAME)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: Connects to an already running Shear named-pipe listener if present.
        let Ok(handle) = (unsafe {
            CreateFileW(
                PCWSTR(wname.as_ptr()),
                GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }) else {
            return false;
        };

        let mut payload = String::new();
        for p in paths {
            payload.push_str(&p.to_string_lossy());
            payload.push('\n');
        }
        let mut written = 0u32;
        // SAFETY: Writes UTF-8 paths to the connected pipe and closes the handle.
        unsafe {
            let _ = WriteFile(handle, Some(payload.as_bytes()), Some(&mut written), None);
            let _ = CloseHandle(handle);
        }
        true
    }

    fn launch_shear_exe(paths: &[PathBuf]) {
        let Some(dir) = current_dll_dir() else { return };
        let exe = dir.join("shear.exe");
        let mut cmd = format!("\"{}\"", exe.display());
        for p in paths {
            cmd.push_str(" \"");
            cmd.push_str(&p.to_string_lossy());
            cmd.push('"');
        }
        let mut wide_cmd: Vec<u16> = OsStr::new(&cmd)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        // SAFETY: Spawns `shear.exe` detached with quoted media paths and closes handles.
        unsafe {
            if CreateProcessW(
                None,
                Some(PWSTR(wide_cmd.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_NO_WINDOW,
                None,
                None,
                &si,
                &mut pi,
            )
            .is_ok()
            {
                let _ = CloseHandle(pi.hProcess);
                let _ = CloseHandle(pi.hThread);
            }
        }
    }

    #[implement(IExplorerCommand)]
    struct ShearExplorerCommand;

    impl ShearExplorerCommand {
        fn new() -> Self {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
            Self
        }
    }

    impl Drop for ShearExplorerCommand {
        fn drop(&mut self) {
            ACTIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        }
    }

    impl IExplorerCommand_Impl for ShearExplorerCommand_Impl {
        fn GetTitle(&self, _psiitemarray: Ref<'_, IShellItemArray>) -> Result<PWSTR> {
            alloc_com_wide("Open with Shear")
        }

        fn GetIcon(&self, _psiitemarray: Ref<'_, IShellItemArray>) -> Result<PWSTR> {
            let icon = current_dll_dir()
                .map(|d| format!("{}\\shear.exe,0", d.display()))
                .unwrap_or_else(|| "shear.exe,0".to_owned());
            alloc_com_wide(&icon)
        }

        fn GetToolTip(&self, _psiitemarray: Ref<'_, IShellItemArray>) -> Result<PWSTR> {
            alloc_com_wide("Open in Shear to trim, merge, or encode media")
        }

        fn GetCanonicalName(&self) -> Result<GUID> {
            Ok(CLSID_SHEAR_COMMAND)
        }

        fn GetState(
            &self,
            psiitemarray: Ref<'_, IShellItemArray>,
            _foktobeslow: BOOL,
        ) -> Result<u32> {
            if let Ok(items) = psiitemarray.ok() {
                let paths = extract_paths(items);
                if paths.iter().any(|p| is_supported_media(p)) {
                    return Ok(ECS_ENABLED.0 as u32);
                }
            }
            Ok(ECS_HIDDEN.0 as u32)
        }

        fn Invoke(
            &self,
            psiitemarray: Ref<'_, IShellItemArray>,
            _pbc: Ref<'_, IBindCtx>,
        ) -> Result<()> {
            if let Ok(items) = psiitemarray.ok() {
                let paths: Vec<PathBuf> = extract_paths(items)
                    .into_iter()
                    .filter(|p| is_supported_media(p))
                    .collect();
                if !paths.is_empty() && !try_forward_via_pipe(&paths) {
                    launch_shear_exe(&paths);
                }
            }
            Ok(())
        }

        fn GetFlags(&self) -> Result<u32> {
            Ok(ECF_DEFAULT.0 as u32)
        }

        fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
            Err(E_NOTIMPL.into())
        }
    }

    #[implement(IClassFactory)]
    struct ShearClassFactory;

    impl ShearClassFactory {
        fn new() -> Self {
            ACTIVE_OBJECTS.fetch_add(1, Ordering::Relaxed);
            Self
        }
    }

    impl Drop for ShearClassFactory {
        fn drop(&mut self) {
            ACTIVE_OBJECTS.fetch_sub(1, Ordering::Relaxed);
        }
    }

    impl IClassFactory_Impl for ShearClassFactory_Impl {
        fn CreateInstance(
            &self,
            punkouter: Ref<'_, IUnknown>,
            riid: *const GUID,
            ppvobject: *mut *mut c_void,
        ) -> Result<()> {
            if ppvobject.is_null() || riid.is_null() {
                return Err(E_POINTER.into());
            }
            // SAFETY: Caller passed a valid out-pointer.
            unsafe {
                *ppvobject = std::ptr::null_mut();
            }
            if punkouter.is_some() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            let cmd: IExplorerCommand = ShearExplorerCommand::new().into();
            // SAFETY: Delegates QueryInterface to the generated `windows-core` vtable.
            let hr = unsafe { cmd.query(&*riid, ppvobject) };
            hr.ok()
        }

        fn LockServer(&self, flock: BOOL) -> Result<()> {
            if flock.as_bool() {
                SERVER_LOCKS.fetch_add(1, Ordering::Relaxed);
            } else {
                SERVER_LOCKS.fetch_sub(1, Ordering::Relaxed);
            }
            Ok(())
        }
    }

    /// Standard COM DLL entry point invoked by Windows Explorer (`explorer.exe`).
    ///
    /// # Safety
    /// Pointers `rclsid`, `riid`, and `ppv` must follow standard Win32 COM contracts.
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn DllGetClassObject(
        rclsid: *const GUID,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if ppv.is_null() {
            return E_POINTER;
        }
        // SAFETY: `ppv` was checked non-null.
        unsafe {
            *ppv = std::ptr::null_mut();
        }
        if rclsid.is_null() || riid.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: `rclsid` and `riid` were checked non-null.
        let clsid = unsafe { *rclsid };
        if clsid != CLSID_SHEAR_COMMAND {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IClassFactory = ShearClassFactory::new().into();
        // SAFETY: Standard COM `QueryInterface` into caller out-pointer.
        unsafe { factory.query(&*riid, ppv) }
    }

    /// Reports whether Windows Explorer may safely unload `shear_shell_ext.dll`.
    #[unsafe(no_mangle)]
    pub extern "system" fn DllCanUnloadNow() -> HRESULT {
        if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0
        {
            S_OK
        } else {
            S_FALSE
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn com_class_factory_creates_explorer_command_and_unloads_cleanly() {
            assert_eq!(DllCanUnloadNow(), S_OK);

            let mut factory_ptr: *mut c_void = std::ptr::null_mut();
            // SAFETY: Passes valid pointers to CLSID, IID, and out-pointer.
            let hr = unsafe {
                DllGetClassObject(&CLSID_SHEAR_COMMAND, &IClassFactory::IID, &mut factory_ptr)
            };
            assert_eq!(hr, S_OK);
            assert!(!factory_ptr.is_null());
            assert_eq!(DllCanUnloadNow(), S_FALSE);

            {
                // SAFETY: `factory_ptr` holds one owned COM reference from `DllGetClassObject`.
                let factory: IClassFactory = unsafe { IClassFactory::from_raw(factory_ptr) };
                // SAFETY: Creates our `IExplorerCommand` via standard COM factory.
                let cmd: IExplorerCommand =
                    unsafe { factory.CreateInstance(None) }.expect("IClassFactory::CreateInstance");

                // SAFETY: Invokes standard COM getters and frees COM task strings.
                unsafe {
                    let title = cmd.GetTitle(None).expect("GetTitle");
                    assert_eq!(title.to_string().unwrap(), "Open with Shear");
                    CoTaskMemFree(Some(title.0.cast()));

                    let clsid = cmd.GetCanonicalName().expect("GetCanonicalName");
                    assert_eq!(clsid, CLSID_SHEAR_COMMAND);
                }
            }

            assert_eq!(DllCanUnloadNow(), S_OK);
        }

        #[test]
        fn supported_media_extensions_cover_all_13_formats_case_insensitively() {
            assert_eq!(SUPPORTED_EXTS.len(), 13);
            for ext in [
                "mp4", "mkv", "mov", "ts", "m2ts", "webm", "avi", "m4v", "mp3", "flac", "wav",
                "m4a", "opus",
            ] {
                assert!(
                    is_supported_media(Path::new(&format!("clip.{ext}"))),
                    "expected .{ext} to be supported"
                );
                assert!(
                    is_supported_media(Path::new(&format!("CLIP.{}", ext.to_ascii_uppercase()))),
                    "expected .{} to be supported case-insensitively",
                    ext.to_ascii_uppercase()
                );
            }
            assert!(!is_supported_media(Path::new("notes.txt")));
            assert!(!is_supported_media(Path::new("frame.png")));
            assert!(!is_supported_media(Path::new("no_extension")));
        }
    }
}
