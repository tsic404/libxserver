//! X06 logical-display RANDR and Xinerama projections (C-X06-QUERY,
//! C-X06-WRITE).
//!
//! Every query reads the single committed snapshot owned by `display`; the
//! three admitted write requests validate and build a candidate there before
//! the host decision is requested through `admit_display_request`.

use xserver_wire::generated::core::{
    ERROR_ACCESS, ERROR_ALLOC, ERROR_ATOM, ERROR_MATCH, ERROR_NAME, ERROR_REQUEST, ERROR_VALUE,
};
use xserver_wire::generated::extension::{
    decode_get_crtc_gamma_request, decode_get_crtc_gamma_size_request,
    decode_get_crtc_info_request, decode_get_output_info_request,
    decode_get_output_primary_request, decode_get_output_property_request,
    decode_get_panning_request, decode_get_screen_count_request,
    decode_get_screen_resources_current_request, decode_get_screen_resources_request,
    decode_get_screen_size_range_request, decode_get_screen_size_request, decode_is_active_request,
    decode_list_output_properties_request, decode_query_screens_request,
    decode_rand_rquery_version_request, decode_rand_rselect_input_request,
    decode_set_crtc_config_request, decode_set_output_primary_request,
    decode_set_screen_size_request, decode_xinerama_query_version_request,
    encode_get_crtc_gamma_reply, encode_get_crtc_gamma_size_reply, encode_get_crtc_info_reply,
    encode_get_output_info_reply, encode_get_output_primary_reply,
    encode_get_output_property_reply, encode_get_panning_reply, encode_get_screen_count_reply,
    encode_get_screen_resources_current_reply, encode_get_screen_resources_reply,
    encode_get_screen_size_range_reply, encode_get_screen_size_reply, encode_is_active_reply,
    encode_list_output_properties_reply, encode_query_screens_reply,
    encode_rand_rquery_version_reply, encode_set_crtc_config_reply,
    encode_xinerama_query_version_reply, GetCrtcGammaReply, GetCrtcGammaSizeReply,
    GetCrtcInfoReply, GetOutputInfoReply, GetOutputPrimaryReply, GetOutputPropertyReply,
    GetPanningReply, GetScreenCountReply, GetScreenResourcesCurrentReply, GetScreenResourcesReply,
    GetScreenSizeRangeReply, GetScreenSizeReply, IsActiveReply, ListOutputPropertiesReply,
    ModeInfo, QueryScreensReply, RandRQueryVersionReply, ScreenInfo, SetCrtcConfigReply,
    XineramaQueryVersionReply,
};
use xserver_wire::{ByteOrder, Cursor, Writer};

use crate::display::{
    self, normalize, validate_ordered_outputs, DisplayAdmission, Output, FLAG_ACTIVE, FLAG_PRIMARY,
    REQUEST_KIND_SET_CRTC_CONFIG, REQUEST_KIND_SET_OUTPUT_PRIMARY, REQUEST_KIND_SET_SCREEN_SIZE,
    ROTATE_0, ROTATE_ALL,
};
use crate::randr::{
    decode_get_crtc_transform_request, decode_get_monitors_request, decode_get_screen_info_request,
    decode_query_output_property_request,
};
use crate::server::{ClientId, Server};

const GAMMA_SIZE: u16 = 256;
const NOTIFY_MASK_DEFINED: u16 = 0xFF;
const IDENTITY: [i32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x0001_0000];

const MAX_SCREEN_PIXELS: u16 = u16::MAX;

fn time_in_window(timestamp: u32, low: u32, high: u32) -> bool {
    let span = high.wrapping_sub(low);
    if span == 0 {
        return timestamp == low;
    }
    // An interval at least half the 32-bit period makes the ordering
    // ambiguous under X11's signed time comparison.
    if span & 0x8000_0000 != 0 {
        return false;
    }
    timestamp.wrapping_sub(low) <= span
}

fn decode_error(
    server: &mut Server,
    id: ClientId,
    order: ByteOrder,
    sequence: u16,
    opcode: u8,
    minor: u16,
    error: xserver_wire::WireError,
) {
    server.send_wire_error(id, order, sequence, opcode, minor, error);
}

impl Server {
    // ------------------------------------------------------------- RANDR read

    pub(crate) fn handle_randr_logical(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        match minor {
            0 => self.logical_query_version(id, order, sequence, opcode, minor, frame),
            4 => self.logical_select_input(id, order, sequence, opcode, minor, frame),
            5 => self.logical_get_screen_info(id, order, sequence, opcode, minor, frame),
            6 => self.logical_get_screen_size_range(id, order, sequence, opcode, minor, frame),
            7 => self.logical_set_screen_size(id, order, sequence, opcode, minor, frame),
            8 => {
                self.logical_get_screen_resources(id, order, sequence, opcode, minor, frame, false)
            }
            9 => self.logical_get_output_info(id, order, sequence, opcode, minor, frame),
            10 => self.logical_list_output_properties(id, order, sequence, opcode, minor, frame),
            11 => self.logical_query_output_property(id, order, sequence, opcode, minor, frame),
            15 => self.logical_get_output_property(id, order, sequence, opcode, minor, frame),
            20 => self.logical_get_crtc_info(id, order, sequence, opcode, minor, frame),
            21 => self.logical_set_crtc_config(id, order, sequence, opcode, minor, frame),
            22 => self.logical_get_crtc_gamma_size(id, order, sequence, opcode, minor, frame),
            23 => self.logical_get_crtc_gamma(id, order, sequence, opcode, minor, frame),
            25 => {
                self.logical_get_screen_resources(id, order, sequence, opcode, minor, frame, true)
            }
            27 => self.logical_get_crtc_transform(id, order, sequence, opcode, minor, frame),
            28 => self.logical_get_panning(id, order, sequence, opcode, minor, frame),
            30 => self.logical_set_output_primary(id, order, sequence, opcode, minor, frame),
            31 => self.logical_get_output_primary(id, order, sequence, opcode, minor, frame),
            42 => self.logical_get_monitors(id, order, sequence, opcode, minor, frame),
            _ => self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor),
        }
    }

    fn logical_query_version(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_rand_rquery_version_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        let offered = (request.major_version, request.minor_version);
        let negotiated = if offered > (1, 6) { (1, 6) } else { offered };
        if let Some(client) = self.clients.get_mut(&id) {
            client.randr.version = Some((negotiated.0 as u16, negotiated.1 as u16));
        }
        let reply = RandRQueryVersionReply {
            major_version: negotiated.0,
            minor_version: negotiated.1,
        };
        match encode_rand_rquery_version_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
        }
    }

    fn logical_select_input(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_rand_rselect_input_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        if !self.windows.contains_key(&request.window) {
            self.bad_window(id, sequence, request.window, opcode, minor);
            return;
        }
        if request.enable & !NOTIFY_MASK_DEFINED != 0 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                u32::from(request.enable),
                opcode,
                minor,
            );
            return;
        }
        if let Some(client) = self.clients.get_mut(&id) {
            if request.enable == 0 {
                client.randr.selections.remove(&request.window);
            } else {
                client
                    .randr
                    .selections
                    .insert(request.window, request.enable);
            }
        }
    }

    fn logical_get_screen_info(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_screen_info_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        if !self.windows.contains_key(&request.window) {
            self.bad_window(id, sequence, request.window, opcode, minor);
            return;
        }
        let refresh = self
            .clients
            .get(&id)
            .map(|client| client.randr.at_least_1_1())
            .unwrap_or(false);
        let total = if refresh { 44 } else { 40 };
        let mut w = match Writer::reply(order, ROTATE_0 as u8, sequence, total) {
            Ok(writer) => writer,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        let stamp = self.display.config_stamp;
        let _ = w.write_u32(self.root);
        let _ = w.write_u32(stamp);
        let _ = w.write_u32(stamp);
        let _ = w.write_u16(1);
        let _ = w.write_u16(0);
        let _ = w.write_u16(ROTATE_0);
        let _ = w.write_u16(0);
        let _ = w.write_u16(if refresh { 2 } else { 1 });
        let _ = w.pad(2);
        let _ = w.write_u16(self.root_width);
        let _ = w.write_u16(self.root_height);
        let _ = w.write_u16(self.root_width_mm);
        let _ = w.write_u16(self.root_height_mm);
        if refresh {
            let _ = w.write_u16(0);
            let _ = w.pad(2);
        }
        self.queue(id, w.finish());
    }

    fn logical_get_screen_size_range(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_screen_size_range_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        if !self.windows.contains_key(&request.window) {
            self.bad_window(id, sequence, request.window, opcode, minor);
            return;
        }
        let reply = GetScreenSizeRangeReply {
            min_width: 1,
            min_height: 1,
            max_width: MAX_SCREEN_PIXELS,
            max_height: MAX_SCREEN_PIXELS,
        };
        match encode_get_screen_size_range_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
        }
    }

    fn logical_get_screen_resources(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
        current: bool,
    ) {
        let window = if current {
            decode_get_screen_resources_current_request(order, frame).map(|request| request.window)
        } else {
            decode_get_screen_resources_request(order, frame).map(|request| request.window)
        };
        let window = match window {
            Ok(window) => window,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        if !self.windows.contains_key(&window) {
            self.bad_window(id, sequence, window, opcode, minor);
            return;
        }
        let stamp = self.display.config_stamp;
        let mut crtcs = Vec::new();
        let mut outputs = Vec::new();
        for output in &self.display.topology.outputs {
            if let Some((output_xid, crtc_xid)) = self
                .display
                .identity_ids
                .get(&(output.output_id, output.generation))
                .copied()
            {
                outputs.push(output_xid);
                crtcs.push(crtc_xid);
            }
        }
        let mut modes = Vec::new();
        let mut names = Vec::new();
        for (triple, mode_xid) in &self.display.mode_ids {
            let name = Self::display_mode_name(*triple);
            modes.push(ModeInfo {
                id: *mode_xid,
                width: triple.0 as u16,
                height: triple.1 as u16,
                dot_clock: 0,
                hsync_start: 0,
                hsync_end: 0,
                htotal: 0,
                hskew: 0,
                vsync_start: 0,
                vsync_end: 0,
                vtotal: 0,
                name_len: name.len() as u16,
                mode_flags: 0,
            });
            names.extend_from_slice(&name);
        }
        let encoded = if current {
            encode_get_screen_resources_current_reply(
                order,
                sequence,
                &GetScreenResourcesCurrentReply {
                    timestamp: stamp,
                    config_timestamp: stamp,
                    crtcs,
                    outputs,
                    modes,
                    names,
                },
            )
        } else {
            encode_get_screen_resources_reply(
                order,
                sequence,
                &GetScreenResourcesReply {
                    timestamp: stamp,
                    config_timestamp: stamp,
                    crtcs,
                    outputs,
                    modes,
                    names,
                },
            )
        };
        match encoded {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
        }
    }

    fn logical_get_output_info(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_output_info_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        let Some(index) = self.display_output_index_by_xid(request.output) else {
            self.bad_output(id, sequence, request.output, opcode, minor);
            return;
        };
        let stamp = self.display.config_stamp;
        if request.config_timestamp != stamp {
            let reply = GetOutputInfoReply {
                status: 1,
                timestamp: stamp,
                ..GetOutputInfoReply::default()
            };
            match encode_get_output_info_reply(order, sequence, &reply) {
                Ok(bytes) => self.queue(id, bytes),
                Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
            }
            return;
        }
        let output = self.display.topology.outputs[index];
        let (output_xid, crtc_xid) = self
            .display
            .identity_ids
            .get(&(output.output_id, output.generation))
            .copied()
            .unwrap_or((0, 0));
        let _ = output_xid;
        let connected = output.connected();
        let active = output.active();
        let mut modes = Vec::new();
        if connected {
            if let Some(native) = self.display.mode_xid(&output) {
                modes.push(native);
            }
            for mode_xid in self.display.mode_ids.values() {
                if modes.first() != Some(mode_xid) {
                    modes.push(*mode_xid);
                }
            }
        }
        let reply = GetOutputInfoReply {
            status: 0,
            timestamp: stamp,
            crtc: if active { crtc_xid } else { 0 },
            mm_width: 0,
            mm_height: 0,
            connection: if connected { 0 } else { 1 },
            subpixel_order: 0,
            num_preferred: if connected { 1 } else { 0 },
            crtcs: vec![crtc_xid],
            modes,
            clones: Vec::new(),
            name: Self::display_output_name(output.output_id),
        };
        match encode_get_output_info_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
        }
    }

    fn logical_get_crtc_info(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_crtc_info_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        let Some(index) = self.display_output_index_by_crtc(request.crtc) else {
            self.bad_crtc(id, sequence, request.crtc, opcode, minor);
            return;
        };
        let stamp = self.display.config_stamp;
        if request.config_timestamp != stamp {
            let reply = GetCrtcInfoReply {
                status: 1,
                timestamp: stamp,
                ..GetCrtcInfoReply::default()
            };
            match encode_get_crtc_info_reply(order, sequence, &reply) {
                Ok(bytes) => self.queue(id, bytes),
                Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
            }
            return;
        }
        let output = self.display.topology.outputs[index];
        let (output_xid, crtc_xid) = self
            .display
            .identity_ids
            .get(&(output.output_id, output.generation))
            .copied()
            .unwrap_or((0, 0));
        let _ = crtc_xid;
        let normalized = self.display_normalized();
        let active = output.active();
        let (x, y, width, height) = if active {
            normalized
                .rects
                .get(index)
                .and_then(|rect| *rect)
                .unwrap_or((0, 0, 0, 0))
        } else {
            (0, 0, 0, 0)
        };
        let reply = GetCrtcInfoReply {
            status: 0,
            timestamp: stamp,
            x: x as i16,
            y: y as i16,
            width: width as u16,
            height: height as u16,
            mode: if active {
                self.display.mode_xid(&output).unwrap_or(0)
            } else {
                0
            },
            rotation: if active {
                output.rotation_bits()
            } else {
                ROTATE_0
            },
            rotations: ROTATE_ALL,
            outputs: if active { vec![output_xid] } else { Vec::new() },
            possible: vec![output_xid],
        };
        match encode_get_crtc_info_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
        }
    }

    fn logical_list_output_properties(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_list_output_properties_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        let Some(index) = self.display_output_index_by_xid(request.output) else {
            self.bad_output(id, sequence, request.output, opcode, minor);
            return;
        };
        let mut atoms = Vec::new();
        if self.display.topology.outputs[index].connected() {
            let Ok(atom) = self.atoms.intern(b"XSV_SCALE", false) else {
                self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
                return;
            };
            atoms.push(atom);
        }
        let reply = ListOutputPropertiesReply { atoms };
        match encode_list_output_properties_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
        }
    }

    fn logical_query_output_property(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_query_output_property_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        let Some(index) = self.display_output_index_by_xid(request.output) else {
            self.bad_output(id, sequence, request.output, opcode, minor);
            return;
        };
        if request.property == 0 || !self.atoms.is_defined(request.property) {
            self.send_error(id, ERROR_ATOM, sequence, request.property, opcode, minor);
            return;
        }
        let scale = self.atoms.intern(b"XSV_SCALE", false).unwrap_or(0);
        if !self.display.topology.outputs[index].connected() || request.property != scale {
            self.send_error(id, ERROR_NAME, sequence, request.property, opcode, minor);
            return;
        }
        let mut w = match Writer::reply(order, 0, sequence, 32) {
            Ok(writer) => writer,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        let _ = w.write_u8(0); // pending
        let _ = w.write_u8(0); // range
        let _ = w.write_u8(1); // immutable
        let _ = w.pad(21);
        self.queue(id, w.finish());
    }

    fn logical_get_output_property(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_output_property_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        let Some(index) = self.display_output_index_by_xid(request.output) else {
            self.bad_output(id, sequence, request.output, opcode, minor);
            return;
        };
        if request.property == 0 || !self.atoms.is_defined(request.property) {
            self.send_error(id, ERROR_ATOM, sequence, request.property, opcode, minor);
            return;
        }
        if request.type_ != 0 && !self.atoms.is_defined(request.type_) {
            self.send_error(id, ERROR_ATOM, sequence, request.type_, opcode, minor);
            return;
        }
        if request.delete > 1 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                u32::from(request.delete),
                opcode,
                minor,
            );
            return;
        }
        if request.pending > 1 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                u32::from(request.pending),
                opcode,
                minor,
            );
            return;
        }
        let output = self.display.topology.outputs[index];
        let scale = self.atoms.intern(b"XSV_SCALE", false).unwrap_or(0);
        if !output.connected() || request.property != scale {
            let reply = GetOutputPropertyReply::default();
            match encode_get_output_property_reply(order, sequence, &reply) {
                Ok(bytes) => self.queue(id, bytes),
                Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
            }
            return;
        }
        if request.delete == 1 {
            self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, minor);
            return;
        }
        let cardinal = self.atoms.intern(b"CARDINAL", false).unwrap_or(6);
        if request.type_ != 0 && request.type_ != cardinal {
            let reply = GetOutputPropertyReply {
                format: 32,
                type_: cardinal,
                bytes_after: 8,
                num_items: 0,
                data: Vec::new(),
            };
            match encode_get_output_property_reply(order, sequence, &reply) {
                Ok(bytes) => self.queue(id, bytes),
                Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
            }
            return;
        }
        if request.long_offset > 2 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.long_offset,
                opcode,
                minor,
            );
            return;
        }
        let values = [output.scale_num, output.scale_den];
        let start = request.long_offset as usize;
        let available = 2usize.saturating_sub(start);
        let count = available.min(request.long_length as usize);
        let mut data = Vec::with_capacity(count * 4);
        for value in &values[start..start + count] {
            data.extend_from_slice(&order.put_u32(*value));
        }
        let reply = GetOutputPropertyReply {
            format: 32,
            type_: cardinal,
            bytes_after: ((available - count) * 4) as u32,
            num_items: count as u32,
            data,
        };
        match encode_get_output_property_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
        }
    }

    fn logical_get_crtc_gamma_size(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_crtc_gamma_size_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        if self.display_output_index_by_crtc(request.crtc).is_none() {
            self.bad_crtc(id, sequence, request.crtc, opcode, minor);
            return;
        }
        let reply = GetCrtcGammaSizeReply { size: GAMMA_SIZE };
        match encode_get_crtc_gamma_size_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
        }
    }

    fn logical_get_crtc_gamma(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_crtc_gamma_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        if self.display_output_index_by_crtc(request.crtc).is_none() {
            self.bad_crtc(id, sequence, request.crtc, opcode, minor);
            return;
        }
        let ramp: Vec<u16> = (0..GAMMA_SIZE).map(|index| index * 257).collect();
        let reply = GetCrtcGammaReply {
            red: ramp.clone(),
            green: ramp.clone(),
            blue: ramp,
        };
        match encode_get_crtc_gamma_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
        }
    }

    fn logical_get_crtc_transform(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_crtc_transform_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        if self.display_output_index_by_crtc(request.crtc).is_none() {
            self.bad_crtc(id, sequence, request.crtc, opcode, minor);
            return;
        }
        let mut w = match Writer::reply(order, 0, sequence, 96) {
            Ok(writer) => writer,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        for value in IDENTITY {
            let _ = w.write_i32(value);
        }
        let _ = w.write_u8(0);
        let _ = w.pad(3);
        for value in IDENTITY {
            let _ = w.write_i32(value);
        }
        let _ = w.pad(4);
        for _ in 0..4 {
            let _ = w.write_u16(0);
        }
        self.queue(id, w.finish());
    }

    fn logical_get_panning(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_panning_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        if self.display_output_index_by_crtc(request.crtc).is_none() {
            self.bad_crtc(id, sequence, request.crtc, opcode, minor);
            return;
        }
        let reply = GetPanningReply {
            status: 0,
            timestamp: self.now,
            ..GetPanningReply::default()
        };
        match encode_get_panning_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
        }
    }

    fn logical_get_output_primary(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_output_primary_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        if !self.windows.contains_key(&request.window) {
            self.bad_window(id, sequence, request.window, opcode, minor);
            return;
        }
        let primary = self
            .display
            .topology
            .outputs
            .iter()
            .find(|output| output.primary())
            .and_then(|output| self.display.output_xid(output))
            .unwrap_or(0);
        let reply = GetOutputPrimaryReply { output: primary };
        match encode_get_output_primary_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
        }
    }

    fn logical_get_monitors(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_get_monitors_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        if !self.windows.contains_key(&request.window) {
            self.bad_window(id, sequence, request.window, opcode, minor);
            return;
        }
        if request.get_active > 1 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                u32::from(request.get_active),
                opcode,
                minor,
            );
            return;
        }
        let active_only = request.get_active == 1;
        let stamp = self.display.config_stamp;
        let normalized = self.display_normalized();
        let outputs = self.display.topology.outputs.clone();
        let mut listed = Vec::new();
        for (index, output) in outputs.iter().enumerate() {
            if !output.connected() || (active_only && !output.active()) {
                continue;
            }
            let name = Self::display_output_name(output.output_id);
            let Ok(atom) = self.atoms.intern(&name, false) else {
                self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
                return;
            };
            let output_xid = self.display.output_xid(output).unwrap_or(0);
            let rect = if output.active() {
                normalized
                    .rects
                    .get(index)
                    .and_then(|rect| *rect)
                    .unwrap_or((0, 0, 0, 0))
            } else {
                (0, 0, 0, 0)
            };
            listed.push((atom, output.primary(), output_xid, rect));
        }
        let total = 32 + listed.len() * 28;
        let mut w = match Writer::reply(order, 0, sequence, total) {
            Ok(writer) => writer,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        let _ = w.write_u32(stamp);
        let _ = w.write_u32(listed.len() as u32);
        let _ = w.write_u32(listed.len() as u32);
        let _ = w.pad(12);
        for (atom, primary, output_xid, (x, y, width, height)) in listed {
            let _ = w.write_u32(atom);
            let _ = w.write_u8(if primary { 1 } else { 0 });
            let _ = w.write_u8(1);
            let _ = w.write_u16(1);
            let _ = w.write_i16(x as i16);
            let _ = w.write_i16(y as i16);
            let _ = w.write_u16(width as u16);
            let _ = w.write_u16(height as u16);
            let _ = w.write_u32(0);
            let _ = w.write_u32(0);
            let _ = w.write_u32(output_xid);
        }
        self.queue(id, w.finish());
    }

    // ------------------------------------------------------------ RANDR write

    fn send_set_crtc_status(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        status: u8,
        stamp: u32,
    ) {
        if let Ok(bytes) = encode_set_crtc_config_reply(
            order,
            sequence,
            &SetCrtcConfigReply {
                status,
                timestamp: stamp,
            },
        ) {
            self.queue(id, bytes);
        }
    }

    fn admit_logical_write(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        kind: u32,
        outputs: Vec<Output>,
        root: [u32; 4],
    ) {
        match self.admit_display_request(id, sequence, kind, outputs, root) {
            DisplayAdmission::Admitted => {}
            DisplayAdmission::Busy => {
                let stamp = self.display.config_stamp;
                if kind == REQUEST_KIND_SET_CRTC_CONFIG {
                    self.send_set_crtc_status(id, order, sequence, 3, stamp);
                } else {
                    self.send_error(id, ERROR_ACCESS, sequence, 0, opcode, minor);
                }
            }
            DisplayAdmission::Alloc => {
                self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            }
        }
    }

    fn logical_set_crtc_config(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_set_crtc_config_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        let stamp = self.display.config_stamp;
        let Some(crtc_index) = self.display_output_index_by_crtc(request.crtc) else {
            self.bad_crtc(id, sequence, request.crtc, opcode, minor);
            return;
        };
        for output_xid in &request.outputs {
            if self.display_output_index_by_xid(*output_xid).is_none() {
                self.bad_output(id, sequence, *output_xid, opcode, minor);
                return;
            }
        }
        let mode_triple = if request.mode == 0 {
            None
        } else {
            match self.display_mode_for_xid(request.mode) {
                Some(triple) => Some(triple),
                None => {
                    self.randr_error(id, sequence, 2, request.mode, opcode, minor);
                    return;
                }
            }
        };
        let rotation_degrees = match request.rotation {
            1 => 0,
            2 => 90,
            4 => 180,
            8 => 270,
            other => {
                self.send_error(id, ERROR_VALUE, sequence, u32::from(other), opcode, minor);
                return;
            }
        };
        if request.config_timestamp != stamp {
            self.send_set_crtc_status(id, order, sequence, 1, stamp);
            return;
        }
        if request.timestamp != 0 && !time_in_window(request.timestamp, stamp, self.now) {
            self.send_set_crtc_status(id, order, sequence, 2, stamp);
            return;
        }
        let paired = self.display.topology.outputs[crtc_index];
        let paired_xid = self.display.output_xid(&paired).unwrap_or(0);
        if request.mode == 0 {
            if !request.outputs.is_empty() {
                self.send_error(id, ERROR_MATCH, sequence, 0, opcode, minor);
                return;
            }
        } else if !paired.connected()
            || request.outputs.len() != 1
            || request.outputs[0] != paired_xid
        {
            self.send_error(id, ERROR_MATCH, sequence, 0, opcode, minor);
            return;
        }
        let normalized = self.display_normalized();
        let origin_x = if normalized.has_active() {
            normalized.origin_x
        } else {
            0
        };
        let origin_y = if normalized.has_active() {
            normalized.origin_y
        } else {
            0
        };
        let converted = if request.mode == 0 {
            None
        } else {
            let Some(x) = origin_x.checked_add(i32::from(request.x)) else {
                self.send_error(id, ERROR_VALUE, sequence, 0, opcode, minor);
                return;
            };
            let Some(y) = origin_y.checked_add(i32::from(request.y)) else {
                self.send_error(id, ERROR_VALUE, sequence, 0, opcode, minor);
                return;
            };
            Some((x, y))
        };
        let mut candidate = self.display.topology.outputs.clone();
        let target = &mut candidate[crtc_index];
        if request.mode == 0 {
            target.flags &= !(FLAG_ACTIVE | FLAG_PRIMARY);
            target.x = 0;
            target.y = 0;
            target.width = 0;
            target.height = 0;
        } else {
            let triple = mode_triple.expect("mode checked");
            target.flags |= FLAG_ACTIVE;
            target.pixel_width = triple.0;
            target.pixel_height = triple.1;
            target.refresh_millihz = triple.2;
            target.rotation = rotation_degrees;
            let (x, y) = converted.expect("mode conversion checked");
            target.x = x;
            target.y = y;
            let (native_w, native_h) = if matches!(rotation_degrees, 90 | 270) {
                (target.pixel_height, target.pixel_width)
            } else {
                (target.pixel_width, target.pixel_height)
            };
            let (Some(width), Some(height)) = (
                display::logical_extent(native_w, target.scale_num, target.scale_den),
                display::logical_extent(native_h, target.scale_num, target.scale_den),
            ) else {
                self.send_error(id, ERROR_VALUE, sequence, 0, opcode, minor);
                return;
            };
            target.width = width;
            target.height = height;
        }
        if validate_ordered_outputs(&candidate).is_err() {
            self.send_error(id, ERROR_VALUE, sequence, 0, opcode, minor);
            return;
        }
        let Ok(norm) = normalize(&candidate) else {
            self.send_error(id, ERROR_VALUE, sequence, 0, opcode, minor);
            return;
        };
        let mut root = [
            self.display.topology.root_width,
            self.display.topology.root_height,
            self.display.topology.root_width_mm,
            self.display.topology.root_height_mm,
        ];
        if candidate.iter().any(|output| output.active()) {
            root[0] = norm.bbox_width;
            root[1] = norm.bbox_height;
        }
        self.admit_logical_write(
            id,
            order,
            sequence,
            opcode,
            minor,
            REQUEST_KIND_SET_CRTC_CONFIG,
            candidate,
            root,
        );
    }

    fn logical_set_screen_size(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_set_screen_size_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        if !self.windows.contains_key(&request.window) {
            self.bad_window(id, sequence, request.window, opcode, minor);
            return;
        }
        if request.width == 0
            || request.height == 0
            || request.mm_width > u32::from(u16::MAX)
            || request.mm_height > u32::from(u16::MAX)
        {
            self.send_error(id, ERROR_VALUE, sequence, 0, opcode, minor);
            return;
        }
        let normalized = self.display_normalized();
        let topology = self.display.topology.clone();
        if normalized.has_active() {
            if u32::from(request.width) < normalized.bbox_width
                || u32::from(request.height) < normalized.bbox_height
            {
                self.send_error(id, ERROR_MATCH, sequence, 0, opcode, minor);
                return;
            }
        } else if u32::from(request.width) != topology.root_width
            || u32::from(request.height) != topology.root_height
            || request.mm_width != topology.root_width_mm
            || request.mm_height != topology.root_height_mm
        {
            self.send_error(id, ERROR_MATCH, sequence, 0, opcode, minor);
            return;
        }
        self.admit_logical_write(
            id,
            order,
            sequence,
            opcode,
            minor,
            REQUEST_KIND_SET_SCREEN_SIZE,
            self.display.topology.outputs.clone(),
            [
                u32::from(request.width),
                u32::from(request.height),
                request.mm_width,
                request.mm_height,
            ],
        );
    }

    fn logical_set_output_primary(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_set_output_primary_request(order, frame) {
            Ok(request) => request,
            Err(error) => return decode_error(self, id, order, sequence, opcode, minor, error),
        };
        if !self.windows.contains_key(&request.window) {
            self.bad_window(id, sequence, request.window, opcode, minor);
            return;
        }
        let mut candidate = self.display.topology.outputs.clone();
        if request.output != 0 {
            let Some(index) = self.display_output_index_by_xid(request.output) else {
                self.bad_output(id, sequence, request.output, opcode, minor);
                return;
            };
            if !candidate[index].active() {
                self.send_error(id, ERROR_MATCH, sequence, 0, opcode, minor);
                return;
            }
            for output in &mut candidate {
                output.flags &= !FLAG_PRIMARY;
            }
            candidate[index].flags |= FLAG_PRIMARY;
        } else {
            for output in &mut candidate {
                output.flags &= !FLAG_PRIMARY;
            }
        }
        let topology = self.display.topology.clone();
        self.admit_logical_write(
            id,
            order,
            sequence,
            opcode,
            minor,
            REQUEST_KIND_SET_OUTPUT_PRIMARY,
            candidate,
            [
                topology.root_width,
                topology.root_height,
                topology.root_width_mm,
                topology.root_height_mm,
            ],
        );
    }

    // ------------------------------------------------------------- Xinerama

    fn active_layout(&self) -> Vec<(i32, i32, u32, u32)> {
        let normalized = self.display_normalized();
        let mut active: Vec<(u32, (i32, i32, u32, u32))> = self
            .display
            .topology
            .outputs
            .iter()
            .enumerate()
            .filter(|(_, output)| output.active())
            .map(|(index, output)| {
                (
                    output.output_id,
                    normalized
                        .rects
                        .get(index)
                        .and_then(|rect| *rect)
                        .unwrap_or((0, 0, 0, 0)),
                )
            })
            .collect();
        active.sort_by_key(|(id, (x, y, _, _))| (*y, *x, *id));
        active.into_iter().map(|(_, rect)| rect).collect()
    }

    pub(crate) fn handle_xinerama(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        match minor {
            0 => {
                let _ = match decode_xinerama_query_version_request(order, frame) {
                    Ok(request) => request,
                    Err(error) => {
                        return decode_error(self, id, order, sequence, opcode, minor, error)
                    }
                };
                let reply = XineramaQueryVersionReply { major: 1, minor: 1 };
                match encode_xinerama_query_version_reply(order, sequence, &reply) {
                    Ok(bytes) => self.queue(id, bytes),
                    Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
                }
            }
            1 => {
                let window = {
                    let mut c = Cursor::new(frame, order);
                    let decoded = (|| -> Result<u32, xserver_wire::WireError> {
                        let _header = c.request_header(1, true)?;
                        c.require_units(2)?;
                        let window = c.read_u32()?;
                        c.expect_end()?;
                        Ok(window)
                    })();
                    match decoded {
                        Ok(window) => window,
                        Err(error) => {
                            return decode_error(self, id, order, sequence, opcode, minor, error)
                        }
                    }
                };
                if !self.windows.contains_key(&window) {
                    self.bad_window(id, sequence, window, opcode, minor);
                    return;
                }
                let state = u8::from(!self.active_layout().is_empty());
                match Writer::reply(order, state, sequence, 32) {
                    Ok(mut w) => {
                        let _ = w.write_u32(window);
                        self.queue(id, w.finish());
                    }
                    Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
                }
            }
            2 => {
                let request = match decode_get_screen_count_request(order, frame) {
                    Ok(request) => request,
                    Err(error) => {
                        return decode_error(self, id, order, sequence, opcode, minor, error)
                    }
                };
                if !self.windows.contains_key(&request.window) {
                    self.bad_window(id, sequence, request.window, opcode, minor);
                    return;
                }
                let reply = GetScreenCountReply {
                    screen_count: self.active_layout().len() as u8,
                    window: request.window,
                };
                match encode_get_screen_count_reply(order, sequence, &reply) {
                    Ok(bytes) => self.queue(id, bytes),
                    Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
                }
            }
            3 => {
                let request = match decode_get_screen_size_request(order, frame) {
                    Ok(request) => request,
                    Err(error) => {
                        return decode_error(self, id, order, sequence, opcode, minor, error)
                    }
                };
                if !self.windows.contains_key(&request.window) {
                    self.bad_window(id, sequence, request.window, opcode, minor);
                    return;
                }
                let active = self.active_layout();
                let Some((_, _, width, height)) = active.get(request.screen as usize).copied()
                else {
                    self.send_error(id, ERROR_VALUE, sequence, request.screen, opcode, minor);
                    return;
                };
                let reply = GetScreenSizeReply {
                    width,
                    height,
                    window: request.window,
                    screen: request.screen,
                };
                match encode_get_screen_size_reply(order, sequence, &reply) {
                    Ok(bytes) => self.queue(id, bytes),
                    Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
                }
            }
            4 => {
                let _ = match decode_is_active_request(order, frame) {
                    Ok(request) => request,
                    Err(error) => {
                        return decode_error(self, id, order, sequence, opcode, minor, error)
                    }
                };
                let reply = IsActiveReply {
                    state: u32::from(!self.active_layout().is_empty()),
                };
                match encode_is_active_reply(order, sequence, &reply) {
                    Ok(bytes) => self.queue(id, bytes),
                    Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
                }
            }
            5 => {
                let _ = match decode_query_screens_request(order, frame) {
                    Ok(request) => request,
                    Err(error) => {
                        return decode_error(self, id, order, sequence, opcode, minor, error)
                    }
                };
                let screens = self
                    .active_layout()
                    .into_iter()
                    .map(|(x, y, width, height)| ScreenInfo {
                        x_org: x as i16,
                        y_org: y as i16,
                        width: width as u16,
                        height: height as u16,
                    })
                    .collect();
                let reply = QueryScreensReply {
                    screen_info: screens,
                };
                match encode_query_screens_reply(order, sequence, &reply) {
                    Ok(bytes) => self.queue(id, bytes),
                    Err(error) => decode_error(self, id, order, sequence, opcode, minor, error),
                }
            }
            _ => self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor),
        }
    }
}
