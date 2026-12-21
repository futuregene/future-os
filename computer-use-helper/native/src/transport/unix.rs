use crate::app::App;
use crate::backend::Backend;
use crate::transport::TransportError;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Matches the Agent/CLI contract and the macOS Swift helper:
/// explicit override, then FUTURE_HOME/run/computer-use.sock, then
/// HOME/.future/run/computer-use.sock.
pub fn socket_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("FUTURE_COMPUTER_USE_SOCKET") {
        if !explicit.trim().is_empty() {
            return PathBuf::from(explicit);
        }
    }
    if let Ok(home) = std::env::var("FUTURE_HOME") {
        if !home.trim().is_empty() {
            return PathBuf::from(home).join("run").join("computer-use.sock");
        }
    }
    let home = std::env::var("HOME")
        .ok()
        .filter(|h| !h.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".future").join("run").join("computer-use.sock")
}

fn existing_helper_running(path: &Path) -> bool {
    UnixStream::connect(path).is_ok()
}

pub fn run_server<B: Backend>(app: &mut App<B>) -> Result<(), String> {
    let path = socket_path();
    if existing_helper_running(&path) {
        // A helper already serves this FutureOS home; never steal its socket.
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create socket directory {}: {e}", parent.display()))?;
        }
    }
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    let listener =
        UnixListener::bind(&path).map_err(|e| format!("bind {}: {e}", path.display()))?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| format!("chmod {}: {e}", path.display()))?;

    for stream in listener.incoming() {
        let stream = match stream {
            Ok(stream) => stream,
            Err(error) => {
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
        };
        let _ = handle_connection(app, stream);
        if app.exit_requested {
            break;
        }
    }
    let _ = std::fs::remove_file(&path);
    Ok(())
}

fn handle_connection<B: Backend>(app: &mut App<B>, stream: UnixStream) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(45)));
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let read = reader.read_line(&mut line)?;
    if read == 0 {
        return Ok(());
    }
    let response = app.handle_line(&line);
    writer.write_all(response.to_string().as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

pub fn request_once(payload: &str) -> Result<String, String> {
    request_once_timeout(payload, 5_000)
}

pub fn request_once_timeout(payload: &str, wait_ms: u32) -> Result<String, String> {
    request_once_detailed(payload, wait_ms).map_err(|error| error.message)
}

pub fn request_once_detailed(payload: &str, wait_ms: u32) -> Result<String, TransportError> {
    let _ = wait_ms;
    let path = socket_path();
    let stream = UnixStream::connect(&path)
        .map_err(|e| TransportError::not_connected(format!("connect {}: {e}", path.display())))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(45)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut writer = stream
        .try_clone()
        .map_err(|e| TransportError::after_connect(format!("clone helper socket: {e}")))?;
    let line = format!("{}\n", payload.trim());
    writer
        .write_all(line.as_bytes())
        .map_err(|e| TransportError::after_connect(format!("write request: {e}")))?;
    writer.flush().ok();
    let mut reader = BufReader::new(stream);
    let mut response = String::new();
    let read = reader
        .read_line(&mut response)
        .map_err(|e| TransportError::after_connect(format!("read response: {e}")))?;
    if read == 0 {
        return Err(TransportError::after_connect(
            "helper closed the connection without a response",
        ));
    }
    Ok(response.trim().to_string())
}
