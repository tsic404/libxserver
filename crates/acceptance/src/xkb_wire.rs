//! Independent XKEYBOARD 1.0 wire fixtures and parsers (C-85-C-99).
//!
//! Requests are built and replies decoded from fixed byte offsets here; the
//! tests never call the library's own codecs.

use xserver_core::{Server, ENABLED_XKB};

use crate::session::{server_with_extensions, ErrorPacket};
use crate::wirebytes::{Order, Raw};

pub const CORE_KEYBOARD: u16 = 0x0100;
pub const DEVICE_ID: u8 = 3;

// Request minors.
pub const USE_EXTENSION: u8 = 0;
pub const SELECT_EVENTS: u8 = 1;
pub const GET_STATE: u8 = 4;
pub const GET_CONTROLS: u8 = 6;
pub const GET_MAP: u8 = 8;
pub const GET_COMPAT_MAP: u8 = 10;
pub const GET_INDICATOR_STATE: u8 = 12;
pub const GET_INDICATOR_MAP: u8 = 13;
pub const GET_NAMED_INDICATOR: u8 = 15;
pub const GET_NAMES: u8 = 17;
pub const PER_CLIENT_FLAGS: u8 = 21;
pub const GET_DEVICE_INFO: u8 = 24;

pub const EXCLUDED_MINORS: [u8; 14] = [2, 3, 5, 7, 9, 11, 14, 16, 18, 19, 20, 22, 23, 25];

// EventType bits.
pub const EV_NEW_KEYBOARD: u16 = 1 << 0;
pub const EV_MAP: u16 = 1 << 1;
pub const EV_STATE: u16 = 1 << 2;
pub const EV_CONTROLS: u16 = 1 << 3;
pub const EV_INDICATOR_STATE: u16 = 1 << 4;
pub const EV_INDICATOR_MAP: u16 = 1 << 5;
pub const EV_NAMES: u16 = 1 << 6;
pub const EV_COMPAT_MAP: u16 = 1 << 7;
pub const EV_BELL: u16 = 1 << 8;
pub const EV_ACTION_MESSAGE: u16 = 1 << 9;
pub const EV_ACCESS_X: u16 = 1 << 10;
pub const EV_EXTENSION_DEVICE: u16 = 1 << 11;

// StatePart bits.
pub const SP_MODIFIER_STATE: u16 = 1 << 0;
pub const SP_MODIFIER_BASE: u16 = 1 << 1;
pub const SP_COMPAT_STATE: u16 = 1 << 8;
pub const SP_GRAB_MODS: u16 = 1 << 9;
pub const SP_COMPAT_GRAB_MODS: u16 = 1 << 10;
pub const SP_LOOKUP_MODS: u16 = 1 << 11;
pub const SP_COMPAT_LOOKUP_MODS: u16 = 1 << 12;
pub const SP_GROUP_STATE: u16 = 1 << 4;
pub const SP_POINTER_BUTTONS: u16 = 1 << 13;
pub const SP_ALL: u16 = 0x3FFF;
pub const SP_CHANGED_MODIFIERS: u16 = SP_MODIFIER_STATE
    | SP_MODIFIER_BASE
    | SP_COMPAT_STATE
    | SP_GRAB_MODS
    | SP_COMPAT_GRAB_MODS
    | SP_LOOKUP_MODS
    | SP_COMPAT_LOOKUP_MODS;

// MapPart bits.
pub const MAP_KEY_TYPES: u16 = 1 << 0;
pub const MAP_KEY_SYMS: u16 = 1 << 1;
pub const MAP_MODIFIER_MAP: u16 = 1 << 2;
pub const MAP_EXPLICIT_COMPONENTS: u16 = 1 << 3;
pub const MAP_KEY_ACTIONS: u16 = 1 << 4;
pub const MAP_KEY_BEHAVIORS: u16 = 1 << 5;
pub const MAP_VIRTUAL_MODS: u16 = 1 << 6;
pub const MAP_VIRTUAL_MOD_MAP: u16 = 1 << 7;

// NameDetail bits.
pub const NAME_KEYCODES: u32 = 1 << 0;
pub const NAME_KT_LEVEL_NAMES: u32 = 1 << 7;
pub const NAME_KEY_TYPE_NAMES: u32 = 1 << 6;
pub const NAME_INDICATOR_NAMES: u32 = 1 << 8;
pub const NAME_KEY_NAMES: u32 = 1 << 9;
pub const NAME_GROUP_NAMES: u32 = 1 << 12;

pub const SHIFT: u8 = 1 << 0;
pub const LOCK: u8 = 1 << 1;
pub const CONTROL: u8 = 1 << 2;
pub const MOD1: u8 = 1 << 3;
pub const MOD2: u8 = 1 << 4;
pub const MOD3: u8 = 1 << 5;
pub const MOD4: u8 = 1 << 6;
pub const MOD5: u8 = 1 << 7;

pub fn server() -> Server {
    server_with_extensions(ENABLED_XKB)
}

pub fn embedded_server() -> Server {
    crate::session::server_with_extensions_embedded(ENABLED_XKB, true)
}

/// Query the extension name and return `(major, first_event, first_error)`.
pub fn identity(
    client: &mut crate::session::Client,
    server: &mut Server,
    order: Order,
) -> Result<(u8, u8, u8), String> {
    crate::session::extension_identity(client, server, order, b"XKEYBOARD")
        .ok_or_else(|| format!("{order:?} XKEYBOARD was not advertised"))
}

fn request(order: Order, major: u8, minor: u8, units: u16, body: Raw) -> Vec<u8> {
    let body = body.done();
    Raw::new()
        .u8(major)
        .u8(minor)
        .u16(order, units)
        .raw(&body)
        .done()
}

pub fn use_extension(order: Order, major: u8, wanted_major: u16, wanted_minor: u16) -> Vec<u8> {
    request(
        order,
        major,
        USE_EXTENSION,
        2,
        Raw::new().u16(order, wanted_major).u16(order, wanted_minor),
    )
}

pub fn get_state(order: Order, major: u8, device: u16) -> Vec<u8> {
    request(
        order,
        major,
        GET_STATE,
        2,
        Raw::new().u16(order, device).pad(2),
    )
}

pub fn get_controls(order: Order, major: u8, device: u16) -> Vec<u8> {
    request(
        order,
        major,
        GET_CONTROLS,
        2,
        Raw::new().u16(order, device).pad(2),
    )
}

pub fn get_indicator_state(order: Order, major: u8, device: u16) -> Vec<u8> {
    request(
        order,
        major,
        GET_INDICATOR_STATE,
        2,
        Raw::new().u16(order, device).pad(2),
    )
}

pub fn get_indicator_map(order: Order, major: u8, device: u16, which: u32) -> Vec<u8> {
    request(
        order,
        major,
        GET_INDICATOR_MAP,
        3,
        Raw::new().u16(order, device).pad(2).u32(order, which),
    )
}

pub fn get_compat_map(
    order: Order,
    major: u8,
    device: u16,
    groups: u8,
    get_all: u8,
    first_si: u16,
    n_si: u16,
) -> Vec<u8> {
    request(
        order,
        major,
        GET_COMPAT_MAP,
        3,
        Raw::new()
            .u16(order, device)
            .u8(groups)
            .u8(get_all)
            .u16(order, first_si)
            .u16(order, n_si),
    )
}

pub fn get_named_indicator(
    order: Order,
    major: u8,
    device: u16,
    led_class: u16,
    led_id: u16,
    indicator: u32,
) -> Vec<u8> {
    request(
        order,
        major,
        GET_NAMED_INDICATOR,
        4,
        Raw::new()
            .u16(order, device)
            .u16(order, led_class)
            .u16(order, led_id)
            .pad(2)
            .u32(order, indicator),
    )
}

pub fn get_names(order: Order, major: u8, device: u16, which: u32) -> Vec<u8> {
    request(
        order,
        major,
        GET_NAMES,
        3,
        Raw::new().u16(order, device).pad(2).u32(order, which),
    )
}

pub fn get_device_info(
    order: Order,
    major: u8,
    device: u16,
    wanted: u16,
    all_buttons: u8,
    first_button: u8,
    n_buttons: u8,
) -> Vec<u8> {
    request(
        order,
        major,
        GET_DEVICE_INFO,
        4,
        Raw::new()
            .u16(order, device)
            .u16(order, wanted)
            .u8(all_buttons)
            .u8(first_button)
            .u8(n_buttons)
            .pad(1)
            // ledClass and ledID select feedback records, which are never
            // returned; the admitted read sends the defaults.
            .u16(order, 0)
            .u16(order, 0),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn per_client_flags(
    order: Order,
    major: u8,
    device: u16,
    change: u32,
    value: u32,
    ctrls: u32,
    auto_ctrls: u32,
    auto_values: u32,
) -> Vec<u8> {
    request(
        order,
        major,
        PER_CLIENT_FLAGS,
        7,
        Raw::new()
            .u16(order, device)
            .pad(2)
            .u32(order, change)
            .u32(order, value)
            .u32(order, ctrls)
            .u32(order, auto_ctrls)
            .u32(order, auto_values),
    )
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MapFields {
    pub device_spec: u16,
    pub full: u16,
    pub partial: u16,
    pub first_type: u8,
    pub n_types: u8,
    pub first_key_sym: u8,
    pub n_key_syms: u8,
    pub first_key_action: u8,
    pub n_key_actions: u8,
    pub first_key_behavior: u8,
    pub n_key_behaviors: u8,
    pub virtual_mods: u16,
    pub first_key_explicit: u8,
    pub n_key_explicit: u8,
    pub first_mod_map_key: u8,
    pub n_mod_map_keys: u8,
    pub first_vmod_map_key: u8,
    pub n_vmod_map_keys: u8,
}

pub fn get_map(order: Order, major: u8, fields: MapFields) -> Vec<u8> {
    request(
        order,
        major,
        GET_MAP,
        7,
        Raw::new()
            .u16(order, fields.device_spec)
            .u16(order, fields.full)
            .u16(order, fields.partial)
            .u8(fields.first_type)
            .u8(fields.n_types)
            .u8(fields.first_key_sym)
            .u8(fields.n_key_syms)
            .u8(fields.first_key_action)
            .u8(fields.n_key_actions)
            .u8(fields.first_key_behavior)
            .u8(fields.n_key_behaviors)
            .u16(order, fields.virtual_mods)
            .u8(fields.first_key_explicit)
            .u8(fields.n_key_explicit)
            .u8(fields.first_mod_map_key)
            .u8(fields.n_mod_map_keys)
            .u8(fields.first_vmod_map_key)
            .u8(fields.n_vmod_map_keys)
            .pad(2),
    )
}

/// One `SelectEvents` request.  `details` are `(event bit, affects, values)`.
#[allow(clippy::too_many_arguments)]
pub fn select_events(
    order: Order,
    major: u8,
    device: u16,
    affect_which: u16,
    clear: u16,
    select_all: u16,
    affect_map: u16,
    map: u16,
    details: &[(u16, u32, u32)],
) -> Vec<u8> {
    let mut body = Raw::new()
        .u16(order, device)
        .u16(order, affect_which)
        .u16(order, clear)
        .u16(order, select_all)
        .u16(order, affect_map)
        .u16(order, map);
    let mut bytes = body.done();
    for (event, affects, values) in details {
        match detail_width(*event) {
            2 => {
                bytes.extend_from_slice(&order.u16_bytes(*affects as u16));
                bytes.extend_from_slice(&order.u16_bytes(*values as u16));
            }
            4 => {
                bytes.extend_from_slice(&order.u32_bytes(*affects));
                bytes.extend_from_slice(&order.u32_bytes(*values));
            }
            _ => {
                bytes.push(*affects as u8);
                bytes.push(*values as u8);
            }
        }
    }
    let units = (4 + bytes.len()).div_ceil(4);
    let padded = units * 4 - 4 - bytes.len();
    body = Raw::new().raw(&bytes).pad(padded);
    request(order, major, SELECT_EVENTS, units as u16, body)
}

fn detail_width(event: u16) -> usize {
    match event {
        EV_NEW_KEYBOARD | EV_STATE | EV_NAMES | EV_ACCESS_X | EV_EXTENSION_DEVICE => 2,
        EV_CONTROLS | EV_INDICATOR_STATE | EV_INDICATOR_MAP => 4,
        _ => 1,
    }
}

impl Order {
    pub fn u16_bytes(self, value: u16) -> [u8; 2] {
        match self {
            Order::Le => value.to_le_bytes(),
            Order::Be => value.to_be_bytes(),
        }
    }

    pub fn u32_bytes(self, value: u32) -> [u8; 4] {
        match self {
            Order::Le => value.to_le_bytes(),
            Order::Be => value.to_be_bytes(),
        }
    }

    pub fn i16(self, bytes: &[u8]) -> i16 {
        self.u16(&bytes[0..2]) as i16
    }
}

pub fn get_state_result(order: Order, reply: &[u8]) -> StateReply {
    StateReply {
        device: reply[1],
        mods: reply[8],
        base_mods: reply[9],
        latched_mods: reply[10],
        locked_mods: reply[11],
        group: reply[12],
        locked_group: reply[13],
        base_group: order.i16(&reply[14..16]),
        latched_group: order.i16(&reply[16..18]),
        compat_state: reply[18],
        grab_mods: reply[19],
        compat_grab_mods: reply[20],
        lookup_mods: reply[21],
        compat_lookup_mods: reply[22],
        ptr_btn_state: order.u16(&reply[24..26]),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct StateReply {
    pub device: u8,
    pub mods: u8,
    pub base_mods: u8,
    pub latched_mods: u8,
    pub locked_mods: u8,
    pub group: u8,
    pub locked_group: u8,
    pub base_group: i16,
    pub latched_group: i16,
    pub compat_state: u8,
    pub grab_mods: u8,
    pub compat_grab_mods: u8,
    pub lookup_mods: u8,
    pub compat_lookup_mods: u8,
    pub ptr_btn_state: u16,
}

pub struct ControlsReply {
    pub device: u8,
    pub mouse_keys_dflt_btn: u8,
    pub num_groups: u8,
    pub groups_wrap: u8,
    pub masks: [u8; 4],
    pub vmods: [u16; 2],
    pub repeat_delay: u16,
    pub repeat_interval: u16,
    pub delays: [u16; 7],
    pub mouse_keys_curve: i16,
    pub access_x: [u16; 4],
    pub access_x_masks: [u32; 3],
    pub per_key_repeat: Vec<u8>,
}

pub fn controls_result(order: Order, reply: &[u8]) -> ControlsReply {
    let mut per_key_repeat = Vec::new();
    if reply.len() > 60 {
        per_key_repeat.extend_from_slice(&reply[60..]);
    }
    ControlsReply {
        device: reply[1],
        mouse_keys_dflt_btn: reply[8],
        num_groups: reply[9],
        groups_wrap: reply[10],
        masks: [reply[11], reply[12], reply[13], reply[14]],
        vmods: [order.u16(&reply[16..18]), order.u16(&reply[18..20])],
        repeat_delay: order.u16(&reply[20..22]),
        repeat_interval: order.u16(&reply[22..24]),
        delays: [
            order.u16(&reply[24..26]),
            order.u16(&reply[26..28]),
            order.u16(&reply[28..30]),
            order.u16(&reply[30..32]),
            order.u16(&reply[32..34]),
            order.u16(&reply[34..36]),
            order.u16(&reply[36..38]),
        ],
        mouse_keys_curve: order.i16(&reply[36..38]),
        access_x: [
            order.u16(&reply[38..40]),
            order.u16(&reply[40..42]),
            order.u16(&reply[42..44]),
            order.u16(&reply[44..46]),
        ],
        access_x_masks: [
            order.u32(&reply[48..52]),
            order.u32(&reply[52..56]),
            order.u32(&reply[56..60]),
        ],
        per_key_repeat,
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct DeviceInfoReply {
    pub device: u8,
    pub present: u16,
    pub supported: u16,
    pub unsupported: u16,
    pub n_device_led_fbs: u16,
    pub first_btn_wanted: u8,
    pub n_btns_wanted: u8,
    pub first_btn_rtrn: u8,
    pub n_btns_rtrn: u8,
    pub total_btns: u8,
    pub has_own_state: u8,
    pub dflt_kbd_fb: u16,
    pub dflt_led_fb: u16,
    pub dev_type: u32,
    pub name: Vec<u8>,
}

pub fn device_info_result(order: Order, reply: &[u8]) -> DeviceInfoReply {
    let name_len = order.u16(&reply[32..34]) as usize;
    DeviceInfoReply {
        device: reply[1],
        present: order.u16(&reply[8..10]),
        supported: order.u16(&reply[10..12]),
        unsupported: order.u16(&reply[12..14]),
        n_device_led_fbs: order.u16(&reply[14..16]),
        first_btn_wanted: reply[16],
        n_btns_wanted: reply[17],
        first_btn_rtrn: reply[18],
        n_btns_rtrn: reply[19],
        total_btns: reply[20],
        has_own_state: reply[21],
        dflt_kbd_fb: order.u16(&reply[22..24]),
        dflt_led_fb: order.u16(&reply[24..26]),
        dev_type: order.u32(&reply[28..32]),
        name: reply[34..34 + name_len].to_vec(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyTypeReply {
    pub mods_mask: u8,
    pub num_levels: u8,
    /// `(active, mods_mask, level, real_mods)` per map entry.
    pub entries: Vec<(u8, u8, u8, u8)>,
    pub preserve: Vec<(u8, u8, u16)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymMapReply {
    pub kt_index: [u8; 4],
    pub group_info: u8,
    pub width: u8,
    pub syms: Vec<u32>,
}

#[derive(Debug)]
pub struct MapReply {
    pub device: u8,
    pub min_key_code: u8,
    pub max_key_code: u8,
    pub present: u16,
    pub first_type: u8,
    pub n_types: u8,
    pub total_types: u8,
    pub first_key_sym: u8,
    pub total_syms: u16,
    pub n_key_syms: u8,
    pub first_key_action: u8,
    pub total_actions: u16,
    pub n_key_actions: u8,
    pub first_key_behavior: u8,
    pub n_key_behaviors: u8,
    pub total_key_behaviors: u8,
    pub first_key_explicit: u8,
    pub n_key_explicit: u8,
    pub total_key_explicit: u8,
    pub first_mod_map_key: u8,
    pub n_mod_map_keys: u8,
    pub total_mod_map_keys: u8,
    pub first_vmod_map_key: u8,
    pub n_vmod_map_keys: u8,
    pub total_vmod_map_keys: u8,
    pub virtual_mods: u16,
    pub types: Vec<KeyTypeReply>,
    pub syms: Vec<SymMapReply>,
    pub actions_count: Vec<u8>,
    pub behaviors: Vec<u8>,
    pub modmap: Vec<(u8, u8)>,
    pub length_ok: bool,
}

pub fn map_result(order: Order, reply: &[u8]) -> MapReply {
    let present = order.u16(&reply[12..14]);
    let mut result = MapReply {
        device: reply[1],
        min_key_code: reply[10],
        max_key_code: reply[11],
        present,
        first_type: reply[14],
        n_types: reply[15],
        total_types: reply[16],
        first_key_sym: reply[17],
        total_syms: order.u16(&reply[18..20]),
        n_key_syms: reply[20],
        first_key_action: reply[21],
        total_actions: order.u16(&reply[22..24]),
        n_key_actions: reply[24],
        first_key_behavior: reply[25],
        n_key_behaviors: reply[26],
        total_key_behaviors: reply[27],
        first_key_explicit: reply[28],
        n_key_explicit: reply[29],
        total_key_explicit: reply[30],
        first_mod_map_key: reply[31],
        n_mod_map_keys: reply[32],
        total_mod_map_keys: reply[33],
        first_vmod_map_key: reply[34],
        n_vmod_map_keys: reply[35],
        total_vmod_map_keys: reply[36],
        virtual_mods: order.u16(&reply[38..40]),
        types: Vec::new(),
        syms: Vec::new(),
        actions_count: Vec::new(),
        behaviors: Vec::new(),
        modmap: Vec::new(),
        length_ok: reply.len() == 32 + order.u32(&reply[4..8]) as usize * 4,
    };
    let mut offset = 40;
    for _ in 0..result.n_types {
        let mods_mask = reply[offset];
        let num_levels = reply[offset + 4];
        let n_map = reply[offset + 5] as usize;
        let has_preserve = reply[offset + 6] != 0;
        offset += 8;
        let mut entries = Vec::new();
        for _ in 0..n_map {
            entries.push((
                reply[offset],
                reply[offset + 1],
                reply[offset + 2],
                reply[offset + 3],
            ));
            offset += 8;
        }
        let mut preserve = Vec::new();
        if has_preserve {
            for _ in 0..n_map {
                preserve.push((
                    reply[offset],
                    reply[offset + 1],
                    order.u16(&reply[offset + 2..offset + 4]),
                ));
                offset += 4;
            }
        }
        result.types.push(KeyTypeReply {
            mods_mask,
            num_levels,
            entries,
            preserve,
        });
    }
    for _ in 0..result.n_key_syms {
        let kt_index = [
            reply[offset],
            reply[offset + 1],
            reply[offset + 2],
            reply[offset + 3],
        ];
        let group_info = reply[offset + 4];
        let width = reply[offset + 5];
        let n_syms = order.u16(&reply[offset + 6..offset + 8]) as usize;
        offset += 8;
        let mut syms = Vec::with_capacity(n_syms);
        for _ in 0..n_syms {
            syms.push(order.u32(&reply[offset..offset + 4]));
            offset += 4;
        }
        result.syms.push(SymMapReply {
            kt_index,
            group_info,
            width,
            syms,
        });
    }
    if present & MAP_KEY_ACTIONS != 0 {
        let count = result.n_key_actions as usize;
        result
            .actions_count
            .extend_from_slice(&reply[offset..offset + count]);
        offset += count;
        offset += (4 - count % 4) % 4;
        offset += result.total_actions as usize * 8;
    }
    if present & MAP_KEY_BEHAVIORS != 0 {
        offset += result.total_key_behaviors as usize * 4;
    }
    if present & MAP_VIRTUAL_MODS != 0 {
        let count = result.virtual_mods.count_ones() as usize;
        offset += count;
        offset += (4 - count % 4) % 4;
    }
    if present & MAP_EXPLICIT_COMPONENTS != 0 {
        offset += result.total_key_explicit as usize * 2;
        offset += (4 - result.total_key_explicit as usize * 2 % 4) % 4;
    }
    if present & MAP_MODIFIER_MAP != 0 {
        for _ in 0..result.total_mod_map_keys {
            result.modmap.push((reply[offset], reply[offset + 1]));
            offset += 2;
        }
        offset += (4 - result.total_mod_map_keys as usize * 2 % 4) % 4;
    }
    if present & MAP_VIRTUAL_MOD_MAP != 0 {
        offset += result.total_vmod_map_keys as usize * 4;
    }
    result.length_ok = result.length_ok && offset == reply.len();
    result
}

pub struct NamesReply {
    pub device: u8,
    pub which: u32,
    pub min_key_code: u8,
    pub max_key_code: u8,
    pub n_types: u8,
    pub group_names: u8,
    pub virtual_mods: u16,
    pub first_key: u8,
    pub n_keys: u8,
    pub n_kt_levels: u16,
    pub type_names: Vec<u32>,
    pub level_counts: Vec<u8>,
    pub level_names: Vec<u32>,
    pub group_names_atoms: Vec<u32>,
    pub key_names: Vec<[u8; 4]>,
}

pub fn names_result(order: Order, reply: &[u8]) -> NamesReply {
    let which = order.u32(&reply[8..12]);
    let n_types = reply[14];
    let group_names = reply[15];
    let n_keys = reply[19];
    let mut offset = 32;
    let mut type_names = Vec::new();
    if which & NAME_KEY_TYPE_NAMES != 0 {
        for _ in 0..n_types {
            type_names.push(order.u32(&reply[offset..offset + 4]));
            offset += 4;
        }
    }
    let mut level_counts = Vec::new();
    let mut level_names = Vec::new();
    if which & NAME_KT_LEVEL_NAMES != 0 {
        for _ in 0..n_types {
            level_counts.push(reply[offset]);
            offset += 1;
        }
        while (offset - 32) % 4 != 0 {
            offset += 1;
        }
        for count in &level_counts {
            for _ in 0..*count {
                level_names.push(order.u32(&reply[offset..offset + 4]));
                offset += 4;
            }
        }
    }
    let mut group_names_atoms = Vec::new();
    if which & NAME_GROUP_NAMES != 0 {
        for _ in 0..group_names.count_ones() {
            group_names_atoms.push(order.u32(&reply[offset..offset + 4]));
            offset += 4;
        }
    }
    let mut key_names = Vec::new();
    if which & NAME_KEY_NAMES != 0 {
        for _ in 0..n_keys {
            key_names.push([
                reply[offset],
                reply[offset + 1],
                reply[offset + 2],
                reply[offset + 3],
            ]);
            offset += 4;
        }
    }
    NamesReply {
        device: reply[1],
        which,
        min_key_code: reply[12],
        max_key_code: reply[13],
        n_types,
        group_names,
        virtual_mods: order.u16(&reply[16..18]),
        first_key: reply[18],
        n_keys,
        n_kt_levels: order.u16(&reply[26..28]),
        type_names,
        level_counts,
        level_names,
        group_names_atoms,
        key_names,
    }
}

pub fn compat_result(order: Order, reply: &[u8]) -> (u8, u16, u16, u16, Vec<[u8; 4]>, bool) {
    let groups = reply[8];
    let first = order.u16(&reply[10..12]);
    let n_si = order.u16(&reply[12..14]);
    let total = order.u16(&reply[14..16]);
    let records = (reply.len() - 32) / 4;
    let mut out = Vec::new();
    for index in 0..records {
        let start = 32 + index * 4;
        out.push([
            reply[start],
            reply[start + 1],
            reply[start + 2],
            reply[start + 3],
        ]);
    }
    (
        groups,
        first,
        n_si,
        total,
        out,
        reply.len() == 32 + records * 4,
    )
}

pub fn indicator_map_result(order: Order, reply: &[u8]) -> (u32, u32, u8, Vec<[u8; 12]>) {
    let which = order.u32(&reply[8..12]);
    let real = order.u32(&reply[12..16]);
    let n = reply[16];
    let mut maps = Vec::new();
    for index in 0..n as usize {
        let start = 32 + index * 12;
        let mut map = [0u8; 12];
        map.copy_from_slice(&reply[start..start + 12]);
        maps.push(map);
    }
    (which, real, n, maps)
}

pub fn named_indicator_result(
    order: Order,
    reply: &[u8],
) -> (u8, u32, u8, u8, u8, u8, u8, u16, u32) {
    (
        reply[1],
        order.u32(&reply[8..12]),
        reply[12],
        reply[13],
        reply[14],
        reply[15],
        reply[16],
        order.u16(&reply[22..24]),
        order.u32(&reply[24..28]),
    )
}

pub fn per_client_result(order: Order, reply: &[u8]) -> (u8, u32, u32, u32, u32) {
    (
        reply[1],
        order.u32(&reply[8..12]),
        order.u32(&reply[12..16]),
        order.u32(&reply[16..20]),
        order.u32(&reply[20..24]),
    )
}

#[derive(Debug, PartialEq, Eq)]
pub struct StateNotify {
    pub response_type: u8,
    pub subtype: u8,
    pub sequence: u16,
    pub time: u32,
    pub device: u8,
    pub mods: u8,
    pub base_mods: u8,
    pub latched_mods: u8,
    pub locked_mods: u8,
    pub group: u8,
    pub base_group: i16,
    pub latched_group: i16,
    pub locked_group: u8,
    pub compat_state: u8,
    pub grab_mods: u8,
    pub compat_grab_mods: u8,
    pub lookup_mods: u8,
    pub compat_lookup_mods: u8,
    pub ptr_btn_state: u16,
    pub changed: u16,
    pub keycode: u8,
    pub event_type: u8,
    pub request_major: u8,
    pub request_minor: u8,
}

pub fn state_notify(order: Order, event: &[u8]) -> StateNotify {
    assert_eq!(event.len(), 32, "StateNotify is 32 bytes");
    StateNotify {
        response_type: event[0],
        subtype: event[1],
        sequence: order.u16(&event[2..4]),
        time: order.u32(&event[4..8]),
        device: event[8],
        mods: event[9],
        base_mods: event[10],
        latched_mods: event[11],
        locked_mods: event[12],
        group: event[13],
        base_group: order.i16(&event[14..16]),
        latched_group: order.i16(&event[16..18]),
        locked_group: event[18],
        compat_state: event[19],
        grab_mods: event[20],
        compat_grab_mods: event[21],
        lookup_mods: event[22],
        compat_lookup_mods: event[23],
        ptr_btn_state: order.u16(&event[24..26]),
        changed: order.u16(&event[26..28]),
        keycode: event[28],
        event_type: event[29],
        request_major: event[30],
        request_minor: event[31],
    }
}

pub fn expect_error(
    client: &mut crate::session::Client,
    server: &mut Server,
    request: &[u8],
) -> ErrorPacket {
    crate::session::expect_error(client, server, request)
}
