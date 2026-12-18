//! RANDR 1.6 static read subset: one output, CRTC, mode and monitor fixed by
//! the host at instance creation (C-114-C-125).
//!
//! Every reply describes the configured root geometry and millimetres.  The
//! admitted set is read-only; the other 28 XML minors and unknown minors answer
//! `BadRequest` without touching the session.  The static model emits neither
//! `ScreenChangeNotify` nor any `Notify`.

use std::collections::BTreeMap;

use xserver_wire::generated::core::{
    ERROR_ALLOC, ERROR_ATOM, ERROR_NAME, ERROR_REQUEST, ERROR_VALUE, ERROR_WINDOW,
};
use xserver_wire::generated::extension::{
    decode_get_crtc_gamma_request, decode_get_crtc_gamma_size_request,
    decode_get_crtc_info_request, decode_get_output_info_request,
    decode_get_output_primary_request, decode_get_output_property_request,
    decode_get_panning_request, decode_get_screen_resources_current_request,
    decode_get_screen_resources_request, decode_get_screen_size_range_request,
    decode_list_output_properties_request, decode_rand_rquery_version_request,
    decode_rand_rselect_input_request, encode_get_crtc_gamma_reply,
    encode_get_crtc_gamma_size_reply, encode_get_crtc_info_reply, encode_get_output_info_reply,
    encode_get_output_primary_reply, encode_get_output_property_reply, encode_get_panning_reply,
    encode_get_screen_resources_current_reply, encode_get_screen_resources_reply,
    encode_get_screen_size_range_reply, encode_list_output_properties_reply,
    encode_rand_rquery_version_reply, GetCrtcGammaReply, GetCrtcGammaSizeReply, GetCrtcInfoReply,
    GetOutputInfoReply, GetOutputPrimaryReply, GetOutputPropertyReply, GetPanningReply,
    GetScreenResourcesCurrentReply, GetScreenResourcesReply, GetScreenSizeRangeReply,
    ListOutputPropertiesReply, ModeInfo, RandRQueryVersionReply,
};
use xserver_wire::{ByteOrder, Cursor, WireError, Writer};

use crate::server::{ClientId, Server};

/// The instance's sole output, CRTC and mode (C-117).  They sit below the
/// client allocation bases, so no connection can own or free them.
const OUTPUT_ID: u32 = 0x0000_0028;
const CRTC_ID: u32 = 0x0000_0029;
const MODE_ID: u32 = 0x0000_002A;
/// One stable, nonzero configuration stamp for the instance (C-117).
const CONFIG_STAMP: u32 = 1;

/// The output's connection name (C-120) and monitor name atom (C-121).
const OUTPUT_NAME: &[u8] = b"X11-1";

/// `Rotate_0`: the only supported and current rotation (C-118, C-120).
const ROTATE_0: u16 = 1;
/// The synthetic gamma ramp size (C-123).
const GAMMA_SIZE: u16 = 256;
/// The defined `NotifyMask` bits 0-7 (C-125).
const NOTIFY_MASK_DEFINED: u16 = 0xFF;

/// The seventeen admitted request minors (C-115).
const REQUEST_MINORS: [u8; 17] = [0, 4, 5, 6, 8, 9, 10, 11, 15, 20, 22, 23, 25, 27, 28, 31, 42];

/// The 16.16 identity transform shared by both read matrices (C-124).
const IDENTITY: [i32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x0001_0000];

/// Per-connection RANDR state (C-116, C-125).
#[derive(Clone, Debug, Default)]
pub(crate) struct RandrClientState {
    /// The last negotiated `(major, minor)`; before negotiation `None` reads
    /// as 1.0 for `GetScreenInfo` framing (C-116, C-118).
    pub(crate) version: Option<(u16, u16)>,
    /// Selected notification mask per window.  The static screen never emits
    /// an event, and the mask ends with the window or the connection (C-125).
    pub(crate) selections: BTreeMap<u32, u16>,
}

impl RandrClientState {
    /// Whether the last exchange negotiated at least 1.1 (C-118).
    pub(crate) fn at_least_1_1(&self) -> bool {
        self.version
            .map(|(major, minor)| major > 1 || (major == 1 && minor >= 1))
            .unwrap_or(false)
    }
}

impl Server {
    pub(crate) fn handle_randr(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        if !REQUEST_MINORS
            .iter()
            .any(|value| u16::from(*value) == minor)
        {
            self.send_error(id, ERROR_REQUEST, sequence, opcode as u32, opcode, minor);
            return;
        }
        match minor {
            0 => self.randr_query_version(id, order, sequence, opcode, minor, frame),
            4 => self.randr_select_input(id, order, sequence, opcode, minor, frame),
            5 => self.randr_get_screen_info(id, order, sequence, opcode, minor, frame),
            6 => self.randr_get_screen_size_range(id, order, sequence, opcode, minor, frame),
            8 => self.randr_get_screen_resources(id, order, sequence, opcode, minor, frame, false),
            9 => self.randr_get_output_info(id, order, sequence, opcode, minor, frame),
            10 => self.randr_list_output_properties(id, order, sequence, opcode, minor, frame),
            11 => self.randr_query_output_property(id, order, sequence, opcode, minor, frame),
            15 => self.randr_get_output_property(id, order, sequence, opcode, minor, frame),
            20 => self.randr_get_crtc_info(id, order, sequence, opcode, minor, frame),
            22 => self.randr_get_crtc_gamma_size(id, order, sequence, opcode, minor, frame),
            23 => self.randr_get_crtc_gamma(id, order, sequence, opcode, minor, frame),
            25 => self.randr_get_screen_resources(id, order, sequence, opcode, minor, frame, true),
            27 => self.randr_get_crtc_transform(id, order, sequence, opcode, minor, frame),
            28 => self.randr_get_panning(id, order, sequence, opcode, minor, frame),
            31 => self.randr_get_output_primary(id, order, sequence, opcode, minor, frame),
            _ => self.randr_get_monitors(id, order, sequence, opcode, minor, frame),
        }
    }

    pub(crate) fn randr_error(
        &mut self,
        id: ClientId,
        sequence: u16,
        offset: u8,
        bad: u32,
        opcode: u8,
        minor: u16,
    ) {
        let code = self.randr_error_code(offset);
        self.send_error(id, code, sequence, bad, opcode, minor);
    }

    pub(crate) fn randr_error_code(&self, offset: u8) -> u8 {
        self.registry
            .find_name(b"RANDR")
            .and_then(|extension| extension.error_base)
            .map(|base| base.wrapping_add(offset))
            .unwrap_or(128u8.wrapping_add(offset))
    }

    pub(crate) fn bad_output(
        &mut self,
        id: ClientId,
        sequence: u16,
        bad: u32,
        opcode: u8,
        minor: u16,
    ) {
        let code = self.randr_error_code(0);
        self.send_error(id, code, sequence, bad, opcode, minor);
    }

    pub(crate) fn bad_crtc(
        &mut self,
        id: ClientId,
        sequence: u16,
        bad: u32,
        opcode: u8,
        minor: u16,
    ) {
        let code = self.randr_error_code(1);
        self.send_error(id, code, sequence, bad, opcode, minor);
    }

    pub(crate) fn bad_window(
        &mut self,
        id: ClientId,
        sequence: u16,
        bad: u32,
        opcode: u8,
        minor: u16,
    ) {
        self.send_error(id, ERROR_WINDOW, sequence, bad, opcode, minor);
    }

    fn root_millimetres(&self) -> (u32, u32) {
        (
            u32::from(self.root_width) / 4,
            u32::from(self.root_height) / 4,
        )
    }

    fn root_mode_name(&self) -> Vec<u8> {
        format!("{}x{}", self.root_width, self.root_height).into_bytes()
    }

    fn root_mode(&self) -> ModeInfo {
        let name = self.root_mode_name();
        ModeInfo {
            id: MODE_ID,
            width: self.root_width,
            height: self.root_height,
            name_len: name.len() as u16,
            ..ModeInfo::default()
        }
    }

    /// `X11-1` in the shared atom namespace (C-121); created on first use so
    /// another connection's lookup finds the same ID.
    fn output_name_atom(&mut self) -> Result<u32, ()> {
        self.atoms.intern(OUTPUT_NAME, false)
    }

    fn randr_query_version(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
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
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn randr_select_input(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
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

    fn randr_get_screen_info(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.window) {
            self.bad_window(id, sequence, request.window, opcode, minor);
            return;
        }
        // Before negotiation or at 1.0 or below the refresh list is omitted;
        // from 1.1 one empty refresh record follows the size (C-118).
        let refresh = self
            .clients
            .get(&id)
            .map(|client| client.randr.at_least_1_1())
            .unwrap_or(false);
        // The refresh record is one zero count padded to a wire unit.
        let total = if refresh { 44 } else { 40 };
        let mut w = match Writer::reply(order, ROTATE_0 as u8, sequence, total) {
            Ok(writer) => writer,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let mwidth = self.root_width / 4;
        let mheight = self.root_height / 4;
        let _ = w.write_u32(self.root);
        let _ = w.write_u32(CONFIG_STAMP);
        let _ = w.write_u32(CONFIG_STAMP);
        let _ = w.write_u16(1);
        let _ = w.write_u16(0);
        let _ = w.write_u16(ROTATE_0);
        let _ = w.write_u16(0);
        let _ = w.write_u16(if refresh { 2 } else { 1 });
        let _ = w.pad(2);
        let _ = w.write_u16(self.root_width);
        let _ = w.write_u16(self.root_height);
        let _ = w.write_u16(mwidth);
        let _ = w.write_u16(mheight);
        if refresh {
            let _ = w.write_u16(0);
            let _ = w.pad(2);
        }
        self.queue(id, w.finish());
    }

    fn randr_get_screen_size_range(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.window) {
            self.bad_window(id, sequence, request.window, opcode, minor);
            return;
        }
        let reply = GetScreenSizeRangeReply {
            min_width: self.root_width,
            min_height: self.root_height,
            max_width: self.root_width,
            max_height: self.root_height,
        };
        match encode_get_screen_size_range_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn randr_get_screen_resources(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.windows.contains_key(&window) {
            self.bad_window(id, sequence, window, opcode, minor);
            return;
        }
        let name = self.root_mode_name();
        let mode = self.root_mode();
        let encoded = if current {
            let reply = GetScreenResourcesCurrentReply {
                timestamp: CONFIG_STAMP,
                config_timestamp: CONFIG_STAMP,
                crtcs: vec![CRTC_ID],
                outputs: vec![OUTPUT_ID],
                modes: vec![mode],
                names: name,
            };
            encode_get_screen_resources_current_reply(order, sequence, &reply)
        } else {
            let reply = GetScreenResourcesReply {
                timestamp: CONFIG_STAMP,
                config_timestamp: CONFIG_STAMP,
                crtcs: vec![CRTC_ID],
                outputs: vec![OUTPUT_ID],
                modes: vec![mode],
                names: name,
            };
            encode_get_screen_resources_reply(order, sequence, &reply)
        };
        match encoded {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn randr_get_output_info(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if request.output != OUTPUT_ID {
            self.bad_output(id, sequence, request.output, opcode, minor);
            return;
        }
        if request.config_timestamp != CONFIG_STAMP {
            let reply = GetOutputInfoReply {
                status: 1,
                ..GetOutputInfoReply::default()
            };
            match encode_get_output_info_reply(order, sequence, &reply) {
                Ok(bytes) => self.queue(id, bytes),
                Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
            }
            return;
        }
        let (mm_width, mm_height) = self.root_millimetres();
        let reply = GetOutputInfoReply {
            status: 0,
            timestamp: CONFIG_STAMP,
            crtc: CRTC_ID,
            mm_width,
            mm_height,
            connection: 0,
            subpixel_order: 0,
            num_preferred: 1,
            crtcs: vec![CRTC_ID],
            modes: vec![MODE_ID],
            clones: Vec::new(),
            name: OUTPUT_NAME.to_vec(),
        };
        match encode_get_output_info_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn randr_list_output_properties(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if request.output != OUTPUT_ID {
            self.bad_output(id, sequence, request.output, opcode, minor);
            return;
        }
        let reply = ListOutputPropertiesReply { atoms: Vec::new() };
        match encode_list_output_properties_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn randr_query_output_property(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if request.output != OUTPUT_ID {
            self.bad_output(id, sequence, request.output, opcode, minor);
            return;
        }
        // The sole output has no properties; every query names an absent one
        // (C-122).  BadName carries the property atom (C-122).
        self.send_error(id, ERROR_NAME, sequence, request.property, opcode, minor);
    }

    fn randr_get_output_property(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if request.output != OUTPUT_ID {
            self.bad_output(id, sequence, request.output, opcode, minor);
            return;
        }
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
        // No value exists, so offset, length, delete and pending have no
        // effect; the absence reply is the C-48 shape (C-122).
        let reply = GetOutputPropertyReply::default();
        match encode_get_output_property_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn randr_get_crtc_info(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if request.crtc != CRTC_ID {
            self.bad_crtc(id, sequence, request.crtc, opcode, minor);
            return;
        }
        if request.config_timestamp != CONFIG_STAMP {
            let reply = GetCrtcInfoReply {
                status: 1,
                ..GetCrtcInfoReply::default()
            };
            match encode_get_crtc_info_reply(order, sequence, &reply) {
                Ok(bytes) => self.queue(id, bytes),
                Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
            }
            return;
        }
        let reply = GetCrtcInfoReply {
            status: 0,
            timestamp: CONFIG_STAMP,
            x: 0,
            y: 0,
            width: self.root_width,
            height: self.root_height,
            mode: MODE_ID,
            rotation: ROTATE_0,
            rotations: ROTATE_0,
            outputs: vec![OUTPUT_ID],
            possible: vec![OUTPUT_ID],
        };
        match encode_get_crtc_info_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn randr_get_crtc_gamma_size(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if request.crtc != CRTC_ID {
            self.bad_crtc(id, sequence, request.crtc, opcode, minor);
            return;
        }
        let reply = GetCrtcGammaSizeReply { size: GAMMA_SIZE };
        match encode_get_crtc_gamma_size_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn randr_get_crtc_gamma(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if request.crtc != CRTC_ID {
            self.bad_crtc(id, sequence, request.crtc, opcode, minor);
            return;
        }
        // 0 through 65535 in equal steps of 257 (C-123).
        let ramp: Vec<u16> = (0..GAMMA_SIZE).map(|index| index * 257).collect();
        let reply = GetCrtcGammaReply {
            red: ramp.clone(),
            green: ramp.clone(),
            blue: ramp,
        };
        match encode_get_crtc_gamma_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn randr_get_crtc_transform(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if request.crtc != CRTC_ID {
            self.bad_crtc(id, sequence, request.crtc, opcode, minor);
            return;
        }
        let mut w = match Writer::reply(order, 0, sequence, 96) {
            Ok(writer) => writer,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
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

    fn randr_get_panning(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if request.crtc != CRTC_ID {
            self.bad_crtc(id, sequence, request.crtc, opcode, minor);
            return;
        }
        let reply = GetPanningReply {
            status: 0,
            timestamp: CONFIG_STAMP,
            ..GetPanningReply::default()
        };
        match encode_get_panning_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn randr_get_output_primary(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.window) {
            self.bad_window(id, sequence, request.window, opcode, minor);
            return;
        }
        let reply = GetOutputPrimaryReply { output: OUTPUT_ID };
        match encode_get_output_primary_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn randr_get_monitors(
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
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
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
        let atom = match self.output_name_atom() {
            Ok(atom) => atom,
            Err(()) => {
                self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
                return;
            }
        };
        let (mm_width, mm_height) = self.root_millimetres();
        let mut w = match Writer::reply(order, 0, sequence, 60) {
            Ok(writer) => writer,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        let _ = w.write_u32(CONFIG_STAMP);
        let _ = w.write_u32(1);
        let _ = w.write_u32(1);
        let _ = w.pad(12);
        let _ = w.write_u32(atom);
        let _ = w.write_u8(1);
        let _ = w.write_u8(1);
        let _ = w.write_u16(1);
        let _ = w.write_i16(0);
        let _ = w.write_i16(0);
        let _ = w.write_u16(self.root_width);
        let _ = w.write_u16(self.root_height);
        let _ = w.write_u32(mm_width);
        let _ = w.write_u32(mm_height);
        let _ = w.write_u32(OUTPUT_ID);
        self.queue(id, w.finish());
    }
}

pub(crate) struct ScreenInfoRequest {
    pub(crate) window: u32,
}

pub(crate) fn decode_get_screen_info_request(
    order: ByteOrder,
    frame: &[u8],
) -> Result<ScreenInfoRequest, WireError> {
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(5, true)?;
    c.require_units(2)?;
    let window = c.read_u32()?;
    c.expect_end()?;
    Ok(ScreenInfoRequest { window })
}

pub(crate) struct OutputPropertyRequest {
    pub(crate) output: u32,
    pub(crate) property: u32,
}

pub(crate) fn decode_query_output_property_request(
    order: ByteOrder,
    frame: &[u8],
) -> Result<OutputPropertyRequest, WireError> {
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(11, true)?;
    c.require_units(3)?;
    let output = c.read_u32()?;
    let property = c.read_u32()?;
    c.expect_end()?;
    Ok(OutputPropertyRequest { output, property })
}

pub(crate) struct CrtcTransformRequest {
    pub(crate) crtc: u32,
}

pub(crate) fn decode_get_crtc_transform_request(
    order: ByteOrder,
    frame: &[u8],
) -> Result<CrtcTransformRequest, WireError> {
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(27, true)?;
    c.require_units(2)?;
    let crtc = c.read_u32()?;
    c.expect_end()?;
    Ok(CrtcTransformRequest { crtc })
}

pub(crate) struct MonitorsRequest {
    pub(crate) window: u32,
    pub(crate) get_active: u8,
}

pub(crate) fn decode_get_monitors_request(
    order: ByteOrder,
    frame: &[u8],
) -> Result<MonitorsRequest, WireError> {
    let mut c = Cursor::new(frame, order);
    let _header = c.request_header(42, true)?;
    c.require_units(3)?;
    let window = c.read_u32()?;
    let get_active = c.read_u8()?;
    c.skip(3)?;
    c.expect_end()?;
    Ok(MonitorsRequest { window, get_active })
}
