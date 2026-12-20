// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Checks the source code for the promises about the move to the overview after connecting: the decision is plain
//! logic without access to files, network, environment or processes; the page values are the ones of the window;
//! the window is never brought forward and no dialog is touched; every attempt of the user carries its origin.
//! The decisions themselves are tested in `arrival` and `state`.
#![forbid(unsafe_code)]

use std::fs;
use std::path::PathBuf;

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

/// Text of a component or function: from the line that contains `start` to the first following line that is
/// exactly `}` at the indentation of the start line.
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

/// Lines of `content` that contain `needle` and lie outside all of the `allowed` parts of it.
fn outside<'a>(content: &'a str, needle: &str, allowed: &[&str]) -> Vec<&'a str> {
    let ranges: Vec<_> = allowed
        .iter()
        .map(|part| {
            let begin = content.find(part).unwrap_or_else(|| panic!("{part:?} fehlt"));
            begin..begin + part.len()
        })
        .collect();
    content
        .match_indices(needle)
        .filter(|(i, _)| !ranges.iter().any(|range| range.contains(i)))
        .map(|(i, _)| {
            let start = content[..i].rfind('\n').map_or(0, |at| at + 1);
            content[start..].lines().next().unwrap_or_default()
        })
        .collect()
}

/// The rest of the top-level function that contains the byte position `at`, from `at` on.
fn rest_of_function(content: &str, at: usize) -> &str {
    let end = content[at..]
        .find("\n}\n")
        .unwrap_or_else(|| panic!("Ende der Funktion nicht gefunden"));
    &content[at..at + end]
}

/// Does `text` contain a colour value: `#` followed by at least three hexadecimal digits?
fn has_colour(text: &str) -> bool {
    text.match_indices('#')
        .any(|(i, _)| text[i + 1..].chars().take_while(char::is_ascii_hexdigit).count() >= 3)
}

/// The values the window uses for `page` in `ui/main.slint`: after `root.page =` and `root.page ==`.
fn page_values(slint: &str) -> Vec<String> {
    let mut values = Vec::new();
    for marker in ["root.page == \"", "root.page = \""] {
        for (i, _) in slint.match_indices(marker) {
            let rest = &slint[i + marker.len()..];
            let end = rest.find('"').expect("Wert ohne Ende");
            values.push(rest[..end].to_owned());
        }
    }
    values
}

#[test]
fn die_auswertung_ist_reine_logik() {
    let source = read("src/arrival.rs");
    assert!(source.starts_with("// SPDX-License-Identifier: GPL-3.0-only\n// Copyright (C) 2026 derHouwer\n"));
    let code = code("src/arrival.rs");
    assert!(!code.contains("unsafe"));
    for forbidden in ["std::fs", "std::net", "std::env", "std::process", "zbus", "slint"] {
        assert!(
            !code.contains(forbidden),
            "src/arrival.rs darf {forbidden:?} nicht nennen"
        );
    }
}

#[test]
fn die_seitenwerte_sind_die_des_fensters() {
    assert_eq!(celata::arrival::OVERVIEW, "overview");
    assert_eq!(celata::arrival::LOCATIONS, "locations");
    let values = page_values(&code("ui/main.slint"));
    assert!(!values.is_empty());
    for value in &values {
        assert!(
            ["overview", "locations", "settings"].contains(&value.as_str()),
            "unbekannter Seitenwert {value:?} in ui/main.slint"
        );
    }
    for needed in [celata::arrival::OVERVIEW, celata::arrival::LOCATIONS] {
        assert!(
            values.iter().any(|value| value == needed),
            "{needed:?} fehlt in ui/main.slint"
        );
    }
}

#[test]
fn die_auswertung_bringt_keine_texte_und_farben() {
    let code = code("src/arrival.rs");
    assert!(!code.contains("Key::"));
    assert!(!code.contains("Phrase"));
    assert!(!has_colour(&code), "src/arrival.rs enthält einen Farbwert");
}

#[test]
fn die_hilfsfunktion_erkennt_farben() {
    assert!(has_colour("let c = \"#127bb0\";"));
    assert!(has_colour("#fff"));
    assert!(!has_colour("#[derive(Debug)]"));
    assert!(!has_colour("# 12"));
}

#[test]
fn die_seite_wechselt_nur_in_zwei_funktionen() {
    let main = code("src/main.rs");
    let message = block(&main, "fn bring_message_back(");
    let arrival = block(&main, "fn show_arrival(");
    assert_eq!(outside(&main, "set_page(", &[message, arrival]), Vec::<&str>::new());
    assert!(message.contains("set_page("));
    assert!(arrival.contains("set_page(arrival::OVERVIEW.into())"));
}

#[test]
fn die_auswertung_rueckt_nichts_nach_vorn_und_fasst_nichts_an() {
    let main = code("src/main.rs");
    let arrival = block(&main, "fn show_arrival(");
    for forbidden in [
        "bring_window_back",
        "bring_message_back",
        "show_window",
        "set_dialog_open",
        "set_about_open",
        "close_confirm",
        "ask(",
        "notify",
        "Key::",
        "Phrase",
        "set_search_text",
        "set_selected_host",
        "set_locations_tab",
        "set_free_only",
        "set_servers_scroll",
        "set_streaming_scroll",
    ] {
        assert!(
            !arrival.contains(forbidden),
            "show_arrival darf {forbidden:?} nicht nennen"
        );
    }
    assert!(!has_colour(arrival));
    // Evaluated once, in the pass that draws "Connected".
    let calls: Vec<_> = main.match_indices("show_arrival(&window, arrival)").collect();
    assert_eq!(calls.len(), 1, "show_arrival wird genau einmal aufgerufen");
    let push = block(&main, "fn push_with(");
    let begin = main.find(push).unwrap();
    assert!(
        calls[0].0 >= begin && calls[0].0 < begin + push.len(),
        "nur in push_with"
    );
}

#[test]
fn jeder_versuch_nennt_seine_herkunft() {
    let main = code("src/main.rs");
    for call in ["monitor.begin_connect(", "monitor.retry_restore("] {
        let places: Vec<_> = main.match_indices(call).map(|(i, _)| i).collect();
        assert!(!places.is_empty(), "{call} fehlt");
        for at in places {
            assert!(
                rest_of_function(&main, at).contains("attempt_from("),
                "nach {call} muss attempt_from( folgen"
            );
        }
    }
}

#[test]
fn die_herkunft_kommt_aus_der_seite_und_dem_menue() {
    let main = code("src/main.rs");
    // The page decides only through `origin_of_page`; no other place names the origin "Locations".
    assert!(block(&main, "fn window_origin(").contains("arrival::origin_of_page("));
    assert!(!main.contains("Origin::Locations"));
    assert!(block(&main, "fn connect_or_start(").contains("window_origin(shared)"));
    let menu = block(&main, "fn menu_choice(");
    assert!(menu.contains("start_connect(shared, host, Some(arrival::Origin::Menu))"));
    assert!(menu.contains("start_retry(shared, Some(arrival::Origin::Menu))"));
    assert!(main.contains("window.on_retry_restore_clicked(move || start_retry(&retry, None));"));
    // The wish of the window and of the menu note their origin before the service is started.
    assert!(block(&main, "fn connect_or_start(").contains("START_ORIGIN.set(origin)"));
    let start_then = block(menu, "MenuDecision::StartThenConnect { target } => {");
    assert!(start_then.contains("START_ORIGIN.set(Some(arrival::Origin::Menu))"));
    // It is taken in one place only.
    let after = block(&main, "fn connect_after_start(");
    assert_eq!(outside(&main, "START_ORIGIN.take()", &[after]), Vec::<&str>::new());
    assert_eq!(main.matches("START_ORIGIN.take()").count(), 1);
    assert!(after.contains("start_connect(&shared, target, START_ORIGIN.take())"));
}

#[test]
fn der_zustand_der_standorte_bleibt_dem_fenster() {
    let slint = code("ui/main.slint");
    for property in [
        "search-text",
        "selected-host",
        "locations-tab",
        "free-only",
        "servers-scroll",
        "streaming-scroll",
    ] {
        assert!(
            slint.contains(&format!("> {property};")) || slint.contains(&format!("> {property}:")),
            "{property} ist keine Eigenschaft von MainWindow"
        );
    }
    let view = block(&slint, "LocationsView {");
    for (inner, outer) in [
        ("search-text", "search-text"),
        ("selected-host", "selected-host"),
        ("tab", "locations-tab"),
        ("free-only", "free-only"),
        ("servers-scroll", "servers-scroll"),
        ("streaming-scroll", "streaming-scroll"),
    ] {
        assert!(
            view.contains(&format!("{inner} <=> root.{outer};")),
            "{inner} ist nicht an root.{outer} gebunden"
        );
    }
    // The unfolded countries are part of the session in Rust.
    let main = code("src/main.rs");
    assert!(block(&main, "struct Session {").contains("expanded: BTreeSet<String>"));
}
