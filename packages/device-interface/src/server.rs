// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: MIT OR Apache-2.0

//! A small blocking server a pack program can use: one thread per connection, one request per line, and event
//! streams for `subscribe`.

use crate::services::Service;
use crate::{codes, read_message, write_message, ErrorBody, Event, Request, Response};
use crate::{PROTOCOL_VERSION, SUBSCRIBE};
use serde_json::Value;
use std::io::BufReader;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread::JoinHandle;

/// What a pack program implements.
pub trait Handler: Send + Sync + 'static {
    /// Answers one request of `service` (including `hello`).
    fn handle(&self, service: Service, method: &str, params: &Value) -> Result<Value, ErrorBody>;

    /// Starts an event stream for `service`. The connection carries the events until the receiver ends or the
    /// kernel hangs up.
    fn subscribe(&self, service: Service) -> Result<Receiver<Event>, ErrorBody> {
        Err(ErrorBody::unsupported(format!(
            "The {service} service has no events."
        )))
    }
}

/// A listening socket and its accept thread.
pub struct Running {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
}

impl Running {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stops accepting and removes the socket file. Open connections end when their peer hangs up.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wake the accept loop so it sees the flag. When the socket file is already gone (its directory was
        // removed) nothing can reach the listener any more: the accept thread is left blocked rather than joined.
        let woke = UnixStream::connect(&self.path).is_ok();
        if let Some(accept) = self.accept.take() {
            if woke {
                let _ = accept.join();
            }
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.accept.is_some() {
            self.shutdown();
        }
    }
}

/// Binds `path` (replacing a stale socket file) and serves `handler` on it from a background thread.
pub fn spawn(path: &Path, handler: Arc<dyn Handler>) -> std::io::Result<Running> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {
            std::fs::remove_file(path)?;
        }
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("refusing to replace non-socket path {}", path.display()),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(path)?;
    let stop = Arc::new(AtomicBool::new(false));
    let accept_stop = stop.clone();
    let accept = std::thread::Builder::new()
        .name("device-pack-accept".into())
        .spawn(move || {
            for stream in listener.incoming() {
                if accept_stop.load(Ordering::Acquire) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let handler = handler.clone();
                let _ = std::thread::Builder::new()
                    .name("device-pack-conn".into())
                    .spawn(move || serve_connection(stream, handler.as_ref()));
            }
        })?;
    Ok(Running {
        path: path.to_path_buf(),
        stop,
        accept: Some(accept),
    })
}

/// Serves one connection until the peer hangs up.
pub fn serve_connection(stream: UnixStream, handler: &dyn Handler) {
    let Ok(write_half) = stream.try_clone() else {
        return;
    };
    let mut writer = write_half;
    let mut reader = BufReader::new(stream);
    loop {
        let request: Request = match read_message(&mut reader) {
            Ok(Some(request)) => request,
            Ok(None) => return,
            Err(error) => {
                let _ = write_message(
                    &mut writer,
                    &Response::err(
                        0,
                        ErrorBody::new(codes::INVALID_REQUEST, error.to_string(), false),
                    ),
                );
                return;
            }
        };
        let id = request.id;
        let answer = check(&request).and_then(|service| {
            if request.method == SUBSCRIBE {
                return handler
                    .subscribe(service)
                    .map(|events| (service, Some(events)));
            }
            Ok((service, None))
        });
        match answer {
            Err(error) => {
                if write_message(&mut writer, &Response::err(id, error)).is_err() {
                    return;
                }
            }
            Ok((_, Some(events))) => {
                if write_message(&mut writer, &Response::ok(id, Value::Bool(true))).is_err() {
                    return;
                }
                for event in events {
                    if write_message(&mut writer, &event).is_err() {
                        return;
                    }
                }
                return;
            }
            Ok((service, None)) => {
                let response = match handler.handle(service, &request.method, &request.params) {
                    Ok(result) => Response::ok(id, result),
                    Err(error) => Response::err(id, error),
                };
                if write_message(&mut writer, &response).is_err() {
                    return;
                }
            }
        }
    }
}

fn check(request: &Request) -> Result<Service, ErrorBody> {
    if request.v != PROTOCOL_VERSION {
        return Err(ErrorBody::new(
            codes::VERSION_MISMATCH,
            format!(
                "This pack speaks device service v{PROTOCOL_VERSION}, not v{}.",
                request.v
            ),
            false,
        ));
    }
    Service::parse(&request.service)
        .ok_or_else(|| ErrorBody::unsupported(format!("No `{}` service here.", request.service)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    struct NoopHandler;

    impl Handler for NoopHandler {
        fn handle(&self, _: Service, _: &str, _: &Value) -> Result<Value, ErrorBody> {
            Ok(Value::Null)
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "chariox-devif-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn spawn_refuses_to_remove_non_socket_file_and_dangling_symlink() {
        let dir = temp_dir("spawn-guard");
        let regular = dir.join("keep.txt");
        std::fs::write(&regular, b"important").unwrap();
        let err = spawn(&regular, Arc::new(NoopHandler))
            .err()
            .expect("regular file must not be overwritten");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&regular).unwrap(), b"important");

        let dangling = dir.join("dangling.sock");
        symlink(dir.join("missing.target"), &dangling).unwrap();
        let err = spawn(&dangling, Arc::new(NoopHandler))
            .err()
            .expect("dangling symlink must not be unlinked");
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(std::fs::symlink_metadata(&dangling)
            .unwrap()
            .file_type()
            .is_symlink());

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
