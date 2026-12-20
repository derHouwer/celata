// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Arrival after connecting: where a connection attempt was started and whether the window moves to the overview
//! once it succeeded.
//!
//! Pure logic only. The [`Tracker`] follows one attempt of Celata itself from its start to the moment "Connected"
//! is shown; [`next`] decides, once per arrival and in the window thread, whether the page changes.

use crate::state::DisplayState;

/// Value of the window property `page` for the overview.
pub const OVERVIEW: &str = "overview";
/// Value of the window property `page` for the list of locations.
pub const LOCATIONS: &str = "locations";

/// Where the user started a connection attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// On the page "Locations": double click or the button "Connect", in both tabs, also "Best location".
    Locations,
    /// In the menu at the tray icon.
    Menu,
}

/// The origin that belongs to a click on the page `page`; `None` for every page that does not move on.
pub fn origin_of_page(page: &str) -> Option<Origin> {
    (page == LOCATIONS).then_some(Origin::Locations)
}

/// Does the window move to the overview when an attempt from `origin` succeeds while `page` is shown?
///
/// From "Locations" only if that page is still shown; from the menu always (the overview itself stays as it is).
pub fn shows_overview(origin: Origin, page: &str) -> bool {
    match origin {
        Origin::Locations => page == LOCATIONS,
        Origin::Menu => true,
    }
}

/// Evaluates the latest arrival in the window thread. `seen` is the number of the arrival evaluated last; the
/// result is the new such number and whether the page changes to the overview.
///
/// An arrival is evaluated once: when it is not newer than `seen`, nothing happens. An arrival that finds the user
/// elsewhere is used up as well and is not made up for later.
pub fn next(seen: u64, arrival: Option<(u64, Origin)>, page: &str) -> (u64, bool) {
    match arrival {
        Some((number, origin)) if number > seen => (number, shows_overview(origin, page)),
        _ => (seen, false),
    }
}

/// How far an attempt has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stage {
    /// No attempt is followed.
    #[default]
    Idle,
    /// The attempt runs.
    Running(Origin),
    /// The attempt succeeded, but "Connected" is not shown yet.
    Succeeded(Origin),
}

/// Follows the attempt of Celata itself that the user started, up to the arrival.
#[derive(Debug, Clone, Default)]
pub struct Tracker {
    stage: Stage,
    count: u64,
    last: Option<Origin>,
}

impl Tracker {
    /// A new operation of Celata begins: an attempt followed so far no longer counts.
    pub fn begin(&mut self) {
        self.stage = Stage::Idle;
    }

    /// The attempt that just began was started from `origin`. Only right after [`Tracker::begin`].
    pub fn attempt_from(&mut self, origin: Origin) {
        if self.stage == Stage::Idle {
            self.stage = Stage::Running(origin);
        }
    }

    /// The attempt succeeded. `connected_now`: "Connected" is shown already, so the arrival is complete.
    pub fn succeeded(&mut self, connected_now: bool) {
        if let Stage::Running(origin) = self.stage {
            if connected_now {
                self.arrive(origin);
            } else {
                self.stage = Stage::Succeeded(origin);
            }
        }
    }

    /// The attempt failed, was replaced or was given up.
    pub fn failed(&mut self) {
        self.stage = Stage::Idle;
    }

    /// What is shown now. "Connected" completes a succeeded attempt; a resting state without a connection ends it;
    /// transitional states change nothing, and a running attempt stays whatever is shown.
    pub fn displayed(&mut self, display: &DisplayState) {
        let Stage::Succeeded(origin) = self.stage else {
            return;
        };
        match display {
            DisplayState::Connected { .. } => self.arrive(origin),
            DisplayState::NotConnected
            | DisplayState::Blocked
            | DisplayState::ServiceUnreachable
            | DisplayState::ServiceUnreachableBlocked
            | DisplayState::NoPermission
            | DisplayState::Disconnecting => self.stage = Stage::Idle,
            DisplayState::Connecting
            | DisplayState::ConnectingBlocked
            | DisplayState::Switching { .. }
            | DisplayState::Reapplying { .. }
            | DisplayState::ServiceStarting { .. }
            | DisplayState::Restoring { .. }
            | DisplayState::WakeCheck => {}
        }
    }

    /// The latest arrival: its number (from 1) and where it was started; `None` as long as there was none.
    pub fn arrival(&self) -> Option<(u64, Origin)> {
        if self.count == 0 {
            return None;
        }
        self.last.map(|origin| (self.count, origin))
    }

    #[cfg(test)]
    pub(crate) fn stage(&self) -> Stage {
        self.stage
    }

    fn arrive(&mut self, origin: Origin) {
        self.count = self.count.wrapping_add(1).max(1);
        self.last = Some(origin);
        self.stage = Stage::Idle;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected() -> DisplayState {
        DisplayState::Connected {
            server: Some("berlin.hideservers.net".to_owned()),
        }
    }

    fn running(origin: Origin) -> Tracker {
        let mut tracker = Tracker::default();
        tracker.begin();
        tracker.attempt_from(origin);
        tracker
    }

    #[test]
    fn page_values_match_the_window() {
        assert_eq!(OVERVIEW, "overview");
        assert_eq!(LOCATIONS, "locations");
    }

    #[test]
    fn only_the_locations_page_gives_an_origin() {
        assert_eq!(origin_of_page("locations"), Some(Origin::Locations));
        assert_eq!(origin_of_page("overview"), None);
        assert_eq!(origin_of_page("settings"), None);
        assert_eq!(origin_of_page(""), None);
        assert_eq!(origin_of_page("Locations"), None);
    }

    #[test]
    fn overview_decision_follows_the_table() {
        assert!(shows_overview(Origin::Locations, "locations"));
        assert!(!shows_overview(Origin::Locations, "overview"));
        assert!(!shows_overview(Origin::Locations, "settings"));
        assert!(!shows_overview(Origin::Locations, "unknown"));
        assert!(shows_overview(Origin::Menu, "locations"));
        assert!(shows_overview(Origin::Menu, "overview"));
        assert!(shows_overview(Origin::Menu, "settings"));
        assert!(shows_overview(Origin::Menu, "unknown"));
    }

    #[test]
    fn no_arrival_at_the_start() {
        assert_eq!(Tracker::default().arrival(), None);
    }

    #[test]
    fn attempt_runs_only_after_begin() {
        let mut tracker = Tracker::default();
        tracker.attempt_from(Origin::Locations);
        assert_eq!(tracker.stage(), Stage::Running(Origin::Locations));
        // A second origin does not replace the running one.
        tracker.attempt_from(Origin::Menu);
        assert_eq!(tracker.stage(), Stage::Running(Origin::Locations));
        tracker.succeeded(false);
        tracker.attempt_from(Origin::Menu);
        assert_eq!(tracker.stage(), Stage::Succeeded(Origin::Locations));
    }

    #[test]
    fn success_then_connected_makes_an_arrival() {
        let mut tracker = running(Origin::Locations);
        tracker.succeeded(false);
        assert_eq!(tracker.stage(), Stage::Succeeded(Origin::Locations));
        assert_eq!(tracker.arrival(), None);
        tracker.displayed(&connected());
        assert_eq!(tracker.arrival(), Some((1, Origin::Locations)));
        assert_eq!(tracker.stage(), Stage::Idle);
    }

    #[test]
    fn success_with_connected_shown_arrives_at_once() {
        let mut tracker = running(Origin::Menu);
        tracker.succeeded(true);
        assert_eq!(tracker.arrival(), Some((1, Origin::Menu)));
        assert_eq!(tracker.stage(), Stage::Idle);
    }

    #[test]
    fn success_without_a_running_attempt_does_nothing() {
        let mut tracker = Tracker::default();
        tracker.succeeded(true);
        tracker.succeeded(false);
        assert_eq!(tracker.stage(), Stage::Idle);
        assert_eq!(tracker.arrival(), None);
        tracker.displayed(&connected());
        assert_eq!(tracker.arrival(), None);
    }

    #[test]
    fn failure_ends_the_attempt_from_every_stage() {
        let mut tracker = running(Origin::Locations);
        tracker.failed();
        assert_eq!(tracker.stage(), Stage::Idle);
        tracker.displayed(&connected());
        assert_eq!(tracker.arrival(), None);

        let mut tracker = running(Origin::Locations);
        tracker.succeeded(false);
        tracker.failed();
        tracker.displayed(&connected());
        assert_eq!(tracker.arrival(), None);

        let mut tracker = Tracker::default();
        tracker.failed();
        assert_eq!(tracker.stage(), Stage::Idle);
    }

    #[test]
    fn begin_drops_the_attempt_but_keeps_the_last_arrival() {
        let mut tracker = running(Origin::Menu);
        tracker.succeeded(true);
        let arrival = tracker.arrival();
        tracker.attempt_from(Origin::Locations);
        tracker.begin();
        assert_eq!(tracker.stage(), Stage::Idle);
        assert_eq!(tracker.arrival(), arrival);

        let mut tracker = running(Origin::Locations);
        tracker.succeeded(false);
        tracker.begin();
        tracker.displayed(&connected());
        assert_eq!(tracker.arrival(), None);
    }

    #[test]
    fn connected_without_success_changes_nothing() {
        let mut tracker = running(Origin::Locations);
        tracker.displayed(&connected());
        assert_eq!(tracker.stage(), Stage::Running(Origin::Locations));
        assert_eq!(tracker.arrival(), None);
    }

    #[test]
    fn resting_states_end_a_succeeded_attempt() {
        let resting = [
            DisplayState::NotConnected,
            DisplayState::Blocked,
            DisplayState::ServiceUnreachable,
            DisplayState::ServiceUnreachableBlocked,
            DisplayState::NoPermission,
            DisplayState::Disconnecting,
        ];
        for display in resting {
            let mut tracker = running(Origin::Locations);
            tracker.succeeded(false);
            tracker.displayed(&display);
            assert_eq!(tracker.stage(), Stage::Idle, "{display:?}");
            tracker.displayed(&connected());
            assert_eq!(tracker.arrival(), None, "{display:?}");
        }
    }

    #[test]
    fn transitional_states_change_nothing() {
        use crate::state::RestoreStep;
        let transitional = [
            DisplayState::Connecting,
            DisplayState::ConnectingBlocked,
            DisplayState::Switching {
                target: "x".to_owned(),
                back: false,
            },
            DisplayState::Reapplying { back: false },
            DisplayState::ServiceStarting { blocked: false },
            DisplayState::Restoring {
                step: RestoreStep::Connecting,
            },
            DisplayState::WakeCheck,
        ];
        for display in transitional {
            let mut tracker = running(Origin::Menu);
            tracker.displayed(&display);
            assert_eq!(tracker.stage(), Stage::Running(Origin::Menu), "{display:?}");
            tracker.succeeded(false);
            tracker.displayed(&display);
            assert_eq!(tracker.stage(), Stage::Succeeded(Origin::Menu), "{display:?}");
        }
    }

    #[test]
    fn running_attempt_stays_whatever_is_shown() {
        for display in [
            DisplayState::NotConnected,
            DisplayState::Blocked,
            DisplayState::Disconnecting,
            connected(),
        ] {
            let mut tracker = running(Origin::Locations);
            tracker.displayed(&display);
            assert_eq!(tracker.stage(), Stage::Running(Origin::Locations), "{display:?}");
        }
    }

    #[test]
    fn arrivals_are_numbered_and_keep_their_origin() {
        let mut tracker = running(Origin::Locations);
        tracker.succeeded(true);
        assert_eq!(tracker.arrival(), Some((1, Origin::Locations)));
        tracker.begin();
        tracker.attempt_from(Origin::Menu);
        tracker.succeeded(false);
        tracker.displayed(&connected());
        assert_eq!(tracker.arrival(), Some((2, Origin::Menu)));
    }

    #[test]
    fn next_changes_for_a_new_number_only() {
        let arrival = Some((3, Origin::Locations));
        assert_eq!(next(2, arrival, "locations"), (3, true));
        assert_eq!(next(3, arrival, "locations"), (3, false));
        assert_eq!(next(4, arrival, "locations"), (4, false));
        assert_eq!(next(0, None, "locations"), (0, false));
        assert_eq!(next(7, None, "settings"), (7, false));
    }

    #[test]
    fn next_uses_up_an_arrival_that_stays() {
        let arrival = Some((1, Origin::Locations));
        assert_eq!(next(0, arrival, "settings"), (1, false));
        // Coming back to the list later does not make it up.
        assert_eq!(next(1, arrival, "locations"), (1, false));
        assert_eq!(next(0, arrival, "overview"), (1, false));
    }

    #[test]
    fn next_follows_a_jump_of_more_than_one() {
        assert_eq!(next(1, Some((5, Origin::Menu)), "settings"), (5, true));
    }

    #[test]
    fn a_stay_is_followed_by_a_menu_arrival_that_moves() {
        let (seen, moves) = next(0, Some((1, Origin::Locations)), "settings");
        assert!(!moves);
        let (seen, moves) = next(seen, Some((2, Origin::Menu)), "settings");
        assert_eq!(seen, 2);
        assert!(moves);
    }

    #[test]
    fn the_page_at_the_moment_of_arrival_counts() {
        // Away and back before the arrival: the list is shown, so it moves.
        assert_eq!(next(0, Some((1, Origin::Locations)), "locations"), (1, true));
        // Still away: it stays.
        assert_eq!(next(0, Some((1, Origin::Locations)), "settings"), (1, false));
    }
}
