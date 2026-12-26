//! SYNC 3.1 counters, fences and parked waits (C-X03-WIRE).
//!
//! `Await` and `AwaitFence` only register a condition on the owner thread.
//! The requesting connection parks: later complete frames are buffered up to
//! 64 frames / 1 MiB and are executed in order once the wait settles.

use std::collections::{BTreeMap, VecDeque};
use std::os::fd::{OwnedFd, RawFd};
use std::time::Duration;

use xserver_wire::generated::core::{
    ERROR_ACCESS, ERROR_ALLOC, ERROR_DRAWABLE, ERROR_IDCHOICE, ERROR_IMPLEMENTATION, ERROR_REQUEST,
    ERROR_VALUE,
};
use xserver_wire::sync::{
    decode_sync_await_fence_request, decode_sync_await_request, decode_sync_change_counter_request,
    decode_sync_counter_request, decode_sync_create_counter_request,
    decode_sync_create_fence_request, decode_sync_fence_request, decode_sync_initialize_request,
    decode_sync_list_system_counters_request, decode_sync_set_counter_request,
    encode_sync_initialize_reply, encode_sync_list_system_counters_reply,
    encode_sync_query_counter_reply, encode_sync_query_fence_reply,
};
use xserver_wire::ByteOrder;

use crate::server::{owns_xid, ClientId, Server};

/// Across-instance waiter bound (C-X03-WIRE).
pub(crate) const WAIT_LIMIT: usize = 256;
/// Per-connection parked complete frames (C-X03-WIRE).
pub(crate) const PARKED_FRAME_LIMIT: usize = 64;
/// Per-connection parked bytes (C-X03-WIRE).
pub(crate) const PARKED_BYTE_LIMIT: usize = 1024 * 1024;
/// Each wait's monotonic deadline (C-X03-WIRE).
pub(crate) const WAIT_DEADLINE_NS: u64 = 30_000_000_000;

const WAIT_ABSOLUTE: u32 = 0;
const WAIT_RELATIVE: u32 = 1;
const TEST_POSITIVE_TRANSITION: u32 = 0;
const TEST_NEGATIVE_TRANSITION: u32 = 1;
const TEST_POSITIVE_COMPARISON: u32 = 2;
const TEST_NEGATIVE_COMPARISON: u32 = 3;

pub(crate) struct CounterRecord {
    pub(crate) owner: ClientId,
    pub(crate) value: i64,
}

pub(crate) struct FenceRecord {
    pub(crate) owner: ClientId,
    pub(crate) triggered: bool,
    /// Shared X fence (4-byte shared memory) for a DRI3-imported fence;
    /// `None` for a SYNC-created server-side fence (C-X03-WIRE).
    pub(crate) shared: Option<crate::gpu::SharedFence>,
}

impl FenceRecord {
    pub(crate) fn refresh(&mut self) -> bool {
        if let Some(shared) = &self.shared {
            // A DRI3-imported fence is authoritative in the shared word: the
            // client can reset it, so the cached flag must never outlive a
            // read of the current state (C-X03-WIRE).
            self.triggered = shared.query();
            return self.triggered;
        }
        self.triggered
    }

    pub(crate) fn trigger(&mut self) {
        if let Some(shared) = &self.shared {
            shared.trigger();
        }
        self.triggered = true;
    }

    pub(crate) fn reset(&mut self) {
        if let Some(shared) = &self.shared {
            shared.reset();
        }
        self.triggered = false;
    }

    pub(crate) fn shared_fd(&self) -> Option<RawFd> {
        self.shared.as_ref().map(|shared| shared.raw_fd())
    }
}

pub(crate) struct SyncobjRecord {
    pub(crate) owner: ClientId,
    pub(crate) device_id: u64,
    pub(crate) handle: u32,
    /// Kept alive for as long as the syncobj handle exists.
    #[allow(dead_code)]
    pub(crate) fd: OwnedFd,
    pub(crate) mock_point: u64,
}

#[derive(Clone)]
struct WaitConditionState {
    counter: u32,
    test_type: u32,
    target: i64,
    last_value: i64,
}

impl WaitConditionState {
    fn satisfied(&self, value: i64) -> bool {
        match self.test_type {
            TEST_POSITIVE_COMPARISON => value >= self.target,
            TEST_NEGATIVE_COMPARISON => value <= self.target,
            TEST_POSITIVE_TRANSITION => self.last_value < self.target && value >= self.target,
            TEST_NEGATIVE_TRANSITION => self.last_value > self.target && value <= self.target,
            _ => false,
        }
    }
}

pub(crate) struct SyncWaiter {
    pub(crate) sequence: u16,
    pub(crate) opcode: u8,
    pub(crate) minor: u16,
    pub(crate) deadline_ns: u64,
    /// `None` for AwaitFence, `Some` for Await (counter conditions, OR).
    conditions: Option<Vec<WaitConditionState>>,
    fences: Vec<u32>,
}

pub(crate) struct SyncState {
    pub(crate) counters: BTreeMap<u32, CounterRecord>,
    pub(crate) fences: BTreeMap<u32, FenceRecord>,
    pub(crate) syncobjs: BTreeMap<u32, SyncobjRecord>,
    pub(crate) waiters: BTreeMap<ClientId, SyncWaiter>,
    pub(crate) parked: BTreeMap<ClientId, VecDeque<crate::server::ParkedRequest>>,
}

impl Default for SyncState {
    fn default() -> Self {
        Self {
            counters: BTreeMap::new(),
            fences: BTreeMap::new(),
            syncobjs: BTreeMap::new(),
            waiters: BTreeMap::new(),
            parked: BTreeMap::new(),
        }
    }
}

pub(crate) fn fd_readable(fd: RawFd) -> bool {
    #[repr(C)]
    struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }
    const POLLIN: i16 = 0x001;
    extern "C" {
        fn poll(fds: *mut PollFd, count: u64, timeout: i32) -> i32;
    }
    let mut entry = PollFd {
        fd,
        events: POLLIN,
        revents: 0,
    };
    // SAFETY: `entry` is a live C-layout record; timeout zero never blocks.
    let ready = unsafe { poll(&mut entry, 1, 0) };
    ready > 0 && (entry.revents & (POLLIN | 0x010)) != 0
}

impl Server {
    fn sync_error_base(&self) -> u8 {
        self.registry
            .find_name(b"SYNC")
            .map(|extension| extension.error_base)
            .flatten()
            .unwrap_or(128)
    }

    fn bad_counter(&mut self, id: ClientId, sequence: u16, counter: u32, opcode: u8, minor: u16) {
        let code = self.sync_error_base();
        self.send_error(id, code, sequence, counter, opcode, minor);
    }

    pub(crate) fn sync_paused(&self, id: ClientId) -> bool {
        self.clients
            .get(&id)
            .map(|client| client.sync_paused)
            .unwrap_or(false)
    }

    pub(crate) fn handle_sync(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        match minor {
            0 => self.sync_initialize(id, order, sequence, opcode, minor, frame),
            1 => self.sync_list_system_counters(id, order, sequence, opcode, minor, frame),
            2 => self.sync_create_counter(id, order, sequence, opcode, minor, frame),
            3 => self.sync_set_counter(id, order, sequence, opcode, minor, frame, false),
            4 => self.sync_set_counter(id, order, sequence, opcode, minor, frame, true),
            5 => self.sync_query_counter(id, order, sequence, opcode, minor, frame),
            6 => self.sync_destroy_counter(id, order, sequence, opcode, minor, frame),
            7 => self.sync_await(id, order, sequence, opcode, minor, frame),
            14 => self.sync_create_fence(id, order, sequence, opcode, minor, frame),
            15 => self.sync_trigger_fence(id, order, sequence, opcode, minor, frame),
            16 => self.sync_reset_fence(id, order, sequence, opcode, minor, frame),
            17 => self.sync_destroy_fence(id, order, sequence, opcode, minor, frame),
            18 => self.sync_query_fence(id, order, sequence, opcode, minor, frame),
            19 => self.sync_await_fence(id, order, sequence, opcode, minor, frame),
            _ => self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor),
        }
    }

    fn sync_initialize(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_sync_initialize_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let (major, minor_version) = if request.desired_major_version < 3 {
            (request.desired_major_version, request.desired_minor_version)
        } else if request.desired_major_version > 3 {
            (3, 1)
        } else {
            (3, request.desired_minor_version.min(1))
        };
        if let Some(client) = self.clients.get_mut(&id) {
            client.sync_version = Some((major, minor_version));
        }
        match encode_sync_initialize_reply(order, sequence, major, minor_version) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn sync_list_system_counters(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        if let Err(error) = decode_sync_list_system_counters_request(order, frame) {
            self.send_wire_error(id, order, sequence, opcode, minor, error);
            return;
        }
        match encode_sync_list_system_counters_reply(order, sequence) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn sync_create_counter(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_sync_create_counter_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let eligible = self
            .clients
            .get(&id)
            .map(|client| owns_xid(client, request.id))
            .unwrap_or(false);
        if !eligible || self.resource_used(request.id) {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.id, opcode, minor);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        self.sync.counters.insert(
            request.id,
            CounterRecord {
                owner: id,
                value: request.initial_value,
            },
        );
        self.consume_grant(id, request.id);
    }

    fn sync_counter_owned(
        &mut self,
        id: ClientId,
        counter: u32,
        sequence: u16,
        opcode: u8,
        minor: u16,
    ) -> Option<i64> {
        match self.sync.counters.get(&counter) {
            None => {
                self.bad_counter(id, sequence, counter, opcode, minor);
                None
            }
            Some(record) if record.owner != id => {
                self.send_error(id, ERROR_ACCESS, sequence, counter, opcode, minor);
                None
            }
            Some(record) => Some(record.value),
        }
    }

    fn sync_set_counter(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
        change: bool,
    ) {
        let request = match if change {
            decode_sync_change_counter_request(order, frame)
        } else {
            decode_sync_set_counter_request(order, frame)
        } {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if self
            .sync_counter_owned(id, request.counter, sequence, opcode, minor)
            .is_none()
        {
            return;
        }
        if let Some(record) = self.sync.counters.get_mut(&request.counter) {
            record.value = if change {
                record.value.saturating_add(request.value)
            } else {
                request.value
            };
        }
        self.flush_due_sync();
    }

    fn sync_query_counter(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_sync_counter_request(order, frame, minor as u8) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let Some(value) = self.sync_counter_owned(id, request.counter, sequence, opcode, minor)
        else {
            return;
        };
        match encode_sync_query_counter_reply(order, sequence, value) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn sync_destroy_counter(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_sync_counter_request(order, frame, minor as u8) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        match self.sync.counters.get(&request.counter) {
            None => {
                self.bad_counter(id, sequence, request.counter, opcode, minor);
                return;
            }
            Some(record) if record.owner != id => {
                self.send_error(id, ERROR_ACCESS, sequence, request.counter, opcode, minor);
                return;
            }
            Some(_) => {}
        }
        let affected: Vec<ClientId> = self
            .sync
            .waiters
            .iter()
            .filter(|(_, waiter)| {
                waiter.conditions.as_ref().is_some_and(|conditions| {
                    conditions.iter().any(|c| c.counter == request.counter)
                })
            })
            .map(|(client, _)| *client)
            .collect();
        for client in affected {
            self.fail_sync_waiter(client);
        }
        self.sync.counters.remove(&request.counter);
    }

    fn sync_await(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let conditions = match decode_sync_await_request(order, frame) {
            Ok(conditions) => conditions,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let mut resolved = Vec::with_capacity(conditions.len());
        let mut immediate = conditions.is_empty();
        for condition in conditions {
            let trigger = condition.trigger;
            if trigger.wait_type != WAIT_ABSOLUTE && trigger.wait_type != WAIT_RELATIVE {
                self.send_error(id, ERROR_VALUE, sequence, trigger.wait_type, opcode, minor);
                return;
            }
            if trigger.test_type > TEST_NEGATIVE_COMPARISON {
                self.send_error(id, ERROR_VALUE, sequence, trigger.test_type, opcode, minor);
                return;
            }
            let Some(current) =
                self.sync_counter_owned(id, trigger.counter, sequence, opcode, minor)
            else {
                return;
            };
            let target = if trigger.wait_type == WAIT_RELATIVE {
                current.saturating_add(trigger.wait_value)
            } else {
                trigger.wait_value
            };
            let state = WaitConditionState {
                counter: trigger.counter,
                test_type: trigger.test_type,
                target,
                last_value: current,
            };
            if matches!(
                trigger.test_type,
                TEST_POSITIVE_COMPARISON | TEST_NEGATIVE_COMPARISON
            ) && state.satisfied(current)
            {
                immediate = true;
            }
            resolved.push(state);
        }
        if immediate {
            return;
        }
        if self.sync.waiters.contains_key(&id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        if self.sync.waiters.len() >= WAIT_LIMIT {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        let deadline_ns = self.display_now_ns().saturating_add(WAIT_DEADLINE_NS);
        self.sync.waiters.insert(
            id,
            SyncWaiter {
                sequence,
                opcode,
                minor,
                deadline_ns,
                conditions: Some(resolved),
                fences: Vec::new(),
            },
        );
        self.park_sync_client(id);
    }

    fn sync_await_fence(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let fences = match decode_sync_await_fence_request(order, frame) {
            Ok(fences) => fences,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        for fence in &fences {
            match self.sync.fences.get_mut(fence) {
                None => {
                    self.send_error(id, ERROR_VALUE, sequence, *fence, opcode, minor);
                    return;
                }
                Some(record) if record.owner != id => {
                    self.send_error(id, ERROR_ACCESS, sequence, *fence, opcode, minor);
                    return;
                }
                Some(record) => {
                    record.refresh();
                }
            }
        }
        let immediate = fences.is_empty()
            || fences.iter().all(|fence| {
                self.sync
                    .fences
                    .get(fence)
                    .map(|record| record.triggered)
                    .unwrap_or(false)
            });
        if immediate {
            return;
        }
        if self.sync.waiters.contains_key(&id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        if self.sync.waiters.len() >= WAIT_LIMIT {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        let deadline_ns = self.display_now_ns().saturating_add(WAIT_DEADLINE_NS);
        self.sync.waiters.insert(
            id,
            SyncWaiter {
                sequence,
                opcode,
                minor,
                deadline_ns,
                conditions: None,
                fences,
            },
        );
        self.park_sync_client(id);
    }

    fn busy_fence(
        &mut self,
        id: ClientId,
        fence: u32,
        sequence: u16,
        opcode: u8,
        minor: u16,
    ) -> Option<&mut FenceRecord> {
        match self.sync.fences.get(&fence) {
            None => {
                self.send_error(id, ERROR_VALUE, sequence, fence, opcode, minor);
                None
            }
            Some(record) if record.owner != id => {
                self.send_error(id, ERROR_ACCESS, sequence, fence, opcode, minor);
                None
            }
            Some(_) => self.sync.fences.get_mut(&fence),
        }
    }

    fn sync_create_fence(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_sync_create_fence_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.drawable_exists(request.drawable) {
            self.send_error(
                id,
                ERROR_DRAWABLE,
                sequence,
                request.drawable,
                opcode,
                minor,
            );
            return;
        }
        let eligible = self
            .clients
            .get(&id)
            .map(|client| owns_xid(client, request.fence))
            .unwrap_or(false);
        if !eligible || self.resource_used(request.fence) {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.fence, opcode, minor);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        self.sync.fences.insert(
            request.fence,
            FenceRecord {
                owner: id,
                triggered: request.initially_triggered,
                shared: None,
            },
        );
        self.consume_grant(id, request.fence);
    }

    fn sync_trigger_fence(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_sync_fence_request(order, frame, minor as u8) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let Some(record) = self.busy_fence(id, request.fence, sequence, opcode, minor) else {
            return;
        };
        record.trigger();
        self.flush_due_sync();
    }

    fn sync_reset_fence(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_sync_fence_request(order, frame, minor as u8) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let Some(record) = self.busy_fence(id, request.fence, sequence, opcode, minor) else {
            return;
        };
        if record.refresh() {
            record.reset();
        }
    }

    fn sync_destroy_fence(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_sync_fence_request(order, frame, minor as u8) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if self
            .busy_fence(id, request.fence, sequence, opcode, minor)
            .is_none()
        {
            return;
        }
        self.sync.fences.remove(&request.fence);
        self.sync_fence_destroyed(request.fence);
    }

    fn sync_query_fence(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_sync_fence_request(order, frame, minor as u8) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let Some(record) = self.busy_fence(id, request.fence, sequence, opcode, minor) else {
            return;
        };
        let triggered = record.refresh();
        match encode_sync_query_fence_reply(order, sequence, triggered) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn park_sync_client(&mut self, id: ClientId) {
        if let Some(client) = self.clients.get_mut(&id) {
            client.sync_paused = true;
            client.resumed_priority = false;
        }
        self.sync_collect_parked(id);
        self.sync_output_interest();
    }

    /// Bytes this connection may still read while parked (C-X03-WIRE).
    pub(crate) fn sync_read_allowance(&self, id: ClientId) -> usize {
        let frames = self
            .sync
            .parked
            .get(&id)
            .map(|queue| queue.len())
            .unwrap_or(0);
        if frames >= PARKED_FRAME_LIMIT {
            return 0;
        }
        let parked_bytes = self
            .sync
            .parked
            .get(&id)
            .map(|queue| queue.iter().map(|entry| entry.bytes).sum::<usize>())
            .unwrap_or(0);
        let buffered = self
            .clients
            .get(&id)
            .map(|client| client.decoder.pending_bytes())
            .unwrap_or(0);
        let used = parked_bytes.saturating_add(buffered);
        PARKED_BYTE_LIMIT.saturating_sub(used)
    }

    /// Move complete request frames from a parked connection's decoder into
    /// its bounded parked queue, preserving descriptor attribution.
    pub(crate) fn sync_collect_parked(&mut self, id: ClientId) {
        loop {
            let frames = self
                .sync
                .parked
                .get(&id)
                .map(|queue| queue.len())
                .unwrap_or(0);
            if frames >= PARKED_FRAME_LIMIT {
                break;
            }
            let parked_bytes = self
                .sync
                .parked
                .get(&id)
                .map(|queue| queue.iter().map(|entry| entry.bytes).sum::<usize>())
                .unwrap_or(0);
            if parked_bytes >= PARKED_BYTE_LIMIT {
                break;
            }
            let Some(order) = self.clients.get(&id).and_then(|client| client.order) else {
                return;
            };
            let big_requests = self
                .clients
                .get(&id)
                .map(|client| client.big_requests)
                .unwrap_or(false);
            let header: Vec<u8> = self
                .clients
                .get(&id)
                .map(|client| client.decoder.peek(4).to_vec())
                .unwrap_or_default();
            if header.len() < 4 {
                break;
            }
            let polled = match self.clients.get_mut(&id) {
                Some(client) => client.decoder.poll_with_big_requests(order, big_requests),
                None => return,
            };
            match polled {
                Ok(xserver_wire::FramePoll::Frame(frame)) => {
                    let frame = frame.to_vec();
                    let frame_len = frame.len();
                    let fds = match self.attribute_frame_fds(id, frame_len) {
                        Some(fds) => fds,
                        None => {
                            self.drop_client(id);
                            return;
                        }
                    };
                    self.sync.parked.entry(id).or_default().push_back(
                        crate::server::ParkedRequest {
                            frame,
                            fds,
                            bytes: frame_len,
                            bad_length: None,
                        },
                    );
                }
                Ok(xserver_wire::FramePoll::Pending) => break,
                Ok(xserver_wire::FramePoll::Closed) => {
                    self.drop_client(id);
                    return;
                }
                Err(error) => {
                    let units = error.bad_value;
                    let fds = self.attribute_frame_fds(id, 0).unwrap_or_default();
                    self.sync.parked.entry(id).or_default().push_back(
                        crate::server::ParkedRequest {
                            frame: header,
                            fds,
                            bytes: 0,
                            bad_length: Some(units),
                        },
                    );
                    break;
                }
            }
        }
    }

    /// End one blocked waiter with `BadImplementation` at its original
    /// sequence and release the connection's parked queue.
    pub(crate) fn fail_sync_waiter(&mut self, id: ClientId) {
        let Some(waiter) = self.sync.waiters.remove(&id) else {
            return;
        };
        if self.clients.contains_key(&id) {
            self.send_error(
                id,
                ERROR_IMPLEMENTATION,
                waiter.sequence,
                0,
                waiter.opcode,
                waiter.minor,
            );
        }
        self.release_sync_park(id);
    }

    /// Settle the waiter void (no reply) and let parked frames run.
    fn complete_sync_waiter(&mut self, id: ClientId) {
        self.sync.waiters.remove(&id);
        self.release_sync_park(id);
    }

    fn release_sync_park(&mut self, id: ClientId) {
        if let Some(client) = self.clients.get_mut(&id) {
            client.sync_paused = false;
            client.resumed_priority = true;
        }
        self.sync_output_interest();
    }

    /// Notify waiters affected by a destroyed counter or fence.  The caller
    /// has already removed the table entry.
    pub(crate) fn sync_fence_destroyed(&mut self, fence: u32) {
        let waiters: Vec<ClientId> = self
            .sync
            .waiters
            .iter()
            .filter(|(_, waiter)| waiter.fences.contains(&fence))
            .map(|(client, _)| *client)
            .collect();
        for client in waiters {
            self.fail_sync_waiter(client);
        }
        self.present_fence_destroyed(fence);
    }

    /// Evaluate parked waits, deadlines and fd-backed fence readiness.
    pub(crate) fn flush_due_sync(&mut self) {
        if self.sync.waiters.is_empty() {
            return;
        }
        for record in self.sync.fences.values_mut() {
            record.refresh();
        }
        let now = self.display_now_ns();
        let clients: Vec<ClientId> = self.sync.waiters.keys().copied().collect();
        for client in clients {
            let Some((conditions_snapshot, fences_snapshot, deadline_ns)) =
                self.sync.waiters.get(&client).map(|waiter| {
                    (
                        waiter
                            .conditions
                            .as_ref()
                            .map(|conditions| conditions.to_vec()),
                        waiter.fences.clone(),
                        waiter.deadline_ns,
                    )
                })
            else {
                continue;
            };
            let (satisfied, destroyed) = if let Some(conditions) = &conditions_snapshot {
                let mut destroyed = false;
                let mut values = Vec::with_capacity(conditions.len());
                for condition in conditions {
                    match self.sync.counters.get(&condition.counter) {
                        Some(record) => values.push(Some(record.value)),
                        None => {
                            destroyed = true;
                            values.push(None);
                        }
                    }
                }
                let satisfied = !destroyed
                    && conditions
                        .iter()
                        .zip(values.iter())
                        .any(|(condition, value)| {
                            value.is_some_and(|value| {
                                let previous = condition.last_value;
                                match condition.test_type {
                                    TEST_POSITIVE_COMPARISON => value >= condition.target,
                                    TEST_NEGATIVE_COMPARISON => value <= condition.target,
                                    TEST_POSITIVE_TRANSITION => {
                                        previous < condition.target && value >= condition.target
                                    }
                                    TEST_NEGATIVE_TRANSITION => {
                                        previous > condition.target && value <= condition.target
                                    }
                                    _ => false,
                                }
                            })
                        });
                (satisfied, destroyed)
            } else {
                let destroyed = fences_snapshot
                    .iter()
                    .any(|fence| !self.sync.fences.contains_key(fence));
                let satisfied = !destroyed
                    && fences_snapshot.iter().all(|fence| {
                        self.sync
                            .fences
                            .get(fence)
                            .map(|record| record.triggered)
                            .unwrap_or(false)
                    });
                (satisfied, destroyed)
            };
            if destroyed {
                self.fail_sync_waiter(client);
                continue;
            }
            if satisfied {
                self.complete_sync_waiter(client);
                continue;
            }
            if now >= deadline_ns {
                self.fail_sync_waiter(client);
                continue;
            }
            if let Some(conditions) = &conditions_snapshot {
                for condition in conditions {
                    if let Some(record) = self.sync.counters.get(&condition.counter) {
                        let value = record.value;
                        if let Some(waiter) = self.sync.waiters.get_mut(&client) {
                            if let Some(conditions) = &mut waiter.conditions {
                                for stored in conditions {
                                    if stored.counter == condition.counter {
                                        stored.last_value = value;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn sync_next_delay(&self) -> Option<Duration> {
        let now = self.display_now_ns();
        self.sync
            .waiters
            .values()
            .map(|waiter| Duration::from_nanos(waiter.deadline_ns.saturating_sub(now)))
            .min()
    }

    /// Test harness hook: advance one mock timeline syncobj point.
    #[doc(hidden)]
    pub fn set_test_syncobj_point(&mut self, syncobj: u32, point: u64) -> bool {
        if let Some(record) = self.sync.syncobjs.get_mut(&syncobj) {
            record.mock_point = point;
            true
        } else {
            false
        }
    }

    /// Test harness hook: read one mock timeline syncobj point.
    #[doc(hidden)]
    pub fn test_syncobj_point(&self, syncobj: u32) -> Option<u64> {
        self.sync
            .syncobjs
            .get(&syncobj)
            .map(|record| record.mock_point)
    }

    /// Test harness hook: read the broker's GPU budget and operation counts.
    #[doc(hidden)]
    pub fn test_gpu_metrics(&self) -> (u64, u64, u64, u64, u64) {
        let (gpu_copies, source_copies, readbacks) = self.gpu.test_counters();
        (
            self.gpu.bytes_used(),
            self.gpu.bytes_reserved(),
            gpu_copies,
            source_copies,
            readbacks,
        )
    }

    #[doc(hidden)]
    pub fn test_gpu_ops(&self) -> Vec<crate::gpu::GpuOp> {
        self.gpu.test_gpu_ops()
    }

    /// Readbacks that are initiated but not yet complete (test harness).
    #[doc(hidden)]
    pub fn test_pending_readbacks(&self) -> usize {
        self.gpu.test_pending_readbacks()
    }

    /// Readback workers currently holding one of the bounded slots.
    #[doc(hidden)]
    pub fn test_active_readbacks(&self) -> usize {
        self.gpu.test_active_readbacks()
    }

    /// Live billed GPU allocations as `(key, kernel length)` (test harness).
    #[doc(hidden)]
    pub fn test_allocations(&self) -> Vec<((u64, u64), u64)> {
        self.gpu.test_allocations()
    }

    /// Completion fence descriptors of unsettled base readers (test harness).
    #[doc(hidden)]
    pub fn test_base_reader_fences(&self) -> Vec<std::os::fd::RawFd> {
        self.gpu.base_reader_fences()
    }

    #[doc(hidden)]
    pub fn test_source_readbacks_queued(&self) -> usize {
        self.gpu.source_readbacks_queued()
    }

    /// Live source readbacks, cancelled PBOs awaiting a native fence,
    /// unproven PBOs, and unsettled retired workers (test harness).
    #[doc(hidden)]
    pub fn test_readback_holds(&self) -> (usize, usize, usize, usize) {
        self.gpu.test_readback_holds()
    }

    /// Software reservations whose refund still waits for a pending hold.
    #[doc(hidden)]
    pub fn test_pending_software_refunds(&self) -> Vec<(u64, usize)> {
        self.pending_software_refunds.clone()
    }

    /// Scratch allocations that actually participated in compose/export,
    /// as `(key, kernel length)` (test harness).
    #[doc(hidden)]
    pub fn test_scratch_usage(&self) -> Vec<((u64, u64), u64)> {
        self.gpu.test_scratch_usage()
    }

    /// Number of kernel or scratch allocation entry calls (test harness).
    #[doc(hidden)]
    pub fn test_allocation_attempts(&self) -> u64 {
        self.gpu.test_allocation_attempts()
    }

    /// Per-call allocation entry state `(attempt, used, reserved)`.
    #[doc(hidden)]
    pub fn test_allocation_trace(&self) -> Vec<(u64, u64, u64)> {
        self.gpu.test_allocation_trace()
    }

    /// Verified XRGB8888 snapshot target bound for the given size.
    #[doc(hidden)]
    pub fn test_snapshot_bound_bytes(&self, width: u32, height: u32) -> Option<u64> {
        self.gpu.test_snapshot_bound_bytes(width, height)
    }

    /// Frozen per-device allocation bound basis and applicable domain.
    #[doc(hidden)]
    pub fn test_bound_report(&self) -> Option<String> {
        self.gpu.test_bound_report()
    }

    /// Number of backend readbacks actually submitted (test harness).
    #[doc(hidden)]
    pub fn test_readback_submissions(&self) -> u64 {
        self.gpu.test_readback_submissions()
    }

    pub(crate) fn sync_client_gone(&mut self, id: ClientId) {
        if let Some(waiter) = self.sync.waiters.remove(&id) {
            let _ = waiter;
        }
        if let Some(parked) = self.sync.parked.remove(&id) {
            for entry in parked {
                crate::server::close_fds(entry.fds);
            }
        }
        let counters: Vec<u32> = self
            .sync
            .counters
            .iter()
            .filter(|(_, record)| record.owner == id)
            .map(|(xid, _)| *xid)
            .collect();
        for counter in counters {
            let affected: Vec<ClientId> =
                self.sync
                    .waiters
                    .iter()
                    .filter(|(_, waiter)| {
                        waiter.conditions.as_ref().is_some_and(|conditions| {
                            conditions.iter().any(|c| c.counter == counter)
                        })
                    })
                    .map(|(client, _)| *client)
                    .collect();
            for client in affected {
                self.fail_sync_waiter(client);
            }
            self.sync.counters.remove(&counter);
        }
        let fences: Vec<u32> = self
            .sync
            .fences
            .iter()
            .filter(|(_, record)| record.owner == id)
            .map(|(xid, _)| *xid)
            .collect();
        for fence in fences {
            self.sync.fences.remove(&fence);
            self.sync_fence_destroyed(fence);
        }
        let syncobjs: Vec<u32> = self
            .sync
            .syncobjs
            .iter()
            .filter(|(_, record)| record.owner == id)
            .map(|(xid, _)| *xid)
            .collect();
        for syncobj in syncobjs {
            self.sync.syncobjs.remove(&syncobj);
            self.present_syncobj_destroyed(syncobj);
        }
    }
}
