// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! Response time of a location: when to measure and which value counts.
//!
//! Pure logic only: no network, no files, no environment, no processes, no user interface. The [`Tracker`] gets the
//! clicks of the user and, four times a second, the situation as the monitor sees it ([`Input`]); it says when a
//! measurement begins ([`Start`]) and keeps the value. Sending is the job of [`crate::probe`], which reports back an
//! [`Outcome`]. The clock is always passed in, so every trigger can be tested without waiting.

use std::time::{Duration, Instant};

/// Waiting time after a click before a measurement begins (with the next beat): short enough that "…" appears while the user still looks,
/// long enough for a quick double click to connect instead. A slower double click ends the measurement that has begun.
pub const CLICK_WAIT: Duration = Duration::from_millis(250);
/// A click on a location whose value ended less than this ago measures nothing new.
pub const REPEAT_GAP: Duration = Duration::from_secs(10);
/// While connected, a value older than this is measured again when the overview is opened or the window comes back.
pub const STALE_AFTER: Duration = Duration::from_mins(5);
/// Longest duration of a whole measurement, from its start to the answer or to "No answer".
pub const WHOLE: Duration = Duration::from_millis(2400);

/// What stands at a place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// A measurement runs.
    Measuring,
    /// The middle value of the answers.
    Answer(Duration),
    /// The location did not answer.
    NoAnswer,
}

/// The situation as the monitor sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Situation {
    /// "Not connected", no operation of its own, requests of Celata allowed: the selected location is measured.
    Free,
    /// "Connected" with a known host, no operation of its own, requests allowed. `gateway` is the peer inside the
    /// tunnel and may still be missing.
    Connected { host: String, gateway: Option<String> },
    /// Not known yet, or the service is not reachable, has no permission or is starting, each without a block: a click
    /// is remembered and used once when [`Situation::Free`] follows.
    Waiting,
    /// Everything else (block, connecting, switching, disconnecting, restoring, check after sleep): no measurement,
    /// a click is discarded.
    Off,
}

/// What the tracker gets with every beat.
#[derive(Debug, Clone)]
pub struct Input {
    pub now: Instant,
    /// Counter of the monitor; it rises when the display changes its kind or the connected server.
    pub epoch: u64,
    pub situation: Situation,
    /// The location selected in the overview (a host, or `best`, or empty).
    pub selected: String,
    /// The selected location is a single location that can be measured without a connection.
    pub measurable: bool,
    /// The page "Overview" is shown.
    pub overview: bool,
    /// The window is visible.
    pub visible: bool,
    /// The window has the focus.
    pub focused: bool,
    /// Service port of the locations (`Settings.port`).
    pub port: u16,
    /// Name of the tunnel interface (`Settings.interface`).
    pub interface: String,
}

/// Where a measurement sends its requests. Only the [`Tracker`] builds it: [`Target::Direct`] without a connection,
/// [`Target::Tunnel`] with one, never the other way round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// The service port of the location, found through the name.
    Direct { host: String, port: u16 },
    /// The peer inside the tunnel, only over the tunnel interface.
    Tunnel { gateway: String, interface: String },
}

/// The order to the measuring thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Start {
    pub number: u64,
    pub epoch: u64,
    pub target: Target,
    /// Latest end of the whole measurement.
    pub deadline: Instant,
}

/// What the measuring thread reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The middle value of the answers.
    Answered(Duration),
    /// No answer, no network, or a name without an address.
    Silent,
    /// A check before a request failed: the place stays empty.
    Stopped,
}

/// The text of a reading, as a number and a unit. `None` for [`Reading::NoAnswer`]: that text comes from the
/// translation.
pub fn display(reading: &Reading) -> Option<String> {
    match reading {
        Reading::Measuring => Some("…".to_owned()),
        Reading::Answer(time) if *time < Duration::from_millis(1) => Some("< 1 ms".to_owned()),
        Reading::Answer(time) => Some(format!("{} ms", whole_milliseconds(*time))),
        Reading::NoAnswer => None,
    }
}

fn whole_milliseconds(time: Duration) -> u128 {
    (time.as_micros() + 500) / 1000
}

/// The middle of the answers: three give the middle one, two their mean, one that one, none nothing.
pub fn median(answers: &[Duration]) -> Option<Duration> {
    let mut sorted = answers.to_vec();
    sorted.sort();
    match sorted.as_slice() {
        [] => None,
        [one] => Some(*one),
        [low, high] => Some((*low + *high) / 2),
        many => Some(many[many.len() / 2]),
    }
}

#[derive(Debug, Clone)]
struct Wish {
    host: String,
    at: Instant,
}

#[derive(Debug, Clone)]
struct Running {
    number: u64,
    host: String,
    epoch: u64,
    deadline: Instant,
}

#[derive(Debug, Clone)]
struct Done {
    host: String,
    epoch: u64,
    reading: Reading,
    ended: Instant,
}

#[derive(Debug, Clone)]
struct Seen {
    epoch: u64,
    connected: bool,
    overview: bool,
    visible: bool,
    focused: bool,
}

/// Decides when to measure and keeps the value.
#[derive(Debug, Clone, Default)]
pub struct Tracker {
    /// The latest click, at most one.
    wish: Option<Wish>,
    /// "Connected" was shown anew and has not been measured yet.
    due: bool,
    /// The one measurement that runs.
    running: Option<Running>,
    /// The last value.
    result: Option<Done>,
    /// What the last beat saw.
    seen: Option<Seen>,
    /// Number of the last order.
    count: u64,
}

impl Tracker {
    /// The user clicked a location in a list (the only way a click starts anything). A value or a measurement of
    /// another location is gone at once; a click on a location with a fresh value or a running measurement starts
    /// nothing.
    pub fn clicked(&mut self, host: &str, now: Instant) {
        let connected = self.seen.as_ref().is_some_and(|seen| seen.connected);
        if !connected {
            self.running.take_if(|running| running.host != host);
            self.result.take_if(|done| done.host != host);
        }
        self.wish = None;
        let fresh = self
            .result
            .as_ref()
            .is_some_and(|done| done.host == host && now.saturating_duration_since(done.ended) < REPEAT_GAP);
        let running = self.running.as_ref().is_some_and(|running| running.host == host);
        if !fresh && !running {
            self.wish = Some(Wish {
                host: host.to_owned(),
                at: now,
            });
        }
    }

    /// A wish to connect begins (connecting, also when the service has to start first): a remembered click is void.
    pub fn connect_wanted(&mut self) {
        self.wish = None;
    }

    /// One beat. Returns the order for a measurement that begins now.
    pub fn tick(&mut self, input: &Input) -> Option<Start> {
        let now = input.now;
        if let Some(running) = self.running.take_if(|running| now >= running.deadline) {
            self.result = Some(Done {
                host: running.host,
                epoch: running.epoch,
                reading: Reading::NoAnswer,
                ended: now,
            });
        }
        let connected = matches!(input.situation, Situation::Connected { .. });
        let previous = self.seen.replace(Seen {
            epoch: input.epoch,
            connected,
            overview: input.overview,
            visible: input.visible,
            focused: input.focused,
        });
        let epoch_changed = previous.as_ref().is_none_or(|seen| seen.epoch != input.epoch);
        let was_connected = previous.as_ref().is_some_and(|seen| seen.connected);

        // Values belong to one display and one location: without a connection to the selected one, with a
        // connection to the connected one, otherwise to none.
        let owner = match &input.situation {
            Situation::Free => Some(input.selected.as_str()),
            Situation::Connected { host, .. } => Some(host.as_str()),
            Situation::Waiting | Situation::Off => None,
        };
        if epoch_changed {
            self.running = None;
            self.result = None;
        }
        self.running.take_if(|running| Some(running.host.as_str()) != owner);
        self.result.take_if(|done| Some(done.host.as_str()) != owner);

        if connected && (epoch_changed || !was_connected) {
            self.due = true;
        }
        if !connected {
            self.due = false;
        }
        if !input.visible {
            self.wish = None;
        }

        match &input.situation {
            Situation::Off => {
                self.wish = None;
                None
            }
            Situation::Waiting => None,
            Situation::Free => self.tick_free(input),
            Situation::Connected { host, gateway } => {
                self.tick_connected(input, host, gateway.as_deref(), previous.as_ref())
            }
        }
    }

    fn tick_free(&mut self, input: &Input) -> Option<Start> {
        let wish = self.wish.as_ref()?;
        if wish.host != input.selected || !input.measurable {
            self.wish = None;
            return None;
        }
        if input.now.saturating_duration_since(wish.at) < CLICK_WAIT {
            return None;
        }
        self.wish = None;
        if self.running.is_some() {
            return None;
        }
        Some(self.begin(
            input,
            Target::Direct {
                host: input.selected.clone(),
                port: input.port,
            },
        ))
    }

    fn tick_connected(
        &mut self,
        input: &Input,
        host: &str,
        gateway: Option<&str>,
        previous: Option<&Seen>,
    ) -> Option<Start> {
        let mut clicked = false;
        if let Some(wish) = &self.wish {
            if wish.host != host {
                self.wish = None;
            } else if input.now.saturating_duration_since(wish.at) >= CLICK_WAIT {
                self.wish = None;
                clicked = true;
            }
        }
        let wanted = self.due || clicked || self.stale_and_noticed(input, previous);
        // A due measurement waits for the window and for the end of a measurement that runs.
        if !wanted || !input.visible || self.running.is_some() {
            return None;
        }
        let Some(gateway) = gateway else {
            // The peer is not known yet: the wish stays open until the next answer of the service names it.
            self.due = true;
            return None;
        };
        self.due = false;
        Some(self.begin(
            input,
            Target::Tunnel {
                gateway: gateway.to_owned(),
                interface: input.interface.clone(),
            },
        ))
    }

    /// The value is older than [`STALE_AFTER`] (or missing) and the user just came back to the overview: it was
    /// opened, or the window became visible or got the focus while it was shown.
    fn stale_and_noticed(&self, input: &Input, previous: Option<&Seen>) -> bool {
        let Some(previous) = previous else {
            return false;
        };
        let old = self
            .result
            .as_ref()
            .is_none_or(|done| input.now.saturating_duration_since(done.ended) > STALE_AFTER);
        let came_back = !previous.overview || !previous.visible || (!previous.focused && input.focused);
        old && input.overview && input.visible && came_back && self.running.is_none()
    }

    fn begin(&mut self, input: &Input, target: Target) -> Start {
        self.count += 1;
        let host = match &target {
            Target::Direct { host, .. } => host.clone(),
            Target::Tunnel { .. } => match &input.situation {
                Situation::Connected { host, .. } => host.clone(),
                _ => String::new(),
            },
        };
        let deadline = input.now + WHOLE;
        self.running = Some(Running {
            number: self.count,
            host,
            epoch: input.epoch,
            deadline,
        });
        self.result = None;
        Start {
            number: self.count,
            epoch: input.epoch,
            target,
            deadline,
        }
    }

    /// The measuring thread is done. Only the order that runs now counts; a late report is discarded.
    pub fn finished(&mut self, number: u64, outcome: Outcome, now: Instant) {
        let Some(running) = self.running.take_if(|running| running.number == number) else {
            return;
        };
        let reading = match outcome {
            Outcome::Answered(time) => Reading::Answer(time),
            Outcome::Silent => Reading::NoAnswer,
            Outcome::Stopped => return,
        };
        self.result = Some(Done {
            host: running.host,
            epoch: running.epoch,
            reading,
            ended: now,
        });
    }

    /// May the order `number` still send? True as long as it is the order that runs and its latest end has not come.
    pub fn is_current(&self, number: u64, now: Instant) -> bool {
        self.running
            .as_ref()
            .is_some_and(|running| running.number == number && now < running.deadline)
    }

    /// What stands for `host` in the display with the counter `epoch`; `None` when nothing is to be shown.
    pub fn reading(&self, host: &str, epoch: u64) -> Option<Reading> {
        if let Some(running) = &self.running
            && running.host == host
            && running.epoch == epoch
        {
            return Some(Reading::Measuring);
        }
        self.result
            .as_ref()
            .filter(|done| done.host == host && done.epoch == epoch)
            .map(|done| done.reading)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GATEWAY: &str = "10.0.0.1";

    /// A tracker with a clock the test sets.
    struct Rig {
        start: Instant,
        tracker: Tracker,
        input: Input,
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    impl Rig {
        fn new() -> Self {
            let start = Instant::now();
            let mut rig = Self {
                start,
                tracker: Tracker::default(),
                input: Input {
                    now: start,
                    epoch: 1,
                    situation: Situation::Free,
                    selected: "berlin.hideservers.net".to_owned(),
                    measurable: true,
                    overview: false,
                    visible: true,
                    focused: true,
                    port: 432,
                    interface: "vpn".to_owned(),
                },
            };
            // The first beat only learns the situation.
            assert_eq!(rig.tracker.tick(&rig.input), None);
            rig
        }

        fn connected() -> Self {
            let mut rig = Self::new();
            rig.connect("frankfurt.hideservers.net", Some(GATEWAY));
            rig
        }

        fn at(&self, millis: u64) -> Instant {
            self.start + ms(millis)
        }

        /// One beat at `millis` after the start.
        fn tick(&mut self, millis: u64) -> Option<Start> {
            self.input.now = self.at(millis);
            self.tracker.tick(&self.input)
        }

        fn click(&mut self, host: &str, millis: u64) {
            self.input.selected = host.to_owned();
            self.tracker.clicked(host, self.at(millis));
        }

        fn connect(&mut self, host: &str, gateway: Option<&str>) {
            self.input.epoch += 1;
            self.input.situation = Situation::Connected {
                host: host.to_owned(),
                gateway: gateway.map(str::to_owned),
            };
        }

        fn answer(&mut self, start: &Start, millis_after: u64, time: Duration) {
            let at = self.input.now + ms(millis_after);
            self.tracker.finished(start.number, Outcome::Answered(time), at);
        }
    }

    fn direct(start: &Start) -> (&str, u16) {
        match &start.target {
            Target::Direct { host, port } => (host, *port),
            other @ Target::Tunnel { .. } => panic!("{other:?}"),
        }
    }

    #[test]
    fn display_texts() {
        assert_eq!(display(&Reading::Measuring).as_deref(), Some("…"));
        assert_eq!(display(&Reading::Answer(ms(24))).as_deref(), Some("24 ms"));
        assert_eq!(
            display(&Reading::Answer(Duration::from_micros(24_400))).as_deref(),
            Some("24 ms")
        );
        assert_eq!(
            display(&Reading::Answer(Duration::from_micros(24_500))).as_deref(),
            Some("25 ms")
        );
        assert_eq!(
            display(&Reading::Answer(Duration::from_micros(999))).as_deref(),
            Some("< 1 ms")
        );
        assert_eq!(display(&Reading::Answer(Duration::ZERO)).as_deref(), Some("< 1 ms"));
        assert_eq!(display(&Reading::Answer(ms(1))).as_deref(), Some("1 ms"));
        assert_eq!(display(&Reading::NoAnswer), None);
    }

    #[test]
    fn median_of_answers() {
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[ms(7)]), Some(ms(7)));
        assert_eq!(median(&[ms(10), ms(30)]), Some(ms(20)));
        assert_eq!(median(&[ms(55), ms(42), ms(50)]), Some(ms(50)));
    }

    #[test]
    fn a_click_measures_after_the_waiting_time() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 100);
        assert_eq!(rig.tick(349), None);
        let start = rig.tick(350).expect("order");
        assert_eq!(direct(&start), ("berlin.hideservers.net", 432));
        assert_eq!(start.deadline, rig.at(350) + WHOLE);
        assert_eq!(rig.tick(600), None, "one order per click");
    }

    #[test]
    fn ten_quick_clicks_make_one_order_for_the_last() {
        let mut rig = Rig::new();
        let mut orders = Vec::new();
        for n in 0..10u64 {
            let host = format!("host{n}.hideservers.net");
            rig.click(&host, n * 300);
            orders.extend(rig.tick(n * 300 + 200));
        }
        for t in (3000..6000).step_by(250) {
            orders.extend(rig.tick(t));
        }
        assert_eq!(orders.len(), 1);
        assert_eq!(direct(&orders[0]).0, "host9.hideservers.net");
    }

    #[test]
    fn a_double_click_makes_no_order() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 0);
        assert_eq!(rig.tick(200), None);
        // Connecting begins within the waiting time.
        rig.tracker.connect_wanted();
        rig.input.epoch += 1;
        rig.input.situation = Situation::Off;
        for t in (500..4000).step_by(250) {
            assert_eq!(rig.tick(t), None);
        }
        rig.input.epoch += 1;
        rig.input.situation = Situation::Free;
        for t in (4000..6000).step_by(250) {
            assert_eq!(rig.tick(t), None, "the wish is void");
        }
    }

    #[test]
    fn a_slow_double_click_ends_the_measurement_that_has_begun() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 0);
        let start = rig.tick(300).expect("order");
        rig.click("berlin.hideservers.net", 420);
        rig.tracker.connect_wanted();
        rig.input.epoch += 1;
        rig.input.situation = Situation::Off;
        assert_eq!(rig.tick(500), None);
        assert!(
            !rig.tracker.is_current(start.number, rig.at(500)),
            "nothing more is sent"
        );
        assert_eq!(rig.tracker.reading("berlin.hideservers.net", 2), None);
    }

    #[test]
    fn a_second_click_after_the_gap() {
        for (gap, expected) in [(9_000, false), (10_000, true)] {
            let mut rig = Rig::new();
            rig.click("berlin.hideservers.net", 0);
            let start = rig.tick(1000).expect("order");
            rig.answer(&start, 100, ms(31));
            rig.tracker
                .finished(start.number, Outcome::Answered(ms(31)), rig.at(1100));
            let again = 1100 + gap;
            rig.click("berlin.hideservers.net", again);
            assert_eq!(rig.tick(again + 1000).is_some(), expected, "gap {gap}");
        }
    }

    #[test]
    fn a_click_without_a_value_measures_again() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 0);
        let start = rig.tick(1000).expect("order");
        // Stopped: the place stays empty and no value is kept.
        rig.tracker.finished(start.number, Outcome::Stopped, rig.at(1200));
        assert_eq!(rig.tracker.reading("berlin.hideservers.net", 1), None);
        rig.click("berlin.hideservers.net", 2000);
        assert!(rig.tick(3000).is_some());
    }

    #[test]
    fn no_click_while_a_measurement_of_the_host_runs() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 0);
        let _ = rig.tick(1000).expect("order");
        rig.click("berlin.hideservers.net", 1500);
        assert_eq!(rig.tick(2600), None);
    }

    #[test]
    fn another_selection_removes_the_value_at_once() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 0);
        let start = rig.tick(1000).expect("order");
        rig.answer(&start, 50, ms(31));
        assert_eq!(
            rig.tracker.reading("berlin.hideservers.net", 1),
            Some(Reading::Answer(ms(31)))
        );
        rig.click("melbourne.hideservers.net", 5000);
        assert_eq!(rig.tracker.reading("berlin.hideservers.net", 1), None);
        assert_eq!(rig.tracker.reading("melbourne.hideservers.net", 1), None);
    }

    #[test]
    fn another_selection_during_a_measurement_ends_it_and_starts_anew() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 0);
        let old = rig.tick(1000).expect("order");
        assert_eq!(
            rig.tracker.reading("berlin.hideservers.net", 1),
            Some(Reading::Measuring)
        );
        assert!(rig.tracker.is_current(old.number, rig.at(1500)));
        rig.click("melbourne.hideservers.net", 1600);
        assert_eq!(
            rig.tracker.reading("berlin.hideservers.net", 1),
            None,
            "no dots any more"
        );
        assert!(
            !rig.tracker.is_current(old.number, rig.at(1600)),
            "the old order stops sending"
        );
        assert_eq!(rig.tick(1800), None);
        let new = rig.tick(1900).expect("order after the waiting time");
        assert_eq!(direct(&new).0, "melbourne.hideservers.net");
        assert_ne!(new.number, old.number);
        // The late report of the old order is discarded.
        rig.tracker
            .finished(old.number, Outcome::Answered(ms(31)), rig.at(2000));
        assert_eq!(
            rig.tracker.reading("melbourne.hideservers.net", 1),
            Some(Reading::Measuring)
        );
    }

    #[test]
    fn a_running_measurement_shows_dots_and_ends_with_no_answer_after_the_limit() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 0);
        let start = rig.tick(1000).expect("order");
        assert_eq!(
            rig.tracker.reading("berlin.hideservers.net", 1),
            Some(Reading::Measuring)
        );
        assert_eq!(rig.tick(3399), None);
        assert_eq!(
            rig.tracker.reading("berlin.hideservers.net", 1),
            Some(Reading::Measuring)
        );
        assert!(rig.tracker.is_current(start.number, rig.at(3399)));
        assert_eq!(rig.tick(3400), None);
        assert_eq!(
            rig.tracker.reading("berlin.hideservers.net", 1),
            Some(Reading::NoAnswer)
        );
        assert!(!rig.tracker.is_current(start.number, rig.at(3400)));
        rig.tracker
            .finished(start.number, Outcome::Answered(ms(5)), rig.at(3500));
        assert_eq!(
            rig.tracker.reading("berlin.hideservers.net", 1),
            Some(Reading::NoAnswer)
        );
    }

    #[test]
    fn silent_means_no_answer() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 0);
        let start = rig.tick(1000).expect("order");
        rig.tracker.finished(start.number, Outcome::Silent, rig.at(1500));
        assert_eq!(
            rig.tracker.reading("berlin.hideservers.net", 1),
            Some(Reading::NoAnswer)
        );
    }

    #[test]
    fn a_report_with_a_wrong_number_is_discarded() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 0);
        let start = rig.tick(1000).expect("order");
        rig.tracker
            .finished(start.number + 1, Outcome::Answered(ms(9)), rig.at(1100));
        assert_eq!(
            rig.tracker.reading("berlin.hideservers.net", 1),
            Some(Reading::Measuring)
        );
    }

    #[test]
    fn never_two_orders_at_once() {
        let mut rig = Rig::new();
        rig.click("a.hideservers.net", 0);
        let first = rig.tick(1000).expect("order");
        rig.click("b.hideservers.net", 1100);
        let mut orders = vec![first];
        for t in (1250..2400).step_by(250) {
            orders.extend(rig.tick(t));
            let current = orders
                .iter()
                .filter(|o| rig.tracker.is_current(o.number, rig.at(t)))
                .count();
            assert!(current <= 1, "t = {t}");
        }
        // The old order is void since the click; the new one began after the waiting time.
        assert_eq!(orders.len(), 2);
        assert!(!rig.tracker.is_current(orders[0].number, rig.at(2200)));
        assert!(rig.tracker.is_current(orders[1].number, rig.at(2200)));
        assert_eq!(direct(&orders[1]).0, "b.hideservers.net");
    }

    #[test]
    fn automatic_and_best_are_never_measured_without_a_connection() {
        let mut rig = Rig::new();
        rig.input.measurable = false;
        rig.click("best", 0);
        for t in (250..4000).step_by(250) {
            assert_eq!(rig.tick(t), None);
        }
        rig.click("de.hideservers.net", 4000);
        for t in (4250..8000).step_by(250) {
            assert_eq!(rig.tick(t), None);
        }
    }

    #[test]
    fn a_click_that_the_selection_does_not_match_is_void() {
        let mut rig = Rig::new();
        rig.tracker.clicked("berlin.hideservers.net", rig.at(0));
        rig.input.selected = "best".to_owned();
        assert_eq!(rig.tick(1500), None);
        rig.input.selected = "berlin.hideservers.net".to_owned();
        assert_eq!(rig.tick(2000), None);
    }

    #[test]
    fn a_hidden_window_starts_nothing_and_forgets_the_click() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 0);
        rig.input.visible = false;
        assert_eq!(rig.tick(500), None);
        rig.input.visible = true;
        assert_eq!(rig.tick(1500), None);
        assert_eq!(rig.tick(2500), None);
    }

    #[test]
    fn waiting_remembers_the_click_and_uses_it_once() {
        let mut rig = Rig::new();
        rig.input.situation = Situation::Waiting;
        rig.input.epoch += 1;
        rig.click("berlin.hideservers.net", 0);
        for t in (250..8000).step_by(250) {
            assert_eq!(rig.tick(t), None);
        }
        rig.input.situation = Situation::Free;
        rig.input.epoch += 1;
        let start = rig.tick(8000).expect("order at once, the second has passed");
        assert_eq!(direct(&start).0, "berlin.hideservers.net");
        assert_eq!(rig.tick(8250), None);
        assert_eq!(rig.tick(12000), None, "once");
    }

    #[test]
    fn waiting_followed_by_connecting_drops_the_click() {
        let mut rig = Rig::new();
        rig.input.situation = Situation::Waiting;
        rig.click("berlin.hideservers.net", 0);
        assert_eq!(rig.tick(500), None);
        rig.tracker.connect_wanted();
        rig.input.situation = Situation::Free;
        for t in (750..4000).step_by(250) {
            assert_eq!(rig.tick(t), None);
        }
    }

    #[test]
    fn waiting_followed_by_any_other_state_drops_the_click() {
        let mut rig = Rig::new();
        rig.input.situation = Situation::Waiting;
        rig.click("berlin.hideservers.net", 0);
        assert_eq!(rig.tick(500), None);
        rig.input.situation = Situation::Off;
        assert_eq!(rig.tick(750), None);
        rig.input.situation = Situation::Free;
        for t in (1000..4000).step_by(250) {
            assert_eq!(rig.tick(t), None);
        }
    }

    #[test]
    fn off_drops_the_values_and_the_click() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 0);
        let start = rig.tick(1000).expect("order");
        rig.answer(&start, 30, ms(31));
        rig.input.situation = Situation::Off;
        rig.input.epoch += 1;
        assert_eq!(rig.tick(2000), None);
        assert_eq!(rig.tracker.reading("berlin.hideservers.net", 2), None);
        rig.click("berlin.hideservers.net", 2100);
        assert_eq!(rig.tick(2200), None);
        rig.input.situation = Situation::Free;
        assert_eq!(rig.tick(4000), None);
    }

    #[test]
    fn a_value_of_an_older_display_is_not_shown() {
        let mut rig = Rig::new();
        rig.click("berlin.hideservers.net", 0);
        let start = rig.tick(1000).expect("order");
        rig.answer(&start, 30, ms(31));
        assert_eq!(rig.tracker.reading("berlin.hideservers.net", 2), None, "another epoch");
    }

    // --- with a connection ---

    #[test]
    fn connected_measures_once_through_the_tunnel() {
        let mut rig = Rig::connected();
        let start = rig.tick(250).expect("order");
        assert_eq!(
            start.target,
            Target::Tunnel {
                gateway: GATEWAY.to_owned(),
                interface: "vpn".to_owned()
            }
        );
        assert_eq!(
            rig.tracker.reading("frankfurt.hideservers.net", 2),
            Some(Reading::Measuring)
        );
        rig.answer(&start, 20, ms(19));
        // One hour of beats: no further order.
        for t in (500..3_600_000).step_by(250) {
            assert_eq!(rig.tick(t), None, "t = {t}");
        }
        assert_eq!(
            rig.tracker.reading("frankfurt.hideservers.net", 2),
            Some(Reading::Answer(ms(19)))
        );
    }

    #[test]
    fn the_target_is_never_direct_with_a_connection() {
        let mut rig = Rig::connected();
        let start = rig.tick(250).expect("order");
        assert!(matches!(start.target, Target::Tunnel { .. }));
        let mut free = Rig::new();
        free.click("berlin.hideservers.net", 0);
        assert!(matches!(free.tick(1000).expect("order").target, Target::Direct { .. }));
    }

    #[test]
    fn connected_waits_for_the_gateway() {
        let mut rig = Rig::new();
        rig.connect("frankfurt.hideservers.net", None);
        for t in (250..5000).step_by(250) {
            assert_eq!(rig.tick(t), None);
        }
        rig.input.situation = Situation::Connected {
            host: "frankfurt.hideservers.net".to_owned(),
            gateway: Some(GATEWAY.to_owned()),
        };
        assert!(rig.tick(5000).is_some());
        assert_eq!(rig.tick(5250), None);
    }

    #[test]
    fn connected_with_a_hidden_window_waits_and_measures_once_when_it_returns() {
        let mut rig = Rig::new();
        rig.input.visible = false;
        rig.connect("frankfurt.hideservers.net", Some(GATEWAY));
        for t in (250..5000).step_by(250) {
            assert_eq!(rig.tick(t), None);
        }
        rig.input.visible = true;
        assert!(rig.tick(5000).is_some());
        assert_eq!(rig.tick(5250), None);
    }

    #[test]
    fn a_click_on_another_location_while_connected_measures_nothing() {
        let mut rig = Rig::connected();
        let start = rig.tick(250).expect("order");
        rig.answer(&start, 20, ms(19));
        rig.click("berlin.hideservers.net", 20_000);
        for t in (20_250..30_000).step_by(250) {
            assert_eq!(rig.tick(t), None);
        }
        assert_eq!(
            rig.tracker.reading("frankfurt.hideservers.net", 2),
            Some(Reading::Answer(ms(19))),
            "the connected location keeps its value"
        );
    }

    #[test]
    fn a_click_on_the_connected_location_measures_again() {
        let mut rig = Rig::connected();
        let start = rig.tick(250).expect("order");
        rig.answer(&start, 20, ms(19));
        rig.click("frankfurt.hideservers.net", 5000);
        assert_eq!(rig.tick(7000), None, "a value from less than ten seconds ago counts");
        rig.click("frankfurt.hideservers.net", 40_000);
        assert_eq!(rig.tick(40_200), None);
        assert!(rig.tick(40_300).is_some());
    }

    #[test]
    fn a_click_on_the_connected_location_needs_no_measurable_flag() {
        let mut rig = Rig::connected();
        rig.input.measurable = false;
        let start = rig.tick(250).expect("order");
        rig.answer(&start, 20, ms(19));
        rig.click("frankfurt.hideservers.net", 40_000);
        assert!(
            rig.tick(41_000).is_some(),
            "after Automatic the country name is the connected host"
        );
    }

    #[test]
    fn connecting_anew_measures_again() {
        let mut rig = Rig::connected();
        let start = rig.tick(250).expect("order");
        rig.answer(&start, 20, ms(19));
        rig.input.situation = Situation::Off;
        rig.input.epoch += 1;
        assert_eq!(rig.tick(10_000), None);
        assert_eq!(rig.tracker.reading("frankfurt.hideservers.net", 3), None);
        rig.connect("berlin.hideservers.net", Some("10.0.0.2"));
        assert!(rig.tick(12_000).is_some());
    }

    #[test]
    fn the_same_epoch_after_an_operation_is_new_too() {
        let mut rig = Rig::connected();
        let start = rig.tick(250).expect("order");
        rig.answer(&start, 20, ms(19));
        // An operation of Celata's own hides the connection for a moment without a change of the counter.
        rig.input.situation = Situation::Off;
        assert_eq!(rig.tick(2000), None);
        rig.input.situation = Situation::Connected {
            host: "frankfurt.hideservers.net".to_owned(),
            gateway: Some(GATEWAY.to_owned()),
        };
        assert!(rig.tick(2250).is_some());
    }

    #[test]
    fn a_switch_removes_the_old_value_and_measures_the_new_server() {
        let mut rig = Rig::connected();
        let start = rig.tick(250).expect("order");
        rig.answer(&start, 20, ms(19));
        rig.connect("berlin.hideservers.net", Some("10.0.0.2"));
        assert_eq!(rig.tracker.reading("frankfurt.hideservers.net", 3), None);
        let next = rig.tick(5000).expect("order");
        assert!(matches!(&next.target, Target::Tunnel { gateway, .. } if gateway == "10.0.0.2"));
    }

    #[test]
    fn the_overview_opened_after_five_minutes_measures_once() {
        for (age, expected) in [(299_000u64, false), (301_000, true)] {
            let mut rig = Rig::connected();
            let start = rig.tick(250).expect("order");
            rig.answer(&start, 20, ms(19));
            assert_eq!(rig.tick(300), None);
            rig.input.overview = false;
            rig.tick(age - 250);
            rig.input.overview = true;
            let order = rig.tick(age + 270);
            assert_eq!(order.is_some(), expected, "age {age}");
            // Leaving the overview open measures nothing more.
            for t in (age + 520..age + 600_000).step_by(5000) {
                assert_eq!(rig.tick(t), None);
            }
        }
    }

    #[test]
    fn an_overview_that_only_stays_open_measures_nothing() {
        let mut rig = Rig::new();
        rig.input.overview = true;
        rig.connect("frankfurt.hideservers.net", Some(GATEWAY));
        let start = rig.tick(250).expect("order");
        rig.answer(&start, 20, ms(19));
        for t in (500..1_800_000).step_by(1000) {
            assert_eq!(rig.tick(t), None, "t = {t}");
        }
    }

    #[test]
    fn a_window_that_comes_back_or_gets_the_focus_measures_an_old_value() {
        for event in ["visible", "focus"] {
            let mut rig = Rig::new();
            rig.input.overview = true;
            rig.connect("frankfurt.hideservers.net", Some(GATEWAY));
            let start = rig.tick(250).expect("order");
            rig.answer(&start, 20, ms(19));
            match event {
                "visible" => rig.input.visible = false,
                _ => rig.input.focused = false,
            }
            assert_eq!(rig.tick(400_000), None, "{event}");
            rig.input.visible = true;
            rig.input.focused = true;
            assert!(rig.tick(400_250).is_some(), "{event}");
        }
    }

    #[test]
    fn a_young_value_is_not_measured_again_when_the_window_comes_back() {
        let mut rig = Rig::new();
        rig.input.overview = true;
        rig.connect("frankfurt.hideservers.net", Some(GATEWAY));
        let start = rig.tick(250).expect("order");
        rig.answer(&start, 20, ms(19));
        rig.input.visible = false;
        assert_eq!(rig.tick(60_000), None);
        rig.input.visible = true;
        assert_eq!(rig.tick(60_250), None);
    }

    #[test]
    fn browsing_the_lists_measures_nothing_with_a_connection() {
        let mut rig = Rig::connected();
        let start = rig.tick(250).expect("order");
        rig.answer(&start, 20, ms(19));
        // Only the selection of the list changes; no click arrives.
        for (n, t) in (500..600_000).step_by(1000).enumerate() {
            rig.input.selected = format!("host{n}.hideservers.net");
            assert_eq!(rig.tick(t), None);
        }
    }

    #[test]
    fn a_value_of_an_old_epoch_is_dropped_and_a_late_report_is_discarded() {
        let mut rig = Rig::connected();
        let start = rig.tick(250).expect("order");
        rig.connect("berlin.hideservers.net", Some("10.0.0.2"));
        let _ = rig.tick(300);
        rig.tracker
            .finished(start.number, Outcome::Answered(ms(5)), rig.at(320));
        assert_eq!(rig.tracker.reading("frankfurt.hideservers.net", 3), None);
        assert_eq!(
            rig.tracker.reading("berlin.hideservers.net", 3),
            Some(Reading::Measuring)
        );
    }

    #[test]
    fn a_connection_that_stands_when_celata_starts_is_measured_once() {
        let mut rig = Rig::new();
        rig.tracker = Tracker::default();
        rig.connect("frankfurt.hideservers.net", Some(GATEWAY));
        let start = rig.tick(0).expect("the first beat already sees the connection");
        rig.answer(&start, 20, ms(19));
        assert_eq!(rig.tick(250), None);
    }

    #[test]
    fn no_answer_grows_old_like_a_value() {
        let mut rig = Rig::connected();
        let start = rig.tick(250).expect("order");
        rig.tracker.finished(start.number, Outcome::Silent, rig.at(2000));
        rig.input.overview = true;
        assert_eq!(rig.tick(200_000), None, "opened after three minutes");
        rig.input.overview = false;
        assert_eq!(rig.tick(400_000), None);
        rig.input.overview = true;
        assert!(rig.tick(400_250).is_some(), "opened after more than five minutes");
    }

    #[test]
    fn waiting_does_not_measure_with_a_connection_gone() {
        let mut rig = Rig::connected();
        let start = rig.tick(250).expect("order");
        rig.answer(&start, 20, ms(19));
        rig.input.situation = Situation::Waiting;
        rig.input.epoch += 1;
        assert_eq!(rig.tick(1000), None);
        assert_eq!(rig.tracker.reading("frankfurt.hideservers.net", 3), None);
        rig.connect("frankfurt.hideservers.net", Some(GATEWAY));
        assert!(rig.tick(1250).is_some(), "the connection is shown anew");
    }
}
