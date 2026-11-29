//! Local herdr server lifecycle (ADR-0039 + #730 amendment, issue #719).
//!
//! hoxay ensures the local herdr server answers RPCs at connect time but
//! never owns it: no stop on exit, no second server on a live socket.
//! Socket/env resolution stays with [`crate::herdr_socket_path`] —
//! `HERDR_SOCKET` overrides are honored because both the probe RPC and
//! the spawned `herdr` process read the same endpoint.
//!
//! Spawn args derive from the resolved socket (#730): bare `herdr server`
//! only binds the DEFAULT session — it ignores `HERDR_SOCKET`. A
//! `<config>/sessions/<name>/herdr.sock` target needs
//! `herdr --session <name> server`; any other socket has no known
//! auto-start mapping and fails honestly (`herdr_unmanageable`) instead
//! of spawning the wrong session's server. Remote/SSH machines are out
//! of scope (ADR-0006 connect semantics unchanged).

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::io::SocketConnector;
use crate::{herdr_socket_path, herdr_socket_path_from, socket_address, HerdrError};

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const DEADLINE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(250);

fn probe(socket_path: &str) -> Result<(), HerdrError> {
    // `session.snapshot` doubles as the cheapest "server answers" check —
    // it is the same call the session boot performs anyway. The probe must
    // target the SAME socket the spawn args were derived from, not the
    // ambient env resolution.
    let connector = SocketConnector::new(socket_address(socket_path));
    crate::rpc(&connector, "session.snapshot", json!({}), Some(PROBE_TIMEOUT)).map(|_| ())
}

/// The default socket with `HERDR_SOCKET` masked out.
fn default_socket_path() -> String {
    herdr_socket_path_from(&|k| {
        if k == "HERDR_SOCKET" {
            None
        } else {
            std::env::var(k).ok()
        }
    })
}

/// `<config>/sessions/<name>/herdr.sock` → `Some(<name>)`.
fn session_name_for(path: &Path) -> Option<String> {
    if path.file_name()?.to_str()? != "herdr.sock" {
        return None;
    }
    let name_dir = path.parent()?;
    let name = name_dir.file_name()?.to_str()?;
    if name_dir.parent()?.file_name()?.to_str()? != "sessions" {
        return None;
    }
    if name.is_empty() {
        return None;
    }
    Some(name.to_string())
}

/// Map a resolved socket path to `herdr` server argv (#730), or `None`
/// when no auto-start mapping exists — the caller must not spawn.
pub fn spawn_args_for(socket_path: &str) -> Option<Vec<String>> {
    let target = PathBuf::from(socket_path);
    let fallback = PathBuf::from(default_socket_path());
    if target == fallback {
        return Some(vec!["server".to_string()]);
    }
    session_name_for(&target).map(|name| vec!["--session".to_string(), name, "server".to_string()])
}

#[cfg(unix)]
fn spawn_server(args: &[String]) -> io::Result<()> {
    use std::os::unix::process::CommandExt;
    // Own session so the server survives hoxay exit and terminal hangups
    // exactly like a TUI-detached herdr (ADR-0039 §2).
    unsafe {
        Command::new("herdr")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            })
            .spawn()
            .map(|_| ())
    }
}

#[cfg(windows)]
fn spawn_server(args: &[String]) -> io::Result<()> {
    Command::new("herdr")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

fn ensure(
    socket_path: &str,
    probe: &dyn Fn(&str) -> Result<(), HerdrError>,
    spawn_server: &dyn Fn(&[String]) -> io::Result<()>,
    nap: &dyn Fn(Duration),
    deadline: Duration,
) -> Result<(), HerdrError> {
    if probe(socket_path).is_ok() {
        return Ok(());
    }
    let Some(args) = spawn_args_for(socket_path) else {
        return Err(HerdrError::new(
            "herdr_unmanageable",
            format!("cannot auto-start herdr for socket {socket_path}: no session mapping"),
        ));
    };
    spawn_server(&args).map_err(|e| {
        HerdrError::new("herdr_missing", format!("cannot start herdr server: {e}"))
    })?;
    // A server already running makes the spawned process exit benignly
    // with "already running" — the probe loop then connects to the winner.
    let start = Instant::now();
    loop {
        nap(POLL);
        if probe(socket_path).is_ok() {
            return Ok(());
        }
        if start.elapsed() >= deadline {
            return Err(HerdrError::new(
                "herdr_start_timeout",
                format!("herdr server did not answer within {}ms", deadline.as_millis()),
            ));
        }
    }
}

/// Blocking ensure for the local endpoint — call from a worker thread
/// (the session hub already runs connect attempts off the UI thread).
pub fn ensure_local_server() -> Result<(), HerdrError> {
    let socket = herdr_socket_path();
    ensure(&socket, &probe, &spawn_server, &|d| sleep(d), DEADLINE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn default_socket_maps_to_bare_server() {
        let default = default_socket_path();
        assert_eq!(spawn_args_for(&default), Some(vec!["server".to_string()]));
    }

    #[test]
    fn named_session_socket_maps_to_session_flag() {
        // <config>/sessions/<name>/herdr.sock → --session <name> server.
        let config_dir = Path::new(&default_socket_path())
            .parent()
            .unwrap()
            .to_path_buf();
        let sock = config_dir.join("sessions").join("work").join("herdr.sock");
        assert_eq!(
            spawn_args_for(sock.to_str().unwrap()),
            Some(vec![
                "--session".to_string(),
                "work".to_string(),
                "server".to_string()
            ])
        );
    }

    #[test]
    fn arbitrary_socket_has_no_mapping() {
        assert_eq!(spawn_args_for("/tmp/forwarded/herdr.sock"), None);
        assert_eq!(
            spawn_args_for("/tmp/herdr/sessions/nested/deep/herdr.sock"),
            None
        );
    }

    #[test]
    fn unmanageable_socket_fails_without_spawning() {
        let spawned = Cell::new(0);
        let err = ensure(
            "/tmp/forwarded/herdr.sock",
            &|_| Err(HerdrError::new("connect_failed", "down")),
            &|_| {
                spawned.set(spawned.get() + 1);
                Ok(())
            },
            &|_| {},
            DEADLINE,
        )
        .unwrap_err();
        assert_eq!(err.code, "herdr_unmanageable");
        assert_eq!(spawned.get(), 0);
    }

    #[test]
    fn returns_without_spawning_when_probe_answers() {
        let spawned = Cell::new(0);
        ensure(
            &default_socket_path(),
            &|_| Ok(()),
            &|_| {
                spawned.set(spawned.get() + 1);
                Ok(())
            },
            &|_| {},
            DEADLINE,
        )
        .unwrap();
        assert_eq!(spawned.get(), 0);
    }

    #[test]
    fn spawns_once_then_resolves_when_socket_comes_up() {
        let spawned = Cell::new(0);
        let probes = Cell::new(0);
        ensure(
            &default_socket_path(),
            &|_| {
                let n = probes.get() + 1;
                probes.set(n);
                if n < 3 {
                    Err(HerdrError::new("connect_failed", "down"))
                } else {
                    Ok(())
                }
            },
            &|args| {
                spawned.set(spawned.get() + 1);
                assert_eq!(args, &["server".to_string()]);
                Ok(())
            },
            &|_| {},
            DEADLINE,
        )
        .unwrap();
        assert_eq!(spawned.get(), 1);
        assert_eq!(probes.get(), 3);
    }

    #[test]
    fn spawn_failure_is_herdr_missing() {
        let err = ensure(
            &default_socket_path(),
            &|_| Err(HerdrError::new("connect_failed", "down")),
            &|_| Err(io::Error::new(io::ErrorKind::NotFound, "no herdr")),
            &|_| {},
            DEADLINE,
        )
        .unwrap_err();
        assert_eq!(err.code, "herdr_missing");
    }

    #[test]
    fn never_answering_socket_is_herdr_start_timeout() {
        // nap advances a fake clock past the deadline immediately.
        let err = ensure(
            &default_socket_path(),
            &|_| Err(HerdrError::new("connect_failed", "down")),
            &|_| Ok(()),
            &|_| {},
            Duration::ZERO,
        )
        .unwrap_err();
        assert_eq!(err.code, "herdr_start_timeout");
    }
}
