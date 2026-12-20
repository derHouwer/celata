// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Checks the source code for the promises about the response time of a location: only one place sends a request
//! for it and checks before every request that it may; the logic that decides knows no network, no files and no
//! window; the places that must not know the value do not; a click is the only trigger of a measurement; and the
//! new files carry the license header.
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &str) -> String {
    fs::read_to_string(root().join(path)).unwrap_or_else(|error| panic!("{path} nicht lesbar: {error}"))
}

/// The program text of a file: without comments and without the module of tests at its end.
fn code(path: &str) -> String {
    let content = read(path);
    let program = content
        .find("#[cfg(test)]\nmod tests")
        .map_or(content.as_str(), |end| &content[..end]);
    let mut code = String::new();
    for line in program.lines() {
        // `//` inside an address in a string stays.
        let end = line
            .match_indices("//")
            .map(|(i, _)| i)
            .find(|&i| !line[..i].ends_with(':'))
            .unwrap_or(line.len());
        code.push_str(line[..end].trim_end());
        code.push('\n');
    }
    code
}

/// All files with the ending `extension` below `directory`, as paths relative to the project.
fn files_below(directory: &str, extension: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut open = vec![PathBuf::from(directory)];
    while let Some(current) = open.pop() {
        for entry in fs::read_dir(root().join(&current))
            .expect("directory readable")
            .flatten()
        {
            let relative = current.join(entry.file_name());
            if entry.path().is_dir() {
                open.push(relative);
            } else if Path::new(&entry.file_name())
                .extension()
                .is_some_and(|e| e == extension)
            {
                found.push(relative.to_string_lossy().into_owned());
            }
        }
    }
    found.sort();
    found
}

/// Text of the block that starts with the line containing `start`: up to the first following line that is exactly
/// `}` at the indentation of the start line.
fn block<'a>(content: &'a str, start: &str) -> &'a str {
    let begin = content.find(start).unwrap_or_else(|| panic!("{start:?} fehlt"));
    let line_start = content[..begin].rfind('\n').map_or(0, |i| i + 1);
    let indent = content[line_start..].len() - content[line_start..].trim_start().len();
    let closing = format!("\n{}}}\n", " ".repeat(indent));
    let end = content[begin..]
        .find(&closing)
        .unwrap_or_else(|| panic!("Ende von {start:?} nicht gefunden"));
    &content[begin..begin + end + closing.len()]
}

// --- Promise 1: only `src/probe.rs` opens a connection for the measurement ---

#[test]
fn only_the_probe_opens_connections() {
    let mut offenders = Vec::new();
    for file in files_below("src", "rs") {
        let text = code(&file);
        if file != "src/probe.rs" && (text.contains("TcpStream") || text.contains("UdpSocket")) {
            offenders.push(file);
        }
    }
    assert!(
        offenders.is_empty(),
        "Netzzugriff außerhalb von src/probe.rs: {offenders:?}"
    );
    let probe = code("src/probe.rs");
    assert_eq!(
        probe.matches("TcpStream::connect_timeout(").count(),
        1,
        "genau eine Stelle sendet"
    );
    assert!(
        !probe.contains("TcpStream::connect(") && !probe.contains("UdpSocket"),
        "keine andere Art des Sendens"
    );
}

// --- Promise 2: the logic that decides knows nothing of the world ---

#[test]
fn the_logic_knows_no_network_files_environment_processes_or_window() {
    let text = code("src/latency.rs");
    for forbidden in [
        "std::net",
        "std::fs",
        "std::env",
        "std::process",
        "std::thread",
        "slint",
        "Instant::now",
        "SystemTime",
        "TcpStream",
    ] {
        assert!(!text.contains(forbidden), "src/latency.rs kennt {forbidden}");
    }
    assert!(
        !text.contains("crate::probe") && !text.contains("crate::process"),
        "die Logik kennt weder das Senden noch Prozesse"
    );
}

// --- Promise 3: every request is checked before it is sent; at most three ---

#[test]
fn every_request_is_checked_first_and_there_are_at_most_three() {
    let probe = code("src/probe.rs");
    let attempts = probe
        .lines()
        .find(|line| line.trim_start().starts_with("pub const ATTEMPTS: usize ="))
        .expect("ATTEMPTS fehlt");
    let value: usize = attempts
        .split('=')
        .nth(1)
        .and_then(|rest| rest.trim().trim_end_matches(';').trim().parse().ok())
        .expect("ATTEMPTS ist eine Zahl");
    assert!(value <= 3, "höchstens drei Anfragen, gelesen {value}");
    let body = block(&probe, "for attempt in 0..ATTEMPTS {");
    let sending = body.find("TcpStream::connect_timeout(").expect("die Schleife sendet");
    for check in ["(checks.allowed)()", "(checks.blocked)()", "(checks.via_tunnel)("] {
        let at = body
            .find(check)
            .unwrap_or_else(|| panic!("{check} fehlt in der Schleife"));
        assert!(at < sending, "{check} steht nach dem Senden");
    }
    assert!(body.contains("start.deadline"), "die Schleife kennt das späteste Ende");
    // The real checks: the display and the order, the block, the way over the tunnel.
    let run = block(
        &probe,
        "pub fn run(start: &Start, allowed: &dyn Fn() -> bool) -> Outcome {",
    );
    assert!(run.contains("killswitch::is_blocked") && run.contains("route_leads_over"));
}

/// With a connection only the peer inside the tunnel is asked: the name of a location is resolved in exactly one
/// place, the branch without a connection, and only the tracker decides between the two.
#[test]
fn the_location_itself_is_asked_only_without_a_connection() {
    let probe = code("src/probe.rs");
    assert_eq!(probe.matches("Target::Direct").count(), 1);
    assert_eq!(probe.matches("to_socket_addrs()").count(), 1);
    let direct = block(&probe, "Target::Direct { host, port } => {");
    assert!(
        direct.contains("to_socket_addrs()"),
        "nur der Zweig ohne Verbindung löst einen Namen auf"
    );
    let tunnel = &probe[probe
        .find("Target::Tunnel { gateway, interface } =>")
        .expect("Zweig mit Verbindung")..];
    assert!(tunnel.contains("SocketAddr::new(ip, TUNNEL_PORT)"));
    let latency = code("src/latency.rs");
    let connected = block(&latency, "fn tick_connected(");
    assert!(connected.contains("Target::Tunnel {") && !connected.contains("Target::Direct"));
    let main = code("src/main.rs");
    assert!(!main.contains("latency::Target"), "src/main.rs bildet kein Ziel");
}

// --- Promise 4: the places that must not know the response time ---

#[test]
fn the_places_that_do_not_use_it_do_not_know_it() {
    for file in [
        "src/best.rs",
        "src/settings.rs",
        "src/protection.rs",
        "src/notify.rs",
        "ui/tray.slint",
    ] {
        let text = code(file);
        for word in ["latency", "probe", "Antwortzeit", "Response time"] {
            assert!(!text.contains(word), "{file} kennt {word}");
        }
    }
}

// --- Promise 6: license header ---

#[test]
fn the_new_files_carry_the_license_header() {
    for file in ["src/latency.rs", "src/probe.rs", "tests/antwortzeit.rs"] {
        let content = read(file);
        let mut lines = content.lines();
        assert_eq!(lines.next(), Some("// SPDX-License-Identifier: GPL-3.0-only"), "{file}");
        assert_eq!(lines.next(), Some("// Copyright (C) 2026 derHouwer"), "{file}");
    }
}

#[test]
fn the_new_test_is_part_of_the_delivery() {
    // The list of the delivery is a file of the working repository and is not shipped itself; in the delivery
    // there is nothing to check.
    let Ok(list) = fs::read_to_string(root().join("tools/auslieferung.txt")) else {
        return;
    };
    assert!(
        list.lines().any(|line| line.trim() == "tests/antwortzeit.rs"),
        "tests/antwortzeit.rs fehlt in tools/auslieferung.txt"
    );
}

// --- Promise 5: a click is the only trigger; every way to connect voids it ---

#[test]
fn a_click_is_the_only_trigger_and_connecting_voids_it() {
    let main = code("src/main.rs");
    let calls: Vec<&str> = main.lines().filter(|line| line.contains(".clicked(")).collect();
    assert_eq!(calls.len(), 1, "genau eine Stelle meldet einen Klick: {calls:?}");
    let callback = block(&main, "window.on_selection_changed(move |host| {");
    assert!(
        callback.contains(".clicked(&host"),
        "der Klick wird im Rückruf der Auswahl gemeldet"
    );
    for function in ["fn start_connect(", "fn start_service_then_connect("] {
        let body = block(&main, function);
        assert!(
            body.contains(".connect_wanted()"),
            "{function} ruft connect_wanted nicht auf"
        );
    }
}

#[test]
fn the_measurement_is_started_only_from_the_beat_of_the_timer() {
    let main = code("src/main.rs");
    let calls: Vec<&str> = main
        .lines()
        .filter(|line| line.contains("check_latency(") && !line.contains("fn check_latency("))
        .collect();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let timer = block(
        &main,
        "bundle_timer.start(slint::TimerMode::Repeated, Duration::from_millis(250), move || {",
    );
    assert!(
        timer.contains("check_latency(&bundle);"),
        "der Aufruf steht im Takt von 250 ms"
    );
    let starts: Vec<&str> = main.lines().filter(|line| line.contains("spawn_probe(")).collect();
    assert_eq!(starts.len(), 2, "die Definition und ein Aufruf: {starts:?}");
}

// --- The value stands only in the card "Location" and in the two lists ---

#[test]
fn the_value_stays_out_of_the_menu_notifications_icon_and_favorites() {
    for file in [
        "ui/tray.slint",
        "src/notify.rs",
        "src/trayicon.rs",
        "src/unblock.rs",
        "src/presence.rs",
    ] {
        let text = code(file);
        assert!(!text.contains("latency"), "{file} kennt die Antwortzeit");
    }
    // `src/look.rs` has the menu; it knows the response time only in the function that makes its texts.
    let look = code("src/look.rs");
    let rest = look
        .replace(block(&look, "pub fn latency_texts("), "")
        .replace("use crate::latency;\n", "");
    assert!(
        !rest.contains("latency"),
        "src/look.rs nennt die Antwortzeit außerhalb von latency_texts"
    );
    let overview = code("ui/overview.slint");
    let favorites = block(&overview, "for fav in root.favorites:");
    assert!(
        !favorites.contains("latency"),
        "die Lieblingsstandorte zeigen keinen Wert"
    );
    for file in ["ui/widgets.slint", "ui/settings.slint"] {
        assert!(!code(file).contains("latency"), "{file}");
    }
}
