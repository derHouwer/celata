// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Sending the requests of a response time measurement. The only place with a network socket for it.
//!
//! A measurement is at most [`ATTEMPTS`] TCP connection attempts, one after the other, each closed at once without
//! sending a byte. Without a connection they go to the service port of the location, with one to port
//! [`TUNNEL_PORT`] of the peer inside the tunnel, never to the public address of the connected server (that route
//! leads around the tunnel). Before **every** request the measurement checks that it may still send: the display is
//! the same, the order still stands, the block is not set (without a connection) or the way to the peer leads over
//! the tunnel (with one). If a check fails, nothing more is sent.

use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;

use crate::killswitch::{self, IP_COMMANDS};
use crate::latency::{self, Outcome, Start, Target};

/// Requests of one measurement, at most.
pub const ATTEMPTS: usize = 3;
/// Port of the peer inside the tunnel: the DNS server of the location, which answers over TCP.
pub const TUNNEL_PORT: u16 = 53;
/// Longest wait for one request. It is below the first retry of the kernel (1 s), so only one connection request
/// leaves the computer per attempt.
const REQUEST_LIMIT: Duration = Duration::from_millis(700);
/// Pause between two requests.
const PAUSE: Duration = Duration::from_millis(100);
/// Largest output of `ip` that is read.
const MAX_OUTPUT: u64 = 64 * 1024;

/// Only one measurement sends at a time.
static EXCLUSIVE: Mutex<()> = Mutex::new(());

/// The checks before a request; the real ones for [`run`], replaced in tests.
struct Checks<'a> {
    /// The display and the order still allow sending.
    allowed: &'a dyn Fn() -> bool,
    /// Are the blocking routes set? An error counts as blocked.
    blocked: &'a dyn Fn() -> io::Result<bool>,
    /// Does the way to the peer lead over the interface? An error counts as no.
    via_tunnel: &'a dyn Fn(IpAddr, &str) -> bool,
}

/// Runs the measurement of `start`. `allowed` is asked before every request.
pub fn run(start: &Start, allowed: &dyn Fn() -> bool) -> Outcome {
    run_with(
        start,
        &Checks {
            allowed,
            blocked: &killswitch::is_blocked_known,
            via_tunnel: &route_leads_over,
        },
    )
}

fn run_with(start: &Start, checks: &Checks) -> Outcome {
    if !(checks.allowed)() {
        return Outcome::Stopped;
    }
    let (address, tunnel_interface) = match &start.target {
        Target::Direct { host, port } => {
            // The name is resolved by the system, once; the first address serves all requests. A resolution cannot
            // be aborted. If it hangs, the order is void by the time it returns and nothing is sent.
            match (host.as_str(), *port).to_socket_addrs().map(|mut found| found.next()) {
                Ok(Some(address)) => (address, None),
                _ => return Outcome::Silent,
            }
        }
        Target::Tunnel { gateway, interface } => match gateway.parse::<IpAddr>() {
            Ok(ip) => (SocketAddr::new(ip, TUNNEL_PORT), Some(interface.as_str())),
            Err(_) => return Outcome::Stopped,
        },
    };
    let Some(_exclusive) = lock_until(start.deadline) else {
        return Outcome::Silent;
    };
    let mut answers = Vec::new();
    for attempt in 0..ATTEMPTS {
        if attempt > 0 {
            thread::sleep(pause(Instant::now(), start.deadline));
        }
        // The end of the whole measurement comes first: `allowed` also ends with the deadline, and running out of
        // time is no refusal. It ends with the answers so far (none: "No answer"), without another request.
        let now = Instant::now();
        if now >= start.deadline {
            break;
        }
        if !(checks.allowed)() {
            return Outcome::Stopped;
        }
        let may_send = match tunnel_interface {
            Some(interface) => (checks.via_tunnel)(address.ip(), interface),
            None => matches!((checks.blocked)(), Ok(false)),
        };
        if !may_send {
            return Outcome::Stopped;
        }
        let begun = Instant::now();
        let limit = request_limit(begun, start.deadline);
        match TcpStream::connect_timeout(&address, limit) {
            Ok(_) => answers.push(begun.elapsed()),
            // A refused connection is an answer from the other side as well.
            Err(error) if error.kind() == ErrorKind::ConnectionRefused => answers.push(begun.elapsed()),
            Err(_) => {}
        }
    }
    latency::median(&answers).map_or(Outcome::Silent, Outcome::Answered)
}

/// The wait for one request: the limit per request, but not beyond the end of the whole measurement.
fn request_limit(now: Instant, deadline: Instant) -> Duration {
    REQUEST_LIMIT
        .min(deadline.saturating_duration_since(now))
        .max(Duration::from_millis(1))
}

/// The pause before the next request: not beyond the end of the whole measurement.
fn pause(now: Instant, deadline: Instant) -> Duration {
    PAUSE.min(deadline.saturating_duration_since(now))
}

/// Takes the lock of the sending, waiting at most until `deadline`.
fn lock_until(deadline: Instant) -> Option<std::sync::MutexGuard<'static, ()>> {
    loop {
        match EXCLUSIVE.try_lock() {
            Ok(guard) => return Some(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {}
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[derive(Deserialize)]
struct Route {
    #[serde(default)]
    dev: String,
}

/// Evaluates the output of `ip -j route get <address>`: does the way lead over `interface`?
pub fn route_uses_interface(output: &str, interface: &str) -> bool {
    !interface.is_empty()
        && serde_json::from_str::<Vec<Route>>(output)
            .is_ok_and(|routes| routes.first().is_some_and(|route| route.dev == interface))
}

fn route_leads_over(peer: IpAddr, interface: &str) -> bool {
    let address = peer.to_string();
    crate::process::run(&IP_COMMANDS, &["-j", "route", "get", &address], MAX_OUTPUT)
        .is_ok_and(|output| route_uses_interface(&output, interface))
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A listener on the loopback address that counts the connections it takes.
    struct Counter {
        port: u16,
        accepted: Arc<AtomicUsize>,
        stop: Arc<std::sync::atomic::AtomicBool>,
        thread: Option<thread::JoinHandle<()>>,
    }

    impl Counter {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let accepted = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (count, halt) = (accepted.clone(), stop.clone());
            let thread = thread::spawn(move || {
                while !halt.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok(_) => {
                            count.fetch_add(1, Ordering::SeqCst);
                        }
                        Err(_) => thread::sleep(Duration::from_millis(2)),
                    }
                }
            });
            Self {
                port,
                accepted,
                stop,
                thread: Some(thread),
            }
        }

        /// The number of connections seen once the listener has had a moment to take them.
        fn seen(&self) -> usize {
            thread::sleep(Duration::from_millis(60));
            self.accepted.load(Ordering::SeqCst)
        }
    }

    impl Drop for Counter {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    fn direct(port: u16, within: Duration) -> Start {
        Start {
            number: 1,
            epoch: 1,
            target: Target::Direct {
                host: "127.0.0.1".to_owned(),
                port,
            },
            deadline: Instant::now() + within,
        }
    }

    fn free_port() -> u16 {
        TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    #[allow(clippy::unnecessary_wraps)] // the signature of the check it stands for
    fn open() -> io::Result<bool> {
        Ok(false)
    }

    fn checks<'a>(allowed: &'a dyn Fn() -> bool, blocked: &'a dyn Fn() -> io::Result<bool>) -> Checks<'a> {
        Checks {
            allowed,
            blocked,
            via_tunnel: &|_, _| true,
        }
    }

    #[test]
    fn an_answer_gives_the_middle_of_three() {
        let listener = Counter::start();
        let start = direct(listener.port, latency::WHOLE);
        let outcome = run_with(&start, &checks(&|| true, &open));
        assert!(
            matches!(outcome, Outcome::Answered(time) if time < Duration::from_millis(700)),
            "{outcome:?}"
        );
        assert_eq!(listener.seen(), 3, "three requests, no more");
    }

    #[test]
    fn a_refused_connection_is_an_answer() {
        let start = direct(free_port(), latency::WHOLE);
        let outcome = run_with(&start, &checks(&|| true, &open));
        assert!(matches!(outcome, Outcome::Answered(_)), "{outcome:?}");
    }

    #[test]
    fn allowed_is_asked_before_every_request() {
        let listener = Counter::start();
        let asked = AtomicUsize::new(0);
        let allowed = || {
            asked.fetch_add(1, Ordering::SeqCst);
            true
        };
        let start = direct(listener.port, latency::WHOLE);
        let _ = run_with(&start, &checks(&allowed, &open));
        // Once before the name is resolved and once before each of the three requests.
        assert_eq!(asked.load(Ordering::SeqCst), 1 + ATTEMPTS);
    }

    #[test]
    fn nothing_is_sent_after_the_first_refusal() {
        let listener = Counter::start();
        let asked = AtomicUsize::new(0);
        // Name, first request: yes; second request: no.
        let allowed = || asked.fetch_add(1, Ordering::SeqCst) < 2;
        let start = direct(listener.port, latency::WHOLE);
        assert_eq!(run_with(&start, &checks(&allowed, &open)), Outcome::Stopped);
        assert_eq!(listener.seen(), 1, "no further request after the refusal");
        assert_eq!(asked.load(Ordering::SeqCst), 3, "and it is not asked again");
    }

    #[test]
    fn nothing_is_sent_when_the_check_refuses_from_the_start() {
        let listener = Counter::start();
        let start = direct(listener.port, latency::WHOLE);
        assert_eq!(run_with(&start, &checks(&|| false, &open)), Outcome::Stopped);
        assert_eq!(listener.seen(), 0);
    }

    #[test]
    fn a_block_or_an_unreadable_table_stops_the_measurement() {
        let listener = Counter::start();
        let start = direct(listener.port, latency::WHOLE);
        assert_eq!(
            run_with(&start, &checks(&|| true, &|| Ok(true))),
            Outcome::Stopped,
            "blocked"
        );
        assert_eq!(
            run_with(&start, &checks(&|| true, &|| Err(io::ErrorKind::NotFound.into()))),
            Outcome::Stopped,
            "unreadable counts as blocked"
        );
        assert_eq!(listener.seen(), 0);
    }

    #[test]
    fn an_ended_deadline_sends_nothing() {
        let listener = Counter::start();
        let mut start = direct(listener.port, latency::WHOLE);
        start.deadline = Instant::now().checked_sub(Duration::from_millis(1)).unwrap();
        assert_eq!(run_with(&start, &checks(&|| true, &open)), Outcome::Silent);
        assert_eq!(listener.seen(), 0);
    }

    /// A check that ends with the deadline like `Tracker::is_current` does.
    fn until(deadline: Instant) -> impl Fn() -> bool {
        move || Instant::now() < deadline
    }

    #[test]
    fn running_out_of_time_is_no_answer_not_a_refusal() {
        let listener = Counter::start();
        // The time is over before the first request (a name lookup that hung): nothing is sent, "No answer".
        let mut start = direct(listener.port, latency::WHOLE);
        start.deadline = Instant::now() + Duration::from_millis(5);
        thread::sleep(Duration::from_millis(15));
        // The first question (before the name is resolved) still passes; afterwards the time is over.
        let deadline_check = until(start.deadline);
        let asked = AtomicUsize::new(0);
        let over = || asked.fetch_add(1, Ordering::SeqCst) == 0 || deadline_check();
        assert_eq!(run_with(&start, &checks(&over, &open)), Outcome::Silent);
        assert_eq!(listener.seen(), 0);
        // The time ends between two requests: the answers so far count.
        let start = direct(listener.port, Duration::from_millis(150));
        let over = until(start.deadline);
        let outcome = run_with(&start, &checks(&over, &open));
        // On a loaded machine nothing may have been sent yet; it is never a refusal.
        assert!(matches!(outcome, Outcome::Answered(_) | Outcome::Silent), "{outcome:?}");
        assert!(
            listener.seen() < ATTEMPTS,
            "the third request would come after the deadline"
        );
        // A refusal before the deadline stays a refusal.
        let start = direct(listener.port, latency::WHOLE);
        assert_eq!(run_with(&start, &checks(&|| false, &open)), Outcome::Stopped);
    }

    #[test]
    fn a_name_without_an_address_is_silent() {
        let start = Start {
            number: 1,
            epoch: 1,
            target: Target::Direct {
                host: "invalid.".to_owned(),
                port: 432,
            },
            deadline: Instant::now() + latency::WHOLE,
        };
        assert_eq!(run_with(&start, &checks(&|| true, &open)), Outcome::Silent);
    }

    #[test]
    fn the_wait_for_a_request_never_goes_beyond_the_end() {
        let now = Instant::now();
        assert_eq!(request_limit(now, now + latency::WHOLE), REQUEST_LIMIT);
        assert_eq!(
            request_limit(now, now + Duration::from_millis(300)),
            Duration::from_millis(300)
        );
        assert!(request_limit(now, now) >= Duration::from_millis(1), "never zero");
        assert_eq!(pause(now, now + latency::WHOLE), PAUSE);
        assert_eq!(pause(now, now + Duration::from_millis(40)), Duration::from_millis(40));
        assert_eq!(pause(now, now), Duration::ZERO);
        // Three requests and two pauses fit into the whole measurement.
        assert!(REQUEST_LIMIT * 3 + PAUSE * 2 < latency::WHOLE + Duration::from_millis(1));
    }

    #[test]
    fn a_second_measurement_waits_for_the_first_and_ends_at_its_limit() {
        let listener = Counter::start();
        let guard = EXCLUSIVE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let started = Instant::now();
        let start = direct(listener.port, Duration::from_millis(300));
        assert_eq!(run_with(&start, &checks(&|| true, &open)), Outcome::Silent);
        assert!(started.elapsed() >= Duration::from_millis(290));
        assert!(started.elapsed() < Duration::from_millis(1000));
        assert_eq!(listener.seen(), 0, "nothing was sent while the other one held the lock");
        drop(guard);
        let start = direct(listener.port, latency::WHOLE);
        assert!(matches!(
            run_with(&start, &checks(&|| true, &open)),
            Outcome::Answered(_)
        ));
    }

    #[test]
    fn a_tunnel_target_needs_the_way_over_the_interface() {
        let listener = Counter::start();
        let start = Start {
            number: 1,
            epoch: 1,
            target: Target::Tunnel {
                gateway: "127.0.0.1".to_owned(),
                interface: "vpn".to_owned(),
            },
            deadline: Instant::now() + latency::WHOLE,
        };
        let way_elsewhere = Checks {
            allowed: &|| true,
            blocked: &open,
            via_tunnel: &|_, _| false,
        };
        assert_eq!(run_with(&start, &way_elsewhere), Outcome::Stopped);
        assert_eq!(listener.seen(), 0);
        // The tunnel port is fixed; nothing listens on it here, so the outcome is a refusal or a timeout.
        let way_over = Checks {
            allowed: &|| true,
            blocked: &|| Ok(true),
            via_tunnel: &|ip, interface| ip.is_loopback() && interface == "vpn",
        };
        let outcome = run_with(&start, &way_over);
        assert!(matches!(outcome, Outcome::Answered(_) | Outcome::Silent), "{outcome:?}");
    }

    #[test]
    fn a_gateway_that_is_no_address_is_never_used() {
        for gateway in ["not-an-address", "-h", "10.0.0.1; ls", ""] {
            let start = Start {
                number: 1,
                epoch: 1,
                target: Target::Tunnel {
                    gateway: gateway.to_owned(),
                    interface: "vpn".to_owned(),
                },
                deadline: Instant::now() + latency::WHOLE,
            };
            assert_eq!(
                run_with(&start, &checks(&|| true, &open)),
                Outcome::Stopped,
                "{gateway:?}"
            );
        }
    }

    // Output of `ip -j route get` for the peer of a connection, as iproute2 prints it; the addresses are replaced.
    const OVER_TUNNEL: &str = r#"[{"dst":"10.128.0.1","dev":"vpn","table":"55555","prefsrc":"10.128.0.2","flags":[],"uid":1000,"cache":[],"metrics":[{"mtu":1392}]}]"#;
    const OVER_TUNNEL_V6: &str = r#"[{"dst":"fd00::1","from":"::","dev":"vpn","table":"55555","prefsrc":"fd00::2","metric":1024,"flags":[],"metrics":[{"mtu":1392}],"pref":"medium"}]"#;
    const OVER_NETWORK_CARD: &str = r#"[{"dst":"10.128.0.1","gateway":"192.0.2.1","dev":"eth0","prefsrc":"192.0.2.10","flags":[],"uid":1000,"cache":[]}]"#;

    #[test]
    fn the_route_is_read_from_the_output() {
        assert!(route_uses_interface(OVER_TUNNEL, "vpn"));
        assert!(route_uses_interface(OVER_TUNNEL_V6, "vpn"));
        assert!(!route_uses_interface(OVER_NETWORK_CARD, "vpn"));
        assert!(!route_uses_interface(OVER_TUNNEL, "vpn2"));
        assert!(!route_uses_interface(OVER_TUNNEL, ""));
        assert!(!route_uses_interface("", "vpn"));
        assert!(!route_uses_interface("[]", "vpn"));
        assert!(!route_uses_interface("not json", "vpn"));
        assert!(!route_uses_interface(r#"{"dev":"vpn"}"#, "vpn"));
    }
}
