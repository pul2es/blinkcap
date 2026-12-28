//! Fetching over HTTP with WinHTTP. It has the certificates and the proxy of Windows, setup
//! scripts included, and never follows a redirect from a secure address to one that is not.
//! Every call blocks.

use std::ffi::c_void;
use std::fmt;
use std::ptr;

use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::{
    ERROR_WINHTTP_SECURE_FAILURE, INTERNET_DEFAULT_HTTP_PORT, INTERNET_DEFAULT_HTTPS_PORT,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetTimeouts,
};
use windows::core::{Error, HRESULT, HSTRING, PCWSTR, w};

const CONNECT: i32 = 15_000;
/// A server that says nothing for this long is taken for gone.
const SILENCE: i32 = 30_000;

#[derive(Debug)]
pub enum NetError {
    /// No answer, or the connection broke.
    NoConnection(String),
    /// The server could not prove who it is.
    Insecure,
    Status(u32),
    Address,
    TooLarge,
    Stopped,
}

/// The reason only, to be put behind "Couldn't ...: ".
impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::NoConnection(host) => write!(f, "no connection to {host}"),
            NetError::Insecure => {
                f.write_str("the secure connection was refused; check the date and time")
            }
            NetError::Status(code) => write!(f, "the server answered with error {code}"),
            NetError::Address => f.write_str("the address makes no sense"),
            NetError::TooLarge => f.write_str("the file is larger than it can be"),
            NetError::Stopped => f.write_str("it was stopped"),
        }
    }
}

/// The whole answer, if it is not longer than `limit`. `seen` gets the bytes so far and says
/// whether to go on.
pub fn get(
    url: &str,
    limit: usize,
    mut seen: impl FnMut(usize) -> bool,
) -> Result<Vec<u8>, NetError> {
    let Address {
        secure,
        host,
        port,
        path,
    } = Address::of(url).ok_or(NetError::Address)?;
    let failed = |error: Error| {
        if error.code() == HRESULT::from_win32(ERROR_WINHTTP_SECURE_FAILURE) {
            NetError::Insecure
        } else {
            NetError::NoConnection(host.into())
        }
    };
    let last = || {
        failed(Error::from(HRESULT::from_win32(
            unsafe { GetLastError() }.0,
        )))
    };

    let agent = HSTRING::from(concat!("Blinkcap/", env!("CARGO_PKG_VERSION")));
    let (server, path) = (HSTRING::from(host), HSTRING::from(path));
    // SAFETY: the texts and the buffers live until each call returns, and each handle is closed
    // once, after those that were made from it.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            &agent,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))
        .ok_or_else(last)?;
        WinHttpSetTimeouts(session.0, CONNECT, CONNECT, SILENCE, SILENCE).map_err(failed)?;
        let connection =
            Handle::new(WinHttpConnect(session.0, &server, port, 0)).ok_or_else(last)?;
        let flags = if secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &path,
            PCWSTR::null(),
            PCWSTR::null(),
            ptr::null(),
            flags,
        ))
        .ok_or_else(last)?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(failed)?;
        WinHttpReceiveResponse(request.0, ptr::null_mut()).map_err(failed)?;

        let mut status = 0u32;
        let mut size = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast()),
            &mut size,
            ptr::null_mut(),
        )
        .map_err(failed)?;
        if status != 200 {
            return Err(NetError::Status(status));
        }

        let mut whole = Vec::new();
        let mut buffer = vec![0u8; 64 * 1024];
        loop {
            if !seen(whole.len()) {
                return Err(NetError::Stopped);
            }
            let mut read = 0;
            WinHttpReadData(
                request.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut read,
            )
            .map_err(failed)?;
            if read == 0 {
                return Ok(whole);
            }
            whole.extend_from_slice(&buffer[..read as usize]);
            if whole.len() > limit {
                return Err(NetError::TooLarge);
            }
        }
    }
}

struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void) -> Option<Handle> {
        (!handle.is_null()).then_some(Handle(handle))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: it is ours and was not closed before.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

struct Address<'a> {
    secure: bool,
    host: &'a str,
    port: u16,
    path: String,
}

impl Address<'_> {
    /// Enough for our own addresses: no user, no IPv6.
    fn of(url: &str) -> Option<Address<'_>> {
        let (secure, rest) = match url.strip_prefix("https://") {
            Some(rest) => (true, rest),
            None => (false, url.strip_prefix("http://")?),
        };
        let (server, path) = rest.split_once('/').unwrap_or((rest, ""));
        let (host, port) = match server.split_once(':') {
            Some((host, port)) => (host, port.parse().ok()?),
            None if secure => (server, INTERNET_DEFAULT_HTTPS_PORT),
            None => (server, INTERNET_DEFAULT_HTTP_PORT),
        };
        (!host.is_empty()).then(|| Address {
            secure,
            host,
            port,
            path: format!("/{path}"),
        })
    }
}
