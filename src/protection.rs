// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! The protection Celata restores after a restart: which location it was connected to, kept in a small file of
//! its own.
//!
//! The file is the state: present and valid means a protection is remembered. Nothing else is stored, and the file
//! never goes to the service. A file that cannot be read counts as no protection, so that a damaged file never
//! locks anyone out.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::autostart::{self, AutostartState};
use crate::best;
use crate::files;
use crate::servers::{self, Country, is_valid_host};
use crate::streaming;

/// Name of the file in the configuration directory of Celata. The only place that knows it.
const FILE_NAME: &str = "schutz.json";
/// Largest file that is read; a larger one is not one of Celata's own.
const MAX_FILE: u64 = 4096;
/// Format of the file.
const VERSION: u32 = 1;
/// Permissions of the file: only the owner.
const MODE: u32 = 0o600;

/// What was chosen when the connection was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// "Best location": the host is determined anew at restoring.
    Best,
    /// A fixed host.
    Host(String),
}

impl Choice {
    /// The text kept in the file: the mark of "Best location" or the host.
    fn stored(&self) -> &str {
        match self {
            Self::Best => best::BEST,
            Self::Host(host) => host,
        }
    }

    /// The choice from the text in the file: the mark, or a host of the permitted form after trimming and
    /// lower-casing. Anything else is not a choice.
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        if text == best::BEST {
            Some(Self::Best)
        } else if is_valid_host(&text) {
            Some(Self::Host(text))
        } else {
            None
        }
    }

    /// The text for `selected-host` of the overview and for connecting: the mark of "Best location" or the host.
    pub fn target(&self) -> &str {
        self.stored()
    }
}

/// A protection that is remembered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remembered {
    pub choice: Choice,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    choice: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since: Option<String>,
}

/// `<config_home>/celata/schutz.json`.
pub fn file_path(config_home: &Path) -> PathBuf {
    config_home.join("celata").join(FILE_NAME)
}

/// The path below the configuration directory of the user, `None` if there is none.
fn default_path() -> Option<PathBuf> {
    autostart::config_home().map(|home| file_path(&home))
}

/// Reads the file at `path`. `None` for a missing, too large, damaged or foreign file; unknown further fields are
/// ignored.
pub fn load_from(path: &Path) -> Option<Remembered> {
    let bytes = files::read_limited(path, MAX_FILE).ok()??;
    let stored: Stored = serde_json::from_slice(&bytes).ok()?;
    if stored.version != VERSION {
        return None;
    }
    Some(Remembered {
        choice: Choice::parse(&stored.choice)?,
    })
}

/// The remembered protection of this user, if any.
pub fn load() -> Option<Remembered> {
    load_from(&default_path()?)
}

/// Remembers `choice` in the file at `path`, replacing any file there, even a damaged one.
pub fn remember_to(path: &Path, choice: &Choice, now: SystemTime) -> io::Result<()> {
    let stored = Stored {
        version: VERSION,
        choice: choice.stored().to_owned(),
        since: Some(rfc3339_utc(files::unix_seconds(now))),
    };
    let mut content = serde_json::to_vec(&stored).map_err(io::Error::other)?;
    content.push(b'\n');
    files::write_atomic(path, &content, MODE)
}

/// Remembers `choice` for this user.
pub fn remember(choice: &Choice) -> io::Result<()> {
    let path = default_path().ok_or_else(|| io::Error::other("no configuration directory"))?;
    remember_to(&path, choice, SystemTime::now())
}

/// Removes the file at `path`. A missing file is no error.
pub fn forget_at(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Ends the remembered protection of this user. Without a configuration directory there is nothing to end.
pub fn forget() -> io::Result<()> {
    match default_path() {
        Some(path) => forget_at(&path),
        None => Ok(()),
    }
}

/// What to do at the start of Celata, and when the service comes back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtStart {
    /// Nothing is remembered: Celata behaves as before.
    Nothing,
    /// Restore this choice (after the first answer of the service decides whether it is needed).
    Restore(Choice),
    /// A file is there, but its conditions no longer hold: delete it.
    Discard,
}

/// The decision from the file, "Start at login" and the setting "Kill switch", as they are right now.
pub fn at_start(file: Option<Remembered>, autostart: AutostartState, kill_switch: bool) -> AtStart {
    match file {
        None => AtStart::Nothing,
        Some(remembered) if autostart == AutostartState::On && kill_switch => AtStart::Restore(remembered.choice),
        Some(_) => AtStart::Discard,
    }
}

/// Whether the choice of a connection is to be remembered: only with "Start at login" on and the kill switch on.
pub fn should_remember(autostart: AutostartState, kill_switch: bool) -> bool {
    autostart == AutostartState::On && kill_switch
}

/// The choice to remember for a connection: "Best location" if that is how it came about, otherwise the host the
/// user chose.
pub fn choice_for(via_best: bool, host: &str) -> Choice {
    if via_best {
        Choice::Best
    } else {
        Choice::Host(host.to_owned())
    }
}

/// Why a remembered choice cannot be connected to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unresolved {
    /// "Best location" needs the list of locations, and none is stored.
    NoServerList,
    /// The location is gone from the list, or no candidate is left.
    ChoiceUnavailable,
}

/// The hosts to try for a remembered choice, in order, and whether they came from "Best location". Nothing is
/// fetched: `list` is the stored list of locations (an old one counts), `None` if there is none.
///
/// A fixed host is available if it is a streaming server, if the list names it (including the name Celata forms
/// itself for a country) and it did not fail in this session, or if there is no list to compare with. For "Best
/// location" the candidates are ranked from `origin`, at most [`best::MAX_TRIES`] of them.
pub fn resolve(
    choice: &Choice,
    list: Option<&[Country]>,
    failed_derived: &BTreeSet<String>,
    excluded: &BTreeSet<String>,
    free_only: bool,
    origin: Option<&best::Origin>,
) -> Result<(Vec<String>, bool), Unresolved> {
    match choice {
        Choice::Host(host) => {
            let streaming = streaming::all()
                .iter()
                .any(|server| server.host.eq_ignore_ascii_case(host));
            let listed = list.is_none_or(|countries| {
                countries
                    .iter()
                    .flat_map(|country| &country.servers)
                    .any(|server| server.host.eq_ignore_ascii_case(host))
            });
            if (streaming || listed) && !failed_derived.contains(host) {
                Ok((vec![host.clone()], false))
            } else {
                Err(Unresolved::ChoiceUnavailable)
            }
        }
        Choice::Best => {
            let mut countries = list.ok_or(Unresolved::NoServerList)?.to_vec();
            servers::drop_derived(&mut countries, failed_derived);
            match best::rank(&countries, origin, false, free_only, excluded) {
                Ok(hosts) if !hosts.is_empty() => Ok((hosts.into_iter().take(best::MAX_TRIES).collect(), true)),
                Err(best::Unavailable::NoList) => Err(Unresolved::NoServerList),
                _ => Err(Unresolved::ChoiceUnavailable),
            }
        }
    }
}

/// Time as `YYYY-MM-DDTHH:MM:SSZ` (RFC 3339, UTC) from seconds since 1970-01-01, without a date library.
fn rfc3339_utc(seconds: u64) -> String {
    let days = seconds / 86_400;
    let rest = seconds % 86_400;
    // Days since 1970-01-01 to the civil date (proleptic Gregorian calendar).
    let shifted = i64::try_from(days).unwrap_or(0) + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    static COUNTER: AtomicU32 = AtomicU32::new(0);

    fn temp_file(name: &str) -> PathBuf {
        let number = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("celata-schutz-{}-{number}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("schutz.json")
    }

    fn host(name: &str) -> Choice {
        Choice::Host(name.to_owned())
    }

    // The tests compare with what `load_from` returns, an `Option`.
    #[allow(clippy::unnecessary_wraps)]
    fn remembered(choice: Choice) -> Option<Remembered> {
        Some(Remembered { choice })
    }

    #[test]
    fn decision_follows_the_table() {
        let file = || remembered(host("berlin.hideservers.net"));
        // No file: nothing, whatever else is set.
        for autostart in [AutostartState::On, AutostartState::Off, AutostartState::Foreign] {
            for kill_switch in [true, false] {
                assert_eq!(at_start(None, autostart, kill_switch), AtStart::Nothing);
            }
        }
        // File, "Start at login" on, kill switch on: restore.
        assert_eq!(
            at_start(file(), AutostartState::On, true),
            AtStart::Restore(host("berlin.hideservers.net"))
        );
        // File, "Start at login" off or foreign: discard, with the kill switch either way.
        for autostart in [AutostartState::Off, AutostartState::Foreign] {
            for kill_switch in [true, false] {
                assert_eq!(at_start(file(), autostart, kill_switch), AtStart::Discard);
            }
        }
        // File, "Start at login" on, kill switch off: discard.
        assert_eq!(at_start(file(), AutostartState::On, false), AtStart::Discard);
    }

    #[test]
    fn best_location_is_restored_as_best_location() {
        assert_eq!(
            at_start(remembered(Choice::Best), AutostartState::On, true),
            AtStart::Restore(Choice::Best)
        );
    }

    #[test]
    fn remembering_follows_the_two_settings() {
        assert!(should_remember(AutostartState::On, true));
        assert!(!should_remember(AutostartState::On, false));
        assert!(!should_remember(AutostartState::Off, true));
        assert!(!should_remember(AutostartState::Foreign, true));
    }

    #[test]
    fn the_choice_follows_how_the_connection_came_about() {
        assert_eq!(choice_for(true, "berlin.hideservers.net"), Choice::Best);
        assert_eq!(
            choice_for(false, "berlin.hideservers.net"),
            host("berlin.hideservers.net")
        );
    }

    #[test]
    fn round_trip_and_permissions() {
        let path = temp_file("round");
        remember_to(&path, &host("berlin.hideservers.net"), SystemTime::now()).unwrap();
        assert_eq!(load_from(&path), remembered(host("berlin.hideservers.net")));
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        remember_to(&path, &Choice::Best, SystemTime::now()).unwrap();
        assert_eq!(load_from(&path), remembered(Choice::Best));
    }

    #[test]
    fn the_file_holds_only_the_choice_and_the_time() {
        let path = temp_file("content");
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_781_270_250);
        remember_to(&path, &host("berlin.hideservers.net"), at).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(value["choice"], "berlin.hideservers.net");
        assert_eq!(value["since"], "2026-06-12T13:17:30Z");
        assert_eq!(value.as_object().unwrap().len(), 3);
    }

    #[test]
    fn damaged_files_mean_no_protection() {
        let path = temp_file("damaged");
        let write = |content: &[u8]| std::fs::write(&path, content).unwrap();
        write(b"");
        assert_eq!(load_from(&path), None);
        write(b"not json");
        assert_eq!(load_from(&path), None);
        write(br#"{"version":2,"choice":"berlin.hideservers.net"}"#);
        assert_eq!(load_from(&path), None);
        write(br#"{"version":1,"choice":"not a host"}"#);
        assert_eq!(load_from(&path), None);
        write(br#"{"version":1,"choice":"evil.example.com"}"#);
        assert_eq!(load_from(&path), None);
        write(br#"{"version":1}"#);
        assert_eq!(load_from(&path), None);
        write(br#"{"choice":"berlin.hideservers.net"}"#);
        assert_eq!(load_from(&path), None);
        let big = format!(
            r#"{{"version":1,"choice":"berlin.hideservers.net","pad":"{}"}}"#,
            "x".repeat(5000)
        );
        write(big.as_bytes());
        assert_eq!(load_from(&path), None);
    }

    #[test]
    fn host_is_trimmed_and_lower_cased() {
        let path = temp_file("case");
        std::fs::write(&path, br#"{"version":1,"choice":"  Berlin.HideServers.net "}"#).unwrap();
        assert_eq!(load_from(&path), remembered(host("berlin.hideservers.net")));
    }

    #[test]
    fn missing_time_and_unknown_fields_are_fine() {
        let path = temp_file("lenient");
        std::fs::write(&path, br#"{"version":1,"choice":"best"}"#).unwrap();
        assert_eq!(load_from(&path), remembered(Choice::Best));
        std::fs::write(&path, br#"{"version":1,"choice":"best","since":"x","other":[1,2]}"#).unwrap();
        assert_eq!(load_from(&path), remembered(Choice::Best));
    }

    #[test]
    fn the_mark_of_best_location_is_recognised() {
        assert_eq!(Choice::parse("best"), Some(Choice::Best));
        assert_eq!(Choice::parse(" BEST "), Some(Choice::Best));
        assert_eq!(Choice::Best.target(), best::BEST);
        assert_eq!(host("a.hideservers.net").target(), "a.hideservers.net");
    }

    #[test]
    fn forgetting_without_a_file_is_no_error() {
        let path = temp_file("forget");
        assert!(forget_at(&path).is_ok());
        remember_to(&path, &Choice::Best, SystemTime::now()).unwrap();
        assert!(forget_at(&path).is_ok());
        assert!(!path.exists());
        assert_eq!(load_from(&path), None);
    }

    #[test]
    fn forgetting_fails_when_the_path_is_a_directory() {
        let dir = std::env::temp_dir().join(format!("celata-schutz-dir-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        assert!(forget_at(&dir.join("inner")).is_err());
    }

    #[test]
    fn remembering_replaces_a_damaged_file() {
        let path = temp_file("replace");
        std::fs::write(&path, b"garbage").unwrap();
        assert_eq!(load_from(&path), None);
        remember_to(&path, &host("berlin.hideservers.net"), SystemTime::now()).unwrap();
        assert_eq!(load_from(&path), remembered(host("berlin.hideservers.net")));
    }

    #[test]
    fn file_lies_in_the_configuration_directory_of_celata() {
        assert_eq!(
            file_path(Path::new("/home/user/.config")),
            PathBuf::from("/home/user/.config/celata/schutz.json")
        );
    }

    #[test]
    fn times_are_written_as_utc() {
        assert_eq!(rfc3339_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339_utc(1_781_270_250), "2026-06-12T13:17:30Z");
        assert_eq!(rfc3339_utc(4_102_444_799), "2099-12-31T23:59:59Z");
    }

    const LIST: &[u8] = include_bytes!("../tests/fixtures/servers-2026-11-19.json");

    fn real() -> Vec<Country> {
        // As the loader makes it: with the name Celata forms itself for Finland.
        let bytes = LIST.to_vec();
        servers::load(None, SystemTime::UNIX_EPOCH, move || Ok(bytes))
            .unwrap()
            .countries
    }

    fn none() -> BTreeSet<String> {
        BTreeSet::new()
    }

    fn berlin() -> best::Origin {
        best::Origin::Point {
            lat: 52.52,
            lon: 13.405,
        }
    }

    fn some_host(countries: &[Country]) -> String {
        countries[0].servers[0].host.clone()
    }

    #[test]
    fn a_listed_host_is_connected_to() {
        let list = real();
        let host = some_host(&list);
        let result = resolve(&Choice::Host(host.clone()), Some(&list), &none(), &none(), false, None);
        assert_eq!(result, Ok((vec![host], false)));
    }

    #[test]
    fn a_host_gone_from_the_list_is_unavailable() {
        let list = real();
        let result = resolve(
            &host("gone.hideservers.net"),
            Some(&list),
            &none(),
            &none(),
            false,
            None,
        );
        assert_eq!(result, Err(Unresolved::ChoiceUnavailable));
    }

    #[test]
    fn a_streaming_host_needs_no_entry_in_the_list() {
        let list = real();
        let streaming_host = streaming::all().remove(0).host;
        let result = resolve(
            &Choice::Host(streaming_host.clone()),
            Some(&list),
            &none(),
            &none(),
            false,
            None,
        );
        assert_eq!(result, Ok((vec![streaming_host], false)));
    }

    #[test]
    fn without_a_stored_list_a_fixed_host_is_tried() {
        let result = resolve(&host("anything.hideservers.net"), None, &none(), &none(), false, None);
        assert_eq!(result, Ok((vec!["anything.hideservers.net".to_owned()], false)));
    }

    #[test]
    fn the_name_formed_for_finland_is_connected_to_until_it_failed() {
        let list = real();
        let formed = host("fi.hideservers.net");
        assert_eq!(
            resolve(&formed, Some(&list), &none(), &none(), false, None),
            Ok((vec!["fi.hideservers.net".to_owned()], false))
        );
        let failed = BTreeSet::from(["fi.hideservers.net".to_owned()]);
        assert_eq!(
            resolve(&formed, Some(&list), &failed, &none(), false, None),
            Err(Unresolved::ChoiceUnavailable)
        );
    }

    #[test]
    fn best_location_ranks_from_the_origin_and_tries_at_most_three() {
        let list = real();
        let (hosts, via_best) = resolve(&Choice::Best, Some(&list), &none(), &none(), false, Some(&berlin())).unwrap();
        assert!(via_best);
        assert!(!hosts.is_empty() && hosts.len() <= best::MAX_TRIES);
        // Berlin is a location of the list: it is the nearest.
        assert!(hosts[0].starts_with("berlin"), "{hosts:?}");
    }

    #[test]
    fn best_location_skips_excluded_hosts() {
        let list = real();
        let first = resolve(&Choice::Best, Some(&list), &none(), &none(), false, Some(&berlin()))
            .unwrap()
            .0;
        let excluded = BTreeSet::from([first[0].clone()]);
        let second = resolve(&Choice::Best, Some(&list), &none(), &excluded, false, Some(&berlin()))
            .unwrap()
            .0;
        assert_ne!(second[0], first[0]);
    }

    #[test]
    fn best_location_without_a_list_has_no_server_list() {
        let result = resolve(&Choice::Best, None, &none(), &none(), false, Some(&berlin()));
        assert_eq!(result, Err(Unresolved::NoServerList));
        let result = resolve(&Choice::Best, Some(&[]), &none(), &none(), false, Some(&berlin()));
        assert_eq!(result, Err(Unresolved::NoServerList));
    }

    #[test]
    fn best_location_without_an_origin_or_candidate_is_unavailable() {
        let list = real();
        assert_eq!(
            resolve(&Choice::Best, Some(&list), &none(), &none(), false, None),
            Err(Unresolved::ChoiceUnavailable)
        );
    }

    #[test]
    fn best_location_with_a_failed_formed_name_does_not_offer_it() {
        let list = real();
        let failed = BTreeSet::from(["fi.hideservers.net".to_owned()]);
        let (hosts, _) = resolve(&Choice::Best, Some(&list), &failed, &none(), false, Some(&berlin())).unwrap();
        assert!(!hosts.contains(&"fi.hideservers.net".to_owned()));
    }
}
