//! One bounded HTTPS GET over WinHTTP, which ships with Windows and brings its own TLS and proxy
//! settings.

use std::fmt;
use std::time::{Duration, Instant};

pub struct HttpsGet<'a> {
    pub host: &'a str,
    pub path: &'a str,
    pub user_agent: &'a str,
    pub accept: &'a str,
    pub max_bytes: usize,
    /// Limits each network step. No more of the body is read once this long has passed in all.
    pub timeout: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpsError {
    /// No answer: no network, no such host, a certificate Windows rejects, or a timeout.
    NoAnswer(String),
    /// Any answer but 200 OK. Redirects are not followed, so they count.
    Status(u32),
    TooLarge,
}

impl fmt::Display for HttpsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAnswer(reason) => write!(f, "no answer ({reason})"),
            Self::Status(status) => write!(f, "HTTP status {status}"),
            Self::TooLarge => write!(f, "the answer is too large"),
        }
    }
}

impl std::error::Error for HttpsError {}

/// `read` fills the buffer from the start and returns how much it wrote, 0 at the end.
#[cfg(any(windows, test))]
fn read_bounded(
    max_bytes: usize,
    deadline: Instant,
    mut read: impl FnMut(&mut [u8]) -> Result<usize, HttpsError>,
) -> Result<Vec<u8>, HttpsError> {
    let mut body = Vec::new();
    let mut chunk = [0u8; 8 * 1024];
    loop {
        if Instant::now() >= deadline {
            return Err(HttpsError::NoAnswer("timed out".to_owned()));
        }
        let len = read(&mut chunk)?;
        if len == 0 {
            return Ok(body);
        }
        if body.len() + len > max_bytes {
            return Err(HttpsError::TooLarge);
        }
        body.extend_from_slice(&chunk[..len]);
    }
}

#[cfg(windows)]
mod win_impl {
    use std::ffi::c_void;
    use std::time::Instant;

    use windows::Win32::Networking::WinHttp::{
        INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        WINHTTP_DISABLE_AUTHENTICATION, WINHTTP_DISABLE_COOKIES, WINHTTP_DISABLE_REDIRECTS,
        WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows::core::{Error, HSTRING, PCWSTR, w};

    use super::{HttpsError, HttpsGet, read_bounded};

    const HTTP_OK: u32 = 200;

    struct Handle(*mut c_void);

    impl Handle {
        fn new(raw: *mut c_void) -> Result<Self, HttpsError> {
            if raw.is_null() {
                Err(Error::from_thread().into())
            } else {
                Ok(Self(raw))
            }
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: Closes a handle WinHTTP returned to this owner, once.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }

    impl From<Error> for HttpsError {
        fn from(err: Error) -> Self {
            Self::NoAnswer(format!("{:#010x}", err.code().0))
        }
    }

    /// Blocks until the answer is read or a limit is hit, so keep it off the UI thread.
    pub fn https_get(get: &HttpsGet<'_>) -> Result<Vec<u8>, HttpsError> {
        let deadline = Instant::now() + get.timeout;
        let step_ms = i32::try_from(get.timeout.as_millis()).unwrap_or(i32::MAX);
        let [agent, host, path, accept] =
            [get.user_agent, get.host, get.path, get.accept].map(HSTRING::from);
        let accept_types = [PCWSTR(accept.as_ptr()), PCWSTR::null()];
        let disabled =
            WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_AUTHENTICATION;

        // SAFETY: Every string and buffer outlives the call it is passed to, and WinHTTP copies
        // what it keeps. Each handle outlives the ones made from it, because locals drop in
        // reverse order. Without WINHTTP_FLAG_ASYNC each call finishes before it returns.
        unsafe {
            let session = Handle::new(WinHttpOpen(
                &agent,
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            WinHttpSetTimeouts(session.0, step_ms, step_ms, step_ms, step_ms)?;
            let connection = Handle::new(WinHttpConnect(
                session.0,
                &host,
                INTERNET_DEFAULT_HTTPS_PORT,
                0,
            ))?;
            let request = Handle::new(WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                &path,
                PCWSTR::null(),
                PCWSTR::null(),
                accept_types.as_ptr(),
                WINHTTP_FLAG_SECURE,
            ))?;
            WinHttpSetOption(
                Some(request.0.cast_const()),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&disabled.to_ne_bytes()),
            )?;
            WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;

            let mut status = 0u32;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(std::ptr::from_mut(&mut status).cast()),
                &mut status_len,
                std::ptr::null_mut(),
            )?;
            if status != HTTP_OK {
                return Err(HttpsError::Status(status));
            }
            read_bounded(get.max_bytes, deadline, |chunk| {
                let mut len = 0u32;
                WinHttpReadData(
                    request.0,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut len,
                )?;
                Ok(len as usize)
            })
        }
    }
}

#[cfg(windows)]
pub use win_impl::https_get;

#[cfg(not(windows))]
pub fn https_get(_: &HttpsGet<'_>) -> Result<Vec<u8>, HttpsError> {
    Err(HttpsError::NoAnswer("needs Windows".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn soon() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    /// Serves `total` bytes, as much as fits each time.
    fn serve(total: usize) -> impl FnMut(&mut [u8]) -> Result<usize, HttpsError> {
        let mut left = total;
        move |chunk| {
            let len = left.min(chunk.len());
            chunk[..len].fill(b'x');
            left -= len;
            Ok(len)
        }
    }

    #[test]
    fn a_body_up_to_the_limit_is_read_whole() {
        for total in [0, 1, 8 * 1024, 20_000] {
            let body = read_bounded(20_000, soon(), serve(total)).unwrap();
            assert_eq!(body, vec![b'x'; total]);
        }
    }

    #[test]
    fn a_body_over_the_limit_is_dropped_without_reading_on() {
        assert_eq!(
            read_bounded(20_000, soon(), serve(20_001)),
            Err(HttpsError::TooLarge)
        );

        let mut reads = 0;
        let endless = read_bounded(20_000, soon(), |chunk| {
            reads += 1;
            Ok(chunk.len())
        });
        assert_eq!(endless, Err(HttpsError::TooLarge));
        assert_eq!(reads, 3, "8 KiB at a time, the third read passes 20,000");
    }

    #[test]
    fn a_trickle_stops_at_the_deadline() {
        let deadline = Instant::now() + Duration::from_millis(30);
        let trickle = read_bounded(usize::MAX, deadline, |_| {
            std::thread::sleep(Duration::from_millis(5));
            Ok(1)
        });
        assert!(matches!(trickle, Err(HttpsError::NoAnswer(_))));
    }

    #[test]
    fn a_failed_read_is_an_error_and_not_a_short_body() {
        let mut first = true;
        let broken = read_bounded(100, soon(), |_| {
            if std::mem::take(&mut first) {
                Ok(10)
            } else {
                Err(HttpsError::NoAnswer("reset".to_owned()))
            }
        });
        assert_eq!(broken, Err(HttpsError::NoAnswer("reset".to_owned())));
    }
}
