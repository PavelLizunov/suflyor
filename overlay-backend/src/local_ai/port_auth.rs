//! Interlock authenticated loopback sends with managed server starts.
//! The registry holds no secrets. Its mutex never spans a spawn or an await.
use std::collections::BTreeMap;
use std::process::{Child, Command};
use std::sync::{Mutex, MutexGuard};

use anyhow::{bail, Result};

enum PortUse {
    Sending(usize),
    Starting,
    // An unavailable start token still blocks credentials, but can never
    // authorize a private request. A PID alone can be recycled.
    Managed { pid: u32, started: Option<u64> },
}

static PORTS: Mutex<BTreeMap<u16, PortUse>> = Mutex::new(BTreeMap::new());

/// Deliberately broader than the allowlist used for server ownership. URL
/// spelling, path and scheme must not let a credential cross a local port.
pub(crate) fn loopback_port(base: &str) -> Option<u16> {
    let url = url::Url::parse(base.trim()).ok()?;
    let local = match url.host()? {
        url::Host::Domain(name) => name.trim_end_matches('.').eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => {
            ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    };
    local.then(|| url.port_or_known_default()).flatten()
}

fn ports(port: u16) -> MutexGuard<'static, BTreeMap<u16, PortUse>> {
    let lock = || PORTS.lock().unwrap_or_else(|p| p.into_inner());
    let map = lock();
    let Some(&PortUse::Managed { pid, .. }) = map.get(&port) else {
        return map;
    };
    // A crash can precede process cleanup. Don't hold the registry lock while
    // inspecting a PID, or release another launch's reservation on return.
    drop(map);
    #[cfg(windows)]
    let alive = super::is_pid_alive(pid);
    #[cfg(not(windows))]
    let alive = super::pid_is_alive(pid);
    let mut map = lock();
    if !alive
        && matches!(map.get(&port), Some(PortUse::Managed { pid: current, .. }) if *current == pid)
    {
        map.remove(&port);
    }
    map
}

struct Starting(Option<u16>);

impl Starting {
    fn reserve(port: u16) -> Result<Self> {
        let mut map = ports(port);
        if map.contains_key(&port) {
            bail!("local engine port is still in use");
        }
        map.insert(port, PortUse::Starting);
        Ok(Self(Some(port)))
    }

    fn started(mut self, pid: u32) {
        if let Some(port) = self.0.take() {
            let started = super::process_start_time_token(pid);
            ports(port).insert(port, PortUse::Managed { pid, started });
        }
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        if let Some(port) = self.0 {
            PORTS
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&port);
        }
    }
}

pub(super) fn spawn_server(cmd: &mut Command, port: u16) -> Result<Child> {
    let reservation = Starting::reserve(port)?;
    let child = super::spawn_owned(cmd)?;
    reservation.started(child.id());
    Ok(child)
}

/// Only actual launches by this host can authorize private work. A profile,
/// a successful health check or a stale on-disk PID file cannot grant it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct LiveServer {
    port: u16,
    process: super::OwnedProcessRecord,
}

impl LiveServer {
    fn recorded(port: u16) -> Option<Self> {
        let map = PORTS.lock().ok()?;
        let &PortUse::Managed {
            pid,
            started: Some(start_time),
        } = map.get(&port)?
        else {
            return None;
        };
        Some(Self {
            port,
            process: super::OwnedProcessRecord { pid, start_time },
        })
    }

    pub(crate) fn for_url(base: &str) -> Option<Self> {
        Self::recorded(super::private_answer_port(base)?)
    }

    /// Recheck after connecting, before writing request bytes, and again
    /// when the final consumer claims the response. No registry lock spans I/O.
    pub(crate) fn current(self) -> bool {
        let pid = self.process.pid;
        super::pid_solely_owns_port(pid, self.port)
            && super::process_start_time_token(pid) == Some(self.process.start_time)
            && Self::recorded(self.port) == Some(self)
    }
}

#[must_use]
pub(crate) struct Credential<'a> {
    pub(crate) value: &'a str,
    port: Option<u16>,
}

impl Drop for Credential<'_> {
    fn drop(&mut self) {
        let Some(port) = self.port else { return };
        let mut map = PORTS.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(PortUse::Sending(count)) = map.get_mut(&port) {
            *count -= 1;
            if *count == 0 {
                map.remove(&port);
            }
        }
    }
}

/// Keep the permit through the HTTP send, including connection establishment.
/// A previously resolved endpoint is not proof of the port's current owner.
pub(crate) fn credential<'a>(base: &str, value: &'a str) -> Credential<'a> {
    let mut result = Credential { value, port: None };
    if !value.is_empty() {
        if let Some(port) = loopback_port(base) {
            match ports(port).entry(port).or_insert(PortUse::Sending(0)) {
                PortUse::Sending(count) => {
                    *count += 1;
                    result.port = Some(port);
                }
                PortUse::Starting | PortUse::Managed { .. } => result.value = "",
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::config::Config;

    #[test]
    fn listener_proof_is_bound_to_one_launch() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}/v1");
        assert!(LiveServer::for_url(&base).is_none());
        let pending = Starting::reserve(port).unwrap();
        assert!(LiveServer::for_url(&base).is_none());
        let pid = std::process::id();
        pending.started(pid);
        let server = LiveServer::for_url(&base).unwrap();
        assert_eq!(server.process.pid, pid);
        assert!(LiveServer::for_url(&format!("http://localhost:{port}/v1")).is_none());
        assert!(LiveServer::for_url(&format!("http://127.0.0.1:{port}/v1?remote")).is_none());
        PORTS
            .lock()
            .unwrap()
            .insert(port, PortUse::Managed { pid, started: None });
        assert!(LiveServer::for_url(&base).is_none());
        assert!(!server.current());
        assert!(credential(&base, "test").value.is_empty());
        PORTS.lock().unwrap().remove(&port);
    }

    #[test]
    fn loopback_equivalence_is_port_scoped_and_does_not_expand_ownership() {
        for host in [
            "[::1]",
            "LOCALHOST.",
            "127.0.0.2",
            "[::ffff:127.0.0.1]",
            "[::ffff:7f00:42]",
        ] {
            let url = format!("http://{host}:8090/custom/v1");
            assert_eq!(loopback_port(&url), Some(8090));
            let mut cfg = Config {
                ai_local_base_url: url.clone(),
                vision_local_bearer: "fixture".into(),
                ..Config::defaults()
            };
            super::super::model_state::retain_local_vision_token_origin(
                &mut cfg,
                super::super::LLAMA_BASE_URL,
                true,
            );
            assert_eq!(cfg.vision_local_bearer, "fixture");
            assert_eq!(loopback_port(&cfg.vision_local_base_url), Some(8090));
            super::super::model_state::retain_local_vision_token_origin(
                &mut cfg,
                super::super::STRATA_BASE_URL,
                true,
            );
            assert!(cfg.vision_local_bearer.is_empty());
        }
        for host in [
            "[::ffff:192.0.2.2]",
            "[2001:db8::1]",
            "192.0.2.1",
            "localhost.example",
        ] {
            let url = format!("http://{host}:8090/v1");
            assert!(loopback_port(&url).is_none());
        }
    }

    #[test]
    fn startup_excludes_all_in_flight_credentials_and_rolls_back_on_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://localhost:{port}/v1");
        let first = credential(&base, "one");
        let second = credential(&format!("http://[::ffff:127.0.0.1]:{port}"), "two");
        assert_eq!(first.value, "one");
        assert_eq!(second.value, "two");
        assert!(Starting::reserve(port).is_err());
        drop(first);
        assert!(Starting::reserve(port).is_err());
        drop(second);
        let pending = Starting::reserve(port).unwrap();
        assert!(credential(&base, "test").value.is_empty());
        assert_eq!(
            credential(&format!("http://example.invalid:{port}"), "test").value,
            "test"
        );
        drop(pending);
        assert_eq!(credential(&base, "test").value, "test");
    }

    #[tokio::test]
    async fn stale_vision_snapshot_and_model_listing_cannot_send_an_external_key() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let cfg = Config {
            ai_local_base_url: format!("http://127.0.0.1:{port}/v1"),
            vision_provider: "local".into(),
            vision_local_model: "fixture".into(),
            vision_local_bearer: "fixture-key".into(),
            ..Config::defaults()
        };
        let old = cfg.vision_endpoint().unwrap();
        assert_eq!(old.bearer, "fixture-key");
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..3 {
                let request = server
                    .recv_timeout(std::time::Duration::from_secs(15))
                    .unwrap()
                    .unwrap();
                seen.push(
                    request
                        .headers()
                        .iter()
                        .any(|h| h.field.equiv("Authorization")),
                );
                let body = if request.url().ends_with("/models") {
                    r#"{"data":[{"id":"fixture"}]}"#
                } else {
                    r#"{"choices":[{"message":{"content":"red, green, blue"}}]}"#
                };
                request
                    .respond(tiny_http::Response::from_string(body))
                    .unwrap();
            }
            seen
        });
        crate::ai::list_models_endpoint(&old).await.unwrap();
        let pending = Starting::reserve(port).unwrap();
        assert!(cfg.vision_endpoint().unwrap().bearer.is_empty());
        crate::vision::probe_vision_answer(&old).await.unwrap();
        pending.started(std::process::id());
        assert!(cfg.vision_endpoint().unwrap().bearer.is_empty());
        crate::ai::list_models_endpoint(&old).await.unwrap();
        PORTS.lock().unwrap().remove(&port);
        assert_eq!(handle.join().unwrap(), [true, false, false]);
        assert_eq!(cfg.vision_endpoint().unwrap().bearer, "fixture-key");
    }
}
