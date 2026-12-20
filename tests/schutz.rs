// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Checks the source code for the promises about the protection after a restart: where the file lives, who may
//! read the routes and the clock, what the three small modules never do, and in which order the calls follow.
//! The decisions themselves are tested in the modules.
#![forbid(unsafe_code)]

use std::fs;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &str) -> String {
    fs::read_to_string(root().join(path)).unwrap_or_else(|error| panic!("{path} nicht lesbar: {error}"))
}

/// The lines of a source file without their comments.
fn code(path: &str) -> String {
    let mut code = String::new();
    for line in read(path).lines() {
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

/// All Rust files below `src`, as paths relative to the project.
fn sources() -> Vec<String> {
    fn walk(dir: &Path, base: &Path, found: &mut Vec<String>) {
        let mut entries: Vec<_> = fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path()).collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(&path, base, found);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                found.push(path.strip_prefix(base).unwrap().to_string_lossy().into_owned());
            }
        }
    }
    let mut found = Vec::new();
    walk(&root().join("src"), &root(), &mut found);
    found
}

/// Files below `src` whose text (comments included) contains `needle`.
fn files_naming(needle: &str) -> Vec<String> {
    sources()
        .into_iter()
        .filter(|path| read(path).contains(needle))
        .collect()
}

#[test]
fn nur_protection_kennt_den_namen_der_datei() {
    assert_eq!(files_naming("schutz.json"), ["src/protection.rs"]);
}

#[test]
fn nur_netready_liest_die_haupttabelle() {
    for path in sources() {
        let text = code(&path);
        let reads_main_table = text.contains(r#""route", "show", "default""#);
        assert_eq!(reads_main_table, path == "src/netready.rs", "{path}");
    }
}

#[test]
fn nur_wake_liest_die_laufzeit_des_systems() {
    assert_eq!(files_naming("/proc/uptime"), ["src/wake.rs"]);
}

#[test]
fn die_drei_kleinen_bausteine_greifen_nicht_ins_netz_und_nutzen_kein_unsafe() {
    for path in ["src/protection.rs", "src/netready.rs", "src/wake.rs"] {
        let text = code(path);
        for forbidden in [
            "TcpStream",
            "UdpSocket",
            "ureq",
            "reqwest",
            "https://",
            "http://",
            "unsafe",
            "UnixStream",
        ] {
            assert!(!text.contains(forbidden), "{path} enthält {forbidden:?}");
        }
    }
}

#[test]
fn die_neuen_dateien_tragen_den_lizenzkopf() {
    for path in ["src/protection.rs", "src/netready.rs", "src/wake.rs", "tests/schutz.rs"] {
        let text = read(path);
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("// SPDX-License-Identifier: GPL-3.0-only"), "{path}");
        assert_eq!(lines.next(), Some("// Copyright (C) 2026 derHouwer"), "{path}");
    }
}

/// The part of `content` from the line with `start` to the closing brace at the same indentation.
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

/// Position of `needle` in `text`, or a clear failure.
fn at(text: &str, needle: &str) -> usize {
    text.find(needle).unwrap_or_else(|| panic!("{needle:?} fehlt"))
}

/// Number of lines of `text` that contain `needle`.
fn count(text: &str, needle: &str) -> usize {
    text.matches(needle).count()
}

#[test]
fn nichts_geht_ins_netz_bevor_die_sperre_steht() {
    let main = code("src/main.rs");
    // The decision about a remembered protection comes before the first request of its own.
    let start = block(&main, "fn main() -> ExitCode");
    assert!(at(start, "begin_protection(&shared)") < at(start, "load_servers(&shared)"));
    assert!(at(start, "network_allowed()") < at(start, "load_servers(&shared)"));
    assert!(at(start, "network_allowed()") < at(start, "check_streaming(&shared)"));
    // Whatever was held back is done once, after the end of the run; the update check asks by itself.
    assert!(block(&main, "fn release_network").contains("take_network_released()"));
    assert!(block(&main, "fn check_update").contains("network_allowed()"));
    assert!(block(&main, "on_reload_servers").contains("network_allowed()"));
    let state = code("src/state.rs");
    assert!(block(&state, "pub fn begin_external_ip").contains("network_allowed()"));
}

#[test]
fn die_wahl_wird_an_einer_stelle_geschrieben() {
    let main = code("src/main.rs");
    assert_eq!(count(&main, "protection::remember("), 1);
    assert!(block(&main, "fn remember_choice").contains("protection::remember("));
    // Who may remember: a connection or switch of the user, the end of a restoring, the two switches.
    for caller in ["fn remember_connected", "fn sync_protection", "fn end_restore"] {
        assert!(block(&main, caller).contains("remember_choice("), "{caller}");
    }
    assert_eq!(count(&main, "remember_choice("), 4, "Aufrufe plus Definition");
    // Blocking alone remembers nothing.
    assert!(!block(&main, "fn start_route").contains("remember_choice"));
    // The restoring is started only from the start and from the return of the service.
    assert_eq!(count(&main, "expect_restore("), 1);
    assert!(block(&main, "fn begin_protection").contains("expect_restore("));
    assert_eq!(
        count(&main, "restore_after_return("),
        3,
        "Aufruf, Definition, Monitor-Aufruf"
    );
}

#[test]
fn der_thread_restore_sperrt_zuerst_und_verbindet_einmal() {
    let main = code("src/main.rs");
    let flow = block(&main, "fn restore_flow");
    assert!(at(flow, "restore_block(") < at(flow, "restore_wait("));
    assert!(at(flow, "restore_wait(") < at(flow, "restore_connect("));
    assert!(block(&main, "fn restore_block").contains("run_route("));
    assert!(!block(&main, "fn restore_block").contains("run_connect("));
    assert!(block(&main, "fn restore_try").contains("run_connect("));
    // No loop of its own in the thread; the waiting and the candidates live in helpers with a limit.
    for name in [
        "fn spawn_restore",
        "fn restore_flow",
        "fn restore_connect",
        "fn end_restore",
    ] {
        let body = block(&main, name);
        for word in ["loop {", "while ", "for "] {
            assert!(!body.contains(word), "{name}: {word}");
        }
    }
    assert!(block(&main, "fn restore_try").contains(".take(best::MAX_TRIES)"));
    // Never `/destroy` after a failure: the block stands (`was_free` is false), and nothing is rebuilt.
    assert!(block(&main, "fn restore_try").contains("run_connect(&shared.client, &mut ledger, &target, false, false)"));
}

#[test]
fn kein_neuer_versuch_ohne_den_anwender() {
    let main = code("src/main.rs");
    assert_eq!(count(&main, "retry_restore()"), 1);
    assert!(block(&main, "fn start_retry").contains("retry_restore()"));
    // `start_retry` is reached from the button and from the menu, nowhere else.
    assert_eq!(count(&main, "start_retry("), 3, "Definition, Knopf, Menü");
    // The question for the password stays with the button "Start service".
    assert_eq!(files_naming("AllowInteractiveAuth"), ["src/unit.rs"]);
}

#[test]
fn das_beenden_kommt_vor_dem_aufruf_an_den_dienst() {
    let main = code("src/main.rs");
    let disconnect = block(&main, "fn start_disconnect");
    assert!(at(disconnect, "forget_protection(") < at(disconnect, "spawn(\"disconnect\""));
    let unblock = block(&main, "fn spawn_unblock");
    assert!(at(unblock, "forget_protection(") < at(unblock, "run_unblock("));
    // Both ways of lifting the block go through `spawn_unblock`.
    assert!(block(&main, "fn start_unblock").contains("spawn_unblock("));
    assert!(block(&main, "fn start_close_unblock").contains("spawn_unblock("));
    let autostart = block(&main, "window.on_autostart_toggled");
    assert!(at(autostart, "forget_protection(") < at(autostart, "autostart::disable("));
    assert!(block(&main, "fn store_settings").contains("protection::forget()"));
    // `celata --unblock` ends it first, before the call to the service.
    let command = block(&main, "cli::Command::Unblock =>");
    assert!(at(command, "protection::forget()") < at(command, "unblock::unblock("));
}

#[test]
fn schliessen_und_aufwachen_beenden_den_schutz_nicht() {
    let main = code("src/main.rs");
    for name in ["fn close_app", "fn hide_to_tray", "fn request_close"] {
        assert!(!block(&main, name).contains("forget"), "{name}");
    }
    assert!(!block(&main, "window.on_close_keep").contains("forget"));
    // Only `main.rs`, `unblock.rs` and `protection.rs` know how to end it.
    for path in sources() {
        let text = code(&path);
        let knows = text.contains("protection::forget");
        let allowed = matches!(path.as_str(), "src/main.rs" | "src/unblock.rs" | "src/protection.rs");
        assert!(!knows || allowed, "{path}");
    }
    for path in ["src/state.rs", "src/look.rs", "src/notify.rs"] {
        assert!(!code(path).contains("forget("), "{path}");
    }
}

#[test]
fn die_pruefung_nach_dem_ruhezustand_fasst_den_dienst_nicht_an() {
    let state = code("src/state.rs");
    let woke = block(&state, "pub fn woke");
    for word in ["client", "disconnect", "destroy", "route", "connect("] {
        assert!(!woke.contains(word), "woke: {word}");
    }
    let main = code("src/main.rs");
    assert_eq!(count(&main, ".woke()"), 1);
    assert!(block(&main, "fn check_sleep").contains(".woke()"));
    // Once a second, with the other checks of the timer.
    assert!(block(&main, "fn main() -> ExitCode").contains("check_sleep(&restore)"));
}
