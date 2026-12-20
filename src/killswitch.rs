// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Recognizes the internet block from the routes of the system.
//!
//! The service does not report the block itself. To block, it adds default routes to the loopback
//! interface in its own routing table (`LoopbackRoutesAdd` in hide.me v0.9.14). Reading the table needs no
//! administrator rights.
//!
//! The expected output was confirmed against the real service (2026-11-08, hide.me v0.9.14).

use std::io;

use serde::Deserialize;

const ROUTING_TABLE: &str = "55555";
pub(crate) const IP_COMMANDS: [&str; 2] = ["/usr/sbin/ip", "/usr/bin/ip"];
/// Largest output of `ip` that is read. The table of the service has only a few entries.
const MAX_OUTPUT: u64 = 1024 * 1024;

#[derive(Deserialize)]
struct Route {
    #[serde(default)]
    dst: String,
    #[serde(default)]
    dev: String,
}

/// Evaluates the output of `ip -j route show table …`. An empty table produces no output.
pub fn routes_block_internet(output: &str) -> Result<bool, serde_json::Error> {
    if output.trim().is_empty() {
        return Ok(false);
    }
    let routes: Vec<Route> = serde_json::from_str(output)?;
    Ok(routes.iter().any(|route| route.dst == "default" && route.dev == "lo"))
}

fn read_routes(ipv6: bool) -> io::Result<String> {
    let family: &[&str] = if ipv6 { &["-6"] } else { &[] };
    let args = [family, &["-j", "route", "show", "table", ROUTING_TABLE]].concat();
    crate::process::run(&IP_COMMANDS, &args, MAX_OUTPUT)
}

/// Are the blocking routes set, for a check that must not send anything while they are? `ip` answers with an error
/// (exit status 2, "FIB table does not exist") while the table of the service does not exist, which is the normal
/// state without a block or a connection: there are no blocking routes then. An error of another kind (no `ip`, an
/// unreadable output) stays an error, so that the caller does not take it for "free".
pub fn is_blocked_known() -> io::Result<bool> {
    let reads = [false, true].map(read_routes);
    blocked_from(reads)
}

/// The decision of [`is_blocked_known`] from the two reads (IPv4, IPv6).
fn blocked_from(reads: [io::Result<String>; 2]) -> io::Result<bool> {
    let mut blocked = false;
    for read in reads {
        match read {
            Ok(output) => {
                blocked |= routes_block_internet(&output).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            }
            // The program ran and reported an error: the table does not exist.
            Err(error) if error.kind() == io::ErrorKind::Other => {}
            Err(error) => return Err(error),
        }
    }
    Ok(blocked)
}

/// Checks whether the blocking routes are currently set.
pub fn is_blocked() -> io::Result<bool> {
    for ipv6 in [false, true] {
        let output = read_routes(ipv6)?;
        if routes_block_internet(&output).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))? {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real output while the internet is blocked, taken from the real service (2026-11-08)
    const LOOPBACK_V4: &str =
        r#"[{"dst":"default","dev":"lo","flags":[]},{"type":"throw","dst":"255.255.255.255","flags":[]}]"#;
    const LOOPBACK_V6: &str = r#"[{"dst":"default","dev":"lo","metric":1024,"flags":[],"pref":"medium"}]"#;
    // Counterexamples: the tunnel route and the `throw` route alone do not mean a block
    const TUNNEL_ONLY: &str = r#"[{"dst":"default","dev":"vpn","flags":[]}]"#;
    const THROW_ROUTE: &str = r#"[{"type":"throw","dst":"255.255.255.255","flags":[]}]"#;

    #[test]
    fn leere_tabelle_ist_keine_sperre() {
        assert!(!routes_block_internet("").unwrap());
        assert!(!routes_block_internet("[ ]\n").unwrap());
    }

    #[test]
    fn loopback_standardroute_ist_eine_sperre() {
        assert!(routes_block_internet(LOOPBACK_V4).unwrap());
        assert!(routes_block_internet(LOOPBACK_V6).unwrap());
    }

    #[test]
    fn andere_routen_sind_keine_sperre() {
        assert!(!routes_block_internet(TUNNEL_ONLY).unwrap());
        assert!(!routes_block_internet(THROW_ROUTE).unwrap());
    }

    #[test]
    fn unlesbare_ausgabe_ist_ein_fehler() {
        assert!(routes_block_internet("kein json").is_err());
    }

    fn missing_table() -> io::Result<String> {
        Err(io::Error::other("the program reported an error"))
    }

    #[test]
    fn a_missing_table_is_no_block_but_a_missing_program_is_unknown() {
        let empty = || Ok(String::new());
        assert!(!blocked_from([missing_table(), missing_table()]).unwrap());
        assert!(!blocked_from([empty(), empty()]).unwrap());
        assert!(!blocked_from([missing_table(), empty()]).unwrap());
        // A block in either family counts, also next to a table that does not exist.
        let block = || Ok(LOOPBACK_V4.to_owned());
        assert!(blocked_from([block(), missing_table()]).unwrap());
        assert!(blocked_from([missing_table(), block()]).unwrap());
        // No program, no permission, an unreadable output: not known, never "free".
        for kind in [
            io::ErrorKind::NotFound,
            io::ErrorKind::PermissionDenied,
            io::ErrorKind::InvalidData,
        ] {
            assert!(blocked_from([Err(kind.into()), empty()]).is_err(), "{kind:?}");
            assert!(blocked_from([empty(), Err(kind.into())]).is_err(), "{kind:?}");
        }
        assert!(blocked_from([Ok("not json".to_owned()), empty()]).is_err());
    }
}
