pub mod child_hwnd;
pub mod clipboard;
pub mod commit;
pub mod context_menu;
pub mod diagnostics;
pub mod dialogs;
pub mod https;
pub mod ipc;
pub mod taskbar;
pub mod window;

use std::fmt;

#[derive(Debug, Clone)]
pub enum PlatformError {
    InsufficientDiskSpace {
        required_bytes: u64,
        available_bytes: u64,
    },
    DestinationExists(std::path::PathBuf),
    ReplaceLocked {
        verified_part: std::path::PathBuf,
        dest: std::path::PathBuf,
        reason: String,
    },
    Io(String),
    Win32(String),
}

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InsufficientDiskSpace {
                required_bytes,
                available_bytes,
            } => write!(
                f,
                "insufficient disk space: need {required_bytes} bytes, only {available_bytes} bytes free"
            ),
            Self::DestinationExists(p) => write!(
                f,
                "{} already exists, so it was left untouched",
                p.file_name().unwrap_or(p.as_os_str()).display()
            ),
            Self::ReplaceLocked {
                verified_part,
                dest,
                reason,
            } => write!(
                f,
                "failed to replace {} ({reason}); original file kept intact and verified cut saved at {}",
                dest.display(),
                verified_part.display()
            ),
            Self::Io(msg) | Self::Win32(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for PlatformError {}
