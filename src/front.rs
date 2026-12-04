// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Bringing the window to the front. Under Wayland a program can neither raise nor focus a window that is
//! already open; showing it anew is the only ordinary way to bring a covered window to the front. This module
//! decides when that is due and remembers size and maximised state across hiding, because a window shown anew
//! comes back without them. It knows nothing about the user interface, so that it can be tested on its own.

use std::time::{Duration, Instant};

/// Wait before looking again at a window without focus: while a menu of the desktop is open, the window has no
/// focus, even if it is in front, and gets it back right after.
pub const RECHECK_AFTER: Duration = Duration::from_millis(300);
/// After showing the window, further requests are ignored this long, until the desktop has reported the focus.
pub const SETTLE: Duration = Duration::from_millis(700);

/// What a request to bring the window to the front needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The window is hidden: show it.
    Show,
    /// The window is in front, or about to be.
    Nothing,
    /// The window has no focus: look again after [`RECHECK_AFTER`] and hand this number to [`Front::recheck`].
    Recheck(u64),
}

/// State of bringing the window to the front; nothing of it is stored.
#[derive(Debug, Default)]
pub struct Front {
    /// Number of the check that is still due.
    pending: Option<u64>,
    /// Number of checks asked for so far.
    checks: u64,
    shown_at: Option<Instant>,
}

impl Front {
    /// A request to bring the window to the front, for a window that is `visible` (not hidden) and has the
    /// focus or not.
    pub fn request(&mut self, visible: bool, focused: bool, now: Instant) -> Step {
        if !visible {
            return Step::Show;
        }
        let settling = self
            .shown_at
            .is_some_and(|shown| now.saturating_duration_since(shown) < SETTLE);
        if self.pending.is_some() || settling || focused {
            return Step::Nothing;
        }
        self.checks += 1;
        self.pending = Some(self.checks);
        Step::Recheck(self.checks)
    }

    /// The second look. `true`: hide the window and show it anew. Only the check that is still due counts; a
    /// window that was hidden in the meantime stays hidden.
    pub fn recheck(&mut self, check: u64, visible: bool, focused: bool) -> bool {
        if self.pending != Some(check) {
            return false;
        }
        self.pending = None;
        visible && !focused
    }

    /// The window was shown.
    pub fn shown(&mut self, now: Instant) {
        self.pending = None;
        self.shown_at = Some(now);
    }

    /// The window was hidden: a check that is still due must not show it again.
    pub fn hidden(&mut self) {
        self.pending = None;
    }
}

/// Size of the window across hiding, in logical pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Geometry {
    /// Last size seen while the window did not fill the screen.
    normal: Option<(f32, f32)>,
    /// The window filled the screen when it was hidden.
    maximized: bool,
}

/// What showing a hidden window has to restore.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Restore {
    /// Size to set before showing, so that leaving the maximised state leads back to it. `None`: the window
    /// keeps its size by itself, or the normal size is not known.
    pub size: Option<(f32, f32)>,
    /// Maximise the window once it exists.
    pub maximize: bool,
}

impl Geometry {
    /// A look at the window. Only a size without the maximised state counts as the normal size.
    pub fn observe(&mut self, maximized: bool, size: (f32, f32)) {
        if !maximized && size.0 > 0.0 && size.1 > 0.0 {
            self.normal = Some(size);
        }
    }

    /// The last look before the window is hidden.
    pub fn before_hide(&mut self, maximized: bool, size: (f32, f32)) {
        self.maximized = maximized;
        self.observe(maximized, size);
    }

    pub fn restore(&self) -> Restore {
        if self.maximized {
            Restore {
                size: self.normal,
                maximize: true,
            }
        } else {
            Restore {
                size: None,
                maximize: false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(start: Instant, milliseconds: u64) -> Instant {
        start + Duration::from_millis(milliseconds)
    }

    #[test]
    fn verborgenes_fenster_wird_sofort_angezeigt() {
        let start = Instant::now();
        let mut front = Front::default();
        assert_eq!(front.request(false, false, start), Step::Show);
        // Also right after it was shown, and while a check is due.
        front.shown(start);
        assert_eq!(front.request(false, false, after(start, 10)), Step::Show);
        assert!(matches!(
            front.request(true, false, after(start, 900)),
            Step::Recheck(_)
        ));
        assert_eq!(front.request(false, false, after(start, 910)), Step::Show);
    }

    #[test]
    fn mit_fokus_geschieht_nichts() {
        let mut front = Front::default();
        assert_eq!(front.request(true, true, Instant::now()), Step::Nothing);
    }

    #[test]
    fn ohne_fokus_wird_erneut_geprueft() {
        let start = Instant::now();
        let mut front = Front::default();
        assert!(matches!(front.request(true, false, start), Step::Recheck(_)));
    }

    #[test]
    fn nach_dem_anzeigen_gilt_eine_sperrfrist() {
        let start = Instant::now();
        let mut front = Front::default();
        front.shown(start);
        assert_eq!(front.request(true, false, start), Step::Nothing);
        assert_eq!(front.request(true, false, after(start, 699)), Step::Nothing);
        assert!(matches!(
            front.request(true, false, after(start, 700)),
            Step::Recheck(_)
        ));
    }

    #[test]
    fn waehrend_einer_offenen_pruefung_keine_zweite() {
        let start = Instant::now();
        let mut front = Front::default();
        assert!(matches!(front.request(true, false, start), Step::Recheck(_)));
        assert_eq!(front.request(true, false, after(start, 100)), Step::Nothing);
        assert_eq!(front.request(true, false, after(start, 5000)), Step::Nothing);
    }

    #[test]
    fn zweite_pruefung_mit_und_ohne_fokus() {
        let start = Instant::now();
        let mut front = Front::default();
        let Step::Recheck(check) = front.request(true, false, start) else {
            panic!("keine Prüfung");
        };
        assert!(!front.recheck(check, true, true));
        // Done: the next request starts a new check.
        let Step::Recheck(next) = front.request(true, false, after(start, 400)) else {
            panic!("keine neue Prüfung");
        };
        assert_ne!(check, next);
        assert!(front.recheck(next, true, false));
    }

    #[test]
    fn jede_pruefung_zaehlt_nur_einmal() {
        let mut front = Front::default();
        let Step::Recheck(check) = front.request(true, false, Instant::now()) else {
            panic!("keine Prüfung");
        };
        assert!(front.recheck(check, true, false));
        assert!(!front.recheck(check, true, false));
    }

    #[test]
    fn veraltete_nummer_zaehlt_nicht() {
        let start = Instant::now();
        let mut front = Front::default();
        let Step::Recheck(old) = front.request(true, false, start) else {
            panic!("keine Prüfung");
        };
        front.hidden();
        let Step::Recheck(new) = front.request(true, false, after(start, 50)) else {
            panic!("keine neue Prüfung");
        };
        assert!(!front.recheck(old, true, false));
        assert!(front.recheck(new, true, false));
    }

    #[test]
    fn wer_inzwischen_verbirgt_wird_nicht_ueberstimmt() {
        let mut front = Front::default();
        let Step::Recheck(check) = front.request(true, false, Instant::now()) else {
            panic!("keine Prüfung");
        };
        front.hidden();
        assert!(!front.recheck(check, false, false));
        assert!(!front.recheck(check, true, false));
    }

    #[test]
    fn unsichtbares_fenster_wird_bei_der_zweiten_pruefung_nicht_angezeigt() {
        let mut front = Front::default();
        let Step::Recheck(check) = front.request(true, false, Instant::now()) else {
            panic!("keine Prüfung");
        };
        assert!(!front.recheck(check, false, false));
    }

    #[test]
    fn anzeigen_verwirft_die_offene_pruefung() {
        let start = Instant::now();
        let mut front = Front::default();
        let Step::Recheck(check) = front.request(true, false, start) else {
            panic!("keine Prüfung");
        };
        front.shown(after(start, 100));
        assert!(!front.recheck(check, true, false));
    }

    #[test]
    fn normales_fenster_behaelt_seine_groesse_von_selbst() {
        let mut geometry = Geometry::default();
        geometry.before_hide(false, (880.0, 780.0));
        assert_eq!(
            geometry.restore(),
            Restore {
                size: None,
                maximize: false
            }
        );
    }

    #[test]
    fn bildschirmfuellend_mit_bekannter_normaler_groesse() {
        let mut geometry = Geometry::default();
        geometry.observe(false, (700.0, 600.0));
        geometry.observe(true, (2560.0, 1372.0));
        geometry.before_hide(true, (2560.0, 1372.0));
        assert_eq!(
            geometry.restore(),
            Restore {
                size: Some((700.0, 600.0)),
                maximize: true
            }
        );
    }

    #[test]
    fn bildschirmfuellend_ohne_bekannte_normale_groesse() {
        let mut geometry = Geometry::default();
        geometry.before_hide(true, (2560.0, 1372.0));
        assert_eq!(
            geometry.restore(),
            Restore {
                size: None,
                maximize: true
            }
        );
    }

    #[test]
    fn groesse_null_wird_ignoriert() {
        let mut geometry = Geometry::default();
        geometry.observe(false, (700.0, 600.0));
        geometry.observe(false, (0.0, 600.0));
        geometry.observe(false, (700.0, 0.0));
        geometry.before_hide(false, (0.0, 0.0));
        geometry.before_hide(true, (2560.0, 1372.0));
        assert_eq!(geometry.restore().size, Some((700.0, 600.0)));
    }

    #[test]
    fn nach_dem_aufheben_zaehlt_die_neue_groesse() {
        let mut geometry = Geometry::default();
        geometry.before_hide(true, (2560.0, 1372.0));
        geometry.observe(false, (800.0, 640.0));
        geometry.before_hide(false, (900.0, 650.0));
        assert!(!geometry.restore().maximize);
        geometry.before_hide(true, (2560.0, 1372.0));
        assert_eq!(geometry.restore().size, Some((900.0, 650.0)));
    }
}
