use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceRequest {
    pub action: String,
    #[serde(default)]
    pub targets: Vec<PathBuf>,
}

impl InstanceRequest {
    pub fn show(targets: Vec<PathBuf>) -> Self {
        Self {
            action: "show".to_string(),
            targets,
        }
    }

    pub fn new_note(targets: Vec<PathBuf>) -> Self {
        Self {
            action: "new_note".to_string(),
            targets,
        }
    }

    pub fn quit() -> Self {
        Self {
            action: "quit".to_string(),
            targets: Vec::new(),
        }
    }
}

pub fn socket_path() -> PathBuf {
    dirs::runtime_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("sumi-instance.sock")
}

pub fn send_request_to_socket(path: &Path, req: &InstanceRequest) -> bool {
    let Ok(mut stream) = UnixStream::connect(path) else {
        return false;
    };
    let Ok(mut line) = serde_json::to_string(req) else {
        return false;
    };
    line.push('\n');
    if stream.write_all(line.as_bytes()).is_err() {
        return false;
    }
    let _ = stream.flush();
    true
}

/// Returns `true` if an existing Sumi daemon/instance accepted `req`.
pub fn send_to_existing_instance(req: &InstanceRequest) -> bool {
    send_request_to_socket(&socket_path(), req)
}

pub struct InstanceGuard {
    path: PathBuf,
}

impl InstanceGuard {
    pub fn start(tx: async_channel::Sender<InstanceRequest>) -> Option<Self> {
        Self::start_at(socket_path(), tx)
    }

    pub fn start_at(path: PathBuf, tx: async_channel::Sender<InstanceRequest>) -> Option<Self> {
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path).ok()?;

        thread::Builder::new()
            .name("sumi-single-instance".into())
            .spawn(move || {
                for stream_res in listener.incoming() {
                    let Ok(stream) = stream_res else {
                        break;
                    };
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        continue;
                    }
                    let req = serde_json::from_str::<InstanceRequest>(line.trim())
                        .unwrap_or_else(|_| InstanceRequest::show(Vec::new()));
                    let _ = tx.try_send(req);
                }
            })
            .ok();

        Some(Self { path })
    }
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_socket_roundtrips_json_request_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("sumi-test.sock");
        let (tx, rx) = async_channel::unbounded();

        {
            let _guard = InstanceGuard::start_at(sock.clone(), tx).expect("bind socket");
            let req = InstanceRequest::show(vec![PathBuf::from("/tmp/example.md")]);
            assert!(send_request_to_socket(&sock, &req));
            let received = rx.recv_blocking().expect("receive request");
            assert_eq!(received, req);

            let quit = InstanceRequest::quit();
            assert!(send_request_to_socket(&sock, &quit));
            assert_eq!(rx.recv_blocking().expect("receive quit"), quit);
        }

        assert!(!sock.exists());
        assert!(!send_request_to_socket(&sock, &InstanceRequest::show(Vec::new())));
    }
}
