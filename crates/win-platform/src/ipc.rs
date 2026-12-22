#[cfg(not(windows))]
use std::path::PathBuf;

pub const DEFAULT_IPC_PIPE_NAME: &str = r"\\.\pipe\Shear.OpenFiles.v1";

#[cfg(windows)]
mod win_impl {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use windows::Win32::Foundation::{
        CloseHandle, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, GENERIC_WRITE, HANDLE, HWND, WIN32_ERROR,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_INBOUND,
        ReadFile, WriteFile,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
        PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows::core::PCWSTR;

    pub(super) fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub(super) fn create_pipe(wname: &[u16]) -> HANDLE {
        // SAFETY: Creates a local inbound byte-stream named pipe owned by the caller. `wname` is
        // NUL-terminated and outlives the call.
        unsafe {
            CreateNamedPipeW(
                PCWSTR(wname.as_ptr()),
                PIPE_ACCESS_INBOUND,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                16,
                0,
                65536,
                0,
                None,
            )
        }
    }

    /// Blocks until a client connects or shutdown sends a wake ping.
    pub(super) fn wait_for_client(pipe: HANDLE) -> bool {
        // SAFETY: `pipe` is a server pipe the caller owns.
        match unsafe { ConnectNamedPipe(pipe, None) } {
            Ok(()) => true,
            // With ERROR_NO_DATA the client has already left, and what it wrote can still be read.
            Err(e) => {
                let code = WIN32_ERROR((e.code().0 & 0xFFFF) as u32);
                code == ERROR_PIPE_CONNECTED || code == ERROR_NO_DATA
            }
        }
    }

    pub(super) fn read_paths(pipe: HANDLE) -> Vec<PathBuf> {
        let mut payload = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let mut read = 0u32;
            // SAFETY: Reads bytes into `buf` from the connected pipe.
            let ok = unsafe { ReadFile(pipe, Some(&mut buf), Some(&mut read), None).is_ok() };
            if !ok || read == 0 {
                break;
            }
            payload.extend_from_slice(&buf[..read as usize]);
        }
        String::from_utf8(payload)
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(PathBuf::from)
            .collect()
    }

    pub(super) fn close_pipe(pipe: HANDLE) {
        // SAFETY: Disconnects and closes a pipe instance the caller owns and stops using.
        unsafe {
            let _ = DisconnectNamedPipe(pipe);
            let _ = CloseHandle(pipe);
        }
    }

    /// Background named-pipe listener receiving newline-delimited UTF-8 file paths from
    /// Explorer context menu launches or secondary CLI invocations.
    pub struct IpcServer {
        pipe_name: String,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl IpcServer {
        pub fn start<F>(pipe_name: impl Into<String>, on_paths: F) -> Self
        where
            F: Fn(Vec<PathBuf>) + Send + 'static,
        {
            let pipe_name = pipe_name.into();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let pipe_bg = pipe_name.clone();

            let handle = thread::Builder::new()
                .name("shear-ipc-server".to_owned())
                .spawn(move || {
                    let wname = wide(&pipe_bg);
                    while !stop_bg.load(Ordering::Relaxed) {
                        let pipe = create_pipe(&wname);
                        if pipe.is_invalid() {
                            thread::sleep(Duration::from_millis(50));
                            continue;
                        }

                        if wait_for_client(pipe) && !stop_bg.load(Ordering::Relaxed) {
                            let paths = read_paths(pipe);
                            if !paths.is_empty() {
                                on_paths(paths);
                            }
                        }
                        close_pipe(pipe);
                    }
                })
                .ok();

            Self {
                pipe_name,
                stop,
                handle,
            }
        }
    }

    impl Drop for IpcServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            let Some(listener) = self.handle.take() else {
                return;
            };
            // An empty connection wakes ConnectNamedPipe. One can miss this listener, because it
            // is between two pipes or another listener takes it, so repeat until it has stopped.
            while !listener.is_finished() {
                let _ = try_send_to_running_instance(&self.pipe_name, &[]);
                thread::sleep(Duration::from_millis(1));
            }
            let _ = listener.join();
        }
    }

    /// Sends file paths to an already running Shear instance over its named pipe.
    /// Returns `true` if a running server accepted the connection.
    pub fn try_send_to_running_instance(pipe_name: &str, paths: &[PathBuf]) -> bool {
        let wname = wide(pipe_name);
        // SAFETY: Connects to an existing named pipe if present.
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

        // Explorer let this short-lived launch take the foreground; hand that right to the
        // running instance before it raises its window for these paths.
        let mut server_pid = 0u32;
        // SAFETY: `handle` is the connected client end of the pipe; `server_pid` outlives the call.
        if unsafe { GetNamedPipeServerProcessId(handle, &raw mut server_pid) }.is_ok()
            && server_pid != 0
        {
            // SAFETY: Only grants a foreground right; no pointers are passed.
            let _ = unsafe { AllowSetForegroundWindow(server_pid) };
        }

        let mut body = String::new();
        for p in paths {
            body.push_str(&p.to_string_lossy());
            body.push('\n');
        }
        if !body.is_empty() {
            let mut written = 0u32;
            // SAFETY: Writes UTF-8 newline-delimited paths into the connected pipe.
            let _ = unsafe { WriteFile(handle, Some(body.as_bytes()), Some(&mut written), None) };
        }
        // SAFETY: Closes client pipe handle.
        unsafe {
            let _ = CloseHandle(handle);
        }
        true
    }

    /// Shows the window the user just opened files into: restored if minimized, then in front.
    pub fn bring_to_front(hwnd: isize) {
        if hwnd == 0 {
            return;
        }
        let hwnd = HWND(hwnd as *mut _);
        // SAFETY: `hwnd` is this process's live top-level window; both calls fail harmlessly
        // if it was destroyed meanwhile.
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(windows)]
pub use win_impl::{IpcServer, bring_to_front, try_send_to_running_instance};

#[cfg(not(windows))]
pub struct IpcServer;
#[cfg(not(windows))]
impl IpcServer {
    pub fn start<F>(_: impl Into<String>, _: F) -> Self
    where
        F: Fn(Vec<PathBuf>) + Send + 'static,
    {
        Self
    }
}
#[cfg(not(windows))]
pub fn try_send_to_running_instance(_: &str, _: &[PathBuf]) -> bool {
    false
}
#[cfg(not(windows))]
pub fn bring_to_front(_: isize) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::time::Duration;

    #[cfg(windows)]
    #[test]
    fn paths_arrive_when_the_sender_leaves_before_the_listener_waits() {
        use win_impl::{close_pipe, create_pipe, read_paths, wait_for_client, wide};

        let name = format!(r"\\.\pipe\Shear.TestIpcEarly.{}", std::process::id());
        let sent = vec![PathBuf::from(r"C:\clips\first.mp4")];
        let pipe = create_pipe(&wide(&name));
        assert!(try_send_to_running_instance(&name, &sent));

        assert!(wait_for_client(pipe), "the sender did connect");
        assert_eq!(read_paths(pipe), sent);
        close_pipe(pipe);
    }

    #[test]
    fn named_pipe_delivers_multiple_paths_to_running_server() {
        let pipe = format!(r"\\.\pipe\Shear.TestIpc.{}", std::process::id());
        let (tx, rx) = mpsc::channel();
        let _server = IpcServer::start(pipe.clone(), move |paths| {
            let _ = tx.send(paths);
        });

        let expected = vec![
            PathBuf::from(r"C:\clips\first.mp4"),
            PathBuf::from(r"C:\clips\second.mkv"),
        ];

        let mut sent = false;
        for _ in 0..20 {
            if try_send_to_running_instance(&pipe, &expected) {
                sent = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(sent, "client should connect to running named pipe server");

        let received = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("server should receive sent paths");
        assert_eq!(received, expected);
    }

    #[test]
    fn a_server_stops_while_another_listens_on_the_same_pipe() {
        for newest_first in [true, false] {
            let pipe = format!(
                r"\\.\pipe\Shear.TestIpcStop.{}.{newest_first}",
                std::process::id()
            );
            let mut servers = Vec::new();
            for _ in 0..2 {
                servers.push(IpcServer::start(pipe.clone(), |_| {}));
                std::thread::sleep(Duration::from_millis(50));
            }
            if newest_first {
                servers.reverse();
            }
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                for server in servers {
                    drop(server);
                    let _ = tx.send(());
                }
            });
            for _ in 0..2 {
                rx.recv_timeout(Duration::from_secs(5))
                    .expect("the server should stop");
            }
        }
    }
}
