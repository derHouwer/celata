// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Is a network ready? Read from the main routing table only: a default route over a real interface.
//!
//! Nothing is sent and nobody is asked. While the kill switch blocks, the service keeps its own table, so the main
//! table still shows whether the system has a way out at all.

use std::io;
use std::time::Duration;

use serde::Deserialize;

const IP_COMMANDS: [&str; 2] = ["/usr/sbin/ip", "/usr/bin/ip"];
/// Largest output of `ip` that is read.
const MAX_OUTPUT: u64 = 1024 * 1024;
/// How long Celata waits for a network before it gives up.
pub const WAIT: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
struct Route {
    #[serde(default)]
    dst: String,
    #[serde(default)]
    dev: String,
}

/// Evaluates the output of `ip -j route show default` (or `ip -6 -j route show default`): is there a default
/// route over a real interface? The loopback interface and the tunnel of the service do not count. Empty or
/// unreadable output counts as no.
pub fn has_default_route(output: &str) -> bool {
    serde_json::from_str::<Vec<Route>>(output).is_ok_and(|routes| {
        routes
            .iter()
            .any(|route| route.dst == "default" && !route.dev.is_empty() && route.dev != "lo" && route.dev != "vpn")
    })
}

fn read_default(ipv6: bool) -> io::Result<String> {
    let family: &[&str] = if ipv6 { &["-6"] } else { &[] };
    let args = [family, &["-j", "route", "show", "default"]].concat();
    crate::process::run(&IP_COMMANDS, &args, MAX_OUTPUT)
}

/// Is a network ready: a default route over a real interface, in IPv4 or IPv6? An error (for example without
/// `ip`) is the caller's to treat as "not ready".
pub fn is_ready() -> io::Result<bool> {
    for ipv6 in [false, true] {
        if has_default_route(&read_default(ipv6)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shape of the real output (`ip -j route show default`); addresses are from the documentation ranges.
    const ETHERNET: &str = r#"[{"dst":"default","gateway":"192.0.2.1","dev":"eth0","protocol":"dhcp","prefsrc":"192.0.2.10","metric":100,"flags":[]}]"#;
    const WIFI: &str = r#"[{"dst":"default","gateway":"192.0.2.1","dev":"wlp3s0","protocol":"dhcp","prefsrc":"192.0.2.20","metric":600,"flags":[]}]"#;
    const V6: &str = r#"[{"dst":"default","gateway":"2001:db8::1","dev":"enp2s0","protocol":"ra","metric":1024,"flags":[],"pref":"medium"}]"#;

    #[test]
    fn real_interfaces_count() {
        assert!(has_default_route(ETHERNET));
        assert!(has_default_route(WIFI));
        assert!(has_default_route(V6));
    }

    #[test]
    fn loopback_and_tunnel_do_not_count() {
        assert!(!has_default_route(r#"[{"dst":"default","dev":"lo"}]"#));
        assert!(!has_default_route(r#"[{"dst":"default","dev":"vpn"}]"#));
    }

    #[test]
    fn one_real_entry_among_others_is_enough() {
        assert!(has_default_route(
            r#"[{"dst":"default","dev":"vpn","metric":1},{"dst":"default","dev":"eth0","metric":100}]"#
        ));
        assert!(!has_default_route(
            r#"[{"dst":"default","dev":"vpn","metric":1},{"dst":"default","dev":"lo","metric":2}]"#
        ));
    }

    #[test]
    fn other_destinations_do_not_count() {
        assert!(!has_default_route(r#"[{"dst":"192.0.2.0/24","dev":"eth0"}]"#));
    }

    #[test]
    fn empty_or_unreadable_output_is_not_ready() {
        assert!(!has_default_route(""));
        assert!(!has_default_route("[]"));
        assert!(!has_default_route("not json"));
        assert!(!has_default_route("{}"));
        assert!(!has_default_route(r#"[{"dst":"default"}]"#));
        assert!(!has_default_route(r#"[{"dst":"default","dev":""}]"#));
    }
}
