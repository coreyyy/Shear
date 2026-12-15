#[cfg(windows)]
mod win_tests {
    use std::path::PathBuf;
    use std::process::Command;

    use shear_win_platform::diagnostics::{
        collect_system_diagnostics, install_unhandled_exception_filter,
    };

    const CHILD_LOG_ENV: &str = "SHEAR_TEST_SEH_LOG_PATH";

    #[test]
    #[ignore = "child entrypoint invoked by native_seh_access_violation_writes_bounded_module_rva_log"]
    fn seh_crash_child_entrypoint() {
        use windows::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
        };

        let log_path = PathBuf::from(std::env::var_os(CHILD_LOG_ENV).expect("log path env"));
        // SAFETY: Process-local error mode setting in short-lived test child.
        unsafe {
            SetErrorMode(SEM_NOGPFAULTERRORBOX | SEM_FAILCRITICALERRORS);
        }
        let sys = collect_system_diagnostics();
        let header = format!("version: 0.1.0-test\nos: {}\n", sys.os_display);
        install_unhandled_exception_filter(&log_path, header);

        // SAFETY: Intentional crash in isolated child process to verify SEH filter behavior.
        unsafe {
            std::ptr::write_volatile(std::ptr::null_mut::<u32>(), 0xDEAD_BEEF);
        }
    }

    #[test]
    fn native_seh_access_violation_writes_bounded_module_rva_log() {
        let dir = std::env::temp_dir().join(format!("shear_seh_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log_path = dir.join("last-crash.log");

        std::fs::write(&log_path, vec![b'X'; 140 * 1024]).unwrap();

        let exe = std::env::current_exe().expect("test exe");
        let output = Command::new(&exe)
            .args([
                "--exact",
                "win_tests::seh_crash_child_entrypoint",
                "--ignored",
                "--nocapture",
            ])
            .env(CHILD_LOG_ENV, &log_path)
            .output()
            .expect("spawn SEH child");

        assert!(
            !output.status.success(),
            "SEH child must exit non-zero on access violation"
        );
        let text = std::fs::read_to_string(&log_path).expect("SEH crash log written");
        assert!(
            text.len() <= 128 * 1024,
            "SEH crash log must stay bounded at <= 128 KiB, got {} bytes",
            text.len()
        );
        assert!(
            !text.contains("XXXX"),
            "oversized pre-seeded bytes were not truncated"
        );
        assert!(
            text.contains("=== Shear native SEH exception ==="),
            "missing SEH banner:\n{text}"
        );
        assert!(
            text.contains("exception_code: 0xc0000005"),
            "missing 0xc0000005 exception code:\n{text}"
        );
        assert!(
            text.contains("exception_location: ") && text.contains("+0x"),
            "missing module+RVA exception location:\n{text}"
        );
        assert!(
            text.contains("native_frames:\n  #0 "),
            "missing native RVA stack frames:\n{text}"
        );
        assert!(
            !text.contains("C:\\Users\\") && !text.contains("c:\\users\\"),
            "SEH log must not leak full directory paths:\n{text}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
