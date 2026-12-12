//! Lightweight WinHTTP client powering `InternalWh_GetUrlContent`, `InternalWh_FreeUrlContent`,
//! Windhawk online symbol cache fetches, and Microsoft Symbol Server PDB downloads.
//! Zero TLS/OpenSSL/rustls crate overhead inside injected target processes.

use crate::abi::{pcwstr_to_string, to_wide_null, WH_GET_URL_CONTENT_OPTIONS, WH_URL_CONTENT};
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::Write;
use std::mem::{size_of, zeroed};
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpCrackUrl, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts, URL_COMPONENTS,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

pub struct HttpResponse {
    pub status_code: i32,
    pub body: Vec<u8>,
}

/// Perform a synchronous HTTP/HTTPS GET using native Windows WinHTTP.
pub fn http_get(url: &str, timeout_ms: i32) -> Result<HttpResponse, String> {
    let url_w = to_wide_null(url);
    let url_chars = url_w.len().saturating_sub(1);

    let mut host_buf = vec![0u16; 512];
    let mut path_buf = vec![0u16; 2048];
    let mut extra_buf = vec![0u16; 2048];

    let mut comps: URL_COMPONENTS = unsafe { zeroed() };
    comps.dwStructSize = size_of::<URL_COMPONENTS>() as u32;
    comps.lpszHostName = host_buf.as_mut_ptr();
    comps.dwHostNameLength = host_buf.len() as u32;
    comps.lpszUrlPath = path_buf.as_mut_ptr();
    comps.dwUrlPathLength = path_buf.len() as u32;
    comps.lpszExtraInfo = extra_buf.as_mut_ptr();
    comps.dwExtraInfoLength = extra_buf.len() as u32;

    let ok = unsafe { WinHttpCrackUrl(url_w.as_ptr(), url_chars as u32, 0, &mut comps) };
    if ok == 0 {
        return Err(format!("WinHttpCrackUrl failed for '{}'", url));
    }

    let is_https = comps.nScheme == 2; // INTERNET_SCHEME_HTTPS == 2
    let port = comps.nPort;
    let host_len = comps.dwHostNameLength as usize;
    let path_len = comps.dwUrlPathLength as usize;
    let extra_len = comps.dwExtraInfoLength as usize;

    let mut host_w = Vec::with_capacity(host_len + 1);
    host_w.extend_from_slice(&host_buf[..host_len]);
    host_w.push(0);

    let mut full_path_w = Vec::with_capacity(path_len + extra_len + 2);
    if path_len == 0 {
        full_path_w.push(b'/' as u16);
    } else {
        full_path_w.extend_from_slice(&path_buf[..path_len]);
    }
    if extra_len > 0 {
        full_path_w.extend_from_slice(&extra_buf[..extra_len]);
    }
    full_path_w.push(0);

    let ua_w = to_wide_null("WindhawkRust/1.0");
    let mut h_session = unsafe {
        WinHttpOpen(
            ua_w.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        )
    };
    if h_session.is_null() {
        h_session = unsafe {
            WinHttpOpen(
                ua_w.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                null(),
                null(),
                0,
            )
        };
    }
    if h_session.is_null() {
        return Err("WinHttpOpen failed".to_string());
    }
    let session = WinHttpHandle(h_session);

    unsafe {
        WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms * 2);
        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        WinHttpSetOption(
            session.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );
    }

    let h_connect = unsafe { WinHttpConnect(session.0, host_w.as_ptr(), port, 0) };
    if h_connect.is_null() {
        return Err(format!("WinHttpConnect failed for '{}'", url));
    }
    let connect = WinHttpHandle(h_connect);

    let verb_w = to_wide_null("GET");
    let flags = if is_https { WINHTTP_FLAG_SECURE } else { 0 };
    let h_request = unsafe {
        WinHttpOpenRequest(
            connect.0,
            verb_w.as_ptr(),
            full_path_w.as_ptr(),
            null(),
            null(),
            null(),
            flags,
        )
    };
    if h_request.is_null() {
        return Err(format!("WinHttpOpenRequest failed for '{}'", url));
    }
    let request = WinHttpHandle(h_request);

    // Also set redirect policy on the request handle for cross-scheme redirects (HTTP -> HTTPS).
    unsafe {
        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );
    }

    let sent = unsafe { WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) };
    if sent == 0 {
        return Err(format!("WinHttpSendRequest failed for '{}'", url));
    }

    let recv = unsafe { WinHttpReceiveResponse(request.0, null_mut()) };
    if recv == 0 {
        return Err(format!("WinHttpReceiveResponse failed for '{}'", url));
    }

    let mut status_code: u32 = 0;
    let mut status_size: u32 = size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status_code as *mut u32 as *mut c_void,
            &mut status_size,
            null_mut(),
        );
    }

    let mut body = Vec::new();
    loop {
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(request.0, &mut avail) } == 0 {
            return Err(format!("WinHttpQueryDataAvailable failed for '{}'", url));
        }
        if avail == 0 {
            break;
        }
        let chunk_len = avail as usize;
        let old_len = body.len();
        body.resize(old_len + chunk_len, 0);
        let mut read: u32 = 0;
        if unsafe {
            WinHttpReadData(
                request.0,
                body[old_len..].as_mut_ptr() as *mut c_void,
                avail,
                &mut read,
            )
        } == 0
        {
            return Err(format!("WinHttpReadData failed for '{}'", url));
        }
        body.truncate(old_len + read as usize);
        if read == 0 {
            break;
        }
    }

    Ok(HttpResponse {
        status_code: status_code as i32,
        body,
    })
}

/// Stream an HTTP/HTTPS GET response directly to `dest_path` in 64 KiB chunks so large files
/// (such as 20-30 MB Microsoft `.pdb` files) never allocate multi-megabyte buffers in process RAM.
/// If `required_prefix` is `Some(magic)`, verifies the response starts with `magic` before writing.
pub fn http_get_to_file(
    url: &str,
    timeout_ms: i32,
    dest_path: &Path,
    required_prefix: Option<&[u8]>,
) -> Result<(i32, usize), String> {
    let url_w = to_wide_null(url);
    let url_chars = url_w.len().saturating_sub(1);

    let mut host_buf = vec![0u16; 512];
    let mut path_buf = vec![0u16; 2048];
    let mut extra_buf = vec![0u16; 2048];

    let mut comps: URL_COMPONENTS = unsafe { zeroed() };
    comps.dwStructSize = size_of::<URL_COMPONENTS>() as u32;
    comps.lpszHostName = host_buf.as_mut_ptr();
    comps.dwHostNameLength = host_buf.len() as u32;
    comps.lpszUrlPath = path_buf.as_mut_ptr();
    comps.dwUrlPathLength = path_buf.len() as u32;
    comps.lpszExtraInfo = extra_buf.as_mut_ptr();
    comps.dwExtraInfoLength = extra_buf.len() as u32;

    if unsafe { WinHttpCrackUrl(url_w.as_ptr(), url_chars as u32, 0, &mut comps) } == 0 {
        return Err(format!("WinHttpCrackUrl failed for '{}'", url));
    }

    let is_https = comps.nScheme == 2;
    let port = comps.nPort;
    let host_len = comps.dwHostNameLength as usize;
    let path_len = comps.dwUrlPathLength as usize;
    let extra_len = comps.dwExtraInfoLength as usize;

    let mut host_w = Vec::with_capacity(host_len + 1);
    host_w.extend_from_slice(&host_buf[..host_len]);
    host_w.push(0);

    let mut full_path_w = Vec::with_capacity(path_len + extra_len + 2);
    if path_len == 0 {
        full_path_w.push(b'/' as u16);
    } else {
        full_path_w.extend_from_slice(&path_buf[..path_len]);
    }
    if extra_len > 0 {
        full_path_w.extend_from_slice(&extra_buf[..extra_len]);
    }
    full_path_w.push(0);

    let ua_w = to_wide_null("WindhawkRust/1.0");
    let mut h_session = unsafe {
        WinHttpOpen(
            ua_w.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        )
    };
    if h_session.is_null() {
        h_session = unsafe {
            WinHttpOpen(
                ua_w.as_ptr(),
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                null(),
                null(),
                0,
            )
        };
    }
    if h_session.is_null() {
        return Err("WinHttpOpen failed".to_string());
    }
    let session = WinHttpHandle(h_session);

    unsafe {
        WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms * 2);
        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        WinHttpSetOption(
            session.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );
    }

    let h_connect = unsafe { WinHttpConnect(session.0, host_w.as_ptr(), port, 0) };
    if h_connect.is_null() {
        return Err(format!("WinHttpConnect failed for '{}'", url));
    }
    let connect = WinHttpHandle(h_connect);

    let verb_w = to_wide_null("GET");
    let flags = if is_https { WINHTTP_FLAG_SECURE } else { 0 };
    let h_request = unsafe {
        WinHttpOpenRequest(
            connect.0,
            verb_w.as_ptr(),
            full_path_w.as_ptr(),
            null(),
            null(),
            null(),
            flags,
        )
    };
    if h_request.is_null() {
        return Err(format!("WinHttpOpenRequest failed for '{}'", url));
    }
    let request = WinHttpHandle(h_request);

    unsafe {
        let policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_REDIRECT_POLICY,
            &policy as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );
    }

    if unsafe { WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) } == 0 {
        return Err(format!("WinHttpSendRequest failed for '{}'", url));
    }
    if unsafe { WinHttpReceiveResponse(request.0, null_mut()) } == 0 {
        return Err(format!("WinHttpReceiveResponse failed for '{}'", url));
    }

    let mut status_code: u32 = 0;
    let mut status_size: u32 = size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            &mut status_code as *mut u32 as *mut c_void,
            &mut status_size,
            null_mut(),
        );
    }
    if status_code != 200 {
        return Ok((status_code as i32, 0));
    }

    if let Some(parent) = dest_path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let mut chunk_buf = [0u8; 65536];
    let mut file_opt: Option<File> = None;
    let mut prefix_buf: Vec<u8> = Vec::new();
    let mut total_written = 0usize;

    loop {
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(request.0, &mut avail) } == 0 {
            return Err(format!("WinHttpQueryDataAvailable failed for '{}'", url));
        }
        if avail == 0 {
            break;
        }
        let mut remaining = avail as usize;
        while remaining > 0 {
            let to_read = remaining.min(chunk_buf.len()) as u32;
            let mut read: u32 = 0;
            if unsafe {
                WinHttpReadData(
                    request.0,
                    chunk_buf.as_mut_ptr() as *mut c_void,
                    to_read,
                    &mut read,
                )
            } == 0
            {
                return Err(format!("WinHttpReadData failed for '{}'", url));
            }
            if read == 0 {
                break;
            }
            let slice = &chunk_buf[..read as usize];
            remaining -= read as usize;

            if let Some(ref mut f) = file_opt {
                f.write_all(slice)
                    .map_err(|e| format!("write file '{}': {}", dest_path.display(), e))?;
                total_written += slice.len();
            } else if let Some(req_prefix) = required_prefix {
                prefix_buf.extend_from_slice(slice);
                if prefix_buf.len() >= req_prefix.len() {
                    if !prefix_buf.starts_with(req_prefix) {
                        return Err("Downloaded payload failed magic header validation".to_string());
                    }
                    let mut f = File::create(dest_path)
                        .map_err(|e| format!("create file '{}': {}", dest_path.display(), e))?;
                    f.write_all(&prefix_buf)
                        .map_err(|e| format!("write file '{}': {}", dest_path.display(), e))?;
                    total_written += prefix_buf.len();
                    prefix_buf.clear();
                    prefix_buf.shrink_to_fit();
                    file_opt = Some(f);
                }
            } else {
                let mut f = File::create(dest_path)
                    .map_err(|e| format!("create file '{}': {}", dest_path.display(), e))?;
                f.write_all(slice)
                    .map_err(|e| format!("write file '{}': {}", dest_path.display(), e))?;
                total_written += slice.len();
                file_opt = Some(f);
            }
        }
    }

    if file_opt.is_none() {
        if let Some(req_prefix) = required_prefix {
            if !prefix_buf.starts_with(req_prefix) {
                return Err("Downloaded payload too small or failed header check".to_string());
            }
        }
        let mut f = File::create(dest_path)
            .map_err(|e| format!("create file '{}': {}", dest_path.display(), e))?;
        if !prefix_buf.is_empty() {
            f.write_all(&prefix_buf)
                .map_err(|e| format!("write file '{}': {}", dest_path.display(), e))?;
            total_written += prefix_buf.len();
        }
    }

    Ok((status_code as i32, total_written))
}

/// Heap-owned wrapper whose first field at offset 0 is the C ABI `WH_URL_CONTENT`.
#[repr(C)]
struct OwnedUrlContent {
    abi: WH_URL_CONTENT,
    _backing: Vec<u8>,
}

/// Implements `InternalWh_GetUrlContent`.
pub unsafe fn get_url_content(
    url: *const u16,
    options: *const WH_GET_URL_CONTENT_OPTIONS,
) -> *const WH_URL_CONTENT {
    let Some(url_str) = pcwstr_to_string(url) else {
        return null();
    };

    let target_file = if !options.is_null() {
        let opts = &*options;
        if opts.options_size >= size_of::<WH_GET_URL_CONTENT_OPTIONS>()
            && !opts.target_file_path.is_null()
        {
            pcwstr_to_string(opts.target_file_path).filter(|s| !s.is_empty())
        } else {
            None
        }
    } else {
        None
    };

    if let Some(file_path) = target_file {
        let p = Path::new(&file_path);
        let (status_code, written) = match http_get_to_file(&url_str, 15_000, p, None) {
            Ok(r) => r,
            Err(_) => return null(),
        };
        let owned = Box::new(OwnedUrlContent {
            abi: WH_URL_CONTENT {
                data: null(),
                length: written,
                status_code,
            },
            _backing: Vec::new(),
        });
        return Box::into_raw(owned) as *const WH_URL_CONTENT;
    }

    let resp = match http_get(&url_str, 15_000) {
        Ok(r) => r,
        Err(_) => return null(),
    };

    let content_len = resp.body.len();
    let mut backing = resp.body;
    // Append a trailing NUL byte (not counted in `length`) for safety with C string consumers.
    backing.push(0);
    let data_ptr = backing.as_ptr();

    let owned = Box::new(OwnedUrlContent {
        abi: WH_URL_CONTENT {
            data: data_ptr,
            length: content_len,
            status_code: resp.status_code,
        },
        _backing: backing,
    });
    Box::into_raw(owned) as *const WH_URL_CONTENT
}

/// Implements `InternalWh_FreeUrlContent`.
pub unsafe fn free_url_content(content: *const WH_URL_CONTENT) {
    if content.is_null() {
        return;
    }
    let _ = Box::from_raw(content as *mut OwnedUrlContent);
}
