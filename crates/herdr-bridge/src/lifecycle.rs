//! Local herdr server lifecycle (ADR-0039, issue #719).
//!
//! hoxay ensures the local herdr server answers RPCs at connect time but
//! never owns it: no stop on exit, no second server on a live socket.
//! Socket/env resolution stays with [`crate::herdr_socket_path`] —
//! `HERDR_SOCKET` overrides are honored because both the probe RPC and
//! the spawned `herdr server` read the same environment. Remote/SSH
//! machines are out of scope (ADR-0006 connect semantics unchanged).

use std::io;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::io::SocketConnector;
use crate::{herdr_socket_path, socket_address, HerdrError};

const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const DEADLINE: Duration = Duration::from_secs(15);
const POLL: Duration = Duration::from_millis(250);

fn probe() -> Result<(), HerdrError> {
    // `session.snapshot` doubles as the cheapest "server answers" check —
    // it is the same call the session boot performs anyway.
    let connector = SocketConnector::new(socket_address(&herdr_socket_path()));
    crate::rpc(&connector, "session.snapshot", json!({}), Some(PROBE_TIMEOUT)).map(|_| ())
}

#[cfg(unix)]
fn spawn_server() -> io::Result<()> {
    use std::os::unix::process::CommandExt;
    // Own session so the server survives hoxay exit and terminal hangups
    // exactly like a TUI-detached herdr (ADR-0039 §2).
    unsafe {
        Command::new("herdr")
            .arg("server")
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
fn spawn_server() -> io::Result<()> {
    Command::new("herdr")
        .arg("server")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

fn ensure(
    probe: &dyn Fn() -> Result<(), HerdrError>,
    spawn_server: &dyn Fn() -> io::Result<()>,
    nap: &dyn Fn(Duration),
    deadline: Duration,
) -> Result<(), HerdrError> {
    if probe().is_ok() {
        return Ok(());
    }
    spawn_server().map_err(|e| {
        HerdrError::new("herdr_missing", format!("cannot start herdr server: {e}"))
    })?;
    // A server already running makes the spawned process exit benignly
    // with "already running" — the probe loop then connects to the winner.
    let start = Instant::now();
    loop {
        nap(POLL);
        if probe().is_ok() {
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
    ensure(&probe, &spawn_server, &|d| sleep(d), DEADLINE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn returns_without_spawning_when_probe_answers() {
        let spawned = Cell::new(0);
        ensure(
            &|| Ok(()),
            &|| {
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
            &|| {
                let n = probes.get() + 1;
                probes.set(n);
                if n < 3 {
                    Err(HerdrError::new("connect_failed", "down"))
                } else {
                    Ok(())
                }
            },
            &|| {
                spawned.set(spawned.get() + 1);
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
            &|| Err(HerdrError::new("connect_failed", "down")),
            &|| Err(io::Error::new(io::ErrorKind::NotFound, "no herdr")),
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
            &|| Err(HerdrError::new("connect_failed", "down")),
            &|| Ok(()),
            &|_| {},
            Duration::ZERO,
        )
        .unwrap_err();
        assert_eq!(err.code, "herdr_start_timeout");
    }
}
