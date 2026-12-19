//! Host per-press pairing credentials and `input_pairing_v2` (C-XINPUT-PAIR).
//!
//! Tracked presses keep a process-wide credential bound to the instance
//! period, control type and X code.  Delivered core and cooked XI2 views are
//! recorded as recipients so a later finish either submits paired releases to
//! exactly those recipients or reports a reasoned cancellation.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

use xserver_wire::generated::core::{ERROR_LENGTH, ERROR_REQUEST, ERROR_VALUE};
use xserver_wire::xi2::{encode_device_event, DeviceEvent};
use xserver_wire::ByteOrder;

use crate::host::Status;
use crate::input::{key_button_motion_event, InputRecord, BUTTON_RELEASE_MASK, KEY_RELEASE_MASK};
use crate::server::{ClientId, ClientState, Server};
use crate::xinput;

static NEXT_PRESS_ID: AtomicU64 = AtomicU64::new(1);

fn allocate_press_id() -> Option<u64> {
    NEXT_PRESS_ID
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            if current == u64::MAX {
                None
            } else {
                Some(current + 1)
            }
        })
        .ok()
}

pub(crate) fn try_next_press_id() -> Option<u64> {
    allocate_press_id()
}

pub const PRESS_OUTCOME_RELEASED: u32 = 1;
pub const PRESS_OUTCOME_CANCELLED: u32 = 2;

pub const PRESS_REASON_NONE: u32 = 0;
pub const PRESS_REASON_HOST_CANCELLED: u32 = 1;
pub const PRESS_REASON_GRAB_BLOCKED: u32 = 2;
pub const PRESS_REASON_UNPROVEN: u32 = 3;
pub const PRESS_REASON_OUTPUT_LIMIT: u32 = 4;

const INPUT_BUTTON_PRESS: u32 = 2;
const INPUT_KEY_PRESS: u32 = 4;

const CORE_BUTTON_RELEASE: u8 = 5;
const CORE_KEY_RELEASE: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PressControl {
    pointer: bool,
    code: u8,
    device: u16,
}

impl PressControl {
    pub(crate) fn button(device: u16, button: u8) -> Self {
        Self {
            pointer: true,
            code: button,
            device,
        }
    }

    pub(crate) fn key(device: u16, keycode: u8) -> Self {
        Self {
            pointer: false,
            code: keycode,
            device,
        }
    }

    pub(crate) fn is_pointer(self) -> bool {
        self.pointer
    }

    pub(crate) fn code(self) -> u8 {
        self.code
    }

    pub(crate) fn device(self) -> u16 {
        self.device
    }

    pub(crate) fn release_core_kind(self) -> u8 {
        if self.is_pointer() {
            CORE_BUTTON_RELEASE
        } else {
            CORE_KEY_RELEASE
        }
    }

    pub(crate) fn release_xi2_evtype(self) -> u16 {
        if self.is_pointer() {
            xinput::BUTTON_RELEASE
        } else {
            xinput::KEY_RELEASE
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PressFamily {
    Core,
    Xi2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PressLocation {
    Queued,
    Frozen,
    Down,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PressRecipient {
    pub(crate) client: ClientId,
    pub(crate) window: u32,
    pub(crate) window_identity: u64,
    pub(crate) family: PressFamily,
    /// Event `deviceid` for XI2 recipients, or the master for core.
    pub(crate) device: u16,
    /// Event `sourceid` for XI2 recipients.
    pub(crate) sourceid: u16,
    /// Authorized X05 slave that produced this view, if any.
    pub(crate) host_input_source: Option<u16>,
    pub(crate) device_generation: u64,
    pub(crate) grab_generation: Option<u64>,
    /// Set permanently once the target left Viewable before finish.
    pub(crate) invalidated: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct TrackedPress {
    pub(crate) period: u64,
    pub(crate) control: PressControl,
    pub(crate) source: Option<u16>,
    pub(crate) location: PressLocation,
    pub(crate) replayed: bool,
    pub(crate) recipients: Vec<PressRecipient>,
}

#[derive(Debug, Default)]
pub(crate) struct PressBook {
    pub(crate) presses: BTreeMap<u64, TrackedPress>,
    /// Credential currently owning each committed down control.
    pub(crate) controls: BTreeMap<PressControl, u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PressFinishOutcome {
    pub outcome: u32,
    pub reason: u32,
    pub release_count: u32,
}

impl Server {
    pub(crate) fn next_grab_generation(&mut self) -> u64 {
        let generation = self.host.seat.next_grab_gen;
        self.host.seat.next_grab_gen = generation.wrapping_add(1).max(1);
        generation
    }

    /// `xsv_inject_tracked_press_v2` (C-XINPUT-PRESS).
    pub fn inject_tracked_press(
        &mut self,
        kind: u32,
        x: i32,
        y: i32,
        keycode: u32,
        button: u32,
        time_ms: u64,
    ) -> Result<u64, Status> {
        let control = match kind {
            INPUT_BUTTON_PRESS => {
                if !(1..=255).contains(&button) {
                    return Err(Status::Invalid);
                }
                PressControl::button(xinput::MASTER_POINTER, button as u8)
            }
            INPUT_KEY_PRESS => {
                if !(1..=255).contains(&keycode) {
                    return Err(Status::Invalid);
                }
                PressControl::key(xinput::MASTER_KEYBOARD, keycode as u8)
            }
            _ => return Err(Status::Invalid),
        };
        if self.host.fatal {
            return Err(Status::Fatal);
        }
        if self.host.stopped {
            return Err(Status::Invalid);
        }
        if !self.host.seat.active
            || self.host.seat.cancel_pending
            || self.host.seat.activate_pending
            || (self.display.enabled && !self.has_active_display_output())
        {
            return Err(Status::Busy);
        }
        if self.host.seat.queue.len() + self.host.seat.frozen.len()
            >= self.host.limits.max_queued_input
        {
            return Err(Status::Limit);
        }
        let Some(press_id) = allocate_press_id() else {
            return Err(Status::Limit);
        };
        let time = time_ms as u32;
        let record = if control.is_pointer() {
            InputRecord::TrackedButtonPress {
                press_id,
                button: control.code(),
                x,
                y,
                time,
                host_time_ms: time_ms,
            }
        } else {
            InputRecord::TrackedKeyPress {
                press_id,
                keycode: control.code(),
                x,
                y,
                time,
                host_time_ms: time_ms,
            }
        };
        self.pressing.presses.insert(
            press_id,
            TrackedPress {
                period: self.host.seat.period,
                control,
                source: None,
                location: PressLocation::Queued,
                replayed: false,
                recipients: Vec::new(),
            },
        );
        self.host.seat.queue.push_back(record);
        self.wake();
        Ok(press_id)
    }

    pub(crate) fn record_press_recipient(
        &mut self,
        press_id: u64,
        client: ClientId,
        window: u32,
        family: PressFamily,
        device: u16,
        sourceid: u16,
        host_input_source: Option<u16>,
        grab_generation: Option<u64>,
    ) {
        let Some(identity) = self.windows.get(&window).map(|record| record.identity) else {
            return;
        };
        let device_generation = self.host.seat.device_generation;
        let Some(press) = self.pressing.presses.get_mut(&press_id) else {
            return;
        };
        if press.recipients.iter().any(|recipient| {
            recipient.client == client
                && recipient.window == window
                && recipient.family == family
                && recipient.device == device
        }) {
            return;
        }
        press.recipients.push(PressRecipient {
            client,
            window,
            window_identity: identity,
            family,
            device,
            sourceid,
            host_input_source,
            device_generation,
            grab_generation,
            invalidated: false,
        });
    }

    /// `xsv_finish_tracked_press_v2` (C-XINPUT-END).
    pub fn finish_tracked_press(
        &mut self,
        press_id: u64,
        time_ms: u64,
        mode: u32,
    ) -> Result<PressFinishOutcome, Status> {
        let outcome = self.finish_tracked_press_inner(press_id, time_ms, mode);
        if outcome.is_ok() {
            self.wake();
        }
        outcome
    }

    fn finish_tracked_press_inner(
        &mut self,
        press_id: u64,
        time_ms: u64,
        mode: u32,
    ) -> Result<PressFinishOutcome, Status> {
        if mode != 1 && mode != 2 {
            return Err(Status::Invalid);
        }
        if press_id == 0 {
            return Err(Status::Invalid);
        }
        if self.host.fatal {
            return Err(Status::Fatal);
        }
        if self.host.stopped {
            return Err(Status::Invalid);
        }
        if self.host.seat.cancel_pending {
            return Err(Status::Busy);
        }
        let Some(press) = self.pressing.presses.get(&press_id).cloned() else {
            return Err(Status::NotFound);
        };
        if press.period != self.host.seat.period {
            self.close_tracked_press(press_id, None);
            return Err(Status::NotFound);
        }
        let time = time_ms as u32;
        if mode == 2 {
            if press.location == PressLocation::Down {
                self.host.seat.set_host_time(time_ms);
            }
            self.close_tracked_press(press_id, None);
            return Ok(PressFinishOutcome {
                outcome: PRESS_OUTCOME_CANCELLED,
                reason: PRESS_REASON_HOST_CANCELLED,
                release_count: 0,
            });
        }
        if press.location == PressLocation::Queued {
            return Err(Status::Again);
        }
        let frozen = if press.control.is_pointer() {
            self.host.seat.pointer_is_frozen()
        } else {
            self.host.seat.keyboard_is_frozen()
        };
        if frozen {
            self.close_tracked_press(press_id, None);
            return Ok(PressFinishOutcome {
                outcome: PRESS_OUTCOME_CANCELLED,
                reason: PRESS_REASON_GRAB_BLOCKED,
                release_count: 0,
            });
        }
        if press.replayed || press.recipients.is_empty() || !self.press_recipients_valid(&press) {
            self.close_tracked_press(press_id, None);
            return Ok(PressFinishOutcome {
                outcome: PRESS_OUTCOME_CANCELLED,
                reason: PRESS_REASON_UNPROVEN,
                release_count: 0,
            });
        }
        if let Err(reason) = self.validate_paired_press(&press) {
            self.close_tracked_press(press_id, None);
            return Ok(PressFinishOutcome {
                outcome: PRESS_OUTCOME_CANCELLED,
                reason,
                release_count: 0,
            });
        }
        let state = self.host.seat.state_mask();
        let snapshot = self.xkb_snapshot();
        let events = match self.build_paired_releases(&press, time, state, snapshot.mods) {
            Ok(events) => events,
            Err(reason) => {
                self.close_tracked_press(press_id, None);
                return Ok(PressFinishOutcome {
                    outcome: PRESS_OUTCOME_CANCELLED,
                    reason,
                    release_count: 0,
                });
            }
        };
        let mut per_client: BTreeMap<ClientId, usize> = BTreeMap::new();
        for (client, bytes) in &events {
            *per_client.entry(*client).or_insert(0) += bytes.len();
        }
        for (client, pending) in &per_client {
            let fits = self
                .clients
                .get(client)
                .map(|record| {
                    record.state == ClientState::Active
                        && record.output.len() + *pending <= self.host.limits.max_output_bytes
                })
                .unwrap_or(false);
            if !fits {
                self.close_tracked_press(press_id, None);
                return Ok(PressFinishOutcome {
                    outcome: PRESS_OUTCOME_CANCELLED,
                    reason: PRESS_REASON_OUTPUT_LIMIT,
                    release_count: 0,
                });
            }
        }
        for (client, bytes) in &events {
            if let Some(record) = self.clients.get_mut(client) {
                record.output.extend_from_slice(bytes);
            }
        }
        let release_count = events.len() as u32;
        self.host.seat.set_host_time(time_ms);
        let notify = (press.control.release_core_kind(), press.control.code());
        self.close_tracked_press(press_id, Some(notify));
        Ok(PressFinishOutcome {
            outcome: PRESS_OUTCOME_RELEASED,
            reason: PRESS_REASON_NONE,
            release_count,
        })
    }

    pub(crate) fn press_recipients_valid(&self, press: &TrackedPress) -> bool {
        press.recipients.iter().all(|recipient| {
            let client_active = self
                .clients
                .get(&recipient.client)
                .map(|client| client.state == ClientState::Active)
                .unwrap_or(false);
            let window_valid = self
                .windows
                .get(&recipient.window)
                .map(|window| {
                    window.identity == recipient.window_identity
                        && !recipient.invalidated
                        && self.window_viewable(recipient.window)
                })
                .unwrap_or(false);
            let master = if press.control.is_pointer() {
                xinput::MASTER_POINTER
            } else {
                xinput::MASTER_KEYBOARD
            };
            let device_valid = match recipient.host_input_source {
                Some(source) => {
                    self.host_input_authorized(source)
                        && recipient.sourceid == source
                        && (recipient.device == source || recipient.device == master)
                }
                None => recipient.device == master,
            };
            client_active
                && window_valid
                && device_valid
                && recipient.device_generation == self.host.seat.device_generation
        })
    }

    /// Records that every recipient whose target window is currently not
    /// viewable can never prove delivery again, even if remapped later.
    pub(crate) fn invalidate_unviewable_press_proofs(&mut self) {
        let invalid: BTreeSet<u32> = self
            .windows
            .keys()
            .copied()
            .filter(|window| !self.window_viewable(*window))
            .collect();
        if invalid.is_empty() {
            return;
        }
        self.host_input_candidates_lost_windows(None, Some(&invalid));
        if self.pressing.presses.is_empty() {
            return;
        }
        for press in self.pressing.presses.values_mut() {
            for recipient in &mut press.recipients {
                if invalid.contains(&recipient.window) {
                    recipient.invalidated = true;
                }
            }
        }
    }

    fn validate_paired_press(&self, press: &TrackedPress) -> Result<(), u32> {
        let control = press.control;
        let core_records: Vec<&PressRecipient> = press
            .recipients
            .iter()
            .filter(|recipient| recipient.family == PressFamily::Core)
            .collect();
        let xi2_records: Vec<&PressRecipient> = press
            .recipients
            .iter()
            .filter(|recipient| recipient.family == PressFamily::Xi2)
            .collect();
        let core_mask = if control.is_pointer() {
            BUTTON_RELEASE_MASK
        } else {
            KEY_RELEASE_MASK
        };
        let core_grab_generation = if control.is_pointer() {
            self.host.seat.pointer_grab.map(|grab| grab.generation)
        } else {
            self.host.seat.keyboard_grab.map(|grab| grab.generation)
        };
        if let Some(generation) = core_grab_generation {
            if core_records
                .iter()
                .any(|recipient| recipient.grab_generation != Some(generation))
            {
                return Err(PRESS_REASON_GRAB_BLOCKED);
            }
            let routed = if control.is_pointer() {
                self.core_pointer_route_targets(BUTTON_RELEASE_MASK)
            } else {
                self.core_keyboard_route_targets(KEY_RELEASE_MASK)
            };
            let original: BTreeSet<(ClientId, u32)> = core_records
                .iter()
                .map(|recipient| (recipient.client, recipient.window))
                .collect();
            if routed != original {
                return Err(PRESS_REASON_GRAB_BLOCKED);
            }
        } else if !core_records.is_empty() {
            for recipient in &core_records {
                if !self.window_selects_for(recipient.client, recipient.window, core_mask) {
                    return Err(PRESS_REASON_UNPROVEN);
                }
            }
        }
        let release_xi2 = control.release_xi2_evtype();
        let mut views: BTreeMap<(u16, u16), Vec<&PressRecipient>> = BTreeMap::new();
        for recipient in &xi2_records {
            views
                .entry((recipient.device, recipient.sourceid))
                .or_default()
                .push(recipient);
        }
        for ((view_device, _), records) in views {
            if records.iter().any(|recipient| {
                recipient
                    .host_input_source
                    .map(|source| !self.host_input_authorized(source))
                    .unwrap_or(false)
            }) {
                return Err(PRESS_REASON_UNPROVEN);
            }
            let xi2_grab = self
                .xi2_grab_for(view_device)
                .filter(|grab| self.windows.contains_key(&grab.window))
                .cloned();
            if let Some(grab) = xi2_grab {
                if records
                    .iter()
                    .any(|recipient| recipient.grab_generation != Some(grab.generation))
                {
                    return Err(PRESS_REASON_GRAB_BLOCKED);
                }
                let routed: BTreeSet<(ClientId, u32)> =
                    match self.xi2_event_target(control.is_pointer()) {
                        Some(target) => self.xi2_route_targets(view_device, release_xi2, target),
                        None => BTreeSet::new(),
                    };
                let original: BTreeSet<(ClientId, u32)> = records
                    .iter()
                    .map(|recipient| (recipient.client, recipient.window))
                    .collect();
                if routed != original {
                    return Err(PRESS_REASON_GRAB_BLOCKED);
                }
            } else {
                for recipient in records {
                    let selected = self
                        .clients
                        .get(&recipient.client)
                        .map(|client| {
                            client.state == ClientState::Active
                                && client
                                    .xi2
                                    .selects(recipient.window, view_device, release_xi2)
                        })
                        .unwrap_or(false);
                    if !selected {
                        return Err(PRESS_REASON_UNPROVEN);
                    }
                }
            }
        }
        Ok(())
    }

    fn build_paired_releases(
        &self,
        press: &TrackedPress,
        time: u32,
        state: u16,
        mods: u8,
    ) -> Result<Vec<(ClientId, Vec<u8>)>, u32> {
        let control = press.control;
        let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
        let root = self.root;
        let mut buttons = vec![0u32];
        for button in &self.host.seat.buttons {
            let bit = u32::from(*button);
            if bit < 32 {
                buttons[0] |= 1 << bit;
            }
        }
        let mut events = Vec::with_capacity(press.recipients.len());
        for recipient in &press.recipients {
            let Some(client) = self.clients.get(&recipient.client) else {
                return Err(PRESS_REASON_UNPROVEN);
            };
            if client.state != ClientState::Active {
                return Err(PRESS_REASON_UNPROVEN);
            }
            let order = client.order.unwrap_or(ByteOrder::Little);
            let sequence = client.last_sequence;
            let Some((origin_x, origin_y)) = self.window_root_origin(recipient.window) else {
                return Err(PRESS_REASON_UNPROVEN);
            };
            let bytes = match recipient.family {
                PressFamily::Core => key_button_motion_event(
                    order,
                    control.release_core_kind(),
                    control.code(),
                    sequence,
                    time,
                    root,
                    recipient.window,
                    0,
                    (pointer.0 as i16, pointer.1 as i16),
                    ((pointer.0 - origin_x) as i16, (pointer.1 - origin_y) as i16),
                    state,
                )
                .to_vec(),
                PressFamily::Xi2 => {
                    let major = self.xi2_major();
                    if major == 0 {
                        return Err(PRESS_REASON_UNPROVEN);
                    }
                    let snapshot = self.xkb_snapshot();
                    let value = DeviceEvent {
                        evtype: control.release_xi2_evtype(),
                        deviceid: recipient.device,
                        sourceid: recipient.sourceid,
                        time,
                        detail: u32::from(control.code()),
                        root,
                        event: recipient.window,
                        child: 0,
                        root_x: crate::xinput::fp1616(pointer.0),
                        root_y: crate::xinput::fp1616(pointer.1),
                        event_x: crate::xinput::fp1616(pointer.0 - origin_x),
                        event_y: crate::xinput::fp1616(pointer.1 - origin_y),
                        mods: u32::from(mods),
                        mod_latched: 0,
                        mod_locked: 0,
                        mod_effective: u32::from(mods),
                        group_base: 0,
                        group_latched: snapshot.latched_group,
                        group_locked: snapshot.locked_group,
                        group_effective: snapshot.group,
                        flags: 0,
                        buttons: buttons.clone(),
                        valuator_bits: Vec::new(),
                        axes: Vec::new(),
                    };
                    encode_device_event(order, major, sequence, &value)
                }
            };
            events.push((recipient.client, bytes));
        }
        Ok(events)
    }

    fn forget_replay_record(&mut self, press_id: u64) {
        if let Some(grab) = self.host.seat.pointer_grab.as_mut() {
            if grab.pointer_freeze_event.and_then(InputRecord::press_id) == Some(press_id) {
                grab.pointer_freeze_event = None;
            }
            if grab.keyboard_freeze_event.and_then(InputRecord::press_id) == Some(press_id) {
                grab.keyboard_freeze_event = None;
            }
        }
        if let Some(grab) = self.host.seat.keyboard_grab.as_mut() {
            if grab.keyboard_freeze_event.and_then(InputRecord::press_id) == Some(press_id) {
                grab.keyboard_freeze_event = None;
            }
        }
    }

    pub(crate) fn close_tracked_press(&mut self, press_id: u64, notify: Option<(u8, u8)>) {
        let Some(press) = self.pressing.presses.remove(&press_id) else {
            return;
        };
        self.host
            .seat
            .queue
            .retain(|record| record.press_id() != Some(press_id));
        self.host
            .seat
            .frozen
            .retain(|record| record.press_id() != Some(press_id));
        self.forget_replay_record(press_id);
        if self.pressing.controls.get(&press.control).copied() != Some(press_id) {
            return;
        }
        let previous = self.xkb_snapshot();
        let pointer = press.control.is_pointer();
        let code = press.control.code();
        if pointer {
            self.host.seat.buttons.remove(&code);
        } else {
            self.host.seat.keys.remove(&code);
        }
        self.host_input_clear_held(pointer, code);
        self.after_control_up(press.control);
        let (event_type, detail) = notify.unwrap_or((0, 0));
        self.xkb_notify_state(previous, event_type, detail);
    }

    fn after_control_up(&mut self, control: PressControl) {
        let pointer = control.is_pointer();
        let code = control.code();
        if pointer {
            if self.host.seat.buttons.is_empty() {
                if self
                    .host
                    .seat
                    .pointer_grab
                    .map(|grab| grab.passive || grab.implicit)
                    .unwrap_or(false)
                {
                    self.host.seat.set_pointer_grab(None);
                }
            }
            self.xi2_end_passive_control_up(control.device(), true, code);
        } else {
            if let Some(grab) = self.host.seat.keyboard_grab {
                let ends = grab.passive
                    && (grab.trigger_key == Some(code)
                        || (grab.trigger_key.is_none() && self.host.seat.keys.is_empty()));
                if ends {
                    self.host.seat.set_keyboard_grab(None);
                }
            }
            self.xi2_end_passive_control_up(control.device(), false, code);
        }
    }

    pub(crate) fn close_press_on_control_release(&mut self, control: PressControl) {
        let Some(press_id) = self.pressing.controls.remove(&control) else {
            return;
        };
        if self.pressing.presses.remove(&press_id).is_some() {
            self.host
                .seat
                .queue
                .retain(|record| record.press_id() != Some(press_id));
            self.host
                .seat
                .frozen
                .retain(|record| record.press_id() != Some(press_id));
            self.forget_replay_record(press_id);
        }
    }

    pub(crate) fn clear_presses(&mut self) {
        self.pressing.presses.clear();
        self.pressing.controls.clear();
    }

    pub(crate) fn discard_press_credentials(&mut self, press_ids: &BTreeSet<u64>) {
        if press_ids.is_empty() {
            return;
        }
        for press_id in press_ids {
            self.pressing.presses.remove(press_id);
            self.forget_replay_record(*press_id);
        }
        self.pressing
            .controls
            .retain(|_, press_id| !press_ids.contains(press_id));
    }

    /// `AllowEvents` (35) for an extended instance.  Other instances keep the
    /// pre-existing BadRequest response.
    pub(crate) fn allow_events(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        if !self.input_pairing {
            self.send_error(id, ERROR_REQUEST, sequence, 35, 35, 0);
            return;
        }
        if frame.len() != 8 || order.u16([frame[2], frame[3]]) != 2 {
            self.send_error(id, ERROR_LENGTH, sequence, frame.len() as u32, 35, 0);
            return;
        }
        let mode = frame[1];
        if mode > 7 {
            self.send_error(id, ERROR_VALUE, sequence, u32::from(mode), 35, 0);
            return;
        }
        let time = order.u32([frame[4], frame[5], frame[6], frame[7]]);
        match mode {
            0 => self.thaw_pointer_async(id, time),
            1 => self.thaw_pointer_once(id, time),
            2 => self.replay_pointer(id, time),
            3 => self.thaw_keyboard_async(id, time),
            4 => self.thaw_keyboard_once(id, time),
            5 => self.replay_keyboard(id, time),
            6 => self.thaw_both(id, time, false),
            _ => self.thaw_both(id, time, true),
        }
    }

    fn allow_time_valid(&self, time: u32, grab_times: &[u64]) -> bool {
        if time == 0 {
            return true;
        }
        let Some(last) = grab_times.iter().copied().max() else {
            return false;
        };
        let current = self.host.seat.host_time_ms.max(last);
        let requested = self.host.seat.host_time_from_wire(time);
        requested >= i128::from(last) && requested <= i128::from(current)
    }

    fn thaw_pointer_async(&mut self, id: ClientId, time: u32) {
        let mut times = Vec::new();
        if let Some(grab) = self.host.seat.pointer_grab {
            if grab.owner == id && grab.pointer_mode == 0 {
                times.push(grab.grab_time);
            }
        }
        if let Some(grab) = self.host.seat.keyboard_grab {
            if grab.owner == id && grab.pointer_mode == 0 {
                times.push(grab.grab_time);
            }
        }
        if times.is_empty() || !self.allow_time_valid(time, &times) {
            return;
        }
        if let Some(grab) = self.host.seat.pointer_grab.as_mut() {
            if grab.owner == id && grab.pointer_mode == 0 {
                grab.pointer_thawed = true;
            }
        }
        if let Some(grab) = self.host.seat.keyboard_grab.as_mut() {
            if grab.owner == id && grab.pointer_mode == 0 {
                grab.pointer_thawed = true;
            }
        }
        self.host.seat.pointer_allow_one = false;
    }

    fn thaw_keyboard_async(&mut self, id: ClientId, time: u32) {
        let mut times = Vec::new();
        if let Some(grab) = self.host.seat.pointer_grab {
            if grab.owner == id && grab.keyboard_mode == 0 {
                times.push(grab.grab_time);
            }
        }
        if let Some(grab) = self.host.seat.keyboard_grab {
            if grab.owner == id && grab.keyboard_mode == 0 {
                times.push(grab.grab_time);
            }
        }
        if times.is_empty() || !self.allow_time_valid(time, &times) {
            return;
        }
        if let Some(grab) = self.host.seat.pointer_grab.as_mut() {
            if grab.owner == id && grab.keyboard_mode == 0 {
                grab.keyboard_thawed = true;
            }
        }
        if let Some(grab) = self.host.seat.keyboard_grab.as_mut() {
            if grab.owner == id && grab.keyboard_mode == 0 {
                grab.keyboard_thawed = true;
            }
        }
        self.host.seat.keyboard_allow_one = false;
    }

    fn thaw_pointer_once(&mut self, id: ClientId, time: u32) {
        if !self.host.seat.pointer_is_frozen() {
            return;
        }
        let mut times = Vec::new();
        if let Some(grab) = self.host.seat.pointer_grab {
            if grab.owner == id && grab.pointer_mode == 0 {
                times.push(grab.grab_time);
            }
        }
        if let Some(grab) = self.host.seat.keyboard_grab {
            if grab.owner == id && grab.pointer_mode == 0 {
                times.push(grab.grab_time);
            }
        }
        if times.is_empty() || !self.allow_time_valid(time, &times) {
            return;
        }
        self.host.seat.pointer_allow_one = true;
    }

    fn thaw_keyboard_once(&mut self, id: ClientId, time: u32) {
        if !self.host.seat.keyboard_is_frozen() {
            return;
        }
        let mut times = Vec::new();
        if let Some(grab) = self.host.seat.keyboard_grab {
            if grab.owner == id && grab.keyboard_mode == 0 {
                times.push(grab.grab_time);
            }
        }
        if let Some(grab) = self.host.seat.pointer_grab {
            if grab.owner == id && grab.keyboard_mode == 0 {
                times.push(grab.grab_time);
            }
        }
        if times.is_empty() || !self.allow_time_valid(time, &times) {
            return;
        }
        self.host.seat.keyboard_allow_one = true;
    }

    fn thaw_both(&mut self, id: ClientId, time: u32, once: bool) {
        if !self.host.seat.pointer_is_frozen() || !self.host.seat.keyboard_is_frozen() {
            return;
        }
        let pointer_frozen_by_client = self
            .host
            .seat
            .pointer_grab
            .map(|grab| grab.owner == id && grab.pointer_mode == 0)
            .unwrap_or(false)
            || self
                .host
                .seat
                .keyboard_grab
                .map(|grab| grab.owner == id && grab.pointer_mode == 0)
                .unwrap_or(false);
        let keyboard_frozen_by_client = self
            .host
            .seat
            .keyboard_grab
            .map(|grab| grab.owner == id && grab.keyboard_mode == 0)
            .unwrap_or(false)
            || self
                .host
                .seat
                .pointer_grab
                .map(|grab| grab.owner == id && grab.keyboard_mode == 0)
                .unwrap_or(false);
        if !pointer_frozen_by_client || !keyboard_frozen_by_client {
            return;
        }
        let mut times = Vec::new();
        if let Some(grab) = self.host.seat.pointer_grab {
            if grab.owner == id {
                times.push(grab.grab_time);
            }
        }
        if let Some(grab) = self.host.seat.keyboard_grab {
            if grab.owner == id {
                times.push(grab.grab_time);
            }
        }
        if !self.allow_time_valid(time, &times) {
            return;
        }
        if once {
            self.host.seat.pointer_allow_one = true;
            self.host.seat.keyboard_allow_one = true;
            return;
        }
        if let Some(grab) = self.host.seat.pointer_grab.as_mut() {
            if grab.owner == id {
                if grab.pointer_mode == 0 {
                    grab.pointer_thawed = true;
                }
                if grab.keyboard_mode == 0 {
                    grab.keyboard_thawed = true;
                }
            }
        }
        if let Some(grab) = self.host.seat.keyboard_grab.as_mut() {
            if grab.owner == id {
                if grab.pointer_mode == 0 {
                    grab.pointer_thawed = true;
                }
                if grab.keyboard_mode == 0 {
                    grab.keyboard_thawed = true;
                }
            }
        }
        self.host.seat.pointer_allow_one = false;
        self.host.seat.keyboard_allow_one = false;
    }

    fn replay_pointer(&mut self, id: ClientId, time: u32) {
        let Some(grab) = self.host.seat.pointer_grab else {
            return;
        };
        if grab.owner != id || !self.host.seat.pointer_is_frozen() {
            return;
        }
        let Some(record) = grab.pointer_freeze_event else {
            return;
        };
        if !self.allow_time_valid(time, &[grab.grab_time]) {
            return;
        }
        self.host.seat.set_pointer_grab(None);
        self.mark_press_replayed(record);
        self.replay_delivered(record, true);
    }

    fn replay_keyboard(&mut self, id: ClientId, time: u32) {
        let Some(grab) = self.host.seat.keyboard_grab else {
            return;
        };
        if grab.owner != id || !self.host.seat.keyboard_is_frozen() {
            return;
        }
        let Some(record) = grab.keyboard_freeze_event else {
            return;
        };
        if !self.allow_time_valid(time, &[grab.grab_time]) {
            return;
        }
        self.host.seat.set_keyboard_grab(None);
        self.mark_press_replayed(record);
        self.replay_delivered(record, false);
    }

    pub(crate) fn mark_press_replayed(&mut self, record: InputRecord) {
        if let Some(press_id) = record.press_id() {
            if let Some(press) = self.pressing.presses.get_mut(&press_id) {
                press.replayed = true;
            }
        }
    }

    pub(crate) fn replay_delivered(&mut self, record: InputRecord, pointer: bool) {
        let bit = if pointer { 1u8 } else { 2u8 };
        self.host.seat.time_ms = record.time();
        self.replay_ignore |= bit;
        let previous_xi2_replaying = self.xi2_replaying;
        self.xi2_replaying = true;
        let state = self.host.seat.state_mask();
        match record {
            InputRecord::Motion { x, y, .. } => {
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
            }
            InputRecord::ButtonPress { button, x, y, .. }
            | InputRecord::TrackedButtonPress { button, x, y, .. } => {
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
                self.emit_button(button, true, state, None);
            }
            InputRecord::ButtonRelease { button, x, y, .. } => {
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
                self.emit_button(button, false, state, None);
            }
            InputRecord::KeyPress { keycode, x, y, .. }
            | InputRecord::TrackedKeyPress { keycode, x, y, .. } => {
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.emit_key(keycode, true, state, None);
            }
            InputRecord::KeyRelease { keycode, x, y, .. } => {
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.emit_key(keycode, false, state, None);
            }
            InputRecord::X05Motion { device, x, y, .. } => {
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
                let window = self.pointer_target();
                let _ = self.emit_xi2_device_full(
                    crate::xinput::MOTION,
                    0,
                    device,
                    device,
                    Some(device),
                    window,
                    vec![0, 0],
                    Vec::new(),
                    None,
                );
                if !self.host_input_slave_grabbed(device) {
                    let delivered = self.emit_xi2_device_full(
                        crate::xinput::MOTION,
                        0,
                        crate::xinput::MASTER_POINTER,
                        device,
                        Some(device),
                        window,
                        vec![0, 0],
                        Vec::new(),
                        None,
                    );
                    if !delivered {
                        self.emit_host_core_pointer(6, 0, crate::input::POINTER_MOTION_MASK);
                    }
                }
            }
            InputRecord::X05ButtonPress {
                device,
                button,
                x,
                y,
                ..
            } => {
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
                let window = self.pointer_target();
                let _ = self.emit_xi2_device_full(
                    crate::xinput::BUTTON_PRESS,
                    u32::from(button),
                    device,
                    device,
                    Some(device),
                    window,
                    Vec::new(),
                    Vec::new(),
                    None,
                );
                if !self.host_input_slave_grabbed(device) {
                    let delivered = self.emit_xi2_device_full(
                        crate::xinput::BUTTON_PRESS,
                        u32::from(button),
                        crate::xinput::MASTER_POINTER,
                        device,
                        Some(device),
                        window,
                        Vec::new(),
                        Vec::new(),
                        None,
                    );
                    if !delivered {
                        self.emit_host_core_pointer(4, button, crate::input::BUTTON_PRESS_MASK);
                    }
                }
            }
            InputRecord::HostButtonRelease {
                device,
                button,
                x,
                y,
                ..
            } => {
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
                let window = self.pointer_target();
                let _ = self.emit_xi2_device_full(
                    crate::xinput::BUTTON_RELEASE,
                    u32::from(button),
                    device,
                    device,
                    Some(device),
                    window,
                    Vec::new(),
                    Vec::new(),
                    None,
                );
                if !self.host_input_slave_grabbed(device) {
                    let delivered = self.emit_xi2_device_full(
                        crate::xinput::BUTTON_RELEASE,
                        u32::from(button),
                        crate::xinput::MASTER_POINTER,
                        device,
                        Some(device),
                        window,
                        Vec::new(),
                        Vec::new(),
                        None,
                    );
                    if !delivered {
                        self.emit_host_core_pointer(5, button, crate::input::BUTTON_RELEASE_MASK);
                    }
                }
            }
            InputRecord::X05KeyPress {
                device, keycode, ..
            } => {
                let window = self.key_target();
                let _ = self.emit_xi2_device_full(
                    crate::xinput::KEY_PRESS,
                    u32::from(keycode),
                    device,
                    device,
                    Some(device),
                    window,
                    Vec::new(),
                    Vec::new(),
                    None,
                );
                if !self.host_input_slave_grabbed(device) {
                    let delivered = self.emit_xi2_device_full(
                        crate::xinput::KEY_PRESS,
                        u32::from(keycode),
                        crate::xinput::MASTER_KEYBOARD,
                        device,
                        Some(device),
                        window,
                        Vec::new(),
                        Vec::new(),
                        None,
                    );
                    if !delivered {
                        let state = self.host_input_state_mask();
                        self.emit_host_core_key(keycode, true, state);
                    }
                }
            }
            InputRecord::X05KeyRelease {
                device, keycode, ..
            } => {
                let window = self.key_target();
                let _ = self.emit_xi2_device_full(
                    crate::xinput::KEY_RELEASE,
                    u32::from(keycode),
                    device,
                    device,
                    Some(device),
                    window,
                    Vec::new(),
                    Vec::new(),
                    None,
                );
                if !self.host_input_slave_grabbed(device) {
                    let delivered = self.emit_xi2_device_full(
                        crate::xinput::KEY_RELEASE,
                        u32::from(keycode),
                        crate::xinput::MASTER_KEYBOARD,
                        device,
                        Some(device),
                        window,
                        Vec::new(),
                        Vec::new(),
                        None,
                    );
                    if !delivered {
                        let state = self.host_input_state_mask();
                        self.emit_host_core_key(keycode, false, state);
                    }
                }
            }
            InputRecord::X05Scroll { .. }
            | InputRecord::X05ScrollButton { .. }
            | InputRecord::X05Touch { .. }
            | InputRecord::X05SetGroup { .. } => {}
        }
        self.xi2_replaying = previous_xi2_replaying;
        self.replay_ignore &= !bit;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{BUTTON_PRESS_MASK, BUTTON_RELEASE_MASK};
    use crate::server::{ClientState, ServerConfig};
    use std::os::unix::net::UnixStream;
    use xserver_wire::ByteOrder;

    #[test]
    fn output_budget_shortfall_cancels_release_and_keeps_connection() {
        let mut config = ServerConfig::new(b"pairing-test".to_vec());
        config.embedded = true;
        config.input_pairing = true;
        config.limits.max_output_bytes = 64;
        let mut server = Server::new(config).expect("server starts");
        let (stream, _peer) = UnixStream::pair().expect("socketpair");
        let client = server.adopt(stream).expect("adopt");
        {
            let record = server.clients.get_mut(&client).expect("client");
            record.state = ClientState::Active;
            record.order = Some(ByteOrder::Little);
        }
        let root = server.root;
        server
            .windows
            .get_mut(&root)
            .expect("root")
            .selections
            .insert(client, BUTTON_PRESS_MASK | BUTTON_RELEASE_MASK);
        assert_eq!(server.inject_input(6, 10, 10, 0, 0, 1), Status::Ok);
        for _ in 0..4 {
            let _ = server.dispatch(16);
        }
        let press_id = server
            .inject_tracked_press(2, 10, 10, 0, 1, 2)
            .expect("tracked press queues");
        for _ in 0..4 {
            let _ = server.dispatch(16);
        }
        {
            let record = server.clients.get_mut(&client).expect("client");
            record.output = vec![0; 40];
            record.overflow = false;
        }
        let outcome = server
            .finish_tracked_press(press_id, 5, 1)
            .expect("budget shortfall reports cancelled");
        assert_eq!(outcome.outcome, PRESS_OUTCOME_CANCELLED);
        assert_eq!(outcome.reason, PRESS_REASON_OUTPUT_LIMIT);
        assert_eq!(outcome.release_count, 0);
        let record = server.clients.get(&client).expect("client");
        assert_eq!(record.state, ClientState::Active);
        assert!(!record.overflow);
        assert_eq!(record.output.len(), 40);
        assert!(!server.host.seat.buttons.contains(&1));
        assert!(server.pressing.presses.is_empty());
    }

    #[test]
    fn multi_receiver_output_shortfall_cancels_without_delivering_any_release() {
        use crate::profile::{PROFILE_CORE_MODERN, PROFILE_XI2_MODERN};
        use crate::xinput::MASTER_POINTER;
        let mut config = ServerConfig::new(b"pairing-budget".to_vec());
        config.embedded = true;
        config.input_pairing = true;
        config.profiles = PROFILE_CORE_MODERN | PROFILE_XI2_MODERN;
        let mut registry = crate::registry::ExtensionRegistry::new();
        registry
            .register(crate::registry::generic_event_extension())
            .expect("GE descriptor");
        registry
            .register(crate::registry::xinput_modern_extension())
            .expect("XI2 descriptor");
        config.registry = registry;
        config.limits.max_output_bytes = 256;
        let max_output = config.limits.max_output_bytes;
        let mut server = Server::new(config).expect("server starts");
        let root = server.root;
        let mut peers = Vec::new();
        for index in 0..2 {
            let (stream, peer) = UnixStream::pair().expect("socketpair");
            peers.push(peer);
            let client = server.adopt(stream).expect("adopt");
            {
                let record = server.clients.get_mut(&client).expect("client");
                record.state = ClientState::Active;
                record.order = Some(ByteOrder::Little);
                if index == 1 {
                    record.xi2.selections.insert(
                        (root, MASTER_POINTER),
                        vec![
                            (1 << crate::xinput::BUTTON_PRESS)
                                | (1 << crate::xinput::BUTTON_RELEASE),
                        ],
                    );
                }
            }
            if index == 0 {
                server
                    .windows
                    .get_mut(&root)
                    .expect("root")
                    .selections
                    .insert(client, BUTTON_PRESS_MASK | BUTTON_RELEASE_MASK);
            }
        }
        assert_eq!(server.inject_input(6, 10, 10, 0, 0, 1), Status::Ok);
        for _ in 0..4 {
            let _ = server.dispatch(16);
        }
        let press_id = server
            .inject_tracked_press(2, 10, 10, 0, 1, 2)
            .expect("tracked press queues");
        for _ in 0..4 {
            let _ = server.dispatch(16);
        }
        let recipients = server
            .pressing
            .presses
            .get(&press_id)
            .expect("press")
            .recipients
            .len();
        assert_eq!(
            recipients, 2,
            "both subscribed views must receive the press"
        );
        let ids: Vec<ClientId> = server.clients.keys().copied().collect();
        let tight = ids[0];
        let ample = ids[1];
        {
            let record = server.clients.get_mut(&tight).expect("tight client");
            record.output = vec![0; max_output - 16];
            record.overflow = false;
        }
        {
            let record = server.clients.get_mut(&ample).expect("ample client");
            record.output.clear();
            record.overflow = false;
        }
        let tight_before = server.clients[&tight].output.len();
        let outcome = server
            .finish_tracked_press(press_id, 5, 1)
            .expect("multi-recipient budget reports cancelled");
        assert_eq!(outcome.outcome, PRESS_OUTCOME_CANCELLED);
        assert_eq!(outcome.reason, PRESS_REASON_OUTPUT_LIMIT);
        assert_eq!(outcome.release_count, 0);
        let tight_client = &server.clients[&tight];
        let ample_client = &server.clients[&ample];
        assert_eq!(tight_client.state, ClientState::Active);
        assert_eq!(ample_client.state, ClientState::Active);
        assert!(!tight_client.overflow);
        assert!(!ample_client.overflow);
        assert_eq!(
            tight_client.output.len(),
            tight_before,
            "cancelled group changed the tight client's outbound stream"
        );
        assert!(
            ample_client.output.is_empty(),
            "partial group delivery reached the second client"
        );
        assert!(!server.host.seat.buttons.contains(&1));
        assert!(server.pressing.presses.is_empty());
        assert!(matches!(
            server.finish_tracked_press(press_id, 6, 1),
            Err(Status::NotFound)
        ));
        drop(peers);
    }

    #[test]
    fn allow_events_once_latches_only_a_reported_pointer_press() {
        use crate::input::PointerGrab;
        let mut config = ServerConfig::new(b"pairing-replay".to_vec());
        config.embedded = true;
        config.input_pairing = true;
        let mut server = Server::new(config).expect("server starts");
        let (stream, _peer) = UnixStream::pair().expect("socketpair");
        let client = server.adopt(stream).expect("adopt");
        let root = server.root;
        {
            let record = server.clients.get_mut(&client).expect("client");
            record.state = ClientState::Active;
            record.order = Some(ByteOrder::Little);
            server
                .windows
                .get_mut(&root)
                .expect("root")
                .selections
                .insert(client, BUTTON_PRESS_MASK);
        }
        assert_eq!(server.inject_input(6, 10, 10, 0, 0, 1), Status::Ok);
        for _ in 0..4 {
            let _ = server.dispatch(16);
        }
        let generation = server.next_grab_generation();
        server.host.seat.set_pointer_grab(Some(PointerGrab {
            owner: client,
            window: root,
            owner_events: false,
            event_mask: 0,
            passive: false,
            implicit: false,
            pointer_mode: 0,
            keyboard_mode: 1,
            generation,
            grab_time: 1,
            pointer_thawed: false,
            keyboard_thawed: false,
            pointer_freeze_event: None,
            keyboard_freeze_event: None,
        }));
        server.host.seat.pointer_allow_one = true;
        assert_eq!(server.inject_input(2, 10, 10, 0, 1, 2), Status::Ok);
        for _ in 0..4 {
            let _ = server.dispatch(16);
        }
        {
            let grab = server.host.seat.pointer_grab.expect("grab remains");
            assert!(
                grab.pointer_freeze_event.is_none(),
                "an undelivered press became the replay trigger"
            );
        }
        assert!(server.host.seat.pointer_allow_one);
        server
            .clients
            .get_mut(&client)
            .expect("client")
            .output
            .clear();
        let frame = [35u8, 2, 2, 0, 2, 0, 0, 0];
        server.allow_events(client, ByteOrder::Little, 1, &frame);
        assert!(
            server.clients[&client].output.is_empty(),
            "ReplayPointer replayed a press that was never reported"
        );
        assert!(server.host.seat.pointer_allow_one);
    }
}
