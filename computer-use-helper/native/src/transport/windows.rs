//! Windows named-pipe transport.
//!
//! Pipe name: `\\.\pipe\futureos-computer-use-<user SID>` (plus a hash suffix
//! when FUTURE_HOME isolates an instance; FUTURE_COMPUTER_USE_SOCKET overrides
//! the full name, matching the Unix env contract). The SID suffix keeps
//! separate interactive users from colliding.

use crate::app::App;
use crate::backend::Backend;
use crate::transport::TransportError;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::ptr::null_mut;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND,
    ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PeekNamedPipe, WaitNamedPipeW,
    PIPE_NOWAIT, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::System::IO::OVERLAPPED;

fn sanitize_pipe_suffix(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if cleaned.is_empty() {
        "default".into()
    } else {
        cleaned
    }
}

pub fn current_user_sid_string() -> Option<String> {
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut needed: u32 = 0;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut needed);
        if needed == 0 {
            CloseHandle(token);
            return None;
        }
        let mut buffer = vec![0u8; needed as usize];
        if GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr() as *mut core::ffi::c_void,
            needed,
            &mut needed,
        ) == 0
        {
            CloseHandle(token);
            return None;
        }
        let token_user = &*(buffer.as_ptr() as *const TOKEN_USER);
        let mut sid_ptr: *mut u16 = null_mut();
        let ok = ConvertSidToStringSidW(token_user.User.Sid, &mut sid_ptr) != 0;
        let mut result = None;
        if ok && !sid_ptr.is_null() {
            let mut len = 0usize;
            while *sid_ptr.add(len) != 0 {
                len += 1;
            }
            let wide = std::slice::from_raw_parts(sid_ptr, len).to_vec();
            result = Some(OsString::from_wide(&wide).to_string_lossy().to_string());
            LocalFree(sid_ptr as *mut core::ffi::c_void);
        }
        CloseHandle(token);
        result
    }
}

fn fnv1a64(value: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in value.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Pipe name: `\\.\pipe\futureos-computer-use-<SID>` and, when FUTURE_HOME is
/// set for an isolated instance, `-<hash of FUTURE_HOME>` so separate FutureOS
/// homes never fight over one helper. FUTURE_COMPUTER_USE_SOCKET overrides the
/// full name.
pub fn pipe_name() -> String {
    if let Ok(explicit) = std::env::var("FUTURE_COMPUTER_USE_SOCKET") {
        if !explicit.trim().is_empty() {
            return explicit;
        }
    }
    let suffix = current_user_sid_string().unwrap_or_else(|| {
        let username = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
        sanitize_pipe_suffix(&username)
    });
    let mut name = format!(
        r"\\.\pipe\futureos-computer-use-{}",
        sanitize_pipe_suffix(&suffix)
    );
    if let Ok(future_home) = std::env::var("FUTURE_HOME") {
        if !future_home.trim().is_empty() {
            name.push_str(&format!("-{:016x}", fnv1a64(&future_home)));
        }
    }
    name
}

fn to_wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_line_from_handle(handle: HANDLE) -> Result<Vec<u8>, String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                handle,
                chunk.as_mut_ptr(),
                chunk.len() as u32,
                &mut read,
                null_mut::<OVERLAPPED>(),
            )
        };
        if ok == 0 {
            return Err(format!("ReadFile failed (error {})", unsafe {
                GetLastError()
            }));
        }
        if read == 0 {
            break;
        }
        let bytes = &chunk[..read as usize];
        if let Some(pos) = bytes.iter().position(|b| *b == b'\n') {
            buffer.extend_from_slice(&bytes[..pos]);
            break;
        }
        buffer.extend_from_slice(bytes);
        if buffer.len() > 32 * 1024 * 1024 {
            return Err("request exceeds 32 MiB".into());
        }
    }
    Ok(buffer)
}

fn write_all_handle(handle: HANDLE, mut data: &[u8]) -> Result<(), String> {
    while !data.is_empty() {
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                handle,
                data.as_ptr(),
                data.len() as u32,
                &mut written,
                null_mut::<OVERLAPPED>(),
            )
        };
        if ok == 0 {
            return Err(format!("WriteFile failed (error {})", unsafe {
                GetLastError()
            }));
        }
        if written == 0 {
            return Err("WriteFile wrote zero bytes".into());
        }
        data = &data[written as usize..];
    }
    Ok(())
}

pub fn run_server<B: Backend>(app: &mut App<B>) -> Result<(), String> {
    let name = pipe_name();
    let wide = to_wide(&name);
    let handle = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        let error = unsafe { GetLastError() };
        if error == ERROR_ACCESS_DENIED || error == ERROR_PIPE_BUSY {
            // Another helper serves this user already.
            return Ok(());
        }
        return Err(format!("CreateNamedPipeW({name}) failed (error {error})"));
    }

    loop {
        let connected = unsafe { ConnectNamedPipe(handle, null_mut::<OVERLAPPED>()) };
        if connected == 0 {
            let error = unsafe { GetLastError() };
            if error != ERROR_PIPE_CONNECTED {
                unspecified_disconnect(handle);
                continue;
            }
        }
        let result = (|| -> Result<(), String> {
            let line = read_line_from_handle(handle)?;
            if !line.is_empty() {
                let text = String::from_utf8_lossy(&line);
                let response = app.handle_line(&text);
                let mut out = response.to_string().into_bytes();
                out.push(b'\n');
                let wrote = write_all_handle(handle, &out);
                unsafe {
                    FlushFileBuffers(handle);
                }
                if wrote.is_err() {
                    if let Ok(request) = serde_json::from_str::<serde_json::Value>(text.trim()) {
                        app.release_held_for_request(&request);
                    }
                }
                wrote?;
            }
            Ok(())
        })();
        unspecified_disconnect(handle);
        if let Err(error) = result {
            // Keep serving: a malformed or dropped client must not kill the helper.
            let _ = error;
        }
        if app.exit_requested {
            break;
        }
    }
    unsafe {
        CloseHandle(handle);
    }
    Ok(())
}

fn unspecified_disconnect(handle: HANDLE) {
    unsafe {
        DisconnectNamedPipe(handle);
    }
}

fn connect_pipe(name: &str, wait_ms: u32) -> Result<HANDLE, String> {
    let wide = to_wide(name);
    let started = Instant::now();
    loop {
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                windows_sys::Win32::Foundation::GENERIC_READ
                    | windows_sys::Win32::Foundation::GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null_mut(),
                OPEN_EXISTING,
                0,
                null_mut(),
            )
        };
        if handle != INVALID_HANDLE_VALUE {
            let mode = PIPE_READMODE_BYTE | PIPE_NOWAIT;
            unsafe {
                windows_sys::Win32::System::Pipes::SetNamedPipeHandleState(
                    handle,
                    &mode,
                    null_mut(),
                    null_mut(),
                );
            }
            return Ok(handle);
        }
        let error = unsafe { GetLastError() };
        if error != ERROR_FILE_NOT_FOUND && error != ERROR_PIPE_BUSY {
            return Err(format!("CreateFileW({name}) failed (error {error})"));
        }
        if started.elapsed() >= Duration::from_millis(wait_ms as u64) {
            return Err(format!("named pipe {name} is not available"));
        }
        unsafe {
            WaitNamedPipeW(wide.as_ptr(), 50);
        }
    }
}

fn read_response_handle(handle: HANDLE, deadline: Instant) -> Result<Vec<u8>, String> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut available = 0u32;
        let ok = unsafe {
            PeekNamedPipe(
                handle,
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        };
        if ok == 0 {
            let error = unsafe { GetLastError() };
            if error == windows_sys::Win32::Foundation::ERROR_BROKEN_PIPE
                || error == windows_sys::Win32::Foundation::ERROR_BAD_PIPE
            {
                return Err("Computer Use helper closed the pipe without a response".into());
            }
            return Err(format!("PeekNamedPipe failed (error {error})"));
        }
        if available > 0 {
            let mut read = 0u32;
            let ok = unsafe {
                ReadFile(
                    handle,
                    chunk.as_mut_ptr(),
                    chunk.len().min(available as usize) as u32,
                    &mut read,
                    null_mut::<OVERLAPPED>(),
                )
            };
            if ok == 0 {
                let error = unsafe { GetLastError() };
                if error == windows_sys::Win32::Foundation::ERROR_NO_DATA {
                    continue;
                }
                return Err(format!("ReadFile failed (error {error})"));
            }
            let bytes = &chunk[..read as usize];
            if let Some(pos) = bytes.iter().position(|b| *b == b'\n') {
                buffer.extend_from_slice(&bytes[..pos]);
                return Ok(buffer);
            }
            buffer.extend_from_slice(bytes);
        } else {
            if Instant::now() >= deadline {
                return Err("timed out waiting for Computer Use helper response".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn send_request_handle(handle: HANDLE, payload: &str) -> Result<String, String> {
    let mut line = payload.trim().as_bytes().to_vec();
    line.push(b'\n');
    write_all_handle(handle, &line)?;
    let response = read_response_handle(handle, Instant::now() + Duration::from_secs(45))?;
    String::from_utf8(response).map_err(|e| format!("helper response is not UTF-8: {e}"))
}

pub fn request_once(payload: &str) -> Result<String, String> {
    request_once_timeout(payload, 5_000)
}

pub fn request_once_timeout(payload: &str, wait_ms: u32) -> Result<String, String> {
    request_once_detailed(payload, wait_ms).map_err(|error| error.message)
}

pub fn request_once_detailed(payload: &str, wait_ms: u32) -> Result<String, TransportError> {
    let name = pipe_name();
    let handle = connect_pipe(&name, wait_ms).map_err(TransportError::not_connected)?;
    let result = send_request_handle(handle, payload);
    unsafe {
        CloseHandle(handle);
    }
    result.map_err(TransportError::after_connect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_suffix_is_sanitized() {
        assert_eq!(sanitize_pipe_suffix("S-1-5-21-1"), "S-1-5-21-1");
        assert_eq!(sanitize_pipe_suffix(r"DOM\user/ .."), "DOMuser");
        assert_eq!(sanitize_pipe_suffix(""), "default");
        assert_eq!(fnv1a64(""), 0xcbf2_9ce4_8422_2325);
        assert_ne!(fnv1a64("/home/a"), fnv1a64("/home/b"));
    }
}
