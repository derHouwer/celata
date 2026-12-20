// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 derHouwer

//! The states Celata can show, and how they follow from what the service reports.

use std::time::{Duration, Instant};

use crate::arrival;
use crate::daemon::{Client, Error, Flow, Observation, ServiceState};
use crate::i18n::{Key, Phrase};
use crate::latency;
use crate::look::ExternalIp;
use crate::protection::Choice;
use crate::servers::is_valid_host;
use crate::settings::{Ledger, Settings, untested_notice};
use crate::switch::{self, Phase, SwitchResult, Target, untested_version};
use crate::unit::{Before, GroupCheck, Interactive, Permit, Progress, StartFailure};

/// What the window shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisplayState {
    NotConnected,
    Connecting,
    ConnectingBlocked,
    Connected {
        server: Option<String>,
    },
    Disconnecting,
    /// A switch started by Celata is running. `target` is the host being connected to; `back` applies on the
    /// way back to the previous server. The internet is blocked on purpose for a moment.
    Switching {
        target: String,
        back: bool,
    },
    /// Celata reconnects after a change of settings; `back` on the way back to the previous settings.
    Reapplying {
        back: bool,
    },
    Blocked,
    ServiceUnreachable,
    ServiceUnreachableBlocked,
    NoPermission,
    /// Celata started the service (or found it starting) and waits for its first answer. `blocked`: the
    /// blocking routes of the kill switch still stand.
    ServiceStarting {
        blocked: bool,
    },
    /// Celata restores the protection after a restart: it blocks, waits for a network and connects (feature 021).
    Restoring {
        step: RestoreStep,
    },
    /// The computer slept; until the tunnel carries traffic again, "Connected" would promise too much.
    WakeCheck,
}

/// Steps of restoring the protection after a restart, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreStep {
    /// The block is being set; nothing goes out meanwhile, because Celata itself sends nothing.
    Blocking,
    /// The block stands; Celata waits (at most [`RESTORE_NETWORK_WAIT`]) until a network is ready.
    WaitingForNetwork,
    /// Connecting to the remembered location.
    Connecting,
}

/// What started a restoring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreOrigin {
    /// Celata started (at login or by hand) with a remembered protection.
    Startup,
    /// The service came back by itself while Celata ran.
    Reappeared,
    /// The button "Try again".
    Retry,
}

/// Why restoring ended without a connection. The internet stays blocked, except for the two cases that say so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreFailure {
    /// The block could not be set; the internet is not protected.
    RouteFailed(Phrase),
    /// No network within [`RESTORE_NETWORK_WAIT`].
    NoNetwork,
    /// "Best location" needs the stored server list, and there is none.
    NoServerList,
    /// The remembered location is not in the stored list any more.
    ChoiceUnavailable,
    /// The service refused or could not connect; the reason as the service reports it.
    ConnectFailed(Phrase),
    /// The service is unreachable and could not be started; the internet is not protected.
    ServiceUnreachable,
}

impl RestoreFailure {
    /// The reason for the status card.
    pub fn phrase(&self) -> Phrase {
        match self {
            Self::RouteFailed(reason) => Phrase::with_reason(Phrase::key(Key::RestoreFailedBlock), reason.clone()),
            Self::NoNetwork => Phrase::key(Key::RestoreFailedNoNetwork),
            Self::NoServerList => Phrase::key(Key::RestoreFailedNoList),
            Self::ChoiceUnavailable => Phrase::key(Key::RestoreFailedChoiceGone),
            Self::ConnectFailed(reason) => Phrase::fill(Key::RestoreFailedConnect, [reason.clone()]),
            Self::ServiceUnreachable => Phrase::key(Key::RestoreUnprotected),
        }
    }

    /// The failure leaves the internet open: the block could not be set, or there is no service to set it.
    fn unprotected(&self) -> bool {
        matches!(self, Self::RouteFailed(_) | Self::ServiceUnreachable)
    }
}

/// How long Celata waits for the block to stand after `/route`.
pub const RESTORE_BLOCK_WAIT: Duration = Duration::from_secs(10);
/// How long Celata waits for a network while the block stands.
pub const RESTORE_NETWORK_WAIT: Duration = crate::netready::WAIT;

/// Result of evaluating a state of the service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// Show this state.
    Show(DisplayState),
    /// A mere notice: the display stays as it is.
    Keep,
    /// Unknown code: query `/state` again.
    Refresh,
}

/// Derives the display from the state of the service and the routes.
///
/// `own_connect_from_free` applies when Celata started the running connection attempt from the free state.
/// The blocking routes then exist only because of this attempt; the internet was free before.
pub fn evaluate(state: &ServiceState, blocked_routes: bool, own_connect_from_free: bool) -> Update {
    match state.code.as_str() {
        "connected" => Update::Show(DisplayState::Connected {
            server: state.host.as_deref().and_then(shown_host),
        }),
        "connecting" | "dns lookup" => Update::Show(if blocked_routes && !own_connect_from_free {
            DisplayState::ConnectingBlocked
        } else {
            DisplayState::Connecting
        }),
        "disconnecting" => Update::Show(DisplayState::Disconnecting),
        "clean" | "routed" | "dpd timeout" => Update::Show(if blocked_routes {
            DisplayState::Blocked
        } else {
            DisplayState::NotConnected
        }),
        "configuration get" | "configuration set" | "logs dumped" | "token update" | "token update done"
        | "external ips" => Update::Keep,
        _ => Update::Refresh,
    }
}

/// Longest server name that is shown (the maximum length of a DNS name).
const MAX_HOST: usize = 253;

/// Server name from the answer of the service for the display: without control characters, limited;
/// empty counts as unknown.
fn shown_host(host: &str) -> Option<String> {
    Some(crate::text::printable(host, MAX_HOST)).filter(|host| !host.is_empty())
}

/// Derives the display from a connection error. If it is unclear whether the service runs, the routes count.
pub fn evaluate_error(error: &Error, blocked_routes: bool) -> DisplayState {
    match error {
        Error::PermissionDenied => DisplayState::NoPermission,
        _ if blocked_routes => DisplayState::ServiceUnreachableBlocked,
        _ => DisplayState::ServiceUnreachable,
    }
}

/// Version of the service Celata was tested with.
pub const EXPECTED_VERSION: &str = "0.9.14";
/// Name of the service unit in systemd. The only place; the commands below must contain it literally
/// (test `befehle_nennen_den_einen_dienstnamen`).
pub const SERVICE_UNIT: &str = "celata-hide.me.service";
/// Starts the service by hand. Celata starts the service through systemd itself but never runs this command; it
/// stays the fallback in the display.
pub const START_COMMAND: &str = "sudo systemctl start celata-hide.me.service";
/// Restarts the service when it runs but does not answer correctly.
pub const RESTART_COMMAND: &str = "sudo systemctl restart celata-hide.me.service";
/// Emergency exit: stops the service and thereby lifts the block as well.
pub const STOP_COMMAND: &str = "sudo systemctl stop celata-hide.me.service";
/// Shows why the service does not start and its last messages; Celata never reads the log itself.
pub const STATUS_COMMAND: &str = "systemctl status celata-hide.me.service";
/// Adds the own user to the group (same command as in the documentation).
pub const GROUP_COMMAND: &str = "sudo usermod -aG celata \"$USER\"";

/// Text for a state: what is going on and what to do next. It is translated when shown; for "Switching
/// to …" and "Back to …" the title contains the placeholder `{0}` for the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub title: Key,
    pub text: Key,
    /// Command for the terminal, if the next step is there.
    pub command: Option<&'static str>,
    /// The state means a blocked internet connection and is clearly highlighted.
    pub warning: bool,
}

impl DisplayState {
    /// Does the service answer in this state?
    pub fn service_reachable(&self) -> bool {
        !matches!(
            self,
            Self::ServiceUnreachable
                | Self::ServiceUnreachableBlocked
                | Self::NoPermission
                | Self::ServiceStarting { .. }
        )
    }

    pub fn message(&self) -> Message {
        let plain = |title, text| Message {
            title,
            text,
            command: None,
            warning: false,
        };
        match self {
            Self::NotConnected => plain(Key::StateNotConnectedTitle, Key::StateNotConnectedText),
            Self::Connecting => plain(Key::StateConnectingTitle, Key::StateConnectingText),
            Self::ConnectingBlocked => Message {
                warning: true,
                ..plain(Key::StateConnectingBlockedTitle, Key::StateConnectingBlockedText)
            },
            Self::Connected { .. } => plain(Key::StateConnectedTitle, Key::StateConnectedText),
            Self::Disconnecting => plain(Key::StateDisconnectingTitle, Key::StateDisconnectingText),
            // `main.rs` fills in the server for `{0}` in the title; the label lives there (`server_label`).
            Self::Switching { back: false, .. } => plain(Key::StateSwitchingTitle, Key::StateSwitchingText),
            Self::Switching { back: true, .. } => plain(Key::StateReturningTitle, Key::StateReturningText),
            Self::Reapplying { back: false } => plain(Key::StateReapplyingTitle, Key::StateReapplyingText),
            Self::Reapplying { back: true } => plain(Key::StateReapplyingBackTitle, Key::StateReapplyingBackText),
            Self::Blocked => Message {
                warning: true,
                ..plain(Key::StateBlockedTitle, Key::StateBlockedText)
            },
            Self::ServiceUnreachable => Message {
                command: Some(START_COMMAND),
                ..plain(Key::StateServiceUnreachableTitle, Key::StateServiceUnreachableText)
            },
            Self::ServiceUnreachableBlocked => Message {
                command: Some(STOP_COMMAND),
                warning: true,
                ..plain(
                    Key::StateServiceUnreachableBlockedTitle,
                    Key::StateServiceUnreachableBlockedText,
                )
            },
            Self::NoPermission => Message {
                command: Some(GROUP_COMMAND),
                ..plain(Key::StateNoPermissionTitle, Key::StateNoPermissionText)
            },
            Self::ServiceStarting { blocked: false } => {
                plain(Key::StateServiceStartingTitle, Key::StateServiceStartingText)
            }
            Self::ServiceStarting { blocked: true } => Message {
                warning: true,
                ..plain(
                    Key::StateServiceStartingBlockedTitle,
                    Key::StateServiceStartingBlockedText,
                )
            },
            Self::Restoring {
                step: RestoreStep::Blocking,
            } => plain(Key::StateRestoringBlockingTitle, Key::StateRestoringBlockingText),
            Self::Restoring {
                step: RestoreStep::WaitingForNetwork,
            } => Message {
                warning: true,
                ..plain(Key::StateRestoringNetworkTitle, Key::StateRestoringNetworkText)
            },
            Self::Restoring {
                step: RestoreStep::Connecting,
            } => Message {
                warning: true,
                ..plain(Key::StateRestoringTitle, Key::StateRestoringText)
            },
            Self::WakeCheck => plain(Key::StateWakeCheckTitle, Key::StateWakeCheckText),
        }
    }
}

/// Result of a connection attempt started by Celata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectResult {
    Connected,
    /// The attempt did not start at all; nothing has changed.
    NotStarted(Error),
    /// The service refused the settings (HTTP 400); no `/connect`.
    Rejected(String),
    /// Settings differ from the defaults, but the service reports this untested version; no call.
    Untested(String),
    /// Failed; the internet was free before and was released again with `/destroy`.
    FailedReleased(Error),
    /// Failed; the internet was blocked before, and the block stays.
    FailedBlocked(Error),
    /// Failed, and releasing with `/destroy` failed as well.
    ReleaseFailed(Error),
}

impl ConnectResult {
    /// The service tried the name and it failed. Only then can a name built by Celata
    /// (`servers::country_host`) count as unknown to hide.me.
    pub fn name_failed(&self) -> bool {
        // Deliberately without `_`: a new result is meant to cause a compile error here.
        match self {
            Self::FailedReleased(_) | Self::FailedBlocked(_) | Self::ReleaseFailed(_) => true,
            Self::Connected | Self::NotStarted(_) | Self::Rejected(_) | Self::Untested(_) => false,
        }
    }
}

/// Connects to `target`. `was_free` is the remembered initial state: only if the internet was free before
/// is it released again with `/destroy` after a failure.
///
/// Before that, the settings go to the service; settings that differ from the defaults only to version
/// [`EXPECTED_VERSION`]. `rebuild` (only from "Internet blocked"): the routes still stand with other values
/// of the class "rebuild", so after the accepted `POST /configuration` comes `/destroy` first and then
/// `/connect`. The internet is free for a moment; the caller warns beforehand.
pub fn run_connect(
    client: &Client,
    ledger: &mut Ledger,
    target: &Target,
    was_free: bool,
    rebuild: bool,
) -> ConnectResult {
    match untested_version(client, &target.settings) {
        Ok(None) => {}
        Ok(Some(version)) => return ConnectResult::Untested(version),
        Err(error) => return ConnectResult::NotStarted(error),
    }
    match switch::configure(client, ledger, target) {
        Ok(()) => {}
        Err(Error::Service(message)) => return ConnectResult::Rejected(message),
        Err(error) => return ConnectResult::NotStarted(error),
    }
    let rebuild = rebuild && !was_free;
    if rebuild && let Err(error) = client.destroy() {
        return ConnectResult::NotStarted(error);
    }
    let attempt = client.connect();
    // From `clean`, `/connect` creates the routes anew with the values just sent, even if the connection
    // fails afterwards.
    if (was_free || rebuild) && attempt != Err(Error::Busy) {
        ledger.record_built(&target.settings);
    }
    let error = match attempt {
        Ok(state) if state.code == "connected" => return ConnectResult::Connected,
        // HTTP 409: another operation is running; this attempt has not started.
        Err(Error::Busy) => return ConnectResult::NotStarted(Error::Busy),
        Ok(_) => Error::InvalidResponse,
        Err(error) => error,
    };
    if !was_free {
        return ConnectResult::FailedBlocked(error);
    }
    match client.destroy() {
        Ok(_) => ConnectResult::FailedReleased(error),
        Err(_) => ConnectResult::ReleaseFailed(error),
    }
}

/// Result of "Block internet".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteResult {
    /// The service reports `routed`; the block stands.
    Routed,
    /// Settings differ from the defaults, but the version of the service is untested; no call besides `/version`.
    Untested(String),
    /// The service refused the settings (HTTP 400); no `/route`.
    Rejected(String),
    /// `/route` or sending failed.
    Failed(Error),
    /// The kill switch is turned off in the settings; no call to the service.
    Disabled,
}

/// Blocks the internet without connecting (`GET /route`). Before that, the settings go to the service;
/// otherwise it would build the routes with old values. If all settings are at their defaults and nothing
/// else was sent in this run, nothing is sent. The set goes out without a host, because no server is
/// chosen when blocking.
pub fn run_route(client: &Client, ledger: &mut Ledger, settings: &Settings) -> RouteResult {
    if !settings.kill_switch {
        return RouteResult::Disabled;
    }
    match untested_version(client, settings) {
        Ok(None) => {}
        Ok(Some(version)) => return RouteResult::Untested(version),
        Err(error) => return RouteResult::Failed(error),
    }
    if ledger.send_full(settings) {
        match client.configure_without_host(settings) {
            Ok(()) => ledger.record_sent(settings, true),
            Err(Error::Service(message)) => return RouteResult::Rejected(message),
            Err(error) => return RouteResult::Failed(error),
        }
    }
    match client.route() {
        Ok(state) if state.code == "routed" => {
            ledger.record_built(settings);
            RouteResult::Routed
        }
        Ok(_) => RouteResult::Failed(Error::InvalidResponse),
        Err(error) => RouteResult::Failed(error),
    }
}

/// Explanation shown when "Block internet" is greyed out.
pub const ROUTE_HINT: Key = Key::RouteHint;

/// Disconnects and lifts a block. It always uses `/destroy`, never `/disconnect`, because that would
/// leave the internet blocked.
pub fn run_disconnect(client: &Client) -> Result<(), Error> {
    client.destroy().map(|_| ())
}

/// Lifts the block, with `/destroy` as well. [`Monitor::confirm_unblock`] or [`Monitor::begin_close_unblock`]
/// must have agreed before.
pub fn run_unblock(client: &Client) -> Result<(), Error> {
    run_disconnect(client)
}

/// What the first button of the question on closing does before Celata ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// "Disconnect and close".
    Disconnect,
    /// "Unblock internet": lifts the block, and Celata ends after success.
    Unblock,
}

/// Content of the question asked when the window is closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseDialog {
    pub text: Key,
    /// Offer to disconnect or to lift the block first; `None` if neither is possible.
    pub primary: Option<CloseAction>,
    /// Label for "close without changing anything".
    pub keep_label: Key,
    /// Emergency exit, if the block cannot be lifted from within Celata.
    pub command: Option<&'static str>,
}

/// What happens when the window is closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseDecision {
    /// Close without asking.
    Close,
    /// Ask first; "Cancel" is always offered.
    Ask(CloseDialog),
}

/// Decides whether to ask on closing: while connected or connecting, and while the internet is blocked, whether
/// to lift the block. In the disconnected state the window closes at once.
pub fn close_decision(display: Option<&DisplayState>) -> CloseDecision {
    let dialog = |text, primary, keep_label, command| {
        CloseDecision::Ask(CloseDialog {
            text,
            primary,
            keep_label,
            command,
        })
    };
    let disconnect = Some(CloseAction::Disconnect);
    match display {
        // After sleep the connection is still the user's: asked like a connection.
        Some(DisplayState::Connected { .. } | DisplayState::WakeCheck) => {
            dialog(Key::CloseConnectedText, disconnect, Key::CloseKeepConnected, None)
        }
        // A switch asks like a connection attempt.
        Some(
            DisplayState::Connecting
            | DisplayState::Disconnecting
            | DisplayState::Switching { .. }
            | DisplayState::Reapplying { .. },
        ) => dialog(Key::CloseBusyText, disconnect, Key::CloseKeepConnected, None),
        // While restoring the block stands or is being set, and nothing is connected yet: asked like a block.
        Some(DisplayState::ConnectingBlocked | DisplayState::Blocked | DisplayState::Restoring { .. }) => dialog(
            Key::CloseBlockedText,
            Some(CloseAction::Unblock),
            Key::CloseKeepBlocked,
            None,
        ),
        Some(DisplayState::ServiceUnreachableBlocked | DisplayState::ServiceStarting { blocked: true }) => {
            dialog(Key::CloseOfflineBlockedText, None, Key::CloseAnyway, Some(STOP_COMMAND))
        }
        None
        | Some(
            DisplayState::NotConnected
            | DisplayState::ServiceUnreachable
            | DisplayState::NoPermission
            | DisplayState::ServiceStarting { blocked: false },
        ) => CloseDecision::Close,
    }
}

/// Additional notice after an action, for example after a failed connection attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: Phrase,
    pub command: Option<&'static str>,
}

impl ConnectResult {
    /// Why a restoring with this result did not connect; `None` when it did.
    pub fn restore_failure(&self) -> Option<RestoreFailure> {
        let reason = match self {
            Self::Connected => return None,
            Self::NotStarted(error)
            | Self::FailedReleased(error)
            | Self::FailedBlocked(error)
            | Self::ReleaseFailed(error) => error.phrase(),
            Self::Rejected(message) => Phrase::raw(message),
            Self::Untested(version) => untested_notice(version),
        };
        Some(RestoreFailure::ConnectFailed(reason))
    }

    fn notice(&self) -> Option<Notice> {
        let text = |text: Key, error: &Error| Phrase::with_reason(Phrase::key(text), error.phrase());
        let (text, command) = match self {
            Self::Connected => return None,
            Self::NotStarted(error) => (text(Key::NoticeConnectNotStarted, error), None),
            Self::Rejected(message) => (Phrase::fill(Key::NoticeConnectRejected, [Phrase::raw(message)]), None),
            Self::Untested(version) => (untested_notice(version), None),
            Self::FailedReleased(error) => (text(Key::NoticeConnectFailedReleased, error), None),
            Self::FailedBlocked(error) => (text(Key::NoticeConnectFailedBlocked, error), None),
            Self::ReleaseFailed(error) => (text(Key::NoticeConnectReleaseFailed, error), Some(STOP_COMMAND)),
        };
        Some(Notice { text, command })
    }
}

/// What the window shows right now, ready for the interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusView {
    pub message: Message,
    /// Server name while "Connected".
    pub server: Option<String>,
    /// Additional detail on the reason, if the service is unreachable in an unexpected way.
    pub detail: Option<Phrase>,
    /// Notice if the service reports another version than the tested one.
    pub version_warning: Option<Phrase>,
    /// Notice after an action; its command takes precedence over that of the message.
    pub notice: Option<Notice>,
    /// "Connect" is possible: from "Not connected" or "Internet blocked", and no attempt is running.
    pub can_connect: bool,
    /// A connection attempt started by Celata is running.
    pub connecting: bool,
    /// "Disconnect" is possible: while "Connected" with no other action running, or during a switch.
    pub can_disconnect: bool,
    /// Switching to another server is possible: "Connected" with a known server, no action running.
    pub can_switch: bool,
    /// Host of the connected server, otherwise empty. The interface uses it to grey out "Connect".
    pub connected_host: String,
    /// A switch is running.
    pub switching: bool,
    /// Target of the running switch for the title "Switching to …" or "Back to …".
    pub switch_target: Option<String>,
    /// Target of the own connection attempt for the title "Connecting to …" (feature 013).
    pub connect_target: Option<String>,
    /// Offer "Unblock internet".
    pub can_unblock: bool,
    /// Show the warning before lifting the block ([`UNBLOCK_WARNING`]).
    pub unblock_asked: bool,
    /// State read last while "Connected"; source of the connection details.
    pub service: Option<ServiceState>,
    /// State of the public address.
    pub external_ip: ExternalIp,
    /// "Not connected" without an operation: show "Block internet" (possible only with the kill switch on).
    pub route_ready: bool,
    /// The operation "Block internet" is running (between the click and the result of `/route`).
    pub routing: bool,
    /// The service is unreachable, and connecting starts it first: no reason against a start without a password
    /// is known, and no start is running.
    pub start_on_connect: bool,
    /// The button "Start service" (with a password prompt).
    pub start_button: StartButton,
    /// Show the section "Fix permanently" with the command for the rule.
    pub fix_rule: bool,
    /// Show the link to the setup guide.
    pub guide_link: bool,
    /// Why restoring ended without a connection, with the buttons for the ways out.
    pub restore_failure: Option<Phrase>,
    /// The button "Try again".
    pub retry_button: bool,
    /// The button "Choose another location".
    pub choose_location_button: bool,
    /// The internet is open although a protection is remembered: the block could not be set, or there is no
    /// service to set it.
    pub unprotected: bool,
}

/// The button "Start service" in the status card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StartButton {
    #[default]
    Hidden,
    Ready,
    /// The password prompt is open: shown, but disabled.
    Busy,
}

/// Processes the reports of the observation and remembers what is shown.
#[derive(Debug, Clone, Default)]
pub struct Monitor {
    display: Option<DisplayState>,
    detail: Option<Phrase>,
    version_warning: Option<Phrase>,
    notice: Option<Notice>,
    /// Counts every notice set, also one with the same text as before, so that a message can be told apart
    /// from the one shown at an earlier moment.
    notice_count: u64,
    /// Running action of Celata itself, so that no second one starts at the same time.
    action: Option<Action>,
    /// The warning before lifting the block is being shown.
    unblock_asked: bool,
    /// State read last with the code `connected`.
    service: Option<ServiceState>,
    external_ip: ExternalIp,
    /// Start of the service by Celata.
    start: StartTracker,
    /// Restoring the protection after a restart (feature 021).
    restore: RestoreTracker,
    /// Check after sleep, while "Checking connection after sleep …" is shown.
    wake: Option<WakeTracker>,
    /// The attempt the user started on "Locations" or in the menu, followed up to "Connected".
    arrival: arrival::Tracker,
    /// Rises whenever the display changes its kind or the connected server (see [`Monitor::epoch`]).
    epoch: u64,
}

/// What Celata knows and does about starting the service, for this session only; nothing of it is stored.
#[derive(Debug, Clone, Default)]
struct StartTracker {
    phase: StartPhase,
    permit: Permit,
    /// Reason of the last failed start; it stays until the service answers.
    failure: Option<StartFailure>,
    /// Target of the wish to connect that started the service (a host or `best::BEST`).
    then: Option<String>,
    /// Target released by the first answer of the service, waiting for `take_connect_after_start`.
    connect_due: Option<String>,
    /// Bring a hidden window back once, because a start ended with a reason.
    reveal: bool,
    /// Group of this process, read before the last start.
    group: GroupCheck,
    /// The check at program start was requested already.
    checked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum StartPhase {
    #[default]
    Idle,
    /// The state of the unit is being read before a start. `starting`: "Starting service …" is shown meanwhile
    /// (a wish to connect); at program start "Checking status …" stays.
    Checking { starting: bool },
    /// The password prompt after the button is open.
    Asking,
    /// The start was accepted or found running (`own`: accepted from Celata); waiting for the first answer.
    /// Until `unit_ready` errors of the socket mean "still starting".
    Running {
        since: Instant,
        unit_ready: bool,
        own: bool,
    },
}

/// What Celata knows about restoring the protection, for this session only (the choice itself lives in the file of
/// [`crate::protection`]).
#[derive(Debug, Clone, Default)]
struct RestoreTracker {
    /// A remembered protection applies; the first answer of the service decides whether it is needed.
    expected: Option<(Choice, RestoreOrigin)>,
    /// The running restoring.
    run: Option<Run>,
    /// The next thing the thread "restore" has to do, waiting for `take_restore_job`.
    job: Option<RestoreJob>,
    /// Why the last restoring ended without a connection; it stays until the user acts or the service connects.
    failure: Option<RestoreFailure>,
    /// The remembered choice, for the selection in the overview and for "Try again".
    choice: Option<Choice>,
    /// Celata holds back its own requests since it was told to expect a restoring; released once.
    held: bool,
    /// The service was unreachable (not: starting) and has not answered since.
    gone: bool,
    /// The service answered after it was gone, and was not connected: whether the block stands. Waits for
    /// `service_returned`.
    returned: Option<bool>,
    /// A restoring that began because the service came back failed; no further one begins by itself until the
    /// user acts or the service has connected once (a service that crashes again and again must not be answered
    /// again and again).
    reappeared_failed: bool,
}

/// One restoring in progress.
#[derive(Debug, Clone)]
struct Run {
    choice: Choice,
    step: RestoreStep,
    /// Since when the step runs.
    since: Instant,
    origin: RestoreOrigin,
    /// The host the choice was resolved to, once known.
    target: Option<String>,
}

/// What the thread "restore" does when it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreJob {
    pub choice: Choice,
    /// `Blocking`: send `/route` first. `WaitingForNetwork`: the block stands already.
    pub step: RestoreStep,
}

/// What the thread "restore" sees each time it looks, and what the monitor answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestoreTick {
    /// Keep waiting.
    Wait,
    /// Network is ready: resolve the choice and connect.
    Connect,
    /// Over (given up, or the user took over): leave the thread.
    Stop,
}

/// The end of the thread "restore".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreOutcome {
    /// Connected to this host.
    Connected(String),
    Failed(RestoreFailure),
}

/// What the end of a restoring means for the caller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreEnd {
    /// The connection stands: remember this choice anew.
    Connected(Choice),
    /// Ended with a reason, which the status card shows.
    Failed,
    /// The user took over meanwhile; nothing to do.
    Ignored,
}

/// Check after sleep: the tunnel counts as carrying traffic again once the counter or the connection changed.
#[derive(Debug, Clone, Default)]
struct WakeTracker {
    /// The first answer after waking was seen.
    first: bool,
    rx: Option<u64>,
    since: Option<String>,
    /// The server that was connected, for the lists.
    server: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    /// Own connection attempt; `was_free` is the remembered initial state, `target` the host.
    Connect { was_free: bool, target: String },
    /// Disconnecting; `closing` applies to "Disconnect and close".
    Disconnect { closing: bool },
    /// Lifting the block after confirmation; with `closing` Celata ends after success.
    Unblock { closing: bool },
    /// "Block internet" without a connection.
    Route,
    /// Switch from `from` to `to`. `stop` is a wish from "Disconnect" (`false`) or "Disconnect and close"
    /// (`true`), which the switch thread carries out after the running step. `reapply`: reconnecting after a
    /// change of settings, same host. `called`: the switch thread has reached its first step at the service
    /// (`switch_proceed`); from then on the target is fixed.
    Switch {
        from: String,
        to: String,
        phase: Phase,
        stop: Option<bool>,
        reapply: bool,
        called: bool,
    },
}

/// What a click on "Connect" or a double click starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// Connecting from "Not connected" or "Internet blocked"; `was_free` is the initial state.
    Connect { was_free: bool },
    /// Switch from the connected server `from`.
    Switch { from: String },
}

/// Whether to reconnect now after a change of settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReapplyGate {
    /// "Connected" without a running operation: reconnect now with this host.
    Now(String),
    /// A switch, a connection attempt or a disconnect is running: the bundle of changes waits.
    Wait,
    /// No connection: the change applies from the next connection on; no call to the service.
    Never,
}

/// Message after a successful reconnection.
pub const REAPPLIED: Key = Key::NoticeReapplied;

/// Notice after reconnecting; `None` only if "Disconnect" took over or the display says more.
pub fn reapply_notice(result: &SwitchResult) -> Option<Phrase> {
    let later = || Phrase::key(Key::NoticeReapplyLater);
    Some(match result {
        SwitchResult::Switched => Phrase::key(REAPPLIED),
        SwitchResult::Stopped(_) => return None,
        SwitchResult::Returned(error) => Phrase::fill(Key::NoticeReapplyReturned, [error.phrase()]),
        SwitchResult::Rejected(message) => Phrase::fill(Key::NoticeReapplyRejected, [Phrase::raw(message)]),
        SwitchResult::Untested(version) => untested_notice(version),
        SwitchResult::Refused => Phrase::fill(Key::NoticeReapplyRefused, [later()]),
        SwitchResult::Unreachable => Phrase::fill(Key::NoticeReapplyUnreachable, [later()]),
        SwitchResult::NotStarted(error) => {
            Phrase::with_reason(Phrase::fill(Key::NoticeReapplyNotStarted, [later()]), error.phrase())
        }
        SwitchResult::Stranded(error) => Phrase::with_reason(Phrase::key(Key::NoticeReapplyStranded), error.phrase()),
        SwitchResult::Unclear(error) => Phrase::with_reason(Phrase::key(Key::NoticeReapplyUnclear), error.phrase()),
    })
}

/// What "Disconnect" triggers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectStart {
    /// `/destroy` at once, in a thread of its own.
    Now,
    /// A switch is running: its thread carries out `/destroy` after the running step.
    Deferred,
    /// Not possible right now.
    No,
}

/// What follows the end of lifting the block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnblockEnd {
    /// Lifted from the question on closing: end Celata.
    Close,
    /// Lifting from the question on closing failed: bring the window to the front with the message.
    ShowWindow,
    /// Celata runs on as it is.
    Nothing,
}

/// Warning before lifting the block.
pub const UNBLOCK_WARNING: Key = Key::UnblockWarning;

/// Display during a switch: intermediate states of the service show "Switching to …" or "Back to …", never
/// a block warning. "Connected" only with the host of the target. If "Disconnect" is requested,
/// "Disconnecting …".
fn during_switch(display: DisplayState, target: &str, phase: Phase, stopping: bool, reapply: bool) -> DisplayState {
    let switching = || {
        if stopping {
            DisplayState::Disconnecting
        } else if reapply {
            DisplayState::Reapplying {
                back: phase == Phase::Back,
            }
        } else {
            DisplayState::Switching {
                target: target.to_owned(),
                back: phase == Phase::Back,
            }
        }
    };
    // When reconnecting, the initial state is already "Connected" with the same host: only the result
    // decides.
    if reapply
        && !matches!(
            display,
            DisplayState::ServiceUnreachable
                | DisplayState::ServiceUnreachableBlocked
                | DisplayState::NoPermission
                | DisplayState::ServiceStarting { .. }
        )
    {
        return switching();
    }
    match display {
        DisplayState::Connected { server: Some(server) } if server.eq_ignore_ascii_case(target) => {
            DisplayState::Connected { server: Some(server) }
        }
        DisplayState::NotConnected
        | DisplayState::Blocked
        | DisplayState::Connecting
        | DisplayState::ConnectingBlocked
        | DisplayState::Disconnecting
        | DisplayState::Connected { .. } => switching(),
        other => other,
    }
}

impl Monitor {
    pub fn new() -> Self {
        Self::default()
    }

    /// What happens when the window is closed.
    pub fn close_decision(&self) -> CloseDecision {
        close_decision(self.display.as_ref())
    }

    /// The current display state, or `None` as long as nothing is known yet.
    pub fn display(&self) -> Option<&DisplayState> {
        self.display.as_ref()
    }

    /// Counter of the display: it rises whenever the display changes its kind or the connected server. A value
    /// that was measured under one counter does not belong to another.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// The situation for the response time measurement. Measuring is possible only while no operation of Celata's
    /// own runs and Celata may send requests of its own at all.
    pub fn latency_situation(&self) -> latency::Situation {
        use latency::Situation;
        if !self.network_allowed() || self.action.is_some() {
            return Situation::Off;
        }
        let Some(display) = &self.display else {
            return Situation::Waiting;
        };
        match display {
            DisplayState::NotConnected => Situation::Free,
            DisplayState::Connected { server: Some(host) } => Situation::Connected {
                host: host.clone(),
                gateway: self.service.as_ref().and_then(ServiceState::tunnel_peer),
            },
            DisplayState::ServiceUnreachable
            | DisplayState::NoPermission
            | DisplayState::ServiceStarting { blocked: false } => Situation::Waiting,
            DisplayState::Connected { server: None }
            | DisplayState::Connecting
            | DisplayState::ConnectingBlocked
            | DisplayState::Disconnecting
            | DisplayState::Switching { .. }
            | DisplayState::Reapplying { .. }
            | DisplayState::Blocked
            | DisplayState::ServiceUnreachableBlocked
            | DisplayState::ServiceStarting { blocked: true }
            | DisplayState::Restoring { .. }
            | DisplayState::WakeCheck => Situation::Off,
        }
    }

    /// May a measurement that began under the counter `epoch` send its next request? Only while the display is
    /// still the same and the situation still allows measuring.
    pub fn may_probe(&self, epoch: u64) -> bool {
        self.epoch == epoch
            && matches!(
                self.latency_situation(),
                latency::Situation::Free | latency::Situation::Connected { .. }
            )
    }

    /// Number of notices set so far; it grows with every new notice, even with the same text.
    pub fn notice_count(&self) -> u64 {
        self.notice_count
    }

    /// The latest arrival after an attempt the user started on "Locations" or in the menu: its number and origin.
    /// It comes with the display "Connected" and is never repeated.
    pub fn arrival(&self) -> Option<(u64, arrival::Origin)> {
        self.arrival.arrival()
    }

    /// The attempt that began just now (connecting, switching to another server, or "Try again") was started
    /// from `origin`. Without a running attempt of that kind nothing happens.
    pub fn attempt_from(&mut self, origin: arrival::Origin) {
        let running = match &self.action {
            Some(Action::Connect { .. }) => true,
            Some(Action::Switch { reapply, .. }) => !*reapply,
            Some(_) => false,
            None => matches!(
                &self.restore.run,
                Some(Run {
                    origin: RestoreOrigin::Retry,
                    ..
                })
            ),
        };
        if running {
            self.arrival.attempt_from(origin);
        }
    }

    fn count_notice(&mut self) {
        if self.notice.is_some() {
            self.notice_count = self.notice_count.wrapping_add(1);
        }
    }

    fn own_connect_from_free(&self) -> bool {
        matches!(self.action, Some(Action::Connect { was_free: true, .. }))
    }

    /// Host of the connected server, if "Connected" is shown and the host is known.
    fn connected_server(&self) -> Option<&str> {
        match &self.display {
            Some(DisplayState::Connected { server: Some(server) }) => Some(server),
            _ => None,
        }
    }

    /// Starts a connection attempt of Celata to `host` or, while connected, a switch to it.
    ///
    /// From "Not connected" or "Internet blocked" it connects and remembers the initial state. From
    /// "Connected" it switches, but only to a valid other host. `None` if nothing may start right now, for
    /// example because an operation is already running (double click).
    pub fn begin_connect(&mut self, host: &str) -> Option<Start> {
        if self.view().can_connect {
            let was_free = self.display == Some(DisplayState::NotConnected);
            self.user_acts();
            self.arrival.begin();
            self.action = Some(Action::Connect {
                was_free,
                target: host.to_owned(),
            });
            self.notice = None;
            let display = if was_free {
                DisplayState::Connecting
            } else {
                DisplayState::ConnectingBlocked
            };
            self.show(display, None);
            return Some(Start::Connect { was_free });
        }
        if self.action.is_some() || !is_valid_host(host) {
            return None;
        }
        let from = self.connected_server()?.to_owned();
        if host.eq_ignore_ascii_case(&from) {
            return None;
        }
        self.arrival.begin();
        self.action = Some(Action::Switch {
            from: from.clone(),
            to: host.to_owned(),
            phase: Phase::Forward,
            stop: None,
            reapply: false,
            called: false,
        });
        self.notice = None;
        self.show(
            DisplayState::Switching {
                target: host.to_owned(),
                back: false,
            },
            None,
        );
        Some(Start::Switch { from })
    }

    /// Replaces the target of a running switch, before the switch thread has called the service
    /// (`switch_proceed`): "Best location" found that the first candidate has no address. Only for a
    /// switch to another server, not while reconnecting, not after "Disconnect", only to a valid host other
    /// than the connected one. Returns whether the target was replaced.
    pub fn retarget(&mut self, host: &str) -> bool {
        let Some(Action::Switch {
            from,
            to,
            phase: Phase::Forward,
            stop: None,
            reapply: false,
            called: false,
        }) = &mut self.action
        else {
            return false;
        };
        if !is_valid_host(host) || host.eq_ignore_ascii_case(from) {
            return false;
        }
        host.clone_into(to);
        self.show(
            DisplayState::Switching {
                target: host.to_owned(),
                back: false,
            },
            None,
        );
        true
    }

    /// Ends a switch before the switch thread called the service and stays connected to the previous server
    /// with `notice`: "Best location" found during the check of names that the connected server is the best
    /// reachable one after all. Not after the first step, not after "Disconnect" was requested, not
    /// while reconnecting. Returns whether the switch ended.
    pub fn abandon_switch(&mut self, notice: Phrase) -> bool {
        let Some(Action::Switch {
            from,
            phase: Phase::Forward,
            stop: None,
            reapply: false,
            called: false,
            ..
        }) = &self.action
        else {
            return false;
        };
        let from = from.clone();
        self.action = None;
        self.arrival.failed();
        self.notice = Some(Notice {
            text: notice,
            command: None,
        });
        self.count_notice();
        self.show(DisplayState::Connected { server: Some(from) }, None);
        true
    }

    /// Shows a notice without starting an operation, for example "Already connected to the best location."
    /// Only while no operation is running; the notice disappears with the next one. Returns whether it is
    /// shown.
    pub fn inform(&mut self, text: Phrase) -> bool {
        if self.action.is_some() {
            return false;
        }
        self.notice = Some(Notice { text, command: None });
        self.count_notice();
        true
    }

    /// "Block internet" is possible: "Not connected", no operation, kill switch on in the settings.
    pub fn can_route(&self, kill_switch: bool) -> bool {
        kill_switch && self.action.is_none() && self.display == Some(DisplayState::NotConnected)
    }

    /// Starts "Block internet", without asking. Returns `false` if it is not possible right now; an outdated
    /// click then does nothing.
    pub fn begin_route(&mut self, kill_switch: bool) -> bool {
        if !self.can_route(kill_switch) {
            return false;
        }
        self.user_acts();
        self.arrival.begin();
        self.action = Some(Action::Route);
        self.notice = None;
        true
    }

    /// Ends "Block internet". The new state comes from a query of `/state` afterwards.
    pub fn finish_route(&mut self, result: &RouteResult) {
        if self.action != Some(Action::Route) {
            return;
        }
        self.action = None;
        let text = match result {
            RouteResult::Routed => return,
            RouteResult::Untested(version) => untested_notice(version),
            RouteResult::Rejected(message) => Phrase::fill(Key::NoticeRouteRejected, [Phrase::raw(message)]),
            RouteResult::Failed(error) => Phrase::with_reason(Phrase::key(Key::NoticeRouteFailed), error.phrase()),
            RouteResult::Disabled => Phrase::key(Key::RouteHint),
        };
        self.notice = Some(Notice { text, command: None });
        self.count_notice();
    }

    /// May Celata reconnect now after a change of settings?
    pub fn reapply_gate(&self) -> ReapplyGate {
        if self.action.is_some() {
            return ReapplyGate::Wait;
        }
        match self.connected_server() {
            Some(host) => ReapplyGate::Now(host.to_owned()),
            None => ReapplyGate::Never,
        }
    }

    /// Starts reconnecting with the connected host. Display as for a switch, but with the title "Applying
    /// settings …". `None` if reconnecting is not allowed right now.
    pub fn begin_reapply(&mut self) -> Option<String> {
        let ReapplyGate::Now(host) = self.reapply_gate() else {
            return None;
        };
        self.arrival.begin();
        self.action = Some(Action::Switch {
            from: host.clone(),
            to: host.clone(),
            phase: Phase::Forward,
            stop: None,
            reapply: true,
            called: false,
        });
        self.notice = None;
        self.show(DisplayState::Reapplying { back: false }, None);
        Some(host)
    }

    /// Asked by the switch thread before every step at the service. Returns `false` if it should stop: then
    /// "Disconnect" was requested, and the action becomes `Disconnect`, so that [`Monitor::finish_disconnect`]
    /// finishes as usual. With `Phase::Back` the display shows "Back to …".
    pub fn switch_proceed(&mut self, phase: Phase) -> bool {
        let Some(Action::Switch {
            from,
            phase: current,
            stop,
            reapply,
            called,
            ..
        }) = &mut self.action
        else {
            return false;
        };
        *called = true;
        let reapply = *reapply;
        if let Some(closing) = *stop {
            self.arrival.begin();
            self.action = Some(Action::Disconnect { closing });
            self.show(DisplayState::Disconnecting, None);
            return false;
        }
        if phase == Phase::Back && *current != Phase::Back {
            *current = Phase::Back;
            let target = from.clone();
            let display = if reapply {
                DisplayState::Reapplying { back: true }
            } else {
                DisplayState::Switching { target, back: true }
            };
            self.show(display, None);
        }
        true
    }

    /// Ends the switch and shows the notice for the result. If "Disconnect" took over, nothing changes. The
    /// display is set to the known final state; the following query of `/state` confirms it.
    pub fn finish_switch(&mut self, result: &SwitchResult) {
        let Some(Action::Switch { from, to, reapply, .. }) = &self.action else {
            return;
        };
        let (from, to, reapply) = (from.clone(), to.clone(), *reapply);
        self.action = None;
        // Only a switch to another server counts as an arrival; the way back, a refusal and reconnecting do not.
        if !reapply && matches!(result, SwitchResult::Switched) {
            self.arrival.succeeded(true);
        } else {
            self.arrival.failed();
        }
        self.notice = if reapply {
            // Success is reported by the message only; errors additionally stay in the status card.
            match result {
                SwitchResult::Switched => None,
                other => reapply_notice(other).map(|text| Notice { text, command: None }),
            }
        } else {
            result.notice(&from, &to)
        };
        self.count_notice();
        let connected = |server: String| DisplayState::Connected { server: Some(server) };
        match result {
            SwitchResult::Switched => self.show(connected(to), None),
            SwitchResult::Returned(_)
            | SwitchResult::Refused
            | SwitchResult::Unreachable
            | SwitchResult::Rejected(_)
            | SwitchResult::Untested(_)
            | SwitchResult::NotStarted(_) => self.show(connected(from), None),
            SwitchResult::Stranded(_) | SwitchResult::Unclear(_) | SwitchResult::Stopped(_) => {}
        }
    }

    /// Ends the connection attempt of Celata. The new state comes from a query of `/state` afterwards.
    pub fn finish_connect(&mut self, result: &ConnectResult) {
        // If "Disconnect and close" replaced the attempt, its sequence continues to apply.
        if matches!(self.action, Some(Action::Connect { .. })) {
            self.action = None;
            if matches!(result, ConnectResult::Connected) {
                let connected = matches!(self.display, Some(DisplayState::Connected { .. }));
                self.arrival.succeeded(connected);
            } else {
                self.arrival.failed();
            }
            self.notice = result.notice();
            self.count_notice();
        }
    }

    /// Starts disconnecting. Without `closing` only from "Connected"; with `closing` ("Disconnect and close")
    /// whenever closing offers exactly that at this moment, also during a connection attempt, but not once only a
    /// block is left. Returns [`DisconnectStart::No`] if it is not possible now.
    pub fn begin_disconnect(&mut self, closing: bool) -> DisconnectStart {
        // During a switch, its thread takes over the disconnect. "Disconnect and close" may still extend an
        // already requested "Disconnect" to closing.
        if let Some(Action::Switch { stop, .. }) = &mut self.action {
            return match *stop {
                Some(true) => DisconnectStart::No,
                Some(false) if !closing => DisconnectStart::No,
                _ => {
                    *stop = Some(closing);
                    self.arrival.begin();
                    self.notice = None;
                    self.show(DisplayState::Disconnecting, None);
                    DisconnectStart::Deferred
                }
            };
        }
        let allowed = if closing {
            // "Disconnect and close" may replace a running unblock; both use `/destroy`.
            !matches!(self.action, Some(Action::Disconnect { .. }))
                && matches!(
                    close_decision(self.display.as_ref()),
                    CloseDecision::Ask(CloseDialog {
                        primary: Some(CloseAction::Disconnect),
                        ..
                    })
                )
        } else {
            self.view().can_disconnect
        };
        if !allowed {
            return DisconnectStart::No;
        }
        self.user_acts();
        self.arrival.begin();
        self.action = Some(Action::Disconnect { closing });
        self.notice = None;
        self.show(DisplayState::Disconnecting, None);
        DisconnectStart::Now
    }

    /// Asks before the block is lifted. Returns `false` if there is nothing to lift.
    pub fn ask_unblock(&mut self) -> bool {
        self.unblock_asked = self.view().can_unblock;
        self.unblock_asked
    }

    /// Cancels the question; the block stays.
    pub fn cancel_unblock(&mut self) {
        self.unblock_asked = false;
    }

    /// Confirms lifting the block. Returns `true` if `/destroy` should follow now: only after the question,
    /// and only if the block still exists.
    pub fn confirm_unblock(&mut self) -> bool {
        let confirmed = self.unblock_asked && self.view().can_unblock;
        self.unblock_asked = false;
        if confirmed {
            self.user_acts();
            self.arrival.begin();
            // Also replaces a connection attempt started from the blocked state; `/destroy` waits for its end.
            self.action = Some(Action::Unblock { closing: false });
            self.notice = None;
            self.show(DisplayState::Disconnecting, None);
        }
        confirmed
    }

    /// "Unblock internet" in the question on closing. Returns `true` if `/destroy` should follow now: only if
    /// closing still asks that question at this moment and the block can be lifted. Otherwise nothing changes,
    /// and the caller decides anew as with normal closing.
    pub fn begin_close_unblock(&mut self) -> bool {
        let offered = matches!(
            self.close_decision(),
            CloseDecision::Ask(CloseDialog {
                primary: Some(CloseAction::Unblock),
                ..
            })
        );
        if !offered || !self.view().can_unblock {
            return false;
        }
        self.unblock_asked = false;
        self.user_acts();
        self.arrival.begin();
        // Also replaces a connection attempt started from the blocked state; `/destroy` waits for its end.
        self.action = Some(Action::Unblock { closing: true });
        self.notice = None;
        self.show(DisplayState::Disconnecting, None);
        true
    }

    /// Ends lifting the block. If `/destroy` fails, Celata shows the emergency exit `systemctl stop`.
    pub fn finish_unblock(&mut self, result: &Result<(), Error>) -> UnblockEnd {
        // If "Disconnect and close" took over, its result decides.
        let Some(Action::Unblock { closing }) = self.action else {
            return UnblockEnd::Nothing;
        };
        self.action = None;
        self.notice = Some(match result {
            Ok(()) => Notice {
                text: Phrase::key(Key::NoticeUnblocked),
                command: None,
            },
            Err(error) => Notice {
                text: Phrase::with_reason(Phrase::key(Key::NoticeUnblockFailed), error.phrase()),
                command: Some(STOP_COMMAND),
            },
        });
        self.count_notice();
        match (closing, result) {
            (false, _) => UnblockEnd::Nothing,
            (true, Ok(())) => UnblockEnd::Close,
            (true, Err(_)) => UnblockEnd::ShowWindow,
        }
    }

    /// Ends disconnecting. Returns `true` if the window should close now. If "Disconnect and close" fails,
    /// the window stays open and shows the error and the emergency exit.
    pub fn finish_disconnect(&mut self, result: &Result<(), Error>) -> bool {
        let closing = matches!(self.action, Some(Action::Disconnect { closing: true }));
        self.action = None;
        match result {
            Ok(()) => closing,
            Err(error) => {
                let text = if closing {
                    Key::NoticeCloseDisconnectFailed
                } else {
                    Key::NoticeDisconnectFailed
                };
                self.notice = Some(Notice {
                    text: Phrase::with_reason(Phrase::key(text), error.phrase()),
                    command: Some(STOP_COMMAND),
                });
                self.count_notice();
                false
            }
        }
    }

    /// Processes a report. Returns the answer to the observation and whether the display changes.
    pub fn observe(&mut self, observation: Observation) -> (Flow, bool) {
        let before = self.view();
        if matches!(observation, Observation::State { .. } | Observation::Busy { .. }) {
            self.service_answered();
        }
        let flow = match observation {
            Observation::Version(version) => {
                self.version_warning = (version != EXPECTED_VERSION).then(|| {
                    Phrase::fill(
                        Key::VersionWarning,
                        [Phrase::raw(&version), Phrase::raw(EXPECTED_VERSION)],
                    )
                });
                Flow::Continue
            }
            Observation::State { state, blocked } => match evaluate(&state, blocked, self.own_connect_from_free()) {
                Update::Keep if state.code == "external ips" => {
                    let (v4, v6) = (state.external_v4.as_deref(), state.external_v6.as_deref());
                    self.external_ip.answer(v4, v6, Instant::now());
                    Flow::Continue
                }
                Update::Show(display) => {
                    let display = self.during_connect(display);
                    let display = self.during_restore(display);
                    let display = self.during_wake(display, &state);
                    // Only on the transition to "Connected": the notice after a way back or a refused switch should
                    // survive the confirmation by `/state`.
                    let entering = !matches!(self.display, Some(DisplayState::Connected { .. }));
                    if entering && matches!(display, DisplayState::Connected { .. }) {
                        self.notice = None;
                    }
                    let connected = matches!(display, DisplayState::Connected { .. });
                    if connected {
                        self.restore.failure = None;
                    }
                    self.show(display, None);
                    self.answered(&state.code, blocked);
                    if connected && state.code == "connected" {
                        self.service = Some(state);
                    }
                    Flow::Continue
                }
                Update::Keep => Flow::Continue,
                Update::Refresh => Flow::Refresh,
            },
            Observation::Busy { blocked } => {
                // HTTP 409: a connection is being set up or torn down. If the state is known, it stays.
                if !self.display.as_ref().is_some_and(DisplayState::service_reachable) {
                    let connecting = ServiceState {
                        code: "connecting".to_owned(),
                        ..ServiceState::default()
                    };
                    if let Update::Show(display) = evaluate(&connecting, blocked, self.own_connect_from_free()) {
                        self.show(display, None);
                    }
                }
                Flow::Continue
            }
            Observation::Failed { error, blocked } => {
                if !self.during_start(&error, blocked) {
                    let detail = match error {
                        Error::NotRunning | Error::PermissionDenied => None,
                        ref other => Some(Phrase::fill(Key::DetailReason, [other.phrase()])),
                    };
                    let display = match error {
                        // Without the group the socket could not be used even if the service ran.
                        Error::NotRunning | Error::PermissionDenied if self.start.group == GroupCheck::NotMember => {
                            DisplayState::NoPermission
                        }
                        _ => evaluate_error(&error, blocked),
                    };
                    self.show(display, detail);
                }
                Flow::Continue
            }
        };
        (flow, self.view() != before)
    }

    // --- Restoring the protection after a restart (feature 021) ---

    /// A remembered protection applies. From now on Celata sends nothing of its own (`network_allowed`) until the
    /// first answer of the service has decided whether anything is to be restored.
    pub fn expect_restore(&mut self, choice: Choice, origin: RestoreOrigin) {
        self.restore.choice = Some(choice.clone());
        self.restore.expected = Some((choice, origin));
        self.restore.held = true;
        self.restore.failure = None;
    }

    /// May Celata send requests of its own (server list, names of the streaming servers, the check for a new
    /// version, the public address)? Not while a restoring is expected or runs: the block must stand first.
    pub fn network_allowed(&self) -> bool {
        self.restore.expected.is_none() && self.restore.run.is_none()
    }

    /// Once, when Celata may send requests again after it held them back since `expect_restore`.
    pub fn take_network_released(&mut self) -> bool {
        if self.restore.held && self.network_allowed() {
            self.restore.held = false;
            true
        } else {
            false
        }
    }

    /// The remembered choice while a restoring runs or has failed, for the selection in the overview.
    pub fn restore_choice(&self) -> Option<&Choice> {
        self.restore.choice.as_ref()
    }

    /// Whether a restoring is expected or runs.
    pub fn restoring(&self) -> bool {
        !self.network_allowed()
    }

    /// The service came back by itself while Celata ran, and is not connected: `Some(block stands)`, once. The
    /// caller decides from the file and the settings as they are now and then calls `restore_after_return`.
    pub fn service_returned(&mut self) -> Option<bool> {
        self.restore.returned.take()
    }

    /// Restores the remembered `choice` after the service came back. Only without a connection, an operation or a
    /// restoring; otherwise nothing happens.
    pub fn restore_after_return(&mut self, choice: Choice, routes_stand: bool) -> bool {
        let free = matches!(self.display, Some(DisplayState::NotConnected | DisplayState::Blocked));
        if !free || self.action.is_some() || self.restore.run.is_some() {
            return false;
        }
        self.restore.choice = Some(choice.clone());
        self.start_run(choice, RestoreOrigin::Reappeared, routes_stand);
        true
    }

    /// The thread "restore" has something to do; once per restoring.
    pub fn take_restore_job(&mut self) -> Option<RestoreJob> {
        self.restore.job.take()
    }

    fn start_run(&mut self, choice: Choice, origin: RestoreOrigin, routes_stand: bool) {
        let step = if routes_stand {
            RestoreStep::WaitingForNetwork
        } else {
            RestoreStep::Blocking
        };
        self.restore.run = Some(Run {
            choice: choice.clone(),
            step,
            since: Instant::now(),
            origin,
            target: None,
        });
        self.restore.job = Some(RestoreJob { choice, step });
        self.restore.failure = None;
        self.arrival.begin();
        self.notice = None;
        self.show(DisplayState::Restoring { step }, None);
    }

    /// The thread "restore" looks: do the block routes stand, is a network ready? The monitor alone keeps the time
    /// limits ([`RESTORE_BLOCK_WAIT`], [`RESTORE_NETWORK_WAIT`]).
    pub fn restore_tick(&mut self, now: Instant, routes: bool, network: bool) -> RestoreTick {
        let Some(run) = &mut self.restore.run else {
            return RestoreTick::Stop;
        };
        let waited = now.saturating_duration_since(run.since);
        match run.step {
            RestoreStep::Blocking if routes => {
                run.step = RestoreStep::WaitingForNetwork;
                run.since = now;
                self.show(
                    DisplayState::Restoring {
                        step: RestoreStep::WaitingForNetwork,
                    },
                    None,
                );
                self.restore_tick(now, routes, network)
            }
            RestoreStep::Blocking if waited >= RESTORE_BLOCK_WAIT => {
                self.fail_run(RestoreFailure::RouteFailed(Phrase::key(Key::RestoreBlockTimeout)));
                RestoreTick::Stop
            }
            RestoreStep::WaitingForNetwork if network => {
                run.step = RestoreStep::Connecting;
                run.since = now;
                self.show(
                    DisplayState::Restoring {
                        step: RestoreStep::Connecting,
                    },
                    None,
                );
                RestoreTick::Connect
            }
            RestoreStep::WaitingForNetwork if waited >= RESTORE_NETWORK_WAIT => {
                self.fail_run(RestoreFailure::NoNetwork);
                RestoreTick::Stop
            }
            RestoreStep::Blocking | RestoreStep::WaitingForNetwork | RestoreStep::Connecting => RestoreTick::Wait,
        }
    }

    /// `/route` did not work: the internet stays open, and the card says so.
    pub fn restore_route_failed(&mut self, reason: Phrase) {
        if matches!(&self.restore.run, Some(run) if run.step == RestoreStep::Blocking) {
            self.fail_run(RestoreFailure::RouteFailed(reason));
        }
    }

    /// The choice was resolved to `host`; the target is named while connecting.
    pub fn restore_resolved(&mut self, host: &str) {
        if let Some(run) = &mut self.restore.run {
            run.target = Some(host.to_owned());
        }
    }

    /// The thread "restore" ends. A restoring the user took over meanwhile is ignored.
    pub fn finish_restore(&mut self, outcome: RestoreOutcome) -> RestoreEnd {
        let Some(run) = self.restore.run.clone() else {
            return RestoreEnd::Ignored;
        };
        match outcome {
            RestoreOutcome::Connected(host) => {
                self.restore.run = None;
                self.restore.failure = None;
                self.restore.reappeared_failed = false;
                self.arrival.succeeded(true);
                self.show(DisplayState::Connected { server: Some(host) }, None);
                RestoreEnd::Connected(run.choice)
            }
            RestoreOutcome::Failed(failure) => {
                self.fail_run(failure);
                RestoreEnd::Failed
            }
        }
    }

    /// Ends the running restoring with a reason: the block stays (or, when it could not be set, there is none),
    /// and a hidden window comes back once.
    fn fail_run(&mut self, failure: RestoreFailure) {
        let Some(run) = self.restore.run.take() else {
            return;
        };
        self.arrival.failed();
        if run.origin == RestoreOrigin::Reappeared {
            self.restore.reappeared_failed = true;
        }
        let display = if matches!(failure, RestoreFailure::RouteFailed(_)) {
            DisplayState::NotConnected
        } else {
            DisplayState::Blocked
        };
        self.restore.failure = Some(failure);
        self.start.reveal = true;
        self.show(display, None);
    }

    /// The button "Try again": one more restoring with the remembered choice, only after a failure with a reason
    /// and while nothing runs. Returns whether it began; the thread "restore" then takes the job.
    pub fn retry_restore(&mut self) -> bool {
        if self.restore.run.is_some() || self.restore.expected.is_some() || self.action.is_some() {
            return false;
        }
        let routes_stand = match (&self.restore.failure, &self.display) {
            (Some(RestoreFailure::ServiceUnreachable) | None, _) => return false,
            (Some(_), Some(DisplayState::Blocked)) => true,
            (Some(_), Some(DisplayState::NotConnected)) => false,
            _ => return false,
        };
        let Some(choice) = self.restore.choice.clone() else {
            return false;
        };
        self.restore.reappeared_failed = false;
        self.start_run(choice, RestoreOrigin::Retry, routes_stand);
        true
    }

    /// The user acts: no restoring continues, no reason stays, and the service may come back anew.
    fn user_acts(&mut self) {
        self.restore.run = None;
        self.restore.job = None;
        self.restore.expected = None;
        self.restore.failure = None;
        self.restore.reappeared_failed = false;
        self.wake = None;
    }

    /// While a restoring is expected, an unreachable service that could not be started ends the waiting: nothing
    /// can be blocked then, and the card says that the internet is not protected.
    fn settle_expected(&mut self) {
        if self.restore.expected.is_some()
            && matches!(
                self.display,
                Some(
                    DisplayState::ServiceUnreachable
                        | DisplayState::ServiceUnreachableBlocked
                        | DisplayState::NoPermission
                )
            )
        {
            self.restore.expected = None;
            self.restore.failure = Some(RestoreFailure::ServiceUnreachable);
            self.start.reveal = true;
        }
    }

    /// An answer of the service with `code`: the first one after Celata expected a restoring decides about it,
    /// and the first one after the service was gone is reported once (`service_returned`).
    fn answered(&mut self, code: &str, blocked: bool) {
        // The service itself is at work: wait for what it ends with.
        let waiting = matches!(code, "connecting" | "dns lookup" | "disconnecting");
        // An answer means the service is there: "not protected because there is no service" no longer holds.
        if matches!(self.restore.failure, Some(RestoreFailure::ServiceUnreachable)) {
            self.restore.failure = None;
        }
        // A start Celata made for a wish to connect: the wish applies, not the remembered protection.
        let wished = self.start.then.is_some() || self.start.connect_due.is_some();
        if code == "connected" {
            self.restore.gone = false;
            self.restore.reappeared_failed = false;
        } else if self.restore.gone && !waiting {
            self.restore.gone = false;
            if !wished
                && !self.restore.reappeared_failed
                && self.restore.expected.is_none()
                && self.restore.run.is_none()
            {
                self.restore.returned = Some(blocked);
            }
        }
        let Some((choice, origin)) = self.restore.expected.clone() else {
            return;
        };
        if waiting {
            return;
        }
        self.restore.expected = None;
        if code != "connected" {
            self.start_run(choice, origin, blocked);
        }
    }

    /// While a restoring runs, the states of the service show its step. A connection while the block is still
    /// being set, or a disconnect coming from elsewhere, ends the restoring: someone else took over.
    fn during_restore(&mut self, display: DisplayState) -> DisplayState {
        let Some(run) = &self.restore.run else {
            return display;
        };
        let step = run.step;
        match display {
            DisplayState::Connected { .. } | DisplayState::Disconnecting if step != RestoreStep::Connecting => {
                self.restore.run = None;
                self.restore.job = None;
                display
            }
            DisplayState::NotConnected
            | DisplayState::Blocked
            | DisplayState::Connecting
            | DisplayState::ConnectingBlocked
            | DisplayState::Disconnecting
            | DisplayState::Connected { .. } => DisplayState::Restoring { step },
            other => other,
        }
    }

    /// After sleep the first answer fixes the counter; the check ends when the counter moves or a new connection
    /// stands. A state other than "connected" is shown as the service reports it.
    fn during_wake(&mut self, display: DisplayState, state: &ServiceState) -> DisplayState {
        let Some(wake) = &mut self.wake else {
            return display;
        };
        if !matches!(display, DisplayState::Connected { .. }) || state.code != "connected" {
            self.wake = None;
            return display;
        }
        if !wake.first {
            wake.first = true;
            wake.rx = state.rx;
            wake.since.clone_from(&state.since);
            return DisplayState::WakeCheck;
        }
        let counter_moved = matches!((wake.rx, state.rx), (Some(before), Some(now)) if before != now);
        let new_connection = matches!((&wake.since, &state.since), (Some(before), Some(now)) if before != now);
        if counter_moved || new_connection {
            self.wake = None;
            display
        } else {
            DisplayState::WakeCheck
        }
    }

    /// The computer woke from sleep. Only a shown connection is checked; nothing is sent to the service, and
    /// nothing is stored.
    pub fn woke(&mut self) -> bool {
        let Some(DisplayState::Connected { server }) = &self.display else {
            return false;
        };
        if self.action.is_some() || self.restore.run.is_some() || self.wake.is_some() {
            return false;
        }
        self.wake = Some(WakeTracker {
            server: server.clone(),
            ..WakeTracker::default()
        });
        self.show(DisplayState::WakeCheck, None);
        true
    }

    /// Whether "Checking connection after sleep …" is shown: the thread "details" then asks every second.
    pub fn wake_checking(&self) -> bool {
        self.wake.is_some()
    }

    // --- Start of the service ---

    /// The first answer of the service ends every start: the reason disappears, and the target of a wish to
    /// connect is released.
    fn service_answered(&mut self) {
        if matches!(
            self.start.phase,
            StartPhase::Checking { .. } | StartPhase::Running { .. }
        ) {
            self.start.phase = StartPhase::Idle;
        }
        if let Some(target) = self.start.then.take() {
            self.start.connect_due = Some(target);
        }
        self.start.failure = None;
    }

    /// An error of the socket while a start runs. Returns `true` if it was handled here: at program start the
    /// display stays "Checking status …", during a start it is "Starting service …". Only once the unit is
    /// active does "No permission" count again.
    fn during_start(&mut self, error: &Error, blocked: bool) -> bool {
        let missing = matches!(error, Error::NotRunning | Error::PermissionDenied);
        let starting = DisplayState::ServiceStarting { blocked };
        match self.start.phase {
            StartPhase::Checking { starting: false } if missing => true,
            StartPhase::Checking { starting: true } | StartPhase::Running { unit_ready: false, .. } if missing => {
                self.show(starting, None);
                true
            }
            StartPhase::Running { unit_ready: true, .. } if *error == Error::NotRunning => {
                self.show(starting, None);
                true
            }
            StartPhase::Running { unit_ready: true, .. } if *error == Error::PermissionDenied => {
                // The service runs, and its socket refuses this process: the usual "No permission".
                self.end_start(None);
                self.start.reveal = true;
                false
            }
            _ => false,
        }
    }

    /// Ends a start without an answer of the service: back to "Service unavailable" (with the reason, if any).
    fn end_start(&mut self, failure: Option<StartFailure>) {
        self.start.phase = StartPhase::Idle;
        self.start.then = None;
        if let Some(failure) = failure {
            self.start.failure = Some(failure);
            self.start.reveal = true;
        }
        if let Some(DisplayState::ServiceStarting { blocked }) = self.display {
            let display = if blocked {
                DisplayState::ServiceUnreachableBlocked
            } else {
                DisplayState::ServiceUnreachable
            };
            self.show(display, None);
        }
    }

    /// "Starting service …" from an unreachable display, with the block as it is shown.
    fn show_starting(&mut self) {
        let blocked = match self.display {
            Some(DisplayState::ServiceUnreachableBlocked) => true,
            Some(DisplayState::ServiceStarting { blocked }) => blocked,
            Some(DisplayState::ServiceUnreachable) => false,
            _ => return,
        };
        self.show(DisplayState::ServiceStarting { blocked }, None);
    }

    /// The check at program start, on every way of starting Celata. Returns `false` if it ran already: there is
    /// only one per run.
    pub fn begin_startup_check(&mut self) -> bool {
        if self.start.checked || self.start.phase != StartPhase::Idle {
            return false;
        }
        self.start.checked = true;
        self.start.phase = StartPhase::Checking { starting: false };
        true
    }

    /// A wish to connect while the service is unreachable: starts the service first and remembers `then`, the
    /// target to connect to after its first answer. Only with `StatusView::start_on_connect`.
    pub fn request_start(&mut self, then: Option<String>) -> bool {
        if !self.view().start_on_connect {
            return false;
        }
        self.start.failure = None;
        self.start.then = then;
        self.start.phase = StartPhase::Checking { starting: true };
        self.notice = None;
        self.show_starting();
        true
    }

    /// The decision before the start, read from systemd and the group (`unit::before_start`). Returns `true` if
    /// `StartUnit` should follow now. Without a running check (for example because the service answered in the
    /// meantime) it changes nothing.
    pub fn startup_decided(&mut self, before: Before, group: GroupCheck) -> bool {
        if !matches!(self.start.phase, StartPhase::Checking { .. }) {
            return false;
        }
        self.start.group = group;
        let running = StartPhase::Running {
            since: Instant::now(),
            unit_ready: false,
            own: false,
        };
        match before {
            Before::Start => {
                self.start.phase = running;
                self.show_starting();
                true
            }
            Before::Wait => {
                self.start.phase = running;
                self.show_starting();
                false
            }
            // The socket decides as before.
            Before::Running => {
                self.start.phase = StartPhase::Idle;
                self.start.then = None;
                false
            }
            Before::NotInstalled => {
                self.end_start(Some(StartFailure::NotInstalled));
                false
            }
            Before::NoSystemBus => {
                self.end_start(Some(StartFailure::NoSystemBus));
                false
            }
            Before::NoPermission => {
                self.start.group = GroupCheck::NotMember;
                self.end_start(None);
                self.start.reveal = true;
                self.show(DisplayState::NoPermission, None);
                false
            }
        }
    }

    /// The answer to `StartUnit` without a password prompt.
    pub fn start_answered(&mut self, result: Result<(), StartFailure>) {
        let StartPhase::Running { own: false, .. } = self.start.phase else {
            return;
        };
        self.start.permit = self.start.permit.after(&result);
        match result {
            Ok(()) => {
                self.start.phase = StartPhase::Running {
                    since: Instant::now(),
                    unit_ready: false,
                    own: true,
                };
            }
            Err(failure) => self.end_start(Some(failure)),
        }
    }

    /// The state of the unit during a start, every second.
    pub fn start_progress(&mut self, progress: Progress) {
        let StartPhase::Running { since, own, .. } = self.start.phase else {
            return;
        };
        match progress {
            Progress::Waiting => {}
            Progress::Ready => {
                self.start.phase = StartPhase::Running {
                    since,
                    unit_ready: true,
                    own,
                };
            }
            // Only waited for a start or stop of someone else: no reason, the next wish to connect decides anew.
            Progress::Failed if !own => self.end_start(None),
            Progress::Failed => self.end_start(Some(StartFailure::Failed)),
            Progress::TimedOut => self.end_start(Some(StartFailure::NoAnswer)),
        }
    }

    /// Like [`Monitor::start_progress`], but only for the start that began at `since`: a reading taken for a start
    /// that has ended meanwhile changes nothing, even if a new start runs now. Returns whether that start is still
    /// running afterwards, so that the thread following it knows when to stop.
    pub fn start_progress_for(&mut self, since: Instant, progress: Progress) -> bool {
        if self.start_since() != Some(since) {
            return false;
        }
        self.start_progress(progress);
        self.start_since() == Some(since)
    }

    /// Since when the running start waits, `None` without one. The thread "service-start" polls while it is set.
    pub fn start_since(&self) -> Option<Instant> {
        match self.start.phase {
            StartPhase::Running { since, .. } => Some(since),
            _ => None,
        }
    }

    /// The button "Start service": only while the reason shown is "needs a password" and nothing runs. Returns
    /// whether the start with a password prompt should follow now.
    pub fn begin_interactive_start(&mut self) -> bool {
        if self.view().start_button != StartButton::Ready {
            return false;
        }
        self.start.phase = StartPhase::Asking;
        true
    }

    /// The result of the start with a password prompt. Cancelling changes nothing and sets no message.
    pub fn interactive_answered(&mut self, result: Interactive) {
        if self.start.phase != StartPhase::Asking {
            return;
        }
        self.start.phase = StartPhase::Idle;
        match result {
            Interactive::Started => {
                self.start.failure = None;
                self.start.phase = StartPhase::Running {
                    since: Instant::now(),
                    unit_ready: false,
                    own: true,
                };
                self.show_starting();
            }
            Interactive::Dismissed => {}
            Interactive::NoPrompt => {
                self.notice = Some(Notice {
                    text: Phrase::key(Key::StartNoPromptNotice),
                    command: Some(START_COMMAND),
                });
                self.count_notice();
            }
            Interactive::Failed(failure) => self.end_start(Some(failure)),
        }
    }

    /// The target of the wish to connect, once, after the first answer of the service that it started.
    pub fn take_connect_after_start(&mut self) -> Option<String> {
        self.start.connect_due.take()
    }

    /// Once per start that ended with a reason: bring a hidden window back.
    pub fn take_reveal(&mut self) -> bool {
        std::mem::take(&mut self.start.reveal)
    }

    /// Reason shown in the status card: the last failure, otherwise "needs a password" if that is known for this
    /// session and the service is unreachable.
    fn shown_reason(&self, display: &DisplayState) -> Option<StartFailure> {
        if !matches!(
            display,
            DisplayState::ServiceUnreachable | DisplayState::ServiceUnreachableBlocked
        ) {
            return None;
        }
        self.start
            .failure
            .or((self.start.permit == Permit::NeedsPassword).then_some(StartFailure::NeedsPassword))
    }

    /// Connecting starts the service first: unreachable without a fault, nothing running, and no reason known
    /// against a start without a password.
    fn start_on_connect(&self, display: &DisplayState) -> bool {
        matches!(
            display,
            DisplayState::ServiceUnreachable | DisplayState::ServiceUnreachableBlocked
        ) && self.detail.is_none()
            && self.action.is_none()
            && self.start.phase == StartPhase::Idle
            && self.start.permit != Permit::NeedsPassword
            && self.start.group != GroupCheck::NotMember
            && !matches!(
                self.start.failure,
                Some(StartFailure::NotInstalled | StartFailure::NoSystemBus | StartFailure::NeedsPassword)
            )
    }

    /// For tests elsewhere: a start of the service is not possible in this session (no system bus), so that the
    /// display is the one from before Celata started the service itself.
    #[cfg(test)]
    pub(crate) fn without_start(&mut self) {
        assert!(self.begin_startup_check());
        self.startup_decided(Before::NoSystemBus, GroupCheck::Member);
        self.take_reveal();
    }

    /// "Unblock internet" is possible in "Internet blocked" and "Connecting, internet blocked", also during a
    /// connection attempt of Celata, so that there is always a way out. If the service is not reachable, only
    /// the emergency exit in the terminal remains.
    fn can_unblock(&self, display: &DisplayState) -> bool {
        matches!(
            display,
            DisplayState::Blocked | DisplayState::ConnectingBlocked | DisplayState::Restoring { .. }
        ) && matches!(self.action, None | Some(Action::Connect { .. }))
    }

    /// As long as the connection attempt of Celata is running, intermediate states such as `routed` keep
    /// showing "Connecting". Only the result of `/connect` decides about success or failure.
    fn during_connect(&self, display: DisplayState) -> DisplayState {
        if let Some(Action::Switch {
            from,
            to,
            phase,
            stop,
            reapply,
            ..
        }) = &self.action
        {
            let target = if *phase == Phase::Back { from } else { to };
            return during_switch(display, target, *phase, stop.is_some(), *reapply);
        }
        match (&self.action, display) {
            (Some(Action::Connect { was_free: true, .. }), DisplayState::NotConnected | DisplayState::Blocked) => {
                DisplayState::Connecting
            }
            (Some(Action::Connect { was_free: false, .. }), DisplayState::NotConnected | DisplayState::Blocked) => {
                DisplayState::ConnectingBlocked
            }
            (_, display) => display,
        }
    }

    fn show(&mut self, display: DisplayState, detail: Option<Phrase>) {
        // Every change of state discards the public address that was determined.
        let changed = self.display.as_ref().map(std::mem::discriminant) != Some(std::mem::discriminant(&display));
        if changed {
            self.external_ip = ExternalIp::Idle;
        }
        let server_of = |display: &DisplayState| match display {
            DisplayState::Connected { server } => server.clone(),
            _ => None,
        };
        if changed || self.display.as_ref().map(server_of) != Some(server_of(&display)) {
            self.epoch += 1;
        }
        // The last details stay while "Checking connection after sleep …" is shown.
        if !matches!(display, DisplayState::Connected { .. } | DisplayState::WakeCheck) {
            self.service = None;
        }
        if matches!(
            display,
            DisplayState::ServiceUnreachable | DisplayState::ServiceUnreachableBlocked
        ) {
            self.restore.gone = true;
        }
        self.arrival.displayed(&display);
        self.display = Some(display);
        self.detail = detail;
        self.settle_expected();
    }

    /// Determining the public address: returns `true` if `/externalIps` should follow now. Only in
    /// "Connected" or "Not connected" with no operation running, once per state (after a failure
    /// again after 30 seconds). Never in "Internet blocked": for the query the service briefly opens
    /// exception routes that bypass the block.
    pub fn begin_external_ip(&mut self, now: Instant) -> bool {
        let allowed = matches!(
            self.display,
            Some(DisplayState::Connected { .. } | DisplayState::NotConnected)
        ) && self.action.is_none()
            && self.network_allowed();
        if !allowed || !self.external_ip.due(now) {
            return false;
        }
        self.external_ip = ExternalIp::Asking { since: now };
        true
    }

    /// The call to `/externalIps` failed.
    pub fn external_ip_failed(&mut self, now: Instant) {
        if matches!(self.external_ip, ExternalIp::Asking { .. }) {
            self.external_ip = ExternalIp::Failed { at: now };
        }
    }

    /// Checks the 10 second limit. Returns `true` if the display changes.
    pub fn expire_external_ip(&mut self, now: Instant) -> bool {
        self.external_ip.expire(now)
    }

    /// The display for the user interface.
    pub fn view(&self) -> StatusView {
        let Some(display) = &self.display else {
            return StatusView {
                message: Message {
                    title: Key::StateCheckingTitle,
                    text: Key::StateCheckingText,
                    command: None,
                    warning: false,
                },
                server: None,
                detail: None,
                version_warning: self.version_warning.clone(),
                notice: self.notice.clone(),
                can_connect: false,
                connecting: false,
                can_disconnect: false,
                can_switch: false,
                connected_host: String::new(),
                switching: false,
                switch_target: None,
                connect_target: None,
                can_unblock: false,
                unblock_asked: false,
                service: None,
                external_ip: self.external_ip.clone(),
                route_ready: false,
                routing: false,
                start_on_connect: false,
                start_button: StartButton::Hidden,
                fix_rule: false,
                guide_link: false,
                restore_failure: None,
                retry_button: false,
                choose_location_button: false,
                unprotected: false,
            };
        };
        let mut message = display.message();
        // If the service runs but answers incorrectly, the start command does not help.
        if *display == DisplayState::ServiceUnreachable && self.detail.is_some() {
            message.title = Key::StateServiceFaultyTitle;
            message.text = Key::StateServiceFaultyText;
            message.command = Some(RESTART_COMMAND);
        }
        let reason = self.shown_reason(display);
        let start_on_connect = self.start_on_connect(display);
        if *display == DisplayState::ServiceUnreachable && self.detail.is_none() {
            let set = |message: &mut Message, title, text, command| {
                message.title = title;
                message.text = text;
                message.command = command;
            };
            match reason {
                Some(StartFailure::NeedsPassword) => set(
                    &mut message,
                    Key::StartNeedsPasswordTitle,
                    Key::StartNeedsPasswordText,
                    None,
                ),
                Some(StartFailure::NotInstalled) => set(
                    &mut message,
                    Key::StartNotInstalledTitle,
                    Key::StartNotInstalledText,
                    None,
                ),
                Some(StartFailure::Failed) => set(
                    &mut message,
                    Key::StartFailedTitle,
                    Key::StartFailedText,
                    Some(STATUS_COMMAND),
                ),
                None if start_on_connect => {
                    message.text = Key::StateServiceUnreachableAutoText;
                    message.command = None;
                }
                // "No answer" and "no system bus" keep the message with the command to start by hand.
                Some(StartFailure::NoAnswer | StartFailure::NoSystemBus) | None => {}
            }
        }
        let start_button = match (self.start.phase, reason) {
            (StartPhase::Asking, _) => StartButton::Busy,
            (StartPhase::Idle, Some(StartFailure::NeedsPassword)) if self.action.is_none() => StartButton::Ready,
            _ => StartButton::Hidden,
        };
        if let Some(command) = self.notice.as_ref().and_then(|notice| notice.command) {
            message.command = Some(command);
        }
        // The own connection attempt names its target: "Connecting to {0} …" (feature 013, for every way of
        // connecting).
        let connect_target = match (&self.action, display) {
            (Some(Action::Connect { target, .. }), DisplayState::Connecting | DisplayState::ConnectingBlocked) => {
                Some(target.clone())
            }
            // Restoring names its target once the choice is resolved; its title stays as it is.
            (
                _,
                DisplayState::Restoring {
                    step: RestoreStep::Connecting,
                },
            ) => self.restore.run.as_ref().and_then(|run| run.target.clone()),
            _ => None,
        };
        if matches!(self.action, Some(Action::Connect { .. })) && connect_target.is_some() {
            message.title = match display {
                DisplayState::ConnectingBlocked => Key::StateConnectingBlockedToTitle,
                _ => Key::StateConnectingToTitle,
            };
        }
        // The failure with its own text; "service unreachable" has the sentence "not protected" instead.
        let shown_failure = self
            .restore
            .failure
            .as_ref()
            .filter(|failure| !matches!(failure, RestoreFailure::ServiceUnreachable));
        StatusView {
            message,
            server: match display {
                DisplayState::Connected { server } => server.clone(),
                _ => None,
            },
            detail: self.detail.clone(),
            version_warning: self.version_warning.clone(),
            notice: self.notice.clone(),
            can_connect: self.action.is_none() && matches!(display, DisplayState::NotConnected | DisplayState::Blocked),
            connecting: matches!(self.action, Some(Action::Connect { .. })),
            can_disconnect: (self.action.is_none()
                && matches!(display, DisplayState::Connected { .. } | DisplayState::WakeCheck))
                || matches!(self.action, Some(Action::Switch { stop: None, .. })),
            can_switch: self.action.is_none() && self.connected_server().is_some(),
            connected_host: self
                .connected_server()
                .or_else(|| self.wake.as_ref().and_then(|wake| wake.server.as_deref()))
                .unwrap_or_default()
                .to_owned(),
            switching: matches!(self.action, Some(Action::Switch { .. })),
            switch_target: match display {
                DisplayState::Switching { target, .. } => Some(target.clone()),
                _ => None,
            },
            connect_target,
            can_unblock: self.can_unblock(display),
            unblock_asked: self.unblock_asked && self.can_unblock(display),
            service: self.service.clone(),
            external_ip: self.external_ip.clone(),
            route_ready: self.can_route(true),
            routing: self.action == Some(Action::Route),
            start_on_connect,
            start_button,
            fix_rule: reason == Some(StartFailure::NeedsPassword),
            guide_link: matches!(reason, Some(StartFailure::NeedsPassword | StartFailure::NotInstalled)),
            restore_failure: shown_failure.map(RestoreFailure::phrase),
            retry_button: shown_failure.is_some() && self.restore.run.is_none(),
            choose_location_button: shown_failure.is_some() && self.restore.run.is_none(),
            unprotected: self.restore.failure.as_ref().is_some_and(RestoreFailure::unprotected),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Deutsch, Language};

    fn service(code: &str, host: Option<&str>) -> ServiceState {
        ServiceState {
            code: code.to_owned(),
            host: host.map(str::to_owned),
            ..ServiceState::default()
        }
    }

    fn shown(code: &str, routes: bool, own: bool) -> DisplayState {
        match evaluate(&service(code, None), routes, own) {
            Update::Show(state) => state,
            other => panic!("{code}: {other:?}"),
        }
    }

    #[test]
    fn frei_ohne_routen() {
        assert_eq!(shown("clean", false, false), DisplayState::NotConnected);
        assert_eq!(shown("routed", false, false), DisplayState::NotConnected);
    }

    #[test]
    fn gesperrt_mit_routen() {
        assert_eq!(shown("routed", true, false), DisplayState::Blocked);
        assert_eq!(shown("dpd timeout", true, false), DisplayState::Blocked);
        assert_eq!(shown("clean", true, false), DisplayState::Blocked);
    }

    #[test]
    fn aufbau_aus_dem_freien_zustand_gilt_nicht_als_sperre() {
        assert_eq!(shown("connecting", true, true), DisplayState::Connecting);
        assert_eq!(shown("dns lookup", true, true), DisplayState::Connecting);
        assert_eq!(shown("connecting", false, false), DisplayState::Connecting);
    }

    #[test]
    fn wiederverbindung_zeigt_die_sperre() {
        assert_eq!(shown("connecting", true, false), DisplayState::ConnectingBlocked);
        assert_eq!(shown("dns lookup", true, false), DisplayState::ConnectingBlocked);
    }

    #[test]
    fn verbunden_mit_servername_auch_mit_routen() {
        assert_eq!(
            evaluate(&service("connected", Some("nl.hideservers.net")), true, false),
            Update::Show(DisplayState::Connected {
                server: Some("nl.hideservers.net".to_owned())
            })
        );
    }

    #[test]
    fn wird_getrennt() {
        assert_eq!(shown("disconnecting", true, false), DisplayState::Disconnecting);
    }

    #[test]
    fn hinweis_codes_aendern_nichts() {
        for code in [
            "configuration get",
            "configuration set",
            "logs dumped",
            "token update",
            "token update done",
            "external ips",
        ] {
            assert_eq!(evaluate(&service(code, None), false, false), Update::Keep, "{code}");
        }
    }

    #[test]
    fn unbekannte_codes_fuehren_zur_neuen_abfrage() {
        assert_eq!(evaluate(&service("irgendwas", None), false, false), Update::Refresh);
    }

    #[test]
    fn verbindungsfehler() {
        assert_eq!(
            evaluate_error(&Error::NotRunning, false),
            DisplayState::ServiceUnreachable
        );
        assert_eq!(
            evaluate_error(&Error::NotRunning, true),
            DisplayState::ServiceUnreachableBlocked
        );
        assert_eq!(
            evaluate_error(&Error::PermissionDenied, true),
            DisplayState::NoPermission
        );
    }

    fn all() -> Vec<DisplayState> {
        vec![
            DisplayState::NotConnected,
            DisplayState::Connecting,
            DisplayState::ConnectingBlocked,
            DisplayState::Connected { server: None },
            DisplayState::Disconnecting,
            DisplayState::Blocked,
            DisplayState::ServiceUnreachable,
            DisplayState::ServiceUnreachableBlocked,
            DisplayState::NoPermission,
            DisplayState::Switching {
                target: "de.hideservers.net".to_owned(),
                back: false,
            },
            DisplayState::Switching {
                target: "nl.hideservers.net".to_owned(),
                back: true,
            },
            DisplayState::Reapplying { back: false },
            DisplayState::Reapplying { back: true },
            DisplayState::ServiceStarting { blocked: false },
            DisplayState::ServiceStarting { blocked: true },
        ]
    }

    #[test]
    fn jeder_zustand_hat_englischen_titel_und_text() {
        for state in all() {
            let message = state.message();
            for key in [message.title, message.text] {
                let english = crate::i18n::text(Language::En, key);
                assert!(!english.trim().is_empty(), "{state:?}");
                assert_ne!(english, key.de(), "{state:?}: {key:?} ist nicht übersetzt");
            }
        }
        // The warning about the block points to the red area in English as well.
        let blocked = crate::i18n::text(Language::En, DisplayState::Blocked.message().text);
        assert!(
            blocked.contains("kill switch") && blocked.contains("red area"),
            "{blocked}"
        );
    }

    #[test]
    fn hinweis_wechselt_mit_der_sprache() {
        let mut monitor = Monitor::new();
        monitor.observe(observed("clean", None, false));
        assert!(monitor.begin_connect(NL).is_some());
        monitor.finish_connect(&ConnectResult::FailedReleased(Error::Timeout));
        let notice = monitor.view().notice.expect("Hinweis").text;
        assert!(notice.de().contains("kein VPN aktiv"));
        assert!(
            notice
                .de()
                .contains("Grund: Der Dienst hat nicht rechtzeitig geantwortet.")
        );
        let english = notice.render(Language::En);
        assert!(english.contains("no VPN is active"), "{english}");
        assert!(
            english.contains("Reason: The service did not respond in time."),
            "{english}"
        );
    }

    #[test]
    fn jeder_zustand_hat_titel_und_text() {
        for state in all() {
            let message = state.message();
            assert!(
                !message.title.de().is_empty() && !message.text.de().is_empty(),
                "{state:?}"
            );
        }
    }

    #[test]
    fn fehlerzustaende_nennen_einen_naechsten_schritt() {
        // "Starting service …" is no failure: it ends by itself.
        for state in all()
            .iter()
            .filter(|state| !state.service_reachable() && !matches!(state, DisplayState::ServiceStarting { .. }))
        {
            let message = state.message();
            assert!(message.command.is_some(), "{state:?}");
        }
    }

    #[test]
    fn dienst_aus_zeigt_den_startbefehl() {
        assert_eq!(DisplayState::ServiceUnreachable.message().command, Some(START_COMMAND));
        assert_eq!(START_COMMAND, "sudo systemctl start celata-hide.me.service");
    }

    /// Commands and notices name the service and the group only under the current name.
    #[test]
    fn befehle_nennen_nur_den_neuen_namen() {
        assert_eq!(RESTART_COMMAND, "sudo systemctl restart celata-hide.me.service");
        assert_eq!(STOP_COMMAND, "sudo systemctl stop celata-hide.me.service");
        assert_eq!(GROUP_COMMAND, "sudo usermod -aG celata \"$USER\"");
        assert_eq!(START_COMMAND, "sudo systemctl start celata-hide.me.service");
        for command in [START_COMMAND, RESTART_COMMAND, STOP_COMMAND, GROUP_COMMAND] {
            assert_eq!(command.matches("celata").count(), 1, "{command}");
        }
        let text = DisplayState::NoPermission.message().text;
        let (en, de) = (
            crate::i18n::text(crate::i18n::Language::En, text),
            crate::i18n::text(crate::i18n::Language::De, text),
        );
        assert!(en.contains("“celata” group"), "{en}");
        assert!(de.contains("Gruppe „celata“"), "{de}");
    }

    /// The unit name is defined once; every command uses it.
    #[test]
    fn befehle_nennen_den_einen_dienstnamen() {
        assert_eq!(SERVICE_UNIT, "celata-hide.me.service");
        for (command, verb) in [
            (START_COMMAND, "start"),
            (RESTART_COMMAND, "restart"),
            (STOP_COMMAND, "stop"),
        ] {
            assert_eq!(command, format!("sudo systemctl {verb} {SERVICE_UNIT}"));
        }
        // Reading the state needs no `sudo`.
        assert_eq!(STATUS_COMMAND, format!("systemctl status {SERVICE_UNIT}"));
    }

    /// A server name from the service is shown without control characters and bounded.
    #[test]
    fn servername_des_dienstes_wird_bereinigt() {
        let odd = format!("nl.hideservers.net\n\u{1b}[31m{}", "x".repeat(1000));
        let Update::Show(DisplayState::Connected { server: Some(server) }) =
            evaluate(&service("connected", Some(&odd)), false, false)
        else {
            panic!("expected connected")
        };
        assert!(server.starts_with("nl.hideservers.net[31mxxx"), "{server}");
        assert_eq!(server.chars().count(), 253);
        // A usual name is unchanged, an empty one counts as unknown.
        assert_eq!(
            shown_server("de.hideservers.net"),
            Some("de.hideservers.net".to_owned())
        );
        assert_eq!(shown_server(" \n "), None);
    }

    fn shown_server(host: &str) -> Option<String> {
        match evaluate(&service("connected", Some(host)), false, false) {
            Update::Show(DisplayState::Connected { server }) => server,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn dienst_aus_mit_sperre_zeigt_den_notausgang() {
        let message = DisplayState::ServiceUnreachableBlocked.message();
        assert_eq!(message.command, Some(STOP_COMMAND));
        assert!(message.warning);
    }

    #[test]
    fn sperren_werden_hervorgehoben() {
        for state in all() {
            let blocked = matches!(
                state,
                DisplayState::Blocked
                    | DisplayState::ConnectingBlocked
                    | DisplayState::ServiceUnreachableBlocked
                    | DisplayState::ServiceStarting { blocked: true }
            );
            assert_eq!(state.message().warning, blocked, "{state:?}");
        }
    }

    fn observed(code: &str, host: Option<&str>, blocked: bool) -> Observation {
        Observation::State {
            state: service(code, host),
            blocked,
        }
    }

    #[test]
    fn monitor_zeigt_zuerst_die_pruefung() {
        let monitor = Monitor::new();
        assert_eq!(monitor.display(), None);
        assert_eq!(monitor.view().message.title.de(), "Zustand wird geprüft …");
    }

    #[test]
    fn monitor_zeigt_servernamen() {
        let mut monitor = Monitor::new();
        let (flow, changed) = monitor.observe(observed("connected", Some("nl.hideservers.net"), false));
        assert_eq!((flow, changed), (Flow::Continue, true));
        assert_eq!(monitor.view().server.as_deref(), Some("nl.hideservers.net"));
        assert_eq!(monitor.view().message.title.de(), "Verbunden");
    }

    #[test]
    fn monitor_hinweis_codes_aendern_nichts() {
        let mut monitor = Monitor::new();
        monitor.observe(observed("clean", None, false));
        assert_eq!(
            monitor.observe(observed("configuration set", None, false)),
            (Flow::Continue, false)
        );
        assert_eq!(monitor.display(), Some(&DisplayState::NotConnected));
    }

    #[test]
    fn monitor_fragt_bei_unbekanntem_code_neu_ab() {
        let mut monitor = Monitor::new();
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.observe(observed("neu", None, false)), (Flow::Refresh, false));
    }

    #[test]
    fn monitor_versionsabweichung() {
        let mut monitor = Monitor::new();
        monitor.observe(Observation::Version(EXPECTED_VERSION.to_owned()));
        assert_eq!(monitor.view().version_warning, None);
        monitor.observe(Observation::Version("0.10.0".to_owned()));
        let warning = monitor.view().version_warning.unwrap().de();
        assert!(warning.contains("0.10.0") && warning.contains(EXPECTED_VERSION));
    }

    #[test]
    fn monitor_dienst_nicht_erreichbar() {
        let mut monitor = Monitor::new();
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        // Celata may start the service: connecting starts it, no command.
        let view = monitor.view();
        assert!(view.start_on_connect);
        assert_eq!(view.message.command, None);
        assert_eq!(view.message.text, Key::StateServiceUnreachableAutoText);
        assert_eq!(view.detail, None);
        // Without a possible start the command as before.
        let mut monitor = Monitor::new();
        monitor.without_start();
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        let view = monitor.view();
        assert!(!view.start_on_connect);
        assert_eq!(view.message.command, Some(START_COMMAND));
        assert_eq!(view.detail, None);

        monitor.observe(Observation::Failed {
            error: Error::Timeout,
            blocked: true,
        });
        let view = monitor.view();
        assert_eq!(monitor.display(), Some(&DisplayState::ServiceUnreachableBlocked));
        assert!(view.detail.unwrap().de().contains("nicht rechtzeitig"));
    }

    #[test]
    fn monitor_keine_berechtigung() {
        let mut monitor = Monitor::new();
        monitor.observe(Observation::Failed {
            error: Error::PermissionDenied,
            blocked: true,
        });
        assert_eq!(monitor.display(), Some(&DisplayState::NoPermission));
        assert_eq!(monitor.view().message.command, Some(GROUP_COMMAND));
    }

    #[test]
    fn monitor_beschaeftigt_behaelt_bekannten_zustand() {
        let mut monitor = Monitor::new();
        monitor.observe(observed("connected", Some("nl.hideservers.net"), false));
        assert_eq!(
            monitor.observe(Observation::Busy { blocked: false }),
            (Flow::Continue, false)
        );
    }

    #[test]
    fn monitor_beschaeftigt_beim_start_heisst_wird_verbunden() {
        let mut monitor = Monitor::new();
        monitor.observe(Observation::Busy { blocked: false });
        assert_eq!(monitor.display(), Some(&DisplayState::Connecting));

        let mut monitor = Monitor::new();
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        monitor.observe(Observation::Busy { blocked: true });
        assert_eq!(monitor.display(), Some(&DisplayState::ConnectingBlocked));
    }

    #[test]
    fn monitor_dienst_wieder_da() {
        let mut monitor = Monitor::new();
        monitor.observe(Observation::Failed {
            error: Error::Timeout,
            blocked: false,
        });
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.display(), Some(&DisplayState::NotConnected));
        assert_eq!(monitor.view().detail, None);
    }

    // --- Start of the service (feature 015) ---

    fn failed(error: Error, blocked: bool) -> Observation {
        Observation::Failed { error, blocked }
    }

    fn not_running(blocked: bool) -> Observation {
        failed(Error::NotRunning, blocked)
    }

    /// Unreachable service, nothing started yet.
    fn unreachable(blocked: bool) -> Monitor {
        let mut monitor = Monitor::new();
        monitor.observe(not_running(blocked));
        monitor
    }

    /// A start at program start that systemd accepted.
    fn started_at_program_start() -> Monitor {
        let mut monitor = Monitor::new();
        assert!(monitor.begin_startup_check());
        assert!(monitor.startup_decided(Before::Start, GroupCheck::Member));
        monitor.start_answered(Ok(()));
        monitor
    }

    #[test]
    fn dienst_wird_gestartet_ist_ein_eigener_zustand() {
        for blocked in [false, true] {
            let state = DisplayState::ServiceStarting { blocked };
            assert!(!state.service_reachable());
            let message = state.message();
            assert_eq!(message.command, None);
            assert_eq!(message.warning, blocked);
            let (title, text) = if blocked {
                (
                    Key::StateServiceStartingBlockedTitle,
                    Key::StateServiceStartingBlockedText,
                )
            } else {
                (Key::StateServiceStartingTitle, Key::StateServiceStartingText)
            };
            assert_eq!((message.title, message.text), (title, text));
        }
        assert_eq!(
            DisplayState::ServiceStarting { blocked: false }.message().title.de(),
            "Dienst wird gestartet …"
        );
        // Closing as for "Service unavailable", with the block as for "…, internet blocked".
        assert_eq!(
            close_decision(Some(&DisplayState::ServiceStarting { blocked: false })),
            CloseDecision::Close
        );
        assert_eq!(
            close_decision(Some(&DisplayState::ServiceStarting { blocked: true })),
            close_decision(Some(&DisplayState::ServiceUnreachableBlocked))
        );
        // Nothing to connect to while it starts.
        let mut monitor = unreachable(false);
        assert!(monitor.request_start(None));
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::ServiceStarting { blocked: false })
        );
        let view = monitor.view();
        assert!(!view.can_connect && !view.start_on_connect);
        assert_eq!(view.start_button, StartButton::Hidden);
    }

    #[test]
    fn beim_programmstart_zeigen_fehler_des_sockets_die_pruefung() {
        let mut monitor = Monitor::new();
        assert!(monitor.begin_startup_check());
        for error in [Error::NotRunning, Error::PermissionDenied] {
            monitor.observe(failed(error, false));
            assert_eq!(monitor.display(), None);
            assert_eq!(monitor.view().message.title, Key::StateCheckingTitle);
        }
        // After the decision to start: "Starting service …", with the block from the routes.
        assert!(monitor.startup_decided(Before::Start, GroupCheck::Member));
        monitor.observe(not_running(false));
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::ServiceStarting { blocked: false })
        );
        monitor.observe(failed(Error::PermissionDenied, true));
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::ServiceStarting { blocked: true })
        );
        // Waiting for a start of someone else looks the same, without `StartUnit`.
        let mut waiting = Monitor::new();
        assert!(waiting.begin_startup_check());
        assert!(!waiting.startup_decided(Before::Wait, GroupCheck::Member));
        waiting.observe(failed(Error::PermissionDenied, false));
        assert_eq!(
            waiting.display(),
            Some(&DisplayState::ServiceStarting { blocked: false })
        );
    }

    #[test]
    fn erst_die_aktive_unit_macht_keine_berechtigung_wieder_moeglich() {
        let mut monitor = started_at_program_start();
        assert_eq!(monitor.start.permit, Permit::Allowed);
        // The socket belongs to root for a moment: still "Starting service …".
        monitor.observe(failed(Error::PermissionDenied, false));
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::ServiceStarting { blocked: false })
        );
        monitor.start_progress(Progress::Ready);
        monitor.observe(not_running(false));
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::ServiceStarting { blocked: false })
        );
        monitor.observe(failed(Error::PermissionDenied, false));
        assert_eq!(monitor.display(), Some(&DisplayState::NoPermission));
        assert!(monitor.take_reveal());
        assert_eq!(monitor.start_since(), None);
    }

    #[test]
    fn erste_antwort_beendet_den_start_ohne_aktion() {
        let mut monitor = started_at_program_start();
        monitor.observe(not_running(false));
        assert!(monitor.start_since().is_some());
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.display(), Some(&DisplayState::NotConnected));
        assert_eq!(monitor.start_since(), None);
        assert_eq!(monitor.start.failure, None);
        // No connecting by itself, and a hidden window stays hidden.
        assert_eq!(monitor.take_connect_after_start(), None);
        assert!(!monitor.take_reveal());
        assert!(monitor.action.is_none());
        // Only one check per run.
        assert!(!monitor.begin_startup_check());
    }

    #[test]
    fn laufender_dienst_wird_nicht_gestartet() {
        let mut monitor = Monitor::new();
        assert!(monitor.begin_startup_check());
        assert!(!monitor.begin_startup_check(), "a second check does nothing");
        assert!(!monitor.startup_decided(Before::Running, GroupCheck::Member));
        assert_eq!(monitor.start_since(), None);
        // The socket decides as before.
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.display(), Some(&DisplayState::NotConnected));
        // A decision after an answer of the service changes nothing.
        let mut answered = Monitor::new();
        assert!(answered.begin_startup_check());
        answered.observe(observed("clean", None, false));
        assert!(!answered.startup_decided(Before::Start, GroupCheck::Member));
        assert_eq!(answered.start_since(), None);
    }

    #[test]
    fn verschwundener_dienst_wird_nur_auf_wunsch_gestartet() {
        let mut monitor = started_at_program_start();
        monitor.observe(observed("clean", None, false));
        for blocked in [false, true] {
            for _ in 0..120 {
                monitor.observe(not_running(blocked));
            }
            let expected = if blocked {
                DisplayState::ServiceUnreachableBlocked
            } else {
                DisplayState::ServiceUnreachable
            };
            assert_eq!(monitor.display(), Some(&expected));
            assert_eq!(monitor.start_since(), None, "no start by itself");
            let view = monitor.view();
            assert!(view.start_on_connect);
            assert!(!view.can_connect);
        }
        let view = unreachable(false).view();
        assert_eq!(view.message.title, Key::StateServiceUnreachableTitle);
        assert_eq!(view.message.text, Key::StateServiceUnreachableAutoText);
        assert_eq!(view.message.command, None);
    }

    #[test]
    fn starten_beim_verbinden_je_erlaubnis_und_grund() {
        // Unknown and allowed permit: connecting starts the service.
        assert!(unreachable(false).view().start_on_connect);
        assert!(unreachable(true).view().start_on_connect);
        let mut allowed = started_at_program_start();
        allowed.observe(observed("clean", None, false));
        allowed.observe(not_running(false));
        assert!(allowed.view().start_on_connect);
        // Reachable service, no permission, a running start: no.
        assert!(!monitor_in("clean", false).view().start_on_connect);
        let mut no_permission = Monitor::new();
        no_permission.observe(failed(Error::PermissionDenied, false));
        assert!(!no_permission.view().start_on_connect);
        let mut starting = unreachable(false);
        assert!(starting.request_start(None));
        assert!(!starting.view().start_on_connect);
        // A faulty service is not started.
        let mut faulty = Monitor::new();
        faulty.observe(failed(Error::Timeout, false));
        assert!(!faulty.view().start_on_connect);
        // Reasons.
        for (failure, expected) in [
            (StartFailure::NeedsPassword, false),
            (StartFailure::NotInstalled, false),
            (StartFailure::NoSystemBus, false),
            (StartFailure::Failed, true),
            (StartFailure::NoAnswer, true),
        ] {
            let mut monitor = unreachable(false);
            assert!(monitor.request_start(None));
            assert!(monitor.startup_decided(Before::Start, GroupCheck::Member));
            match failure {
                StartFailure::Failed | StartFailure::NoAnswer => {
                    monitor.start_answered(Ok(()));
                    monitor.start_progress(if failure == StartFailure::Failed {
                        Progress::Failed
                    } else {
                        Progress::TimedOut
                    });
                }
                other => monitor.start_answered(Err(other)),
            }
            monitor.observe(not_running(false));
            assert_eq!(monitor.view().start_on_connect, expected, "{failure:?}");
        }
    }

    #[test]
    fn ziel_des_verbindungswunsches_genau_einmal() {
        let mut monitor = unreachable(false);
        assert!(!monitor_in("clean", false).request_start(Some(NL.into())));
        assert!(monitor.request_start(Some(NL.into())));
        assert!(
            !monitor.request_start(Some("de.hideservers.net".into())),
            "only one start"
        );
        assert!(monitor.startup_decided(Before::Start, GroupCheck::Member));
        monitor.start_answered(Ok(()));
        monitor.observe(not_running(false));
        assert_eq!(monitor.take_connect_after_start(), None, "not before the answer");
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.take_connect_after_start(), Some(NL.to_owned()));
        assert_eq!(monitor.take_connect_after_start(), None);
        assert!(monitor.view().can_connect);
        // A failed start discards the target.
        let mut failed_start = unreachable(false);
        assert!(failed_start.request_start(Some(NL.into())));
        assert!(failed_start.startup_decided(Before::Start, GroupCheck::Member));
        failed_start.start_answered(Err(StartFailure::NeedsPassword));
        failed_start.observe(observed("clean", None, false));
        assert_eq!(failed_start.take_connect_after_start(), None);
        // As does a unit that is not set up.
        let mut missing = unreachable(false);
        assert!(missing.request_start(Some(NL.into())));
        assert!(!missing.startup_decided(Before::NotInstalled, GroupCheck::Member));
        missing.observe(observed("clean", None, false));
        assert_eq!(missing.take_connect_after_start(), None);
    }

    /// Unreachable display after a start that ended with `failure`.
    fn after_failure(failure: StartFailure, blocked: bool) -> Monitor {
        let mut monitor = unreachable(blocked);
        assert!(monitor.request_start(None));
        match failure {
            StartFailure::NotInstalled => {
                monitor.startup_decided(Before::NotInstalled, GroupCheck::Member);
            }
            StartFailure::NoSystemBus => {
                monitor.startup_decided(Before::NoSystemBus, GroupCheck::Member);
            }
            StartFailure::NeedsPassword => {
                monitor.startup_decided(Before::Start, GroupCheck::Member);
                monitor.start_answered(Err(StartFailure::NeedsPassword));
            }
            StartFailure::Failed => {
                monitor.startup_decided(Before::Start, GroupCheck::Member);
                monitor.start_answered(Ok(()));
                monitor.start_progress(Progress::Failed);
            }
            StartFailure::NoAnswer => {
                monitor.startup_decided(Before::Start, GroupCheck::Member);
                monitor.start_answered(Ok(()));
                monitor.start_progress(Progress::TimedOut);
            }
        }
        monitor.observe(not_running(blocked));
        monitor
    }

    #[test]
    fn jeder_grund_nennt_den_naechsten_schritt() {
        let cases = [
            (
                StartFailure::NeedsPassword,
                Key::StartNeedsPasswordTitle,
                Key::StartNeedsPasswordText,
                None,
                (StartButton::Ready, true, true),
            ),
            (
                StartFailure::NotInstalled,
                Key::StartNotInstalledTitle,
                Key::StartNotInstalledText,
                None,
                (StartButton::Hidden, false, true),
            ),
            (
                StartFailure::Failed,
                Key::StartFailedTitle,
                Key::StartFailedText,
                Some(STATUS_COMMAND),
                (StartButton::Hidden, false, false),
            ),
            (
                StartFailure::NoAnswer,
                Key::StateServiceUnreachableTitle,
                Key::StateServiceUnreachableText,
                Some(START_COMMAND),
                (StartButton::Hidden, false, false),
            ),
            (
                StartFailure::NoSystemBus,
                Key::StateServiceUnreachableTitle,
                Key::StateServiceUnreachableText,
                Some(START_COMMAND),
                (StartButton::Hidden, false, false),
            ),
        ];
        for (failure, title, text, command, (button, fix_rule, guide_link)) in cases {
            let mut monitor = after_failure(failure, false);
            assert_eq!(monitor.display(), Some(&DisplayState::ServiceUnreachable));
            assert!(monitor.take_reveal(), "{failure:?}: window comes back");
            assert!(!monitor.take_reveal(), "{failure:?}: only once");
            let view = monitor.view();
            assert_eq!((view.message.title, view.message.text), (title, text), "{failure:?}");
            assert_eq!(view.message.command, command, "{failure:?}");
            assert_eq!(
                (view.start_button, view.fix_rule, view.guide_link),
                (button, fix_rule, guide_link),
                "{failure:?}"
            );
            // Never a start by itself after a reason.
            for _ in 0..30 {
                monitor.observe(not_running(false));
            }
            assert_eq!(monitor.start_since(), None, "{failure:?}");
            // With the block the message stays; button, section and link come in addition.
            let blocked = after_failure(failure, true).view();
            assert_eq!(
                blocked.message.title,
                Key::StateServiceUnreachableBlockedTitle,
                "{failure:?}"
            );
            assert_eq!(blocked.message.command, Some(STOP_COMMAND), "{failure:?}");
            assert_eq!(
                (blocked.start_button, blocked.fix_rule, blocked.guide_link),
                (button, fix_rule, guide_link),
                "{failure:?}"
            );
        }
        // A faulty service keeps its message.
        let mut faulty = Monitor::new();
        faulty.observe(failed(Error::Timeout, false));
        assert_eq!(faulty.view().message.title, Key::StateServiceFaultyTitle);
        // The first answer removes the reason.
        let mut monitor = after_failure(StartFailure::Failed, false);
        monitor.observe(observed("clean", None, false));
        monitor.observe(not_running(false));
        assert_eq!(monitor.view().message.text, Key::StateServiceUnreachableAutoText);
    }

    #[test]
    fn ohne_gruppe_keine_berechtigung_ohne_startversuch() {
        let mut monitor = Monitor::new();
        assert!(monitor.begin_startup_check());
        assert!(!monitor.startup_decided(Before::NoPermission, GroupCheck::NotMember));
        assert_eq!(monitor.display(), Some(&DisplayState::NoPermission));
        assert!(monitor.take_reveal());
        monitor.observe(not_running(false));
        assert_eq!(monitor.display(), Some(&DisplayState::NoPermission));
        let view = monitor.view();
        assert_eq!(view.message.command, Some(GROUP_COMMAND));
        assert!(!view.start_on_connect);
        assert_eq!(monitor.start_since(), None);
    }

    #[test]
    fn knopf_dienst_starten() {
        // Only with the reason "needs a password".
        for failure in [StartFailure::NotInstalled, StartFailure::Failed, StartFailure::NoAnswer] {
            assert!(!after_failure(failure, false).begin_interactive_start(), "{failure:?}");
        }
        assert!(!unreachable(false).begin_interactive_start());
        let mut monitor = after_failure(StartFailure::NeedsPassword, false);
        assert!(monitor.begin_interactive_start());
        assert_eq!(monitor.view().start_button, StartButton::Busy);
        assert!(monitor.view().fix_rule);
        assert!(!monitor.begin_interactive_start(), "one prompt at a time");
        // Cancelled or wrong password: nothing changes, no message.
        let count = monitor.notice_count();
        monitor.interactive_answered(Interactive::Dismissed);
        assert_eq!(monitor.view().start_button, StartButton::Ready);
        assert_eq!(monitor.view().notice, None);
        assert_eq!(monitor.notice_count(), count);
        // No agent for the prompt: one message with the command.
        assert!(monitor.begin_interactive_start());
        monitor.interactive_answered(Interactive::NoPrompt);
        let view = monitor.view();
        assert_eq!(view.start_button, StartButton::Ready);
        assert_eq!(
            view.notice.as_ref().map(|notice| notice.command),
            Some(Some(START_COMMAND))
        );
        assert_eq!(
            view.notice.map(|notice| notice.text),
            Some(Phrase::key(Key::StartNoPromptNotice))
        );
        assert_eq!(monitor.notice_count(), count + 1);
        // Another reason from the prompt.
        assert!(monitor.begin_interactive_start());
        monitor.interactive_answered(Interactive::Failed(StartFailure::NotInstalled));
        assert_eq!(monitor.view().message.title, Key::StartNotInstalledTitle);
        // Started with the password: "Starting service …", then "Not connected".
        let mut monitor = after_failure(StartFailure::NeedsPassword, false);
        assert!(monitor.begin_interactive_start());
        monitor.interactive_answered(Interactive::Started);
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::ServiceStarting { blocked: false })
        );
        assert!(monitor.start_since().is_some());
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.display(), Some(&DisplayState::NotConnected));
        // A start with the password does not change the permit: if the service goes again, the button comes back.
        assert_eq!(monitor.start.permit, Permit::NeedsPassword);
        monitor.observe(not_running(false));
        let view = monitor.view();
        assert_eq!(view.message.title, Key::StartNeedsPasswordTitle);
        assert_eq!(view.start_button, StartButton::Ready);
        assert!(view.fix_rule && view.guide_link);
        assert!(!view.start_on_connect);
        assert!(monitor.begin_interactive_start());
    }

    #[test]
    fn fortschritt_gilt_nur_fuer_den_verfolgten_start() {
        // A start ends with the first answer of the service, a new one begins at once (the service vanished again).
        let mut monitor = started_at_program_start();
        let old = monitor.start_since().expect("start runs");
        monitor.observe(observed("clean", None, false));
        monitor.observe(not_running(false));
        std::thread::sleep(std::time::Duration::from_millis(2));
        assert!(monitor.request_start(None));
        assert!(monitor.startup_decided(Before::Start, GroupCheck::Member));
        monitor.start_answered(Ok(()));
        let new = monitor.start_since().expect("new start runs");
        assert_ne!(old, new);
        // The thread of the old start reports late, with its own times: no effect on the new start.
        for progress in [Progress::TimedOut, Progress::Failed, Progress::Ready] {
            assert!(!monitor.start_progress_for(old, progress), "{progress:?}");
        }
        assert_eq!(monitor.start_since(), Some(new));
        assert_eq!(monitor.start.failure, None);
        assert!(!monitor.take_reveal());
        // The thread of the new start goes on while it runs and learns when it has ended.
        assert!(monitor.start_progress_for(new, Progress::Waiting));
        assert!(monitor.start_progress_for(new, Progress::Ready));
        assert!(!monitor.start_progress_for(new, Progress::TimedOut));
        assert_eq!(monitor.start.failure, Some(StartFailure::NoAnswer));
        assert!(!monitor.start_progress_for(new, Progress::Waiting));
    }

    #[test]
    fn nur_eigener_start_meldet_ein_scheitern() {
        // A start of someone else that ended: no reason, the next wish decides anew.
        let mut monitor = Monitor::new();
        assert!(monitor.begin_startup_check());
        assert!(!monitor.startup_decided(Before::Wait, GroupCheck::Member));
        monitor.start_progress(Progress::Failed);
        assert_eq!(monitor.start.failure, None);
        assert!(!monitor.take_reveal());
        monitor.observe(not_running(false));
        assert!(monitor.view().start_on_connect);
    }

    // --- Connecting ---

    fn monitor_in(code: &str, blocked: bool) -> Monitor {
        let mut monitor = Monitor::new();
        monitor.observe(observed(code, None, blocked));
        monitor
    }

    #[test]
    fn verbinden_nur_aus_frei_oder_gesperrt() {
        assert!(monitor_in("clean", false).view().can_connect);
        assert!(monitor_in("routed", true).view().can_connect);
        assert!(!monitor_in("connected", false).view().can_connect);
        assert!(!monitor_in("connecting", false).view().can_connect);
        assert!(!monitor_in("disconnecting", false).view().can_connect);
        assert!(!Monitor::new().view().can_connect);
        let mut unreachable = Monitor::new();
        unreachable.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        assert!(!unreachable.view().can_connect);
    }

    #[test]
    fn ausgangszustand_wird_gemerkt() {
        let mut free = monitor_in("clean", false);
        assert_eq!(
            free.begin_connect("nl.hideservers.net"),
            Some(Start::Connect { was_free: true })
        );
        assert_eq!(free.display(), Some(&DisplayState::Connecting));

        let mut blocked = monitor_in("routed", true);
        assert_eq!(
            blocked.begin_connect("nl.hideservers.net"),
            Some(Start::Connect { was_free: false })
        );
        assert_eq!(blocked.display(), Some(&DisplayState::ConnectingBlocked));
    }

    #[test]
    fn doppeltes_ausloesen_startet_keinen_zweiten_aufbau() {
        let mut monitor = monitor_in("clean", false);
        assert_eq!(
            monitor.begin_connect("nl.hideservers.net"),
            Some(Start::Connect { was_free: true })
        );
        assert_eq!(monitor.begin_connect("nl.hideservers.net"), None);
        // An intermediate state of the service does not release "Connect" either.
        monitor.observe(observed("routed", None, true));
        assert_eq!(monitor.display(), Some(&DisplayState::Connecting));
        assert_eq!(monitor.begin_connect("nl.hideservers.net"), None);
    }

    #[test]
    fn eigener_aufbau_mit_sperr_routen_zeigt_keine_sperre() {
        let mut monitor = monitor_in("clean", false);
        monitor.begin_connect("nl.hideservers.net");
        monitor.observe(observed("connecting", None, true));
        assert_eq!(monitor.display(), Some(&DisplayState::Connecting));
        monitor.observe(observed("connected", Some("nl.hideservers.net"), true));
        assert!(matches!(monitor.display(), Some(DisplayState::Connected { .. })));
    }

    #[test]
    fn nach_dem_aufbau_gilt_wieder_der_dienstzustand() {
        let mut monitor = monitor_in("clean", false);
        monitor.begin_connect("nl.hideservers.net");
        monitor.finish_connect(&ConnectResult::FailedReleased(Error::Timeout));
        // Until `/state` has been queried again, the display stays as it is.
        assert_eq!(monitor.display(), Some(&DisplayState::Connecting));
        monitor.observe(observed("clean", None, false));
        let view = monitor.view();
        assert_eq!(monitor.display(), Some(&DisplayState::NotConnected));
        assert!(view.can_connect && !view.connecting);
        assert!(view.notice.unwrap().text.de().contains("kein VPN aktiv"));
    }

    #[test]
    fn hinweise_nach_fehlschlag() {
        let notice = |result: ConnectResult| result.notice().unwrap();
        assert!(
            notice(ConnectResult::FailedReleased(Error::Timeout))
                .text
                .de()
                .contains("kein VPN aktiv")
        );
        let blocked = notice(ConnectResult::FailedBlocked(Error::Timeout));
        assert!(blocked.text.de().contains("Sperre bleibt"));
        assert_eq!(blocked.command, None);
        assert_eq!(
            notice(ConnectResult::ReleaseFailed(Error::Timeout)).command,
            Some(STOP_COMMAND)
        );
        assert!(
            notice(ConnectResult::NotStarted(Error::Busy))
                .text
                .de()
                .contains("noch einmal")
        );
        assert_eq!(ConnectResult::Connected.notice(), None);
    }

    #[test]
    fn notausgang_aus_dem_hinweis_wird_angezeigt() {
        let mut monitor = monitor_in("clean", false);
        monitor.begin_connect("nl.hideservers.net");
        monitor.finish_connect(&ConnectResult::ReleaseFailed(Error::Timeout));
        monitor.observe(observed("routed", None, true));
        assert_eq!(monitor.view().message.command, Some(STOP_COMMAND));
    }

    #[test]
    fn erfolg_loescht_alten_hinweis() {
        let mut monitor = monitor_in("clean", false);
        monitor.begin_connect("nl.hideservers.net");
        monitor.finish_connect(&ConnectResult::FailedReleased(Error::Timeout));
        monitor.observe(observed("clean", None, false));
        monitor.begin_connect("nl.hideservers.net");
        assert_eq!(monitor.view().notice, None);
        monitor.finish_connect(&ConnectResult::Connected);
        monitor.observe(observed("connected", Some("nl.hideservers.net"), false));
        assert_eq!(monitor.view().notice, None);
    }

    // --- Disconnecting and closing ---

    #[test]
    fn trennen_nur_bei_verbindung() {
        assert!(monitor_in("connected", false).view().can_disconnect);
        for (code, blocked) in [
            ("clean", false),
            ("routed", true),
            ("connecting", false),
            ("disconnecting", false),
        ] {
            assert!(!monitor_in(code, blocked).view().can_disconnect, "{code}");
        }
    }

    #[test]
    fn trennen_zeigt_wird_getrennt_und_danach_nicht_verbunden() {
        let mut monitor = monitor_in("connected", false);
        assert_eq!(monitor.begin_disconnect(false), DisconnectStart::Now);
        assert_eq!(monitor.display(), Some(&DisplayState::Disconnecting));
        assert_eq!(
            monitor.begin_disconnect(false),
            DisconnectStart::No,
            "kein zweites Trennen"
        );
        assert!(!monitor.view().can_connect);
        assert!(!monitor.finish_disconnect(&Ok(())));
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.display(), Some(&DisplayState::NotConnected));
        assert!(monitor.view().can_connect);
    }

    #[test]
    fn gescheitertes_trennen_zeigt_den_notausgang() {
        let mut monitor = monitor_in("connected", false);
        monitor.begin_disconnect(false);
        assert!(!monitor.finish_disconnect(&Err(Error::Busy)));
        let view = monitor.view();
        assert_eq!(view.message.command, Some(STOP_COMMAND));
        assert!(view.notice.unwrap().text.de().contains("nicht trennen"));
    }

    fn asks(code: &str, blocked: bool) -> CloseDialog {
        match monitor_in(code, blocked).close_decision() {
            CloseDecision::Ask(dialog) => dialog,
            CloseDecision::Close => panic!("{code}: keine Nachfrage"),
        }
    }

    #[test]
    fn nachfrage_bei_verbunden_und_wird_verbunden() {
        for (code, blocked) in [("connected", false), ("connecting", false), ("dns lookup", false)] {
            let dialog = asks(code, blocked);
            assert_eq!(dialog.primary, Some(CloseAction::Disconnect), "{code}");
            assert_eq!(dialog.keep_label.de(), "Verbunden lassen und schließen");
        }
    }

    #[test]
    fn keine_nachfrage_bei_nicht_verbunden() {
        assert_eq!(monitor_in("clean", false).close_decision(), CloseDecision::Close);
        assert_eq!(Monitor::new().close_decision(), CloseDecision::Close);
        let mut unreachable = Monitor::new();
        unreachable.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        assert_eq!(unreachable.close_decision(), CloseDecision::Close);
    }

    #[test]
    fn hinweis_bei_gesperrtem_internet() {
        for (code, blocked) in [("routed", true), ("connecting", true)] {
            let dialog = asks(code, blocked);
            assert!(dialog.text.de().contains("gesperrt"), "{code}");
            assert_eq!(dialog.primary, Some(CloseAction::Unblock), "{code}");
        }
        let mut unreachable = Monitor::new();
        unreachable.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: true,
        });
        let CloseDecision::Ask(dialog) = unreachable.close_decision() else {
            panic!()
        };
        assert_eq!(dialog.primary, None);
        assert_eq!(dialog.command, Some(STOP_COMMAND));
    }

    #[test]
    fn trennen_und_schliessen_schliesst_nach_erfolg() {
        let mut monitor = monitor_in("connected", false);
        assert_eq!(monitor.begin_disconnect(true), DisconnectStart::Now);
        assert!(monitor.finish_disconnect(&Ok(())));
    }

    #[test]
    fn trennen_und_schliessen_scheitert_fenster_bleibt_offen() {
        let mut monitor = monitor_in("connected", false);
        monitor.begin_disconnect(true);
        assert!(!monitor.finish_disconnect(&Err(Error::NotRunning)));
        let view = monitor.view();
        assert_eq!(view.message.command, Some(STOP_COMMAND));
        assert!(view.notice.unwrap().text.de().contains("bleibt Celata offen"));
    }

    #[test]
    fn trennen_und_schliessen_waehrend_des_aufbaus() {
        let mut monitor = monitor_in("clean", false);
        monitor.begin_connect("nl.hideservers.net");
        assert_eq!(monitor.begin_disconnect(true), DisconnectStart::Now);
        // The later end of the connection attempt does not overwrite the disconnect.
        monitor.finish_connect(&ConnectResult::FailedReleased(Error::Timeout));
        assert_eq!(monitor.view().notice, None);
        assert!(monitor.finish_disconnect(&Ok(())));
    }

    #[test]
    fn trennen_und_schliessen_ohne_erreichbaren_dienst_geht_nicht() {
        let mut monitor = Monitor::new();
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: true,
        });
        assert_eq!(monitor.begin_disconnect(true), DisconnectStart::No);
        assert_eq!(monitor_in("clean", false).begin_disconnect(true), DisconnectStart::No);
    }

    // --- The question on closing ---

    #[test]
    fn rueckfrage_je_zustand() {
        use DisplayState as D;
        let server = Some("nl.hideservers.net".to_owned());
        let connected = (
            Key::CloseConnectedText,
            Some(CloseAction::Disconnect),
            Key::CloseKeepConnected,
            None,
        );
        let busy = (
            Key::CloseBusyText,
            Some(CloseAction::Disconnect),
            Key::CloseKeepConnected,
            None,
        );
        let blocked = (
            Key::CloseBlockedText,
            Some(CloseAction::Unblock),
            Key::CloseKeepBlocked,
            None,
        );
        let offline = (Key::CloseOfflineBlockedText, None, Key::CloseAnyway, Some(STOP_COMMAND));
        let asking = [
            (D::Connected { server: server.clone() }, connected),
            (D::Connected { server: None }, connected),
            (D::Connecting, busy),
            (D::Disconnecting, busy),
            (
                D::Switching {
                    target: "de.hideservers.net".to_owned(),
                    back: false,
                },
                busy,
            ),
            (D::Reapplying { back: false }, busy),
            (D::Blocked, blocked),
            (D::ConnectingBlocked, blocked),
            (D::ServiceUnreachableBlocked, offline),
            (D::ServiceStarting { blocked: true }, offline),
        ];
        for (display, (text, primary, keep_label, command)) in asking {
            assert_eq!(
                close_decision(Some(&display)),
                CloseDecision::Ask(CloseDialog {
                    text,
                    primary,
                    keep_label,
                    command
                }),
                "{display:?}"
            );
        }
        for display in [
            D::NotConnected,
            D::ServiceUnreachable,
            D::NoPermission,
            D::ServiceStarting { blocked: false },
        ] {
            assert_eq!(close_decision(Some(&display)), CloseDecision::Close, "{display:?}");
        }
        assert_eq!(close_decision(None), CloseDecision::Close);
    }

    #[test]
    fn aufheben_und_schliessen_nur_einmal() {
        let mut monitor = monitor_in("routed", true);
        assert!(monitor.begin_close_unblock());
        assert_eq!(monitor.display(), Some(&DisplayState::Disconnecting));
        assert!(!monitor.begin_close_unblock(), "kein zweites Aufheben");
    }

    #[test]
    fn aufheben_und_schliessen_endet_nach_erfolg() {
        let mut monitor = monitor_in("routed", true);
        monitor.begin_close_unblock();
        assert_eq!(monitor.finish_unblock(&Ok(())), UnblockEnd::Close);
    }

    #[test]
    fn aufheben_und_schliessen_scheitert_celata_laeuft_weiter() {
        let mut monitor = monitor_in("routed", true);
        monitor.begin_close_unblock();
        let before = monitor.notice_count();
        assert_eq!(monitor.finish_unblock(&Err(Error::Busy)), UnblockEnd::ShowWindow);
        assert!(monitor.notice_count() > before);
        monitor.observe(observed("routed", None, true));
        assert_eq!(monitor.display(), Some(&DisplayState::Blocked));
        let notice = monitor.view().notice.unwrap();
        assert_eq!(notice.command, Some(STOP_COMMAND));
        assert!(notice.text.de().contains("nicht aufheben"));
    }

    #[test]
    fn aufheben_und_schliessen_waehrend_eigenem_aufbau_aus_der_sperre() {
        let mut monitor = monitor_in("routed", true);
        monitor.begin_connect("nl.hideservers.net");
        assert!(monitor.begin_close_unblock());
        // The later end of the connection attempt overwrites nothing.
        monitor.finish_connect(&ConnectResult::FailedBlocked(Error::Timeout));
        assert_eq!(monitor.view().notice, None);
        assert_eq!(monitor.finish_unblock(&Ok(())), UnblockEnd::Close);
    }

    #[test]
    fn aufheben_und_schliessen_nach_geaendertem_zustand_tut_nichts() {
        let unreachable = || {
            let mut monitor = monitor_in("routed", true);
            monitor.observe(Observation::Failed {
                error: Error::NotRunning,
                blocked: true,
            });
            monitor
        };
        for mut monitor in [
            monitor_in("connected", false),
            monitor_in("clean", false),
            unreachable(),
        ] {
            let before = monitor.view();
            assert!(!monitor.begin_close_unblock());
            assert_eq!(monitor.view(), before);
            assert_eq!(monitor.finish_unblock(&Ok(())), UnblockEnd::Nothing);
        }
    }

    #[test]
    fn aufheben_und_schliessen_schliesst_die_offene_warnung() {
        let mut monitor = monitor_in("routed", true);
        monitor.ask_unblock();
        assert!(monitor.begin_close_unblock());
        assert!(!monitor.view().unblock_asked);
        assert!(!monitor.confirm_unblock(), "kein zweites /destroy");
    }

    #[test]
    fn gewoehnliches_aufheben_beendet_celata_nicht() {
        for result in [Ok(()), Err(Error::Busy)] {
            let mut monitor = monitor_in("routed", true);
            monitor.ask_unblock();
            monitor.confirm_unblock();
            assert_eq!(monitor.finish_unblock(&result), UnblockEnd::Nothing);
        }
    }

    #[test]
    fn trennen_und_schliessen_bei_sperre_geht_nicht() {
        for (code, blocked) in [("routed", true), ("connecting", true)] {
            let mut monitor = monitor_in(code, blocked);
            let before = monitor.view();
            assert_eq!(monitor.begin_disconnect(true), DisconnectStart::No, "{code}");
            assert_eq!(monitor.view(), before, "{code}");
        }
    }

    #[test]
    fn trennen_und_schliessen_ersetzt_ein_laufendes_aufheben() {
        let mut monitor = monitor_in("routed", true);
        monitor.begin_close_unblock();
        // Closing again while lifting runs asks as while disconnecting.
        assert_eq!(monitor.begin_disconnect(true), DisconnectStart::Now);
        assert_eq!(monitor.finish_unblock(&Ok(())), UnblockEnd::Nothing);
        assert!(monitor.finish_disconnect(&Ok(())));
    }

    // --- Unblocking the internet ---

    #[test]
    fn sperre_aufheben_wird_bei_sperre_angeboten() {
        assert!(monitor_in("routed", true).view().can_unblock);
        assert!(monitor_in("dpd timeout", true).view().can_unblock);
        // Automatic reconnection: the block is shown clearly and can be lifted.
        let reconnect = monitor_in("connecting", true);
        assert!(reconnect.view().can_unblock && reconnect.view().message.warning);
        for (code, blocked) in [("clean", false), ("connected", true), ("connecting", false)] {
            assert!(!monitor_in(code, blocked).view().can_unblock, "{code}");
        }
    }

    #[test]
    fn ohne_dienst_bleibt_nur_der_notausgang() {
        let mut monitor = Monitor::new();
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: true,
        });
        assert!(!monitor.view().can_unblock);
        assert!(!monitor.ask_unblock());
        assert_eq!(monitor.view().message.command, Some(STOP_COMMAND));
    }

    #[test]
    fn aufheben_nur_nach_bestaetigung() {
        let mut monitor = monitor_in("routed", true);
        assert!(!monitor.confirm_unblock(), "ohne Nachfrage kein /destroy");
        assert!(monitor.ask_unblock());
        assert!(monitor.view().unblock_asked);
        assert!(monitor.confirm_unblock());
        assert_eq!(monitor.display(), Some(&DisplayState::Disconnecting));
        assert!(!monitor.view().can_unblock, "kein zweites Aufheben");
    }

    #[test]
    fn abbrechen_laesst_die_sperre_bestehen() {
        let mut monitor = monitor_in("routed", true);
        monitor.ask_unblock();
        monitor.cancel_unblock();
        assert!(!monitor.view().unblock_asked);
        assert!(!monitor.confirm_unblock());
        assert_eq!(monitor.display(), Some(&DisplayState::Blocked));
    }

    #[test]
    fn nachfrage_entfaellt_wenn_die_sperre_inzwischen_weg_ist() {
        let mut monitor = monitor_in("connecting", true);
        monitor.ask_unblock();
        monitor.observe(observed("connected", Some("nl.hideservers.net"), true));
        assert!(!monitor.view().unblock_asked);
        assert!(!monitor.confirm_unblock());
    }

    #[test]
    fn aufheben_waehrend_eigenem_aufbau_aus_der_sperre() {
        let mut monitor = monitor_in("routed", true);
        assert_eq!(
            monitor.begin_connect("nl.hideservers.net"),
            Some(Start::Connect { was_free: false })
        );
        assert!(monitor.ask_unblock() && monitor.confirm_unblock());
        monitor.finish_connect(&ConnectResult::FailedBlocked(Error::Timeout));
        monitor.finish_unblock(&Ok(()));
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.display(), Some(&DisplayState::NotConnected));
        assert!(monitor.view().notice.unwrap().text.de().contains("aufgehoben"));
    }

    #[test]
    fn gescheitertes_aufheben_zeigt_den_notausgang() {
        let mut monitor = monitor_in("routed", true);
        monitor.ask_unblock();
        monitor.confirm_unblock();
        monitor.finish_unblock(&Err(Error::Busy));
        monitor.observe(observed("routed", None, true));
        let view = monitor.view();
        assert_eq!(view.message.command, Some(STOP_COMMAND));
        assert!(view.notice.unwrap().text.de().contains("nicht aufheben"));
        assert!(view.can_unblock, "ein neuer Versuch bleibt möglich");
    }

    #[test]
    fn warnung_nennt_ungeschuetzten_datenverkehr() {
        assert!(UNBLOCK_WARNING.de().contains("ungeschützt"));
    }

    #[test]
    fn trennen_und_schliessen_loest_aufheben_ab() {
        let mut monitor = monitor_in("routed", true);
        monitor.ask_unblock();
        monitor.confirm_unblock();
        assert_eq!(monitor.begin_disconnect(true), DisconnectStart::Now);
        monitor.finish_unblock(&Err(Error::Busy));
        assert_eq!(monitor.view().notice, None);
        assert!(monitor.finish_disconnect(&Ok(())));
    }

    // --- Final check: every failure names a next step ---

    #[test]
    fn dienst_antwortet_fehlerhaft_nennt_den_neustart() {
        let mut monitor = Monitor::new();
        monitor.observe(Observation::Failed {
            error: Error::Timeout,
            blocked: false,
        });
        let view = monitor.view();
        assert_eq!(view.message.title.de(), "Dienst antwortet nicht richtig");
        assert_eq!(view.message.command, Some(RESTART_COMMAND));

        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        // Not running: connecting starts it.
        assert!(monitor.view().start_on_connect);
        assert_eq!(monitor.view().message.command, None);
        monitor.without_start();
        assert_eq!(monitor.view().message.command, Some(START_COMMAND));
    }

    #[test]
    fn jeder_fehler_des_dienstes_nennt_einen_naechsten_schritt() {
        let errors = [
            Error::NotRunning,
            Error::PermissionDenied,
            Error::Busy,
            Error::Timeout,
            Error::ConnectionLost,
            Error::Status(500),
            Error::InvalidResponse,
            Error::ResponseTooLarge,
            Error::Service("kaputt".to_owned()),
            Error::InvalidHost,
        ];
        for blocked in [false, true] {
            for error in &errors {
                let mut monitor = Monitor::new();
                monitor.observe(Observation::Failed {
                    error: error.clone(),
                    blocked,
                });
                let view = monitor.view();
                // The next step is a command, or connecting, which starts the service first.
                assert!(
                    view.message.command.is_some() || view.start_on_connect,
                    "{error:?}, gesperrt: {blocked}"
                );
                monitor.without_start();
                monitor.observe(Observation::Failed {
                    error: error.clone(),
                    blocked,
                });
                assert!(
                    monitor.view().message.command.is_some(),
                    "{error:?}, gesperrt: {blocked}"
                );
            }
        }
    }

    #[test]
    fn jeder_fehlschlag_einer_aktion_nennt_einen_naechsten_schritt() {
        let error = Error::Timeout;
        for result in [
            ConnectResult::NotStarted(error.clone()),
            ConnectResult::FailedReleased(error.clone()),
            ConnectResult::FailedBlocked(error.clone()),
            ConnectResult::ReleaseFailed(error.clone()),
        ] {
            let notice = result.notice().unwrap();
            let next_step = notice.command.is_some()
                || ["erneut", "noch einmal", "anderen Server"]
                    .iter()
                    .any(|step| notice.text.de().contains(step));
            assert!(next_step, "{result:?}");
        }
        let mut monitor = monitor_in("connected", false);
        monitor.begin_disconnect(false);
        monitor.finish_disconnect(&Err(error.clone()));
        assert_eq!(monitor.view().notice.unwrap().command, Some(STOP_COMMAND));
        let mut monitor = monitor_in("routed", true);
        monitor.ask_unblock();
        monitor.confirm_unblock();
        monitor.finish_unblock(&Err(error));
        assert_eq!(monitor.view().notice.unwrap().command, Some(STOP_COMMAND));
    }

    // --- Switching servers ---

    const NL: &str = "nl.hideservers.net";
    const DE: &str = "de.hideservers.net";

    fn connected_to(host: &str) -> Monitor {
        let mut monitor = Monitor::new();
        monitor.observe(observed("connected", Some(host), true));
        monitor
    }

    fn switching_to(target: &str, back: bool) -> DisplayState {
        DisplayState::Switching {
            target: target.to_owned(),
            back,
        }
    }

    // --- Target while connecting, retarget, inform (feature 013) ---

    const BERLIN: &str = "berlin.hideservers.net";

    #[test]
    fn verbinden_nennt_das_ziel() {
        let mut monitor = monitor_in("clean", false);
        assert_eq!(monitor.view().connect_target, None);
        assert_eq!(monitor.begin_connect(BERLIN), Some(Start::Connect { was_free: true }));
        let view = monitor.view();
        assert_eq!(view.connect_target.as_deref(), Some(BERLIN));
        assert_eq!(view.message.title, Key::StateConnectingToTitle);
        assert_eq!(view.message.title.de(), "Verbinde mit {0} …");
        assert_eq!(view.switch_target, None);
        // Intermediate states of the service keep the target.
        monitor.observe(observed("connecting", None, true));
        assert_eq!(monitor.view().connect_target.as_deref(), Some(BERLIN));
        // After the result the target is gone.
        monitor.finish_connect(&ConnectResult::Connected);
        monitor.observe(observed("connected", Some(BERLIN), true));
        let view = monitor.view();
        assert_eq!(view.connect_target, None);
        assert_eq!(view.message.title, Key::StateConnectedTitle);
    }

    #[test]
    fn verbinden_aus_der_sperre_nennt_das_ziel() {
        let mut monitor = monitor_in("routed", true);
        assert_eq!(monitor.begin_connect(BERLIN), Some(Start::Connect { was_free: false }));
        let view = monitor.view();
        assert_eq!(view.connect_target.as_deref(), Some(BERLIN));
        assert_eq!(view.message.title, Key::StateConnectingBlockedToTitle);
        assert!(view.message.warning);
        assert_eq!(
            crate::i18n::text(Language::En, view.message.title),
            "Connecting to {0}, internet blocked"
        );
    }

    #[test]
    fn ohne_eigenes_verbinden_bleiben_die_bisherigen_titel() {
        for (code, blocked, title) in [
            ("connecting", false, Key::StateConnectingTitle),
            ("connecting", true, Key::StateConnectingBlockedTitle),
        ] {
            let monitor = monitor_in(code, blocked);
            let view = monitor.view();
            assert_eq!(view.connect_target, None, "{code}");
            assert_eq!(view.message.title, title, "{code}");
        }
        // A switch keeps its own title.
        let mut switching = connected_to(NL);
        switching.begin_connect(DE).unwrap();
        assert_eq!(switching.view().connect_target, None);
        assert_eq!(switching.view().message.title, Key::StateSwitchingTitle);
    }

    #[test]
    fn neues_ziel_nur_vor_dem_ersten_schritt_des_wechsels() {
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE).unwrap();
        // Invalid, connected host or "best": no.
        for host in ["best", "", NL, "NL.hideservers.net", "x.example.org"] {
            assert!(!monitor.retarget(host), "{host}");
        }
        assert!(monitor.retarget(BERLIN));
        assert_eq!(monitor.display(), Some(&switching_to(BERLIN, false)));
        assert_eq!(monitor.view().switch_target.as_deref(), Some(BERLIN));
        // After the first step at the service the target is fixed.
        assert!(monitor.switch_proceed(Phase::Forward));
        assert!(!monitor.retarget(DE));
        monitor.finish_switch(&SwitchResult::Switched);
        assert_eq!(monitor.view().connected_host, BERLIN);
        // Not during a connection attempt, not without an operation, not while reconnecting.
        let mut connecting = monitor_in("clean", false);
        assert!(!connecting.retarget(BERLIN));
        connecting.begin_connect(DE).unwrap();
        assert!(!connecting.retarget(BERLIN));
        let mut reapplying = connected_to(NL);
        reapplying.begin_reapply().unwrap();
        assert!(!reapplying.retarget(BERLIN));
        // Not after "Disconnect" was requested.
        let mut stopping = connected_to(NL);
        stopping.begin_connect(DE).unwrap();
        assert_eq!(stopping.begin_disconnect(false), DisconnectStart::Deferred);
        assert!(!stopping.retarget(BERLIN));
    }

    #[test]
    fn wechsel_endet_ohne_aufruf_beim_verbundenen_server() {
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE).unwrap();
        assert!(monitor.abandon_switch(Phrase::key(Key::NoticeBestAlready)));
        let view = monitor.view();
        assert_eq!(view.connected_host, NL);
        assert!(!view.switching && view.can_switch);
        assert_eq!(view.notice.unwrap().text, Phrase::key(Key::NoticeBestAlready));
        // Only once, and not after the first step, after "Disconnect" or while reconnecting.
        assert!(!monitor.abandon_switch(Phrase::key(Key::NoticeBestAlready)));
        let mut called = connected_to(NL);
        called.begin_connect(DE).unwrap();
        assert!(called.switch_proceed(Phase::Forward));
        assert!(!called.abandon_switch(Phrase::key(Key::NoticeBestAlready)));
        let mut stopping = connected_to(NL);
        stopping.begin_connect(DE).unwrap();
        stopping.begin_disconnect(false);
        assert!(!stopping.abandon_switch(Phrase::key(Key::NoticeBestAlready)));
        let mut reapplying = connected_to(NL);
        reapplying.begin_reapply().unwrap();
        assert!(!reapplying.abandon_switch(Phrase::key(Key::NoticeBestAlready)));
        assert!(!monitor_in("clean", false).abandon_switch(Phrase::key(Key::NoticeBestAlready)));
    }

    #[test]
    fn jede_gesetzte_meldung_zaehlt_auch_mit_gleichem_text() {
        let mut monitor = connected_to(BERLIN);
        let start = monitor.notice_count();
        assert!(monitor.inform(Phrase::key(Key::NoticeBestAlready)));
        assert_eq!(monitor.notice_count(), start + 1);
        assert!(monitor.inform(Phrase::key(Key::NoticeBestAlready)));
        assert_eq!(monitor.notice_count(), start + 2);
        // Queries of `/state` and removing the notice do not count.
        monitor.observe(observed("connected", Some(BERLIN), true));
        monitor.begin_connect(NL).unwrap();
        assert_eq!(monitor.view().notice, None);
        assert_eq!(monitor.notice_count(), start + 2);
        // A refused attempt counts as soon as its message is set.
        let mut free = monitor_in("clean", false);
        let before = free.notice_count();
        free.begin_connect(DE).unwrap();
        free.finish_connect(&ConnectResult::NotStarted(Error::NotRunning));
        assert!(free.view().notice.is_some());
        assert_eq!(free.notice_count(), before + 1);
    }

    #[test]
    fn hinweis_ohne_vorgang() {
        let mut monitor = connected_to(BERLIN);
        assert!(monitor.inform(Phrase::key(Key::NoticeBestAlready)));
        let notice = monitor.view().notice.expect("Hinweis");
        assert_eq!(notice.text, Phrase::key(Key::NoticeBestAlready));
        assert_eq!(notice.command, None);
        // The state stays as it is.
        assert_eq!(monitor.view().connected_host, BERLIN);
        // A query of `/state` keeps the notice.
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert!(monitor.view().notice.is_some());
        // The next operation removes it.
        monitor.begin_connect(NL).unwrap();
        assert_eq!(monitor.view().notice, None);
        // During an operation no notice.
        assert!(!monitor.inform(Phrase::key(Key::NoticeBestUnknown)));
        assert_eq!(monitor.view().notice, None);
        // Also without a connection and while blocked.
        for (code, blocked) in [("clean", false), ("routed", true)] {
            let mut monitor = monitor_in(code, blocked);
            assert!(monitor.inform(Phrase::key(Key::NoticeBestUnknown)), "{code}");
            assert!(monitor.view().notice.is_some(), "{code}");
            assert!(monitor.view().can_connect, "{code}");
        }
    }

    #[test]
    fn wechsel_startet_nur_aus_verbunden_mit_bekanntem_server() {
        let mut monitor = connected_to(NL);
        assert!(monitor.view().can_switch);
        assert_eq!(monitor.view().connected_host, NL);
        assert_eq!(monitor.begin_connect(DE), Some(Start::Switch { from: NL.to_owned() }));
        assert_eq!(monitor.display(), Some(&switching_to(DE, false)));
        let view = monitor.view();
        assert!(view.switching && !view.can_switch && !view.can_connect && !view.can_unblock);
        assert_eq!(view.switch_target.as_deref(), Some(DE));
        assert_eq!(view.message.title.de(), "Wechsel zu {0} …");
        assert!(!view.message.warning, "die gewollte kurze Sperre ist keine Warnung");

        let mut unknown = Monitor::new();
        unknown.observe(observed("connected", None, true));
        assert!(!unknown.view().can_switch);
        assert_eq!(unknown.begin_connect(DE), None);
        for (code, blocked) in [("connecting", false), ("disconnecting", true)] {
            assert_eq!(monitor_in(code, blocked).begin_connect(DE), None, "{code}");
        }
    }

    #[test]
    fn gleicher_server_startet_keinen_wechsel() {
        // The same server, also in a different spelling
        let mut monitor = connected_to(NL);
        assert_eq!(monitor.begin_connect(NL), None);
        assert_eq!(monitor.begin_connect("NL.hideservers.net"), None);
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::Connected {
                server: Some(NL.to_owned())
            })
        );
    }

    #[test]
    fn ungueltiger_host_startet_keinen_wechsel() {
        let mut monitor = connected_to(NL);
        assert_eq!(monitor.begin_connect("boese.example.org"), None);
        assert_eq!(monitor.begin_connect(""), None);
        assert!(monitor.view().can_switch);
    }

    #[test]
    fn zweiter_start_waehrend_des_wechsels_bewirkt_nichts() {
        // A second request while a switch is running is ignored
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE);
        assert_eq!(monitor.begin_connect("fr.hideservers.net"), None);
        assert_eq!(monitor.display(), Some(&switching_to(DE, false)));
    }

    #[test]
    fn zwischenstaende_zeigen_den_wechsel_und_keine_sperre() {
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE);
        for (code, host, blocked) in [
            ("disconnecting", Some(NL), true),
            ("routed", Some(NL), true),
            ("connecting", Some(DE), true),
            ("dns lookup", None, true),
            ("connected", Some(NL), true),
        ] {
            monitor.observe(observed(code, host, blocked));
            assert_eq!(monitor.display(), Some(&switching_to(DE, false)), "{code}");
            assert!(!monitor.view().message.warning, "{code}");
        }
        monitor.observe(observed("connected", Some(DE), true));
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::Connected {
                server: Some(DE.to_owned())
            })
        );
    }

    #[test]
    fn nach_gelungenem_wechsel_kein_hinweis() {
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE);
        monitor.finish_switch(&SwitchResult::Switched);
        let view = monitor.view();
        assert_eq!(view.notice, None);
        assert_eq!(view.server.as_deref(), Some(DE));
        assert!(view.can_switch && !view.switching);
        // The confirmation by `/state` changes nothing any more.
        monitor.observe(observed("connected", Some(DE), true));
        assert_eq!(monitor.view().notice, None);
    }

    #[test]
    fn abgelehnter_wechsel_bleibt_verbunden_mit_hinweis() {
        for (result, expected) in [
            (SwitchResult::Refused, "Wechsel nicht möglich"),
            (SwitchResult::Unreachable, NL),
        ] {
            let mut monitor = connected_to(NL);
            monitor.begin_connect(DE);
            monitor.finish_switch(&result);
            assert_eq!(
                monitor.display(),
                Some(&DisplayState::Connected {
                    server: Some(NL.to_owned())
                })
            );
            // The notice survives the confirmation by `/state`.
            monitor.observe(observed("connected", Some(NL), true));
            let notice = monitor.view().notice.expect("Hinweis");
            assert!(notice.text.de().contains(expected), "{result:?}: {}", notice.text.de());
            assert!(!notice.text.de().contains(FAKE_SECRET_STATE));
        }
    }

    /// Invented value that must never show up in notices.
    const FAKE_SECRET_STATE: &str = "ERFUNDENER-TESTWERT-KEIN-ECHTER-SCHLUESSEL";

    #[test]
    fn gescheiterter_wechsel_zeigt_die_sperre_mit_naechsten_schritten() {
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE);
        monitor.finish_switch(&SwitchResult::Stranded(Error::Service("dial failed".to_owned())));
        monitor.observe(observed("routed", Some(DE), true));
        let view = monitor.view();
        assert_eq!(monitor.display(), Some(&DisplayState::Blocked));
        assert!(view.can_unblock && view.can_connect);
        assert!(view.notice.unwrap().text.de().contains("hebe die Sperre auf"));
    }

    #[test]
    fn ohne_dienst_kein_irrefuehrender_hinweis() {
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE);
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        monitor.finish_switch(&SwitchResult::Stranded(Error::NotRunning));
        assert_eq!(monitor.view().notice, None);
        assert_eq!(monitor.display(), Some(&DisplayState::ServiceUnreachable));
    }

    #[test]
    fn trennen_waehrend_des_wechsels_uebernimmt_der_wechsel_thread() {
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE);
        assert!(monitor.view().can_disconnect);
        assert_eq!(monitor.begin_disconnect(false), DisconnectStart::Deferred);
        assert_eq!(monitor.display(), Some(&DisplayState::Disconnecting));
        assert!(!monitor.view().can_disconnect);
        assert_eq!(
            monitor.begin_disconnect(false),
            DisconnectStart::No,
            "kein zweites Trennen"
        );
        // Intermediate states now show "Disconnecting …".
        monitor.observe(observed("routed", Some(NL), true));
        assert_eq!(monitor.display(), Some(&DisplayState::Disconnecting));
        // The thread stops, the action turns into a disconnect.
        assert!(!monitor.switch_proceed(Phase::Forward));
        assert!(
            !monitor.finish_disconnect(&Ok(())),
            "ohne Schließen bleibt das Fenster offen"
        );
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.display(), Some(&DisplayState::NotConnected));
    }

    #[test]
    fn trennen_und_schliessen_waehrend_des_wechsels() {
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE);
        // The same question as during a connection attempt
        let CloseDecision::Ask(dialog) = monitor.close_decision() else {
            panic!("Nachfrage erwartet")
        };
        assert_eq!(dialog.primary, Some(CloseAction::Disconnect));
        assert_eq!(dialog.keep_label.de(), "Verbunden lassen und schließen");
        // A "Disconnect" that was already requested can still be extended to closing.
        assert_eq!(monitor.begin_disconnect(false), DisconnectStart::Deferred);
        assert_eq!(monitor.begin_disconnect(true), DisconnectStart::Deferred);
        assert_eq!(monitor.begin_disconnect(true), DisconnectStart::No);
        assert!(!monitor.switch_proceed(Phase::Forward));
        assert!(monitor.finish_disconnect(&Ok(())));
    }

    #[test]
    fn spaetes_ende_des_wechsels_nach_trennen_aendert_nichts() {
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE);
        monitor.begin_disconnect(false);
        assert!(!monitor.switch_proceed(Phase::Forward));
        monitor.finish_switch(&SwitchResult::Switched);
        assert_eq!(monitor.display(), Some(&DisplayState::Disconnecting));
        assert_eq!(monitor.view().notice, None);
    }

    #[test]
    fn rueckweg_zeigt_zurueck_zu_mit_dem_alten_server() {
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE);
        assert!(monitor.switch_proceed(Phase::Forward));
        assert!(monitor.switch_proceed(Phase::Back));
        assert_eq!(monitor.display(), Some(&switching_to(NL, true)));
        let view = monitor.view();
        assert_eq!(view.message.title.de(), "Zurück zu {0} …");
        assert_eq!(view.switch_target.as_deref(), Some(NL));
        // Intermediate states keep showing the way back, "Connected" only with the previous server.
        monitor.observe(observed("connecting", Some(NL), true));
        assert_eq!(monitor.display(), Some(&switching_to(NL, true)));
        monitor.observe(observed("connected", Some(NL), true));
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::Connected {
                server: Some(NL.to_owned())
            })
        );
    }

    #[test]
    fn nach_rueckweg_verbunden_mit_hinweis_auf_beide_server() {
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE);
        monitor.switch_proceed(Phase::Back);
        monitor.observe(observed("connected", Some(NL), true));
        monitor.finish_switch(&SwitchResult::Returned(Error::Service("dial failed".to_owned())));
        monitor.observe(observed("connected", Some(NL), true));
        let view = monitor.view();
        assert_eq!(view.server.as_deref(), Some(NL));
        assert!(view.can_switch);
        let text = view.notice.expect("Hinweis").text.de();
        assert!(text.contains(NL) && text.contains(DE), "{text}");
    }

    #[test]
    fn ohne_dienst_nach_gescheitertem_rueckweg_kein_hinweis() {
        let mut monitor = connected_to(NL);
        monitor.begin_connect(DE);
        monitor.finish_switch(&SwitchResult::Stranded(Error::PermissionDenied));
        assert_eq!(monitor.view().notice, None);
    }

    #[test]
    fn bekannter_ablauf_ohne_wechsel_bleibt_unveraendert() {
        // From "Internet blocked" a double click connects as before; that is not a switch.
        let mut monitor = monitor_in("routed", true);
        assert_eq!(monitor.begin_connect(DE), Some(Start::Connect { was_free: false }));
        assert!(!monitor.view().switching);
    }

    // --- Reconnecting after a change of settings ---

    fn connected_to_nl() -> Monitor {
        let mut monitor = Monitor::new();
        monitor.observe(observed("connected", Some("nl.hideservers.net"), true));
        monitor
    }

    #[test]
    fn neu_verbinden_nur_bei_verbindung_ohne_vorgang() {
        assert_eq!(
            connected_to_nl().reapply_gate(),
            ReapplyGate::Now("nl.hideservers.net".to_owned())
        );
        // Blocked or free: only save, applies from the next connection.
        assert_eq!(monitor_in("routed", true).reapply_gate(), ReapplyGate::Never);
        assert_eq!(monitor_in("clean", false).reapply_gate(), ReapplyGate::Never);
        assert_eq!(Monitor::new().reapply_gate(), ReapplyGate::Never);
        assert_eq!(monitor_in("routed", true).begin_reapply(), None);
        // A switch is running: the bundle waits.
        let mut switching = connected_to_nl();
        switching.begin_connect("de.hideservers.net").unwrap();
        assert_eq!(switching.reapply_gate(), ReapplyGate::Wait);
        assert_eq!(switching.begin_reapply(), None);
        // An own connection attempt is running: wait as well.
        let mut connecting = monitor_in("clean", false);
        connecting.begin_connect("nl.hideservers.net").unwrap();
        assert_eq!(connecting.reapply_gate(), ReapplyGate::Wait);
    }

    #[test]
    fn neu_verbinden_zeigt_einstellungen_werden_uebernommen() {
        let mut monitor = connected_to_nl();
        assert_eq!(monitor.begin_reapply().as_deref(), Some("nl.hideservers.net"));
        assert_eq!(monitor.display(), Some(&DisplayState::Reapplying { back: false }));
        assert_eq!(monitor.view().message.title.de(), "Einstellungen werden übernommen …");
        assert!(monitor.view().switching);
        assert!(monitor.view().can_disconnect);
        // Intermediate states of the service, even "connected" with the same host, do not change the display.
        for code in ["connected", "disconnecting", "routed", "connecting"] {
            monitor.observe(observed(code, Some("nl.hideservers.net"), true));
            assert_eq!(
                monitor.display(),
                Some(&DisplayState::Reapplying { back: false }),
                "{code}"
            );
        }
        assert!(monitor.switch_proceed(Phase::Back));
        assert_eq!(
            monitor.view().message.title.de(),
            "Vorherige Einstellungen werden wiederhergestellt …"
        );
        assert_eq!(
            close_decision(monitor.display()),
            close_decision(Some(&DisplayState::Connecting))
        );
        assert_eq!(
            crate::look::main_button(monitor.display(), &monitor.view()).label.de(),
            "Wird neu verbunden …"
        );
    }

    #[test]
    fn nach_dem_neu_verbinden() {
        let mut monitor = connected_to_nl();
        monitor.begin_reapply();
        monitor.finish_switch(&SwitchResult::Switched);
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::Connected {
                server: Some("nl.hideservers.net".to_owned())
            })
        );
        assert_eq!(monitor.view().notice, None);
        assert_eq!(reapply_notice(&SwitchResult::Switched), Some(Phrase::key(REAPPLIED)));

        let mut monitor = connected_to_nl();
        monitor.begin_reapply();
        monitor.finish_switch(&SwitchResult::Returned(Error::Timeout));
        let notice = monitor.view().notice.unwrap().text.de();
        assert!(
            notice.starts_with("Neue Einstellungen nicht übernommen, Verbindung mit den vorherigen"),
            "{notice}"
        );
        assert!(matches!(monitor.display(), Some(DisplayState::Connected { .. })));

        let mut monitor = connected_to_nl();
        monitor.begin_reapply();
        monitor.finish_switch(&SwitchResult::Rejected("bad".to_owned()));
        assert!(monitor.view().notice.unwrap().text.de().contains("abgelehnt (bad)"));
        assert!(matches!(monitor.display(), Some(DisplayState::Connected { .. })));
    }

    #[test]
    fn trennen_waehrend_des_neu_verbindens() {
        let mut monitor = connected_to_nl();
        monitor.begin_reapply();
        assert_eq!(monitor.begin_disconnect(false), DisconnectStart::Deferred);
        assert!(!monitor.switch_proceed(Phase::Forward));
        assert_eq!(monitor.display(), Some(&DisplayState::Disconnecting));
    }

    #[test]
    fn jedes_ergebnis_hat_eine_meldung() {
        let results = [
            SwitchResult::Returned(Error::Timeout),
            SwitchResult::Stranded(Error::Timeout),
            SwitchResult::Refused,
            SwitchResult::Unreachable,
            SwitchResult::NotStarted(Error::Busy),
            SwitchResult::Unclear(Error::Timeout),
            SwitchResult::Rejected("x".to_owned()),
            SwitchResult::Untested("0.9.15".to_owned()),
        ];
        for result in results {
            assert!(
                reapply_notice(&result).is_some_and(|text| !text.de().is_empty()),
                "{result:?}"
            );
        }
        assert_eq!(reapply_notice(&SwitchResult::Stopped(Ok(()))), None);
    }

    // --- Connection details and public address ---

    fn details_json(code: &str) -> ServiceState {
        serde_json::from_str(&format!(
            r#"{{"code":"{code}","host":"nl.hideservers.net","rx":5,"tx":6,"timestamp":"2026-11-09T12:00:00Z","allowedIps":["10.0.0.2"],"DNS":["10.0.0.1"],"publicKey":"GEHEIM-SCHLUESSEL-123","presharedKey":"GEHEIM-SCHLUESSEL-123","sessionToken":"GEHEIM-SCHLUESSEL-123","endpoint":"203.0.113.1:432","gateway":"10.0.0.1"}}"#
        ))
        .unwrap()
    }

    #[test]
    fn schluessel_landen_in_keinem_typ() {
        let state = details_json("connected");
        assert_eq!((state.rx, state.tx), (Some(5), Some(6)));
        assert_eq!(state.addresses, ["10.0.0.2"]);
        let mut monitor = Monitor::new();
        monitor.observe(Observation::State {
            state: state.clone(),
            blocked: true,
        });
        let shown = format!("{state:?} {:?} {:?}", monitor, monitor.view());
        assert!(!shown.contains("GEHEIM-SCHLUESSEL-123"));
        assert!(!shown.contains("203.0.113.1"));
    }

    #[test]
    fn details_nur_bei_verbunden_im_monitor() {
        let mut monitor = Monitor::new();
        monitor.observe(Observation::State {
            state: details_json("connected"),
            blocked: true,
        });
        assert_eq!(monitor.view().service.and_then(|state| state.rx), Some(5));
        monitor.observe(observed("routed", None, true));
        assert_eq!(monitor.view().service, None);
    }

    fn external(v4: &str) -> Observation {
        let state = ServiceState {
            code: "external ips".to_owned(),
            external_v4: Some(v4.to_owned()),
            ..ServiceState::default()
        };
        Observation::State { state, blocked: false }
    }

    #[test]
    fn oeffentliche_adresse_von_selbst_aber_nie_bei_sperre() {
        let now = Instant::now();
        let mut monitor = monitor_in("clean", false);
        // A report without a query changes nothing.
        monitor.observe(external("203.0.113.7"));
        assert_eq!(monitor.view().external_ip, ExternalIp::Idle);
        assert!(monitor.begin_external_ip(now));
        assert!(!monitor.begin_external_ip(now), "nur einmal je Zustand");
        let (_, changed) = monitor.observe(external("203.0.113.7"));
        assert!(changed);
        assert_eq!(monitor.view().external_ip.column(false, Language::De), "203.0.113.7");
        assert!(!monitor.begin_external_ip(now + std::time::Duration::from_secs(60)));
        // A change of state discards the result; nothing is queried while blocked.
        monitor.observe(observed("routed", None, true));
        assert_eq!(monitor.view().external_ip, ExternalIp::Idle);
        assert!(!monitor.begin_external_ip(now));
        // Connected: query again; limit of 10 seconds, again after 30 seconds.
        monitor.observe(observed("connected", Some("nl.hideservers.net"), true));
        assert!(monitor.begin_external_ip(now));
        assert!(monitor.expire_external_ip(now + std::time::Duration::from_secs(10)));
        assert!(matches!(monitor.view().external_ip, ExternalIp::Failed { .. }));
        assert!(!monitor.begin_external_ip(now + std::time::Duration::from_secs(20)));
        assert!(monitor.begin_external_ip(now + std::time::Duration::from_secs(40)));
        // Not without a reachable service or during an operation.
        assert!(!Monitor::new().begin_external_ip(now));
        let mut busy = monitor_in("clean", false);
        busy.begin_connect("nl.hideservers.net");
        assert!(!busy.begin_external_ip(now));
    }

    // --- Blocking the internet ---

    #[test]
    fn sperren_nur_wenn_nicht_verbunden_und_sperre_an() {
        let mut free = monitor_in("clean", false);
        assert!(free.can_route(true));
        assert!(!free.can_route(false));
        assert!(!monitor_in("routed", true).can_route(true));
        assert!(!connected_to_nl().can_route(true));
        assert!(!Monitor::new().can_route(true));
        assert!(free.begin_route(true));
        assert!(!free.can_route(true), "nicht zweimal");
        assert!(!free.view().can_connect, "kein Verbinden während des Sperrens");
        free.finish_route(&RouteResult::Failed(Error::Busy));
        assert!(
            free.view()
                .notice
                .unwrap()
                .text
                .de()
                .starts_with("Das Internet ließ sich nicht sperren")
        );
        assert!(free.begin_route(true));
        free.finish_route(&RouteResult::Routed);
        assert_eq!(free.view().notice, None);
        free.observe(observed("routed", None, true));
        assert_eq!(free.display(), Some(&DisplayState::Blocked));
    }

    // --- Blocking the internet with the main button ---

    #[test]
    fn laufendes_sperren_wird_gemeldet() {
        assert!(!Monitor::new().view().routing);
        let mut monitor = monitor_in("clean", false);
        assert!(!monitor.view().routing);
        assert!(monitor.begin_route(true));
        assert!(monitor.view().routing);
        monitor.finish_route(&RouteResult::Routed);
        assert!(!monitor.view().routing);
        assert!(monitor.begin_route(true));
        monitor.finish_route(&RouteResult::Rejected("abgelehnt".to_owned()));
        assert!(
            !monitor.view().routing,
            "nach einer Ablehnung steht der Knopf wieder in der Ausgangslage"
        );
    }

    #[test]
    fn statuskarte_verweist_bei_sperre_auf_das_rote_feld() {
        const HINWEIS: &str = "Zum Aufheben klickst du auf das rote Feld rechts im Knopf unten.";
        for display in [DisplayState::Blocked, DisplayState::ConnectingBlocked] {
            let message = display.message();
            assert!(message.text.de().ends_with(HINWEIS), "{display:?}");
            assert!(message.text.de().contains("hebe die Sperre auf"), "{display:?}");
            assert!(message.warning);
        }
        // Without the service the button does not help: the command for the terminal remains.
        let offline = DisplayState::ServiceUnreachableBlocked.message();
        assert_eq!(offline.command, Some(STOP_COMMAND));
        assert!(!offline.text.de().contains("rote Feld"));
    }

    #[test]
    fn veralteter_klick_auf_aufheben_bewirkt_nichts() {
        assert!(!monitor_in("clean", false).ask_unblock(), "nichts gesperrt");
        assert!(!connected_to_nl().ask_unblock(), "verbunden");
        let mut blocked = monitor_in("routed", true);
        assert!(!blocked.confirm_unblock(), "ohne Nachfrage kein Aufheben");
    }

    #[test]
    fn veralteter_klick_auf_sperren_bewirkt_nichts() {
        assert!(!monitor_in("routed", true).begin_route(true), "schon gesperrt");
        assert!(!connected_to_nl().begin_route(true), "verbunden");
        let mut free = monitor_in("clean", false);
        assert!(!free.begin_route(false), "Internet-Sperre in den Einstellungen aus");
        assert!(free.begin_route(true));
        assert!(!free.begin_route(true), "nicht zweimal");
    }

    /// Feature 012: only results in which the service tried the name count as a failed name.
    #[test]
    fn nur_versuchte_namen_gelten_als_gescheitert() {
        let failed = [
            ConnectResult::FailedReleased(Error::Timeout),
            ConnectResult::FailedBlocked(Error::Timeout),
            ConnectResult::ReleaseFailed(Error::Timeout),
        ];
        for result in &failed {
            assert!(result.name_failed(), "{result:?}");
        }
        let not_tried = [
            ConnectResult::Connected,
            ConnectResult::NotStarted(Error::Timeout),
            ConnectResult::Rejected("x".to_owned()),
            ConnectResult::Untested("0.9.15".to_owned()),
        ];
        for result in &not_tried {
            assert!(!result.name_failed(), "{result:?}");
        }
    }
    // --- Restoring the protection after a restart ---

    // The tests compare with `Monitor::display`, an `Option`.
    #[allow(clippy::unnecessary_wraps)]
    fn restoring(step: RestoreStep) -> Option<DisplayState> {
        Some(DisplayState::Restoring { step })
    }

    /// A monitor that expects a restoring and has had the first answer of the service.
    fn restoring_monitor(code: &str, routes: bool) -> Monitor {
        let mut monitor = Monitor::new();
        monitor.expect_restore(Choice::Best, RestoreOrigin::Startup);
        monitor.observe(observed(code, None, routes));
        monitor
    }

    #[test]
    fn restore_holds_back_requests_until_the_first_answer() {
        let mut monitor = Monitor::new();
        assert!(monitor.network_allowed());
        monitor.expect_restore(Choice::Best, RestoreOrigin::Startup);
        assert!(!monitor.network_allowed());
        assert!(!monitor.take_network_released());
        monitor.observe(observed("clean", None, false));
        assert!(!monitor.network_allowed(), "the run holds them back until it ends");
        assert!(monitor.take_restore_job().is_some());
        assert!(monitor.take_restore_job().is_none(), "one job per run");
    }

    #[test]
    fn restore_starts_with_the_block_when_no_routes_stand() {
        let monitor = restoring_monitor("clean", false);
        assert_eq!(monitor.display(), restoring(RestoreStep::Blocking).as_ref());
    }

    #[test]
    fn restore_skips_the_block_when_routes_stand() {
        let mut monitor = restoring_monitor("clean", true);
        assert_eq!(monitor.display(), restoring(RestoreStep::WaitingForNetwork).as_ref());
        assert_eq!(
            monitor.take_restore_job().map(|job| job.step),
            Some(RestoreStep::WaitingForNetwork)
        );
    }

    #[test]
    fn restore_connected_at_start_needs_nothing() {
        let mut monitor = Monitor::new();
        monitor.expect_restore(Choice::Best, RestoreOrigin::Startup);
        monitor.observe(observed("connected", Some("nl.hideservers.net"), true));
        assert!(monitor.take_restore_job().is_none());
        assert!(monitor.network_allowed());
        assert!(matches!(monitor.display(), Some(DisplayState::Connected { .. })));
    }

    #[test]
    fn restore_waits_for_the_service_to_finish_its_own_work() {
        let mut monitor = Monitor::new();
        monitor.expect_restore(Choice::Best, RestoreOrigin::Startup);
        monitor.observe(observed("connecting", None, true));
        assert!(monitor.take_restore_job().is_none());
        assert!(!monitor.network_allowed());
        monitor.observe(observed("connected", Some("nl.hideservers.net"), true));
        assert!(monitor.network_allowed());
    }

    #[test]
    fn restore_runs_through_the_three_steps() {
        let mut monitor = restoring_monitor("clean", false);
        let now = Instant::now();
        assert_eq!(monitor.restore_tick(now, false, false), RestoreTick::Wait);
        assert_eq!(monitor.restore_tick(now, true, false), RestoreTick::Wait);
        assert_eq!(monitor.display(), restoring(RestoreStep::WaitingForNetwork).as_ref());
        assert_eq!(monitor.restore_tick(now, true, true), RestoreTick::Connect);
        assert_eq!(monitor.display(), restoring(RestoreStep::Connecting).as_ref());
        // While connecting, the states of the service keep showing the step.
        monitor.observe(observed("connecting", None, true));
        assert_eq!(monitor.display(), restoring(RestoreStep::Connecting).as_ref());
        assert_eq!(
            monitor.finish_restore(RestoreOutcome::Connected("nl.hideservers.net".to_owned())),
            RestoreEnd::Connected(Choice::Best)
        );
        assert!(matches!(monitor.display(), Some(DisplayState::Connected { .. })));
        assert!(monitor.take_network_released());
        assert!(!monitor.take_network_released(), "once");
    }

    #[test]
    fn restore_gives_up_without_a_block_after_ten_seconds() {
        let mut monitor = restoring_monitor("clean", false);
        let start = Instant::now();
        assert_eq!(
            monitor.restore_tick(start + RESTORE_BLOCK_WAIT, false, true),
            RestoreTick::Stop
        );
        // The internet is open: the card says so.
        assert_eq!(monitor.display(), Some(&DisplayState::NotConnected));
        assert!(monitor.view().unprotected);
        assert!(monitor.view().restore_failure.is_some());
    }

    #[test]
    fn restore_without_a_network_stays_blocked_after_a_minute() {
        let mut monitor = restoring_monitor("clean", true);
        let start = Instant::now();
        assert_eq!(monitor.restore_tick(start, true, false), RestoreTick::Wait);
        assert_eq!(
            monitor.restore_tick(start + RESTORE_NETWORK_WAIT + Duration::from_secs(1), true, false),
            RestoreTick::Stop
        );
        assert_eq!(monitor.display(), Some(&DisplayState::Blocked));
        let view = monitor.view();
        assert!(!view.unprotected);
        assert!(view.retry_button);
        assert_eq!(view.restore_failure, Some(RestoreFailure::NoNetwork.phrase()));
    }

    #[test]
    fn restore_failed_connect_keeps_the_block_and_shows_the_reason() {
        let mut monitor = restoring_monitor("clean", true);
        let now = Instant::now();
        monitor.restore_tick(now, true, true);
        let failure = RestoreFailure::ConnectFailed(Phrase::raw("refused"));
        assert_eq!(
            monitor.finish_restore(RestoreOutcome::Failed(failure)),
            RestoreEnd::Failed
        );
        assert_eq!(monitor.display(), Some(&DisplayState::Blocked));
        assert!(monitor.view().restore_failure.is_some());
        assert!(monitor.network_allowed(), "the run is over");
    }

    #[test]
    fn restore_an_ended_run_is_ignored() {
        let mut monitor = restoring_monitor("clean", true);
        // Any action of the user takes the restoring over.
        monitor.user_acts();
        assert_eq!(
            monitor.finish_restore(RestoreOutcome::Connected("nl.hideservers.net".to_owned())),
            RestoreEnd::Ignored
        );
    }

    #[test]
    fn restore_retry_needs_a_failure_with_a_reason() {
        let mut monitor = restoring_monitor("clean", true);
        assert!(!monitor.retry_restore(), "while it runs");
        let start = Instant::now();
        monitor.restore_tick(start + RESTORE_NETWORK_WAIT + Duration::from_secs(1), true, false);
        assert!(monitor.retry_restore());
        assert_eq!(monitor.display(), restoring(RestoreStep::WaitingForNetwork).as_ref());
        assert!(monitor.take_restore_job().is_some());
        assert!(!monitor.retry_restore(), "not twice");
    }

    #[test]
    fn restore_the_user_can_unblock_while_it_runs() {
        for step in [
            RestoreStep::Blocking,
            RestoreStep::WaitingForNetwork,
            RestoreStep::Connecting,
        ] {
            let mut monitor = Monitor::new();
            monitor.show(DisplayState::Restoring { step }, None);
            assert!(monitor.view().can_unblock, "{step:?}");
        }
    }

    #[test]
    fn restore_service_that_cannot_be_reached_says_the_internet_is_open() {
        let mut monitor = Monitor::new();
        monitor.expect_restore(Choice::Best, RestoreOrigin::Startup);
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        let view = monitor.view();
        assert!(view.unprotected);
        assert!(monitor.network_allowed());
    }

    #[test]
    fn restore_service_return_is_reported_once() {
        let mut monitor = Monitor::new();
        monitor.observe(observed("clean", None, false));
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        assert_eq!(monitor.service_returned(), None);
        monitor.observe(observed("clean", None, true));
        assert_eq!(monitor.service_returned(), Some(true));
        assert_eq!(monitor.service_returned(), None, "once");
    }

    #[test]
    fn restore_after_a_failed_return_it_does_not_repeat_by_itself() {
        let mut monitor = Monitor::new();
        monitor.observe(observed("clean", None, false));
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.service_returned(), Some(false));
        assert!(monitor.restore_after_return(Choice::Best, false));
        monitor.restore_tick(Instant::now() + RESTORE_BLOCK_WAIT, false, false);
        // The service goes away and comes back again: nothing happens until the user acts.
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.service_returned(), None);
    }

    #[test]
    fn restore_connected_service_is_never_restored_again() {
        let mut monitor = Monitor::new();
        monitor.observe(observed("connected", Some("nl.hideservers.net"), true));
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: true,
        });
        monitor.observe(observed("connected", Some("nl.hideservers.net"), true));
        assert_eq!(monitor.service_returned(), None);
    }

    // --- Checking the connection after sleep ---

    fn connected_with(rx: Option<u64>, since: &str) -> Observation {
        Observation::State {
            state: ServiceState {
                code: "connected".to_owned(),
                host: Some("nl.hideservers.net".to_owned()),
                rx,
                since: Some(since.to_owned()),
                ..ServiceState::default()
            },
            blocked: true,
        }
    }

    #[test]
    fn wake_check_ends_when_the_counter_moves() {
        let mut monitor = Monitor::new();
        monitor.observe(connected_with(Some(100), "t1"));
        assert!(monitor.woke());
        assert_eq!(monitor.display(), Some(&DisplayState::WakeCheck));
        monitor.observe(connected_with(Some(100), "t1"));
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::WakeCheck),
            "first answer: counter fixed"
        );
        monitor.observe(connected_with(Some(100), "t1"));
        assert_eq!(monitor.display(), Some(&DisplayState::WakeCheck), "no movement yet");
        monitor.observe(connected_with(Some(250), "t1"));
        assert!(matches!(monitor.display(), Some(DisplayState::Connected { .. })));
        assert!(!monitor.wake_checking());
    }

    #[test]
    fn wake_check_ends_with_a_new_connection() {
        let mut monitor = Monitor::new();
        monitor.observe(connected_with(None, "t1"));
        monitor.woke();
        monitor.observe(connected_with(None, "t1"));
        monitor.observe(connected_with(None, "t1"));
        assert_eq!(monitor.display(), Some(&DisplayState::WakeCheck));
        monitor.observe(connected_with(None, "t2"));
        assert!(matches!(monitor.display(), Some(DisplayState::Connected { .. })));
    }

    #[test]
    fn wake_check_hands_over_when_the_service_says_otherwise() {
        let mut monitor = Monitor::new();
        monitor.observe(connected_with(Some(1), "t1"));
        monitor.woke();
        monitor.observe(observed("clean", None, true));
        assert_eq!(monitor.display(), Some(&DisplayState::Blocked));
        assert!(!monitor.wake_checking());
    }

    #[test]
    fn wake_check_only_starts_from_a_connection() {
        let mut monitor = Monitor::new();
        monitor.observe(observed("clean", None, true));
        assert!(!monitor.woke());
        monitor.observe(connected_with(Some(1), "t1"));
        assert!(monitor.woke());
        assert!(!monitor.woke(), "not while it runs");
    }

    #[test]
    fn wake_check_lets_the_user_disconnect_but_not_switch() {
        let mut monitor = Monitor::new();
        monitor.observe(connected_with(Some(1), "t1"));
        monitor.woke();
        let view = monitor.view();
        assert!(view.can_disconnect);
        assert!(!view.can_switch);
        assert_eq!(view.connected_host, "nl.hideservers.net");
    }
    #[test]
    fn restore_service_that_comes_back_clears_the_unprotected_note() {
        let mut monitor = Monitor::new();
        monitor.expect_restore(Choice::Best, RestoreOrigin::Startup);
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        assert!(monitor.view().unprotected);
        // The service comes back by itself: it is reported, and the note is gone.
        monitor.observe(observed("clean", None, false));
        assert!(!monitor.view().unprotected);
        assert_eq!(monitor.service_returned(), Some(false));
    }

    #[test]
    fn restore_a_start_for_a_wish_to_connect_is_not_a_return() {
        let mut monitor = Monitor::new();
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        assert!(monitor.request_start(Some("nl.hideservers.net".to_owned())));
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.service_returned(), None);
    }
    #[test]
    fn restore_unblocking_while_it_runs_ends_the_run() {
        for routes in [true, false] {
            let mut monitor = restoring_monitor("clean", routes);
            assert!(monitor.ask_unblock());
            assert!(monitor.confirm_unblock());
            assert_eq!(
                monitor.finish_restore(RestoreOutcome::Connected("nl.hideservers.net".to_owned())),
                RestoreEnd::Ignored,
                "a result that arrives late changes nothing"
            );
            assert!(monitor.network_allowed());
        }
    }

    #[test]
    fn restore_unblocking_after_a_failure_clears_the_reason() {
        let mut monitor = restoring_monitor("clean", true);
        let start = Instant::now();
        monitor.restore_tick(start + RESTORE_NETWORK_WAIT + Duration::from_secs(1), true, false);
        assert!(monitor.view().restore_failure.is_some());
        assert!(monitor.ask_unblock());
        assert!(monitor.confirm_unblock());
        assert!(monitor.view().restore_failure.is_none());
        assert!(!monitor.retry_restore(), "nothing to retry any more");
    }

    #[test]
    fn restore_closing_during_the_run_asks_like_with_a_block() {
        for step in [
            RestoreStep::Blocking,
            RestoreStep::WaitingForNetwork,
            RestoreStep::Connecting,
        ] {
            let display = DisplayState::Restoring { step };
            assert_eq!(
                close_decision(Some(&display)),
                close_decision(Some(&DisplayState::ConnectingBlocked)),
                "{step:?}"
            );
        }
        assert_eq!(
            close_decision(Some(&DisplayState::WakeCheck)),
            close_decision(Some(&DisplayState::Connected { server: None }))
        );
    }

    #[test]
    fn wake_check_does_not_start_during_a_restoring() {
        let mut monitor = restoring_monitor("clean", true);
        assert!(!monitor.woke());
        monitor.finish_restore(RestoreOutcome::Connected("nl.hideservers.net".to_owned()));
        assert!(monitor.woke(), "after the restoring it is the user's connection again");
    }

    #[test]
    fn restore_disconnecting_after_a_restored_connection_works_as_usual() {
        let mut monitor = restoring_monitor("clean", true);
        monitor.restore_tick(Instant::now(), true, true);
        monitor.finish_restore(RestoreOutcome::Connected("nl.hideservers.net".to_owned()));
        assert!(monitor.view().can_disconnect);
        assert_eq!(monitor.begin_disconnect(false), DisconnectStart::Now);
    }

    // --- Arrival after connecting (feature 022) ---

    use crate::arrival::Origin;

    /// Starts a connection from "Not connected" as the user would and notes where it was started.
    fn user_connects(origin: Origin) -> Monitor {
        let mut monitor = monitor_in("clean", false);
        assert_eq!(monitor.begin_connect(BERLIN), Some(Start::Connect { was_free: true }));
        monitor.attempt_from(origin);
        monitor
    }

    /// A switch from `NL` to `DE` that the user started from `origin`.
    fn user_switches(origin: Origin) -> Monitor {
        let mut monitor = connected_to(NL);
        assert!(monitor.begin_connect(DE).is_some());
        monitor.attempt_from(origin);
        monitor
    }

    #[test]
    fn arrival_connect_comes_with_connected_after_the_result() {
        let mut monitor = user_connects(Origin::Locations);
        monitor.observe(observed("connecting", None, true));
        assert_eq!(monitor.arrival(), None);
        monitor.finish_connect(&ConnectResult::Connected);
        assert_eq!(monitor.arrival(), None, "not before \"Connected\" is shown");
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert_eq!(monitor.arrival(), Some((1, Origin::Locations)));
    }

    #[test]
    fn arrival_connect_with_connected_shown_before_the_result() {
        let mut monitor = user_connects(Origin::Locations);
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert!(matches!(monitor.display(), Some(DisplayState::Connected { .. })));
        assert_eq!(monitor.arrival(), None, "the attempt is not over yet");
        monitor.finish_connect(&ConnectResult::Connected);
        assert_eq!(monitor.arrival(), Some((1, Origin::Locations)));
    }

    #[test]
    fn arrival_connect_from_the_block_counts_like_from_free() {
        let mut monitor = monitor_in("routed", true);
        assert_eq!(monitor.begin_connect(BERLIN), Some(Start::Connect { was_free: false }));
        monitor.attempt_from(Origin::Locations);
        monitor.finish_connect(&ConnectResult::Connected);
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert_eq!(monitor.arrival(), Some((1, Origin::Locations)));
    }

    #[test]
    fn arrival_connect_that_fails_never_arrives() {
        let failures = [
            ConnectResult::NotStarted(Error::NotRunning),
            ConnectResult::Rejected("no".to_owned()),
            ConnectResult::Untested("1.0".to_owned()),
            ConnectResult::FailedReleased(Error::NotRunning),
            ConnectResult::FailedBlocked(Error::NotRunning),
            ConnectResult::ReleaseFailed(Error::NotRunning),
        ];
        for failure in failures {
            let mut monitor = user_connects(Origin::Locations);
            monitor.finish_connect(&failure);
            assert_eq!(monitor.arrival(), None, "{failure:?}");
            // A later connection from outside is not the attempt of the user.
            monitor.observe(observed("connected", Some(BERLIN), true));
            assert_eq!(monitor.arrival(), None, "{failure:?}");
        }
    }

    #[test]
    fn arrival_connect_without_an_origin_never_arrives() {
        let mut monitor = monitor_in("clean", false);
        monitor.begin_connect(BERLIN).unwrap();
        monitor.finish_connect(&ConnectResult::Connected);
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert_eq!(monitor.arrival(), None);
    }

    #[test]
    fn arrival_a_connection_from_outside_never_arrives() {
        let mut monitor = monitor_in("clean", false);
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert_eq!(monitor.arrival(), None);
        // Nor does a note of an origin without an attempt make one.
        monitor.attempt_from(Origin::Menu);
        monitor.observe(observed("clean", None, false));
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert_eq!(monitor.arrival(), None);
    }

    #[test]
    fn arrival_disconnecting_during_the_attempt_drops_it() {
        let mut monitor = user_connects(Origin::Locations);
        assert_eq!(monitor.begin_disconnect(true), DisconnectStart::Now);
        monitor.finish_connect(&ConnectResult::Connected);
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert_eq!(monitor.arrival(), None);
    }

    #[test]
    fn arrival_unblocking_during_the_attempt_drops_it() {
        let mut monitor = monitor_in("routed", true);
        monitor.begin_connect(BERLIN).unwrap();
        monitor.attempt_from(Origin::Locations);
        assert!(monitor.ask_unblock());
        assert!(monitor.confirm_unblock());
        monitor.finish_connect(&ConnectResult::Connected);
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert_eq!(monitor.arrival(), None);

        let mut monitor = monitor_in("routed", true);
        monitor.begin_connect(BERLIN).unwrap();
        monitor.attempt_from(Origin::Menu);
        assert!(monitor.begin_close_unblock());
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert_eq!(monitor.arrival(), None);
    }

    #[test]
    fn arrival_a_note_only_counts_while_an_attempt_runs() {
        // Blocking, and reconnecting after a change of settings, are not attempts to connect.
        let mut monitor = monitor_in("clean", false);
        assert!(monitor.begin_route(true));
        monitor.attempt_from(Origin::Locations);
        monitor.finish_route(&RouteResult::Routed);
        monitor.observe(observed("routed", None, true));
        monitor.begin_connect(BERLIN).unwrap();
        monitor.finish_connect(&ConnectResult::Connected);
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert_eq!(monitor.arrival(), None);

        let mut monitor = connected_to(NL);
        assert_eq!(monitor.begin_reapply().as_deref(), Some(NL));
        monitor.attempt_from(Origin::Menu);
        assert!(monitor.switch_proceed(Phase::Forward));
        monitor.finish_switch(&SwitchResult::Switched);
        assert_eq!(monitor.arrival(), None);
    }

    #[test]
    fn arrival_two_connections_have_two_numbers_and_their_own_origins() {
        let mut monitor = user_connects(Origin::Locations);
        monitor.finish_connect(&ConnectResult::Connected);
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert_eq!(monitor.arrival(), Some((1, Origin::Locations)));
        assert_eq!(monitor.begin_disconnect(false), DisconnectStart::Now);
        monitor.finish_disconnect(&Ok(()));
        monitor.observe(observed("clean", None, false));
        assert_eq!(
            monitor.arrival(),
            Some((1, Origin::Locations)),
            "an arrival stays until the next"
        );
        monitor.begin_connect(BERLIN).unwrap();
        monitor.attempt_from(Origin::Menu);
        monitor.finish_connect(&ConnectResult::Connected);
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert_eq!(monitor.arrival(), Some((2, Origin::Menu)));
    }

    #[test]
    fn arrival_switch_comes_with_the_new_server() {
        let mut monitor = user_switches(Origin::Locations);
        assert!(monitor.switch_proceed(Phase::Forward));
        assert_eq!(monitor.arrival(), None);
        monitor.finish_switch(&SwitchResult::Switched);
        assert_eq!(monitor.arrival(), Some((1, Origin::Locations)));
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::Connected {
                server: Some(DE.to_owned())
            })
        );
    }

    #[test]
    fn arrival_switch_that_does_not_end_at_the_new_server_never_arrives() {
        let results = [
            SwitchResult::Returned(Error::NotRunning),
            SwitchResult::Refused,
            SwitchResult::Unreachable,
            SwitchResult::Rejected("no".to_owned()),
            SwitchResult::Untested("1.0".to_owned()),
            SwitchResult::NotStarted(Error::NotRunning),
            SwitchResult::Stranded(Error::NotRunning),
            SwitchResult::Unclear(Error::NotRunning),
            SwitchResult::Stopped(Ok(())),
        ];
        for result in results {
            let mut monitor = user_switches(Origin::Locations);
            monitor.switch_proceed(Phase::Forward);
            monitor.finish_switch(&result);
            assert_eq!(monitor.arrival(), None, "{result:?}");
            // Even if the display shows "Connected" again, with the previous server.
            monitor.observe(observed("connected", Some(NL), true));
            assert_eq!(monitor.arrival(), None, "{result:?}");
        }
    }

    #[test]
    fn arrival_the_way_back_shows_connected_without_an_arrival() {
        let mut monitor = user_switches(Origin::Locations);
        monitor.switch_proceed(Phase::Forward);
        monitor.switch_proceed(Phase::Back);
        monitor.finish_switch(&SwitchResult::Returned(Error::NotRunning));
        assert_eq!(
            monitor.display(),
            Some(&DisplayState::Connected {
                server: Some(NL.to_owned())
            })
        );
        assert_eq!(monitor.arrival(), None);
    }

    #[test]
    fn arrival_reconnecting_after_a_change_of_settings_never_arrives() {
        let mut monitor = connected_to(NL);
        monitor.begin_reapply().unwrap();
        monitor.switch_proceed(Phase::Forward);
        monitor.finish_switch(&SwitchResult::Switched);
        assert_eq!(monitor.arrival(), None);
    }

    #[test]
    fn arrival_giving_up_the_switch_never_arrives() {
        let mut monitor = user_switches(Origin::Locations);
        assert!(monitor.abandon_switch(Phrase::raw("already")));
        assert_eq!(monitor.arrival(), None);
        monitor.observe(observed("connected", Some(NL), true));
        assert_eq!(monitor.arrival(), None);
    }

    #[test]
    fn arrival_a_new_target_keeps_the_origin() {
        let mut monitor = user_switches(Origin::Menu);
        assert!(monitor.retarget("fr.hideservers.net"));
        monitor.switch_proceed(Phase::Forward);
        monitor.finish_switch(&SwitchResult::Switched);
        assert_eq!(monitor.arrival(), Some((1, Origin::Menu)));
    }

    #[test]
    fn arrival_disconnecting_during_a_switch_drops_it() {
        let mut monitor = user_switches(Origin::Locations);
        assert_eq!(monitor.begin_disconnect(false), DisconnectStart::Deferred);
        assert!(!monitor.switch_proceed(Phase::Forward));
        monitor.finish_switch(&SwitchResult::Switched);
        monitor.observe(observed("connected", Some(DE), true));
        assert_eq!(monitor.arrival(), None);
    }

    #[test]
    fn arrival_two_switches_have_two_numbers() {
        let mut monitor = user_switches(Origin::Locations);
        monitor.switch_proceed(Phase::Forward);
        monitor.finish_switch(&SwitchResult::Switched);
        assert!(monitor.begin_connect(NL).is_some());
        monitor.attempt_from(Origin::Menu);
        monitor.switch_proceed(Phase::Forward);
        monitor.finish_switch(&SwitchResult::Switched);
        assert_eq!(monitor.arrival(), Some((2, Origin::Menu)));
    }

    /// A restoring that failed for lack of a network, so that "Try again" is offered.
    fn failed_restoring() -> Monitor {
        let mut monitor = restoring_monitor("clean", true);
        let start = Instant::now();
        monitor.restore_tick(start + RESTORE_NETWORK_WAIT + Duration::from_secs(1), true, false);
        assert_eq!(monitor.display(), Some(&DisplayState::Blocked));
        monitor
    }

    #[test]
    fn arrival_try_again_from_the_menu_arrives_when_it_connects() {
        let mut monitor = failed_restoring();
        assert!(monitor.retry_restore());
        monitor.attempt_from(Origin::Menu);
        assert_eq!(monitor.arrival(), None);
        monitor.finish_restore(RestoreOutcome::Connected(BERLIN.to_owned()));
        assert_eq!(monitor.arrival(), Some((1, Origin::Menu)));
    }

    #[test]
    fn arrival_try_again_that_fails_never_arrives() {
        let mut monitor = failed_restoring();
        assert!(monitor.retry_restore());
        monitor.attempt_from(Origin::Menu);
        monitor.finish_restore(RestoreOutcome::Failed(RestoreFailure::NoNetwork));
        assert_eq!(monitor.arrival(), None);
        monitor.observe(observed("connected", Some(BERLIN), true));
        assert_eq!(monitor.arrival(), None);
    }

    #[test]
    fn arrival_try_again_without_an_origin_never_arrives() {
        // The button on the status card is on the overview already.
        let mut monitor = failed_restoring();
        assert!(monitor.retry_restore());
        monitor.finish_restore(RestoreOutcome::Connected(BERLIN.to_owned()));
        assert_eq!(monitor.arrival(), None);
    }

    #[test]
    fn arrival_the_restoring_by_itself_never_arrives() {
        let mut monitor = restoring_monitor("clean", true);
        // A note of an origin does not apply to a restoring at the start.
        monitor.attempt_from(Origin::Menu);
        monitor.finish_restore(RestoreOutcome::Connected(BERLIN.to_owned()));
        assert_eq!(monitor.arrival(), None);

        let mut monitor = monitor_in("routed", true);
        assert!(monitor.restore_after_return(Choice::Best, true));
        monitor.attempt_from(Origin::Menu);
        monitor.finish_restore(RestoreOutcome::Connected(BERLIN.to_owned()));
        assert_eq!(monitor.arrival(), None);
    }

    #[test]
    fn arrival_unblocking_during_a_try_again_drops_it() {
        let mut monitor = failed_restoring();
        assert!(monitor.retry_restore());
        monitor.attempt_from(Origin::Menu);
        assert!(monitor.ask_unblock());
        assert!(monitor.confirm_unblock());
        monitor.finish_restore(RestoreOutcome::Connected(BERLIN.to_owned()));
        assert_eq!(monitor.arrival(), None);
    }

    // --- Response time: counter and situation ---

    fn unreachable_monitor(blocked: bool) -> Monitor {
        let mut monitor = Monitor::new();
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked,
        });
        monitor
    }

    #[test]
    fn situation_per_display() {
        use latency::Situation::{Free, Off, Waiting};
        assert_eq!(Monitor::new().latency_situation(), Waiting, "not known yet");
        assert_eq!(monitor_in("clean", false).latency_situation(), Free);
        assert_eq!(monitor_in("routed", false).latency_situation(), Free);
        assert_eq!(monitor_in("routed", true).latency_situation(), Off, "blocked");
        assert_eq!(monitor_in("connecting", false).latency_situation(), Off);
        assert_eq!(monitor_in("disconnecting", false).latency_situation(), Off);
        assert_eq!(unreachable_monitor(false).latency_situation(), Waiting);
        assert_eq!(unreachable_monitor(true).latency_situation(), Off, "with a block");
        let mut denied = Monitor::new();
        denied.observe(Observation::Failed {
            error: Error::PermissionDenied,
            blocked: false,
        });
        assert!(matches!(denied.latency_situation(), Waiting | Off));
    }

    #[test]
    fn situation_connected_names_host_and_gateway() {
        let mut monitor = Monitor::new();
        monitor.observe(Observation::State {
            state: details_json("connected"),
            blocked: true,
        });
        assert_eq!(
            monitor.latency_situation(),
            latency::Situation::Connected {
                host: "nl.hideservers.net".to_owned(),
                gateway: Some("10.0.0.1".to_owned()),
            }
        );
        // Without the key the gateway is not known yet.
        assert_eq!(
            connected_to_nl().latency_situation(),
            latency::Situation::Connected {
                host: "nl.hideservers.net".to_owned(),
                gateway: None,
            }
        );
        // Connected without a host: no measurement.
        let mut nameless = Monitor::new();
        nameless.observe(observed("connected", None, true));
        assert_eq!(nameless.latency_situation(), latency::Situation::Off);
    }

    #[test]
    fn situation_off_during_an_operation_of_its_own() {
        let mut free = monitor_in("clean", false);
        assert_eq!(free.latency_situation(), latency::Situation::Free);
        free.begin_connect("nl.hideservers.net");
        assert_eq!(free.latency_situation(), latency::Situation::Off);
        let mut routing = monitor_in("clean", false);
        assert!(routing.begin_route(true));
        assert_eq!(routing.latency_situation(), latency::Situation::Off);
    }

    #[test]
    fn situation_off_while_a_restoring_is_expected() {
        let mut monitor = monitor_in("clean", false);
        monitor.expect_restore(Choice::Best, RestoreOrigin::Startup);
        assert!(!monitor.network_allowed());
        assert_eq!(monitor.latency_situation(), latency::Situation::Off);
        assert!(!monitor.may_probe(monitor.epoch()));
        let mut waiting = Monitor::new();
        waiting.expect_restore(Choice::Best, RestoreOrigin::Startup);
        assert_eq!(waiting.latency_situation(), latency::Situation::Off);
    }

    /// Every display lands in exactly one situation, and a new variant is noticed here.
    #[test]
    fn every_display_has_one_situation() {
        use latency::Situation::{Free, Off, Waiting};
        let rows: Vec<(DisplayState, &str)> = vec![
            (DisplayState::NotConnected, "free"),
            (DisplayState::Connecting, "off"),
            (DisplayState::ConnectingBlocked, "off"),
            (
                DisplayState::Connected {
                    server: Some("a.hideservers.net".to_owned()),
                },
                "connected",
            ),
            (DisplayState::Connected { server: None }, "off"),
            (DisplayState::Disconnecting, "off"),
            (
                DisplayState::Switching {
                    target: "b".to_owned(),
                    back: false,
                },
                "off",
            ),
            (DisplayState::Reapplying { back: false }, "off"),
            (DisplayState::Blocked, "off"),
            (DisplayState::ServiceUnreachable, "waiting"),
            (DisplayState::ServiceUnreachableBlocked, "off"),
            (DisplayState::NoPermission, "waiting"),
            (DisplayState::ServiceStarting { blocked: false }, "waiting"),
            (DisplayState::ServiceStarting { blocked: true }, "off"),
            (
                DisplayState::Restoring {
                    step: RestoreStep::Blocking,
                },
                "off",
            ),
            (DisplayState::WakeCheck, "off"),
        ];
        // The match without a wildcard fails to compile when a variant is added, until the table above has it.
        for (display, _) in &rows {
            match display {
                DisplayState::NotConnected
                | DisplayState::Connecting
                | DisplayState::ConnectingBlocked
                | DisplayState::Connected { .. }
                | DisplayState::Disconnecting
                | DisplayState::Switching { .. }
                | DisplayState::Reapplying { .. }
                | DisplayState::Blocked
                | DisplayState::ServiceUnreachable
                | DisplayState::ServiceUnreachableBlocked
                | DisplayState::NoPermission
                | DisplayState::ServiceStarting { .. }
                | DisplayState::Restoring { .. }
                | DisplayState::WakeCheck => {}
            }
        }
        for (display, expected) in rows {
            let mut monitor = Monitor::new();
            monitor.show(display.clone(), None);
            let got = match monitor.latency_situation() {
                Free => "free",
                Off => "off",
                Waiting => "waiting",
                latency::Situation::Connected { .. } => "connected",
            };
            assert_eq!(got, expected, "{display:?}");
        }
    }

    #[test]
    fn the_counter_rises_with_every_change_of_kind_or_server() {
        let mut monitor = Monitor::new();
        let start = monitor.epoch();
        monitor.observe(observed("clean", None, false));
        let free = monitor.epoch();
        assert!(free > start);
        monitor.observe(observed("clean", None, false));
        assert_eq!(monitor.epoch(), free, "the same display keeps it");
        monitor.observe(observed("connected", Some("a.hideservers.net"), true));
        let first = monitor.epoch();
        assert!(first > free, "not connected to connected");
        monitor.observe(observed("connected", Some("a.hideservers.net"), true));
        assert_eq!(monitor.epoch(), first, "same server, same display");
        monitor.observe(observed("connected", Some("b.hideservers.net"), true));
        let second = monitor.epoch();
        assert!(second > first, "another server");
        monitor.observe(observed("routed", None, true));
        assert!(monitor.epoch() > second, "into the block");
    }

    #[test]
    fn a_connection_shown_anew_has_a_new_counter() {
        // After the check that follows a sleep.
        let mut monitor = Monitor::new();
        monitor.observe(connected_with(Some(100), "t1"));
        let before = monitor.epoch();
        assert!(monitor.woke());
        assert!(!monitor.may_probe(before), "nothing is sent during the check");
        monitor.observe(connected_with(Some(100), "t1"));
        monitor.observe(connected_with(Some(250), "t1"));
        assert!(matches!(
            monitor.latency_situation(),
            latency::Situation::Connected { .. }
        ));
        let after = monitor.epoch();
        assert!(after > before && monitor.may_probe(after));
        // After the service was away for a moment.
        monitor.observe(Observation::Failed {
            error: Error::NotRunning,
            blocked: false,
        });
        assert_eq!(monitor.latency_situation(), latency::Situation::Waiting);
        assert!(!monitor.may_probe(after) && !monitor.may_probe(monitor.epoch()));
        monitor.observe(connected_with(Some(300), "t1"));
        assert!(monitor.epoch() > after && monitor.may_probe(monitor.epoch()));
    }

    #[test]
    fn may_probe_ends_with_any_change() {
        let mut monitor = monitor_in("clean", false);
        let epoch = monitor.epoch();
        assert!(monitor.may_probe(epoch));
        assert!(!monitor.may_probe(epoch + 1) && !monitor.may_probe(epoch.wrapping_sub(1)));
        monitor.observe(observed("routed", None, true));
        assert!(!monitor.may_probe(epoch), "the counter moved");
        assert!(!monitor.may_probe(monitor.epoch()), "a block does not measure");
        let mut free = monitor_in("clean", false);
        let epoch = free.epoch();
        free.begin_connect("nl.hideservers.net");
        assert!(!free.may_probe(epoch), "an operation of its own ends it at once");
        let mut connected = connected_to_nl();
        assert!(connected.may_probe(connected.epoch()));
        connected.observe(observed("connected", Some("de.hideservers.net"), true));
        assert!(connected.may_probe(connected.epoch()));
    }
}
