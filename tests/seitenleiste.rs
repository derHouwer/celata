// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Checks the source code for the promises about the line with the version at the bottom of the sidebar: it
//! stands once, after the state and before the content, it is fed only by properties that exist, the number of
//! the version is never written into a `.slint` file, and the pages do not know it.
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

/// Text of a component: from the line that contains `start` to the first following line that is exactly `}` at
/// the indentation of the start line.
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

fn slint_files() -> Vec<String> {
    let mut files: Vec<String> = fs::read_dir(root().join("ui"))
        .expect("ui/ lesbar")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            Path::new(name)
                .extension()
                .is_some_and(|extension| extension == "slint")
        })
        .map(|name| format!("ui/{name}"))
        .collect();
    files.sort();
    files
}

#[test]
fn the_version_line_stands_once_after_the_state_and_before_the_content() {
    let main = read("ui/main.slint");
    assert_eq!(
        main.matches("VersionLine {").count(),
        1,
        "VersionLine muss genau einmal vorkommen"
    );
    let line = main.find("VersionLine {").unwrap();
    let state = main
        .find("text: root.status-short;")
        .expect("Status der Seitenleiste fehlt");
    let content = main
        .find("// --- Content area ---")
        .expect("Inhaltsbereich nicht gefunden");
    assert!(state < line, "die Version steht hinter dem Status");
    assert!(line < content, "die Version steht vor dem Inhaltsbereich");
}

#[test]
fn the_version_line_is_fed_by_existing_properties_only() {
    let main = code("ui/main.slint");
    let usage = block(&main, "VersionLine {");
    assert!(usage.contains("version: root.about-version;"), "{usage}");
    assert!(usage.contains("update: root.update-found;"), "{usage}");
    assert!(usage.contains("root.open-update();"), "{usage}");
}

#[test]
fn the_number_of_the_version_is_written_into_no_slint_file() {
    let own = env!("CARGO_PKG_VERSION");
    for path in slint_files() {
        let content = code(&path);
        assert!(!content.contains(own), "{path} nennt die Nummer {own} fest");
        for (at, _) in content.match_indices("Version ") {
            let after = content[at + "Version ".len()..].chars().next();
            assert!(
                !after.is_some_and(|c| c.is_ascii_digit()),
                "{path} schreibt „Version <Ziffer>“ fest"
            );
        }
    }
}

#[test]
fn the_component_takes_no_free_space_and_no_colour_of_its_own() {
    let widgets = code("ui/widgets.slint");
    let line = block(&widgets, "export component VersionLine");
    assert!(line.contains("vertical-stretch: 0;"), "{line}");
    assert!(!line.contains('#'), "VersionLine kennt keine eigenen Farbwerte");
    assert!(line.contains("Theme.on-dark"), "{line}");
}

#[test]
fn the_hint_about_a_newer_version_stands_only_in_the_sidebar() {
    let main = code("ui/main.slint");
    assert_eq!(
        main.matches("root.update-found").count(),
        1,
        "nur die Versionszeile zeigt den Hinweis"
    );
    for path in ["ui/overview.slint", "ui/locations.slint"] {
        let page = code(path);
        assert!(!page.contains("open-update") && !page.contains("update-"), "{path}");
    }
}

#[test]
fn the_pages_do_not_know_the_version_line() {
    for path in ["ui/overview.slint", "ui/locations.slint", "ui/settings.slint"] {
        assert!(
            !code(path).contains("VersionLine"),
            "{path} darf die Versionszeile nicht kennen"
        );
    }
}
