// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Checks the source code for the promises about the window: there is one way to show it again and one way to
//! note that it is hidden; bringing it to the front or hiding it changes nothing at the service and stores
//! nothing; the decision behind it is plain logic; a question that comes from the window itself does not pull
//! anyone out of another program. The decisions themselves are tested in the modules.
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

#[test]
fn das_fenster_wird_nur_auf_einem_weg_angezeigt() {
    let main = code("src/main.rs");
    let show = block(&main, "fn show_window(");
    let rest = outside(&main, ".show()", &[show]);
    assert_eq!(
        rest.iter().map(|line| line.trim()).collect::<Vec<_>>(),
        ["StartMode::Window => window.show(),"],
        "das Fenster wird nur beim Start und in show_window angezeigt"
    );
    assert!(show.contains("window.show()"));
}

/// A start at login is hidden whatever "Keep running after closing" says, and the 30 seconds after which the
/// window appears without the icon stay.
#[test]
fn start_bei_der_anmeldung_haengt_nicht_am_weiterlaufen() {
    let main = code("src/main.rs");
    assert!(main.contains("background::start_mode(autostart)"));
    let start_without_window = block(&main, "StartMode::TrayOnly { wait } => {");
    assert!(start_without_window.contains("START_DEADLINE.set(Some(Instant::now() + wait))"));
    let background = code("src/background.rs");
    assert!(background.contains("pub fn start_mode(autostart: bool) -> StartMode {"));
    assert!(!block(&background, "pub fn start_mode(").contains("keep_running"));
}

#[test]
fn verborgen_wird_an_genau_einer_stelle_vermerkt() {
    let main = code("src/main.rs");
    let show = block(&main, "fn show_window(");
    let mark = block(&main, "fn mark_hidden(");
    let start_without_window = block(&main, "StartMode::TrayOnly { wait } => {");
    assert_eq!(outside(&main, "WINDOW_HIDDEN.set(false)", &[show]), Vec::<&str>::new());
    assert_eq!(
        outside(&main, "WINDOW_HIDDEN.set(true)", &[mark, start_without_window]),
        Vec::<&str>::new()
    );
    assert!(show.contains("WINDOW_HIDDEN.set(false)"));
    assert!(mark.contains("WINDOW_HIDDEN.set(true)"));
    // Every other way to hide the window notes it through `mark_hidden`.
    assert!(block(&main, "window.window().on_close_requested(").contains("mark_hidden(&window)"));
}

#[test]
fn holen_und_verbergen_aendern_nichts_am_dienst_und_speichern_nichts() {
    let main = code("src/main.rs");
    for function in [
        "fn bring_window_back(",
        "fn recheck_front(",
        "fn show_window(",
        "fn mark_hidden(",
        "fn observe_window(",
    ] {
        let body = block(&main, function);
        for forbidden in ["client", "monitor", "save_app", "spawn("] {
            assert!(!body.contains(forbidden), "{function} enthält {forbidden:?}");
        }
    }
}

#[test]
fn die_entscheidung_ist_reine_logik() {
    let front = code("src/front.rs");
    let lower = front.to_lowercase();
    for forbidden in [
        "slint",
        "winit",
        "std::fs",
        "std::io",
        "std::net",
        "std::env",
        "std::process",
        "unixstream",
        "tcpstream",
        "zbus",
        "ureq",
        "command::new",
    ] {
        assert!(!lower.contains(forbidden), "src/front.rs enthält {forbidden:?}");
    }
}

#[test]
fn eine_rueckfrage_aus_dem_fenster_reisst_niemanden_aus_einem_anderen_programm() {
    let main = code("src/main.rs");
    assert!(block(&main, "fn ask(").contains("if !window.window().is_visible() || window.window().is_minimized() {"));
}

#[test]
fn eine_rueckfrage_aus_dem_menue_holt_das_fenster() {
    let main = code("src/main.rs");
    let choice = block(&main, "fn menu_choice(");
    assert!(choice.contains("if !was_open && question_open(shared, &window) {"));
    assert!(choice.contains("MENU_START.set(true)"));
    assert!(block(&main, "fn connect_after_start(").contains("MENU_START.replace(false)"));
    assert!(block(&main, "fn connect_or_start(").contains("MENU_START.set(false)"));
}

#[test]
fn die_schrift_bleibt_die_serifenlose_des_systems() {
    let main = code("src/main.rs");
    let font = block(&main, "fn use_sans_serif_font(");
    assert!(font.contains("set_generic_families(GenericFamily::SystemUi"));
    // Before the window: Slint takes a font collection only before it has a platform.
    let call = main.find("    use_sans_serif_font();").expect("Aufruf fehlt");
    assert!(call < main.find("MainWindow::new()").expect("MainWindow::new() fehlt"));
}

#[test]
fn der_knopf_steht_nur_bei_sichtbarem_symbol_und_ohne_weiterlaufen_im_kopfstreifen() {
    let main = code("ui/main.slint");
    assert!(main.contains("in property <bool> tray-present: false;"));
    assert!(main.contains("in property <bool> keep-running;"));
    // With "Keep running after closing" on, closing hides the window the same way: no second button for it.
    let start = "if root.tray-present && !root.keep-running: VerticalLayout {";
    let hide = main.find("HideButton {").expect("HideButton fehlt im Kopfstreifen");
    let condition = main.find(start).expect("Bedingung fehlt");
    assert!(block(&main, start).contains("root.hide-to-tray();"));
    assert!(condition < hide);
    assert!(hide < main.find("AppearanceButton {").expect("AppearanceButton fehlt"));
    assert_eq!(main.matches("HideButton {").count(), 1);
}

#[test]
fn der_knopf_folgt_dem_schalter_ohne_neustart() {
    let main = code("src/main.rs");
    let application = block(&main, "fn connect_application(");
    assert!(application.contains("window.set_keep_running(store.app.keep_running);"));
    let toggled = application
        .find("window.on_keep_running_toggled(")
        .expect("on_keep_running_toggled fehlt");
    let rest = &application[toggled..];
    let end = rest.find("    });").expect("Ende der Closure fehlt");
    assert!(rest[..end].contains("window.set_keep_running(on);"));
}

#[test]
fn der_knopf_ist_bedienbar_benannt_und_farbtreu() {
    let widgets = code("ui/widgets.slint");
    let button = block(&widgets, "export component HideButton inherits Rectangle {");
    for part in [
        "accessible-role: button;",
        "accessible-label: @tr(\"Hide to system tray\");",
        "accessible-action-default",
        "FocusScope {",
        "Key.Return",
        "event.text == \" \"",
        "mouse-cursor: pointer;",
        "panel-bottom-close.svg",
    ] {
        assert!(button.contains(part), "{part:?} fehlt");
    }
    // Only colours of `Theme`.
    for line in button.lines().map(str::trim) {
        for property in ["background:", "colorize:", "border-color:"] {
            if let Some(value) = line.strip_prefix(property) {
                assert!(value.contains("Theme."), "Farbe außerhalb von Theme: {line}");
            }
        }
    }
    assert!(read("ui/icons/panel-bottom-close.svg").starts_with("<!-- @license lucide-static v1.70.0 - ISC -->"));
}

#[test]
fn verbergen_fragt_das_symbol_und_aendert_sonst_nichts() {
    let main = code("src/main.rs");
    let hide = block(&main, "fn hide_to_tray(");
    assert!(hide.contains("if !background::can_hide(PRESENCE.get()) {"));
    assert!(hide.contains("mark_hidden(&window);"));
    for forbidden in [
        "client",
        "monitor",
        "save_app",
        "spawn(",
        "set_dialog_open",
        "set_unblock_asked",
    ] {
        assert!(!hide.contains(forbidden), "hide_to_tray enthält {forbidden:?}");
    }
    assert!(block(&main, "fn on_presence(").contains("window.set_tray_present(presence == TrayPresence::Shown);"));
}

#[test]
fn die_rueckfrage_bei_sperre_hat_drei_wege_in_fester_reihenfolge() {
    let main = code("ui/main.slint");
    assert!(main.contains("callback close-unblock();"));
    let question = block(&main, "if root.dialog-open: Rectangle {");
    let unblock = block(question, "if root.dialog-primary == \"unblock\": SecondaryButton {");
    assert!(unblock.contains("@tr(\"Unblock internet\")"));
    assert!(unblock.contains("danger: true;"));
    assert!(unblock.contains("root.close-unblock();"));
    let at = |needle: &str| question.find(needle).unwrap_or_else(|| panic!("{needle:?} fehlt"));
    assert!(at("root.close-unblock();") < at("text: root.dialog-keep-label;"));
    assert!(at("text: root.dialog-keep-label;") < at("@tr(\"Cancel\")"));
    // Above the warning and above "About Celata".
    let position = |needle: &str| main.find(needle).unwrap_or_else(|| panic!("{needle:?} fehlt"));
    assert!(position("if root.unblock-asked: Rectangle {") < position("if root.dialog-open: Rectangle {"));
    assert!(position("if root.about-open: Rectangle {") < position("if root.dialog-open: Rectangle {"));
}

#[test]
fn die_warnung_ausserhalb_des_schliessens_hat_zwei_knoepfe() {
    let main = code("ui/main.slint");
    let warning = block(&main, "if root.unblock-asked: Rectangle {");
    assert_eq!(
        warning.matches("PrimaryButton {").count() + warning.matches("SecondaryButton {").count(),
        2
    );
    assert!(!warning.contains("close-"));
}

#[test]
fn aufgehoben_wird_beim_schliessen_nur_nach_ausdruecklicher_wahl() {
    let main = code("src/main.rs");
    let start = block(&main, "fn start_close_unblock(");
    assert_eq!(outside(&main, "begin_close_unblock", &[start]), Vec::<&str>::new());
    let choice = block(&main, "window.on_close_unblock(");
    assert!(choice.contains("start_close_unblock(&close_unblock);"));
    let definition = "fn start_close_unblock(shared: &Shared) {";
    assert_eq!(
        outside(&main, "start_close_unblock(", &[choice, definition]),
        Vec::<&str>::new()
    );
    // "Keep blocked and close" only ends Celata.
    assert!(main.contains("window.on_close_keep(move || close_app(&close_keep));"));
}

/// All files under `path` (a file or a folder), without the temporary preview helper.
fn files_under(path: &str) -> Vec<PathBuf> {
    let full = root().join(path);
    if full.is_file() {
        return vec![full];
    }
    let mut files = Vec::new();
    let mut folders = vec![full];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap_or_else(|error| panic!("{}: {error}", folder.display())) {
            let entry = entry.unwrap().path();
            if entry.is_dir() {
                folders.push(entry);
            } else {
                files.push(entry);
            }
        }
    }
    files
}

/// The entry in the task bar belongs to the desktop. Celata takes it away only by hiding its window, never by
/// interfaces that are not meant for ordinary programs or by rules it would add to the desktop.
#[test]
fn kein_umweg_an_der_taskleiste_vorbei() {
    let mut checked = 0;
    for path in ["src", "ui", "crates", "packaging", "Cargo.toml"] {
        for file in files_under(path) {
            let content = String::from_utf8_lossy(&fs::read(&file).unwrap()).to_lowercase();
            checked += 1;
            for forbidden in [
                "skip_taskbar",
                "skip-taskbar",
                "org_kde_plasma",
                "plasma_surface",
                "kwinrules",
                "kwinscript",
            ] {
                assert!(!content.contains(forbidden), "{} enthält {forbidden:?}", file.display());
            }
        }
    }
    assert!(checked > 50, "nur {checked} Dateien geprüft");
}
