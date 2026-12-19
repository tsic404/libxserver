//! XTEST 2.1 input tooling subset (C-181-C-185).
//!
//! The profile is opt-in and serves two requests only: `GetVersion` reports
//! 2.1 for every well-framed offer and `FakeInput` commits one immediate core
//! event through the same seat authority, focus, hit testing and grabs the
//! host input path uses.  Delays, device input and the remaining XTEST
//! requests stay outside the admitted set.

use xserver_wire::generated::core::{
    ERROR_ACCESS, ERROR_ALLOC, ERROR_LENGTH, ERROR_REQUEST, ERROR_VALUE, ERROR_WINDOW,
};
use xserver_wire::generated::extension::decode_fake_input_request;
use xserver_wire::{ByteOrder, Writer};

use crate::input::InputRecord;
use crate::server::{ClientId, Server};
use crate::xkb::{MAX_KEYCODE, MIN_KEYCODE};

const GET_VERSION: u16 = 0;
const FAKE_INPUT: u16 = 2;

const KEY_PRESS: u8 = 2;
const KEY_RELEASE: u8 = 3;
const BUTTON_PRESS: u8 = 4;
const BUTTON_RELEASE: u8 = 5;
const MOTION_NOTIFY: u8 = 6;

/// The 2.1 subset answers core events only; the locked 2.2 XML adds device
/// events the contract excludes (C-182).
const XTEST_MAJOR: u8 = 2;
const XTEST_MINOR: u16 = 1;

impl Server {
    pub(crate) fn handle_xtest(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        match minor {
            GET_VERSION => self.xtest_get_version(id, order, sequence, opcode, minor, frame),
            FAKE_INPUT => self.xtest_fake_input(id, order, sequence, opcode, minor, frame),
            // `CompareCursor` and `GrabControl` are well-framed but outside the
            // declared set (C-182).
            _ => self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor),
        }
    }

    fn xtest_get_version(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        if frame.len() != 8 {
            self.send_error(
                id,
                ERROR_LENGTH,
                sequence,
                order.u16([frame[2], frame[3]]) as u32,
                opcode,
                minor,
            );
            return;
        }
        // The exchange accepts any offer and always answers 2.1 (C-182).
        let mut writer = match Writer::reply(order, XTEST_MAJOR, sequence, 32) {
            Ok(writer) => writer,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let _ = writer.write_u16(XTEST_MINOR);
        self.queue(id, writer.finish());
    }

    fn xtest_fake_input(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        if frame.len() != 36 {
            self.send_error(
                id,
                ERROR_LENGTH,
                sequence,
                order.u16([frame[2], frame[3]]) as u32,
                opcode,
                minor,
            );
            return;
        }
        let request = match decode_fake_input_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.host.seat.active || self.host.seat.cancel_pending {
            // The host grants seat authority; clients cannot acquire it
            // (C-184).
            self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, minor);
            return;
        }
        let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
        // C-185: XTEST stamps new input with the current server time; thawed
        // records keep their original wire timestamp.
        let host_time_ms = self.host.seat.host_time_ms;
        let time = host_time_ms as u32;
        let record = match request.type_ {
            KEY_PRESS | KEY_RELEASE => {
                if !(MIN_KEYCODE..=MAX_KEYCODE).contains(&request.detail) {
                    self.xtest_bad_value(id, sequence, request.detail, opcode, minor);
                    return;
                }
                let keycode = request.detail;
                if request.type_ == KEY_PRESS {
                    InputRecord::KeyPress {
                        keycode,
                        x: pointer.0,
                        y: pointer.1,
                        time,
                        host_time_ms,
                    }
                } else {
                    InputRecord::KeyRelease {
                        keycode,
                        x: pointer.0,
                        y: pointer.1,
                        time,
                        host_time_ms,
                    }
                }
            }
            BUTTON_PRESS | BUTTON_RELEASE => {
                if !(1..=5).contains(&request.detail) {
                    self.xtest_bad_value(id, sequence, request.detail, opcode, minor);
                    return;
                }
                let button = request.detail;
                if request.type_ == BUTTON_PRESS {
                    InputRecord::ButtonPress {
                        button,
                        x: pointer.0,
                        y: pointer.1,
                        time,
                        host_time_ms,
                    }
                } else {
                    InputRecord::ButtonRelease {
                        button,
                        x: pointer.0,
                        y: pointer.1,
                        time,
                        host_time_ms,
                    }
                }
            }
            MOTION_NOTIFY => {
                if request.detail > 1 {
                    self.xtest_bad_value(id, sequence, request.detail, opcode, minor);
                    return;
                }
                // Motion names the setup root or `None`; a live non-root is
                // refused before any state changes (C-183).
                if request.root != 0 && request.root != self.root {
                    if self.windows.contains_key(&request.root) {
                        self.xtest_bad_value(id, sequence, request.root, opcode, minor);
                    } else {
                        self.send_error(id, ERROR_WINDOW, sequence, request.root, opcode, minor);
                    }
                    return;
                }
                let (x, y) = if request.detail == 0 {
                    (i32::from(request.rootX), i32::from(request.rootY))
                } else {
                    (
                        pointer.0 + i32::from(request.rootX),
                        pointer.1 + i32::from(request.rootY),
                    )
                };
                InputRecord::Motion {
                    x: x.clamp(0, i32::from(self.root_width.saturating_sub(1))),
                    y: y.clamp(0, i32::from(self.root_height.saturating_sub(1))),
                    time,
                    host_time_ms,
                }
            }
            // Device events and every other type are outside 2.1 (C-183).
            other => {
                self.xtest_bad_value(id, sequence, u32::from(other), opcode, minor);
                return;
            }
        };
        if request.time != 0 {
            // A nonzero time is a delay, which this subset does not inject.
            self.xtest_bad_value(id, sequence, request.time, opcode, minor);
            return;
        }
        if self.host.seat.queue.len() + self.host.seat.frozen.len()
            >= self.host.limits.max_queued_input
        {
            // Refuse before any state changes rather than dropping input
            // (C-12, C-25).
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return;
        }
        match record {
            // A repeated press and an unmatched release stay no-ops (C-185).
            InputRecord::KeyPress { keycode, .. } if self.host.seat.keys.contains(&keycode) => {}
            InputRecord::ButtonPress { button, .. } if self.host.seat.buttons.contains(&button) => {
            }
            InputRecord::KeyRelease { keycode, .. } if !self.host.seat.keys.contains(&keycode) => {}
            InputRecord::ButtonRelease { button, .. }
                if !self.host.seat.buttons.contains(&button) => {}
            record => self.apply_input(record),
        }
    }

    fn xtest_bad_value(
        &mut self,
        id: ClientId,
        sequence: u16,
        value: impl Into<u32>,
        opcode: u8,
        minor: u16,
    ) {
        self.send_error(id, ERROR_VALUE, sequence, value.into(), opcode, minor);
    }
}
