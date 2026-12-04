// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Running in the background with the icon in the system tray: what closing the window does, how Celata
//! starts at login, and when the window has to come back because the icon is gone. Celata must never run
//! on without a way back to it.

use std::time::{Duration, Instant};

use crate::presence::TrayPresence;
use crate::state::{CloseDecision, CloseDialog};

/// Longest wait for the system tray after a start at login before the window appears.
pub const TRAY_WAIT: Duration = Duration::from_secs(30);
/// The window comes back when the icon has been missing this long while the window is hidden.
pub const RESTORE_AFTER: Duration = Duration::from_secs(10);

/// What closing the window does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseOutcome {
    /// Hide the window; Celata, the connection and the icon stay.
    Hide,
    /// End Celata at once.
    Close,
    /// Ask first, as without running in the background.
    Ask(CloseDialog),
}

/// The window may be hidden, by the button in the header or on closing, only while the icon is shown: Celata
/// never goes without a visible way back to it.
pub fn can_hide(presence: TrayPresence) -> bool {
    presence == TrayPresence::Shown
}

/// Closing the window: with "Keep running after closing" on and the icon shown, only hide it. Otherwise the
/// usual decision, because without an icon nothing would lead back to Celata.
pub fn on_close(keep_running: bool, presence: TrayPresence, decision: CloseDecision) -> CloseOutcome {
    if keep_running && can_hide(presence) {
        return CloseOutcome::Hide;
    }
    match decision {
        CloseDecision::Close => CloseOutcome::Close,
        CloseDecision::Ask(dialog) => CloseOutcome::Ask(dialog),
    }
}

/// How the window appears at the start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartMode {
    /// Show the window at once.
    Window,
    /// Started at login: no window as long as the icon appears within `wait`.
    TrayOnly { wait: Duration },
}

/// A start at login (`--autostart`) starts without the window, as if "Hide to system tray" had been pressed; what
/// closing the window does later is up to "Keep running after closing". Every other start shows the window.
pub fn start_mode(autostart: bool) -> StartMode {
    if autostart {
        StartMode::TrayOnly { wait: TRAY_WAIT }
    } else {
        StartMode::Window
    }
}

/// The window was hidden by Celata and the icon has not been shown since `absent_since` for at least
/// [`RESTORE_AFTER`]: bring the window back.
pub fn should_restore(hidden: bool, absent_since: Option<Instant>, now: Instant) -> bool {
    hidden && absent_since.is_some_and(|since| now.saturating_duration_since(since) >= RESTORE_AFTER)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Key;
    use crate::state::CloseAction;

    fn dialog() -> CloseDialog {
        CloseDialog {
            text: Key::CloseConnectedText,
            primary: Some(CloseAction::Disconnect),
            keep_label: Key::CloseKeepConnected,
            command: None,
        }
    }

    #[test]
    fn schliessen_verbirgt_nur_mit_schalter_und_sichtbarem_symbol() {
        assert_eq!(
            on_close(true, TrayPresence::Shown, CloseDecision::Close),
            CloseOutcome::Hide
        );
        assert_eq!(
            on_close(true, TrayPresence::Shown, CloseDecision::Ask(dialog())),
            CloseOutcome::Hide
        );
    }

    #[test]
    fn ohne_symbol_oder_ohne_schalter_wie_bisher() {
        for presence in [TrayPresence::Absent, TrayPresence::WatcherOnly, TrayPresence::Unknown] {
            assert_eq!(on_close(true, presence, CloseDecision::Close), CloseOutcome::Close);
            assert_eq!(
                on_close(true, presence, CloseDecision::Ask(dialog())),
                CloseOutcome::Ask(dialog())
            );
        }
        for presence in [TrayPresence::Shown, TrayPresence::Absent] {
            assert_eq!(on_close(false, presence, CloseDecision::Close), CloseOutcome::Close);
            assert_eq!(
                on_close(false, presence, CloseDecision::Ask(dialog())),
                CloseOutcome::Ask(dialog())
            );
        }
    }

    #[test]
    fn verbergen_nur_mit_sichtbarem_symbol() {
        assert!(can_hide(TrayPresence::Shown));
        for presence in [TrayPresence::Unknown, TrayPresence::Absent, TrayPresence::WatcherOnly] {
            assert!(!can_hide(presence), "{presence:?}");
        }
    }

    #[test]
    fn start_bei_der_anmeldung_immer_ohne_fenster() {
        assert_eq!(start_mode(false), StartMode::Window);
        assert_eq!(
            start_mode(true),
            StartMode::TrayOnly {
                wait: Duration::from_secs(30)
            }
        );
    }

    #[test]
    fn fenster_kommt_zurueck_wenn_das_symbol_fehlt() {
        let start = Instant::now();
        let later = |seconds| start + Duration::from_secs(seconds);
        assert!(!should_restore(true, None, later(60)));
        assert!(!should_restore(true, Some(start), later(9)));
        assert!(should_restore(true, Some(start), later(10)));
        assert!(should_restore(true, Some(start), later(11)));
        assert!(!should_restore(false, Some(start), later(60)));
        // A time before the start of the absence never counts.
        assert!(!should_restore(true, Some(later(5)), start));
    }
}
