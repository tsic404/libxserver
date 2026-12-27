//! Logical display state, host topology submission, display decisions and
//! the committed RANDR/Xinerama projection (C-X06-ABI/OUTPUT/QUERY/WRITE/COMMIT).
//!
//! The display module owns the single committed topology snapshot: RANDR,
//! Xinerama, root geometry, input mapping and notifications all read it.
//! Wire and ABI records are validated here before any state changes.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

use xserver_wire::generated::core::{ERROR_ACCESS, ERROR_IMPLEMENTATION};
use xserver_wire::generated::extension::{encode_set_crtc_config_reply, SetCrtcConfigReply};
use xserver_wire::ByteOrder;

use crate::pixels::WindowPixels;
use crate::server::{configure_notify, ClientId, Server, STRUCTURE_NOTIFY};
use crate::wm::{V2Event, V2_INVALID, V2_LIMIT, V2_NOT_FOUND, V2_OK, V2_STALE};

/// `xsv_output_v2.flags` bits (C-X06-OUTPUT).
pub const FLAG_CONNECTED: u32 = 0x01;
pub const FLAG_ACTIVE: u32 = 0x02;
pub const FLAG_PRIMARY: u32 = 0x04;
pub const FLAG_KNOWN: u32 = FLAG_CONNECTED | FLAG_ACTIVE | FLAG_PRIMARY;

/// RANDR `Rotation` bits (C-X06-OUTPUT / randr.xml).
pub const ROTATE_0: u16 = 1;
pub const ROTATE_90: u16 = 2;
pub const ROTATE_180: u16 = 4;
pub const ROTATE_270: u16 = 8;
pub const ROTATE_ALL: u16 = ROTATE_0 | ROTATE_90 | ROTATE_180 | ROTATE_270;

/// `xsv_display_config_request_v2.request_kind` values.
pub const REQUEST_KIND_SET_CRTC_CONFIG: u32 = 1;
pub const REQUEST_KIND_SET_SCREEN_SIZE: u32 = 2;
pub const REQUEST_KIND_SET_OUTPUT_PRIMARY: u32 = 3;

/// Maximum outputs in one topology (C-X06-ABI; Xinerama's count is a BYTE).
pub const OUTPUT_LIMIT: usize = 255;
/// Ended display requests remembered for `XSV_V2_NOT_FOUND` (C-X06-WRITE).
pub const RECENT_DISPLAY_DECISIONS: usize = 256;
/// Host decision deadline from admission (C-X06-WRITE).
pub const DEADLINE_NS: u64 = 1_000_000_000;

/// Server XIDs for logical outputs, CRTCs and modes live below the client
/// allocation base (`0x0100_0000`) and are never reused.
const FIRST_SERVER_XID: u32 = 0x0000_0200;
const LAST_SERVER_XID: u32 = 0x00FF_FFFF;

/// Initial default output identity (C-X06-ABI).
const INITIAL_OUTPUT_ID: u32 = 1;
const INITIAL_REFRESH_MILLIHZ: u32 = 60_000;

/// C-114–C-125 static instances keep this module inert.
pub const STATIC_CONFIG_STAMP: u32 = 1;

/// One output record in host layout coordinates (C-X06-OUTPUT).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Output {
    pub output_id: u32,
    pub generation: u64,
    pub flags: u32,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub pixel_width: u32,
    pub pixel_height: u32,
    pub refresh_millihz: u32,
    pub scale_num: u32,
    pub scale_den: u32,
    /// Clockwise degrees: 0, 90, 180 or 270.
    pub rotation: u32,
}

impl Output {
    pub fn connected(&self) -> bool {
        self.flags & FLAG_CONNECTED != 0
    }

    pub fn active(&self) -> bool {
        self.flags & FLAG_ACTIVE != 0
    }

    pub fn primary(&self) -> bool {
        self.flags & FLAG_PRIMARY != 0
    }

    pub fn rotation_bits(&self) -> u16 {
        match self.rotation {
            90 => ROTATE_90,
            180 => ROTATE_180,
            270 => ROTATE_270,
            _ => ROTATE_0,
        }
    }

    pub fn mode_triple(&self) -> (u32, u32, u32) {
        (self.pixel_width, self.pixel_height, self.refresh_millihz)
    }
}

/// One committed topology snapshot (C-X06-ABI).
#[derive(Clone, Debug, Default)]
pub struct Topology {
    pub topology_generation: u64,
    pub root_width: u32,
    pub root_height: u32,
    pub root_width_mm: u32,
    pub root_height_mm: u32,
    pub outputs: Vec<Output>,
}

/// Normalized wire geometry of a topology: the layout origin and each active
/// output's root rectangle (C-X06-OUTPUT).
#[derive(Clone, Debug, Default)]
pub struct Normalized {
    pub origin_x: i32,
    pub origin_y: i32,
    pub bbox_width: u32,
    pub bbox_height: u32,
    pub rects: Vec<Option<(i32, i32, u32, u32)>>,
}

impl Normalized {
    pub fn has_active(&self) -> bool {
        self.bbox_width > 0
    }
}

/// One host-decision request awaiting `xsv_resolve_display_config_v2`.
#[derive(Clone, Debug)]
pub struct PendingDisplayRequest {
    pub request_id: u64,
    pub client: ClientId,
    pub sequence: u16,
    pub request_kind: u32,
    pub expected_topology_generation: u64,
    pub deadline_ns: u64,
    pub outputs: Vec<Output>,
    pub root_width: u32,
    pub root_height: u32,
    pub root_width_mm: u32,
    pub root_height_mm: u32,
    pub delivered: bool,
}

/// `xsv_event_v2` tag 3 inline payload (C-X06-ABI).
#[derive(Clone, Debug)]
pub struct DisplayConfigRequestEvent {
    pub instance_generation: u64,
    pub request_id: u64,
    pub sequence: u64,
    pub request_kind: u32,
    pub expected_topology_generation: u64,
    pub deadline_monotonic_ns: u64,
    pub outputs: Vec<Output>,
    pub root_width: u32,
    pub root_height: u32,
    pub root_width_mm: u32,
    pub root_height_mm: u32,
}

/// `xsv_event_v2` tag 4 inline payload (C-X06-ABI).
#[derive(Clone, Debug)]
pub struct TopologyChangedEvent {
    pub instance_generation: u64,
    pub topology_generation: u64,
    pub outputs: Vec<Output>,
    pub root_width: u32,
    pub root_height: u32,
    pub root_width_mm: u32,
    pub root_height_mm: u32,
}

/// Per-instance logical display state (inert on non-`randr_logical` instances).
#[derive(Clone, Debug, Default)]
pub struct DisplayState {
    pub enabled: bool,
    pub topology: Topology,
    pub config_stamp: u32,
    next_server_xid: u32,
    /// Current output identity `(output_id, generation)` to its stable
    /// `(output XID, CRTC XID)` pair.
    pub identity_ids: BTreeMap<(u32, u64), (u32, u32)>,
    /// Current mode triple `(pixel_width, pixel_height, refresh_millihz)` to
    /// its stable mode XID; iteration order is the resource mode order.
    pub mode_ids: BTreeMap<(u32, u32, u32), u32>,
    pub pending: Option<PendingDisplayRequest>,
    last_request_id: u64,
    recent_ended: VecDeque<u64>,
    recent_set: BTreeSet<u64>,
}

impl DisplayState {
    pub fn inactive() -> Self {
        Self::default()
    }

    /// Initial logical profile: topology generation 1 with one active primary
    /// output at `(0, 0)` and no `TOPOLOGY_CHANGED` event (C-X06-ABI).
    pub fn logical(
        root_width: u16,
        root_height: u16,
        root_width_mm: u16,
        root_height_mm: u16,
    ) -> Self {
        let output = Output {
            output_id: INITIAL_OUTPUT_ID,
            generation: 1,
            flags: FLAG_CONNECTED | FLAG_ACTIVE | FLAG_PRIMARY,
            x: 0,
            y: 0,
            width: u32::from(root_width),
            height: u32::from(root_height),
            pixel_width: u32::from(root_width),
            pixel_height: u32::from(root_height),
            refresh_millihz: INITIAL_REFRESH_MILLIHZ,
            scale_num: 1,
            scale_den: 1,
            rotation: 0,
        };
        let mut state = Self {
            enabled: true,
            topology: Topology {
                topology_generation: 1,
                root_width: u32::from(root_width),
                root_height: u32::from(root_height),
                root_width_mm: u32::from(root_width_mm),
                root_height_mm: u32::from(root_height_mm),
                outputs: vec![output],
            },
            config_stamp: STATIC_CONFIG_STAMP,
            next_server_xid: FIRST_SERVER_XID,
            ..Self::default()
        };
        let output_xid = state.alloc_xid().unwrap_or(FIRST_SERVER_XID);
        let crtc_xid = state.alloc_xid().unwrap_or(FIRST_SERVER_XID + 1);
        state
            .identity_ids
            .insert((INITIAL_OUTPUT_ID, 1), (output_xid, crtc_xid));
        let mode_xid = state.alloc_xid().unwrap_or(FIRST_SERVER_XID + 2);
        state.mode_ids.insert(
            (
                u32::from(root_width),
                u32::from(root_height),
                INITIAL_REFRESH_MILLIHZ,
            ),
            mode_xid,
        );
        state
    }

    fn alloc_xid(&mut self) -> Option<u32> {
        if self.next_server_xid == 0 || self.next_server_xid > LAST_SERVER_XID {
            return None;
        }
        let xid = self.next_server_xid;
        self.next_server_xid = xid.checked_add(1)?;
        Some(xid)
    }

    pub fn output_xid(&self, output: &Output) -> Option<u32> {
        self.identity_ids
            .get(&(output.output_id, output.generation))
            .map(|pair| pair.0)
    }

    pub fn crtc_xid(&self, output: &Output) -> Option<u32> {
        self.identity_ids
            .get(&(output.output_id, output.generation))
            .map(|pair| pair.1)
    }

    pub fn mode_xid(&self, output: &Output) -> Option<u32> {
        if !output.connected() {
            return None;
        }
        self.mode_ids.get(&output.mode_triple()).copied()
    }
}

/// `CLOCK_MONOTONIC` in nanoseconds, the clock both display event timestamps use.
pub fn monotonic_now_ns() -> u64 {
    #[repr(C)]
    struct Timespec {
        seconds: i64,
        nanos: i64,
    }
    extern "C" {
        fn clock_gettime(clockid: i32, tp: *mut Timespec) -> i32;
    }
    const CLOCK_MONOTONIC: i32 = 1;
    let mut now = Timespec {
        seconds: 0,
        nanos: 0,
    };
    // SAFETY: `now` is a live C-layout timespec for this call.
    let status = unsafe { clock_gettime(CLOCK_MONOTONIC, &mut now) };
    if status != 0 {
        return 0;
    }
    (now.seconds.max(0) as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(now.nanos.max(0) as u64)
}

fn rotated_extents(output: &Output) -> (u32, u32) {
    match output.rotation {
        90 | 270 => (output.pixel_height, output.pixel_width),
        _ => (output.pixel_width, output.pixel_height),
    }
}

pub(crate) fn logical_extent(native: u32, scale_num: u32, scale_den: u32) -> Option<u32> {
    let scaled = u64::from(native).checked_mul(u64::from(scale_den))?;
    let value = scaled.div_ceil(u64::from(scale_num));
    if value == 0 || value > u64::from(u16::MAX) {
        None
    } else {
        Some(value as u32)
    }
}

/// Validate the fields of one output record independent of its predecessor
/// (C-X06-OUTPUT).
fn validate_output_fields(output: &Output) -> Result<(), ()> {
    if output.output_id == 0 || output.generation == 0 {
        return Err(());
    }
    if output.flags & !FLAG_KNOWN != 0 {
        return Err(());
    }
    if output.active() && !output.connected() {
        return Err(());
    }
    if output.primary() && !output.active() {
        return Err(());
    }
    if !output.connected() {
        if output.flags != 0
            || output.x != 0
            || output.y != 0
            || output.width != 0
            || output.height != 0
            || output.pixel_width != 0
            || output.pixel_height != 0
            || output.refresh_millihz != 0
            || output.rotation != 0
            || output.scale_num != 1
            || output.scale_den != 1
        {
            return Err(());
        }
        return Ok(());
    }
    if !(1..=u32::from(u16::MAX)).contains(&output.pixel_width)
        || !(1..=u32::from(u16::MAX)).contains(&output.pixel_height)
        || output.refresh_millihz == 0
        || output.scale_num == 0
        || output.scale_den == 0
        || !matches!(output.rotation, 0 | 90 | 180 | 270)
    {
        return Err(());
    }
    if !output.active() {
        if output.x != 0 || output.y != 0 || output.width != 0 || output.height != 0 {
            return Err(());
        }
        return Ok(());
    }
    let (native_w, native_h) = rotated_extents(output);
    let Some(width) = logical_extent(native_w, output.scale_num, output.scale_den) else {
        return Err(());
    };
    let Some(height) = logical_extent(native_h, output.scale_num, output.scale_den) else {
        return Err(());
    };
    if output.width != width || output.height != height {
        return Err(());
    }
    Ok(())
}

/// Normalize active rectangles to root coordinates and enforce the wire
/// coordinate bounds (C-X06-OUTPUT).
pub fn normalize(outputs: &[Output]) -> Result<Normalized, ()> {
    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    for output in outputs.iter().filter(|output| output.active()) {
        min_x = min_x.min(i64::from(output.x));
        min_y = min_y.min(i64::from(output.y));
    }
    if min_x == i64::MAX {
        return Ok(Normalized {
            origin_x: 0,
            origin_y: 0,
            bbox_width: 0,
            bbox_height: 0,
            rects: vec![None; outputs.len()],
        });
    }
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    let mut rects = vec![None; outputs.len()];
    for (index, output) in outputs.iter().enumerate() {
        if !output.active() {
            continue;
        }
        let nx = i64::from(output.x) - min_x;
        let ny = i64::from(output.y) - min_y;
        if !(0..=32_767).contains(&nx) || !(0..=32_767).contains(&ny) {
            return Err(());
        }
        let x1 = nx + i64::from(output.width);
        let y1 = ny + i64::from(output.height);
        max_x = max_x.max(x1);
        max_y = max_y.max(y1);
        rects[index] = Some((nx as i32, ny as i32, output.width, output.height));
    }
    let width = max_x;
    let height = max_y;
    if !(1..=i64::from(u16::MAX)).contains(&width) || !(1..=i64::from(u16::MAX)).contains(&height) {
        return Err(());
    }
    Ok(Normalized {
        origin_x: min_x as i32,
        origin_y: min_y as i32,
        bbox_width: width as u32,
        bbox_height: height as u32,
        rects,
    })
}

pub(crate) fn validate_ordered_outputs(outputs: &[Output]) -> Result<(), ()> {
    if outputs.len() > OUTPUT_LIMIT {
        return Err(());
    }
    for pair in outputs.windows(2) {
        if pair[0].output_id >= pair[1].output_id {
            return Err(());
        }
    }
    let mut primary = 0;
    for output in outputs {
        validate_output_fields(output)?;
        if output.primary() {
            primary += 1;
        }
    }
    if primary > 1 {
        return Err(());
    }
    Ok(())
}

fn validate_generation_rule(
    previous: &Topology,
    new_generation: u64,
    output: &Output,
) -> Result<(), ()> {
    let old = previous
        .outputs
        .iter()
        .find(|old| old.output_id == output.output_id);
    match old {
        Some(old) if old.connected() == output.connected() => {
            if output.generation != old.generation && output.generation != new_generation {
                return Err(());
            }
        }
        _ => {
            if output.generation != new_generation {
                return Err(());
            }
        }
    }
    Ok(())
}

/// Full validation of a host topology submission (C-X06-ABI, C-X06-OUTPUT).
pub fn validate_topology(
    previous: &Topology,
    new_generation: u64,
    root: [u32; 4],
    outputs: &[Output],
) -> Result<Normalized, ()> {
    validate_ordered_outputs(outputs)?;
    for output in outputs {
        validate_generation_rule(previous, new_generation, output)?;
    }
    let normalized = normalize(outputs)?;
    if root[0] == 0
        || root[0] > u32::from(u16::MAX)
        || root[1] == 0
        || root[1] > u32::from(u16::MAX)
        || root[2] > u32::from(u16::MAX)
        || root[3] > u32::from(u16::MAX)
    {
        return Err(());
    }
    if normalized.has_active() {
        if root[0] != normalized.bbox_width || root[1] != normalized.bbox_height {
            return Err(());
        }
    } else if root
        != [
            previous.root_width,
            previous.root_height,
            previous.root_width_mm,
            previous.root_height_mm,
        ]
    {
        return Err(());
    }
    Ok(normalized)
}

/// Plan the XID allocations and mode set for a candidate topology without
/// mutating state; `None` means the server XID space is exhausted.
fn plan_resources(
    previous: &Topology,
    previous_ids: &BTreeMap<(u32, u64), (u32, u32)>,
    previous_modes: &BTreeMap<(u32, u32, u32), u32>,
    next: &Topology,
    mut next_xid: u32,
) -> Option<(
    BTreeMap<(u32, u64), (u32, u32)>,
    BTreeMap<(u32, u32, u32), u32>,
    u32,
)> {
    let mut alloc = || -> Option<u32> {
        if next_xid == 0 || next_xid > LAST_SERVER_XID {
            return None;
        }
        let xid = next_xid;
        next_xid = xid.checked_add(1)?;
        Some(xid)
    };
    let mut ids = BTreeMap::new();
    for output in &next.outputs {
        let key = (output.output_id, output.generation);
        let pair = match previous_ids.get(&key) {
            Some(pair)
                if previous.outputs.iter().any(|old| {
                    old.output_id == output.output_id && old.generation == output.generation
                }) =>
            {
                *pair
            }
            _ => (alloc()?, alloc()?),
        };
        ids.insert(key, pair);
    }
    let mut modes = BTreeMap::new();
    for output in next.outputs.iter().filter(|output| output.connected()) {
        let triple = output.mode_triple();
        let xid = match previous_modes.get(&triple) {
            Some(xid) => *xid,
            None => alloc()?,
        };
        modes.insert(triple, xid);
    }
    Some((ids, modes, next_xid))
}

struct OutputSnapshot {
    output_xid: u32,
    crtc_xid: u32,
    mode_xid: u32,
    rotation: u16,
    connection: u8,
    crtc_rect: (i32, i32, u32, u32),
    primary: bool,
    scale: Option<(u32, u32)>,
}

fn snapshot_output(
    output: &Output,
    index: usize,
    normalized: &Normalized,
    ids: &BTreeMap<(u32, u64), (u32, u32)>,
    modes: &BTreeMap<(u32, u32, u32), u32>,
) -> OutputSnapshot {
    let (output_xid, crtc_xid) = ids
        .get(&(output.output_id, output.generation))
        .copied()
        .unwrap_or((0, 0));
    let active = output.active();
    let crtc_rect = if active {
        normalized
            .rects
            .get(index)
            .and_then(|rect| *rect)
            .unwrap_or((0, 0, 0, 0))
    } else {
        (0, 0, 0, 0)
    };
    let mode_xid = if active {
        modes.get(&output.mode_triple()).copied().unwrap_or(0)
    } else {
        0
    };
    let rotation = if active {
        output.rotation_bits()
    } else {
        ROTATE_0
    };
    let connection = if output.connected() { 0 } else { 1 };
    let scale = if output.connected() {
        Some((output.scale_num, output.scale_den))
    } else {
        None
    };
    OutputSnapshot {
        output_xid,
        crtc_xid,
        mode_xid,
        rotation,
        connection,
        crtc_rect,
        primary: output.primary(),
        scale,
    }
}

struct CrtcChangeItem {
    crtc: u32,
    mode: u32,
    rotation: u16,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
}

struct OutputChangeItem {
    output: u32,
    crtc: u32,
    mode: u32,
    rotation: u16,
    connection: u8,
}

struct PropertyChangeItem {
    output: u32,
    status: u8,
}

#[derive(Default)]
struct DisplayDiff {
    screen_change: bool,
    crtc_changes: Vec<CrtcChangeItem>,
    output_changes: Vec<OutputChangeItem>,
    property_changes: Vec<PropertyChangeItem>,
}

fn crtc_item(crtc: u32, snapshot: &OutputSnapshot) -> CrtcChangeItem {
    CrtcChangeItem {
        crtc,
        mode: snapshot.mode_xid,
        rotation: snapshot.rotation,
        x: snapshot.crtc_rect.0 as i16,
        y: snapshot.crtc_rect.1 as i16,
        width: snapshot.crtc_rect.2 as u16,
        height: snapshot.crtc_rect.3 as u16,
    }
}

fn output_item(output: u32, snapshot: &OutputSnapshot) -> OutputChangeItem {
    OutputChangeItem {
        output,
        crtc: if snapshot.crtc_rect.2 > 0 {
            snapshot.crtc_xid
        } else {
            0
        },
        mode: snapshot.mode_xid,
        rotation: snapshot.rotation,
        connection: snapshot.connection,
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_diff(
    old: &Topology,
    old_ids: &BTreeMap<(u32, u64), (u32, u32)>,
    old_modes: &BTreeMap<(u32, u32, u32), u32>,
    old_norm: &Normalized,
    new: &Topology,
    new_ids: &BTreeMap<(u32, u64), (u32, u32)>,
    new_modes: &BTreeMap<(u32, u32, u32), u32>,
    new_norm: &Normalized,
) -> DisplayDiff {
    let mut diff = DisplayDiff::default();
    diff.screen_change = old.root_width != new.root_width
        || old.root_height != new.root_height
        || old.root_width_mm != new.root_width_mm
        || old.root_height_mm != new.root_height_mm
        || old_norm.origin_x != new_norm.origin_x
        || old_norm.origin_y != new_norm.origin_y;
    let mut ids: BTreeSet<u32> = BTreeSet::new();
    ids.extend(old.outputs.iter().map(|output| output.output_id));
    ids.extend(new.outputs.iter().map(|output| output.output_id));
    for id in ids {
        let old_index = old.outputs.iter().position(|output| output.output_id == id);
        let new_index = new.outputs.iter().position(|output| output.output_id == id);
        let same_identity = match (old_index, new_index) {
            (Some(old_index), Some(new_index)) => {
                old.outputs[old_index].generation == new.outputs[new_index].generation
            }
            _ => false,
        };
        if same_identity {
            let old_index = old_index.expect("identity");
            let new_index = new_index.expect("identity");
            let old_snapshot = snapshot_output(
                &old.outputs[old_index],
                old_index,
                old_norm,
                old_ids,
                old_modes,
            );
            let new_snapshot = snapshot_output(
                &new.outputs[new_index],
                new_index,
                new_norm,
                new_ids,
                new_modes,
            );
            let crtc_changed = old_snapshot.mode_xid != new_snapshot.mode_xid
                || old_snapshot.rotation != new_snapshot.rotation
                || old_snapshot.crtc_rect != new_snapshot.crtc_rect;
            if crtc_changed {
                diff.crtc_changes
                    .push(crtc_item(new_snapshot.crtc_xid, &new_snapshot));
            }
            let output_changed = old_snapshot.connection != new_snapshot.connection
                || old_snapshot.crtc_xid != new_snapshot.crtc_xid
                || old_snapshot.mode_xid != new_snapshot.mode_xid
                || old_snapshot.rotation != new_snapshot.rotation
                || old_snapshot.primary != new_snapshot.primary
                || (old_snapshot.crtc_rect.2 > 0) != (new_snapshot.crtc_rect.2 > 0);
            if output_changed {
                diff.output_changes
                    .push(output_item(new_snapshot.output_xid, &new_snapshot));
            }
            if old_snapshot.scale != new_snapshot.scale {
                match &new_snapshot.scale {
                    Some(_) => diff.property_changes.push(PropertyChangeItem {
                        output: new_snapshot.output_xid,
                        status: 0,
                    }),
                    None => diff.property_changes.push(PropertyChangeItem {
                        output: old_snapshot.output_xid,
                        status: 1,
                    }),
                }
            }
        } else {
            if let Some(old_index) = old_index {
                let snapshot = snapshot_output(
                    &old.outputs[old_index],
                    old_index,
                    old_norm,
                    old_ids,
                    old_modes,
                );
                diff.crtc_changes.push(CrtcChangeItem {
                    crtc: snapshot.crtc_xid,
                    mode: 0,
                    rotation: ROTATE_0,
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 0,
                });
                diff.output_changes.push(OutputChangeItem {
                    output: snapshot.output_xid,
                    crtc: 0,
                    mode: 0,
                    rotation: ROTATE_0,
                    connection: 1,
                });
                if snapshot.scale.is_some() {
                    diff.property_changes.push(PropertyChangeItem {
                        output: snapshot.output_xid,
                        status: 1,
                    });
                }
            }
            if let Some(new_index) = new_index {
                let snapshot = snapshot_output(
                    &new.outputs[new_index],
                    new_index,
                    new_norm,
                    new_ids,
                    new_modes,
                );
                diff.crtc_changes
                    .push(crtc_item(snapshot.crtc_xid, &snapshot));
                diff.output_changes
                    .push(output_item(snapshot.output_xid, &snapshot));
                if snapshot.scale.is_some() {
                    diff.property_changes.push(PropertyChangeItem {
                        output: snapshot.output_xid,
                        status: 0,
                    });
                }
            }
        }
    }
    diff
}

#[allow(clippy::too_many_arguments)]
fn rr_screen_change_notify(
    order: ByteOrder,
    sequence: u16,
    event_code: u8,
    timestamp: u32,
    root: u32,
    request_window: u32,
    width: u16,
    height: u16,
    mwidth: u16,
    mheight: u16,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = event_code;
    bytes[1] = ROTATE_0 as u8;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(timestamp));
    bytes[8..12].copy_from_slice(&order.put_u32(timestamp));
    bytes[12..16].copy_from_slice(&order.put_u32(root));
    bytes[16..20].copy_from_slice(&order.put_u32(request_window));
    bytes[22..24].copy_from_slice(&order.put_u16(0));
    bytes[24..26].copy_from_slice(&order.put_u16(width));
    bytes[26..28].copy_from_slice(&order.put_u16(height));
    bytes[28..30].copy_from_slice(&order.put_u16(mwidth));
    bytes[30..32].copy_from_slice(&order.put_u16(mheight));
    bytes
}

fn rr_crtc_change(
    order: ByteOrder,
    sequence: u16,
    event_code: u8,
    timestamp: u32,
    window: u32,
    crtc: u32,
    mode: u32,
    rotation: u16,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = event_code;
    bytes[1] = 0;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(timestamp));
    bytes[8..12].copy_from_slice(&order.put_u32(window));
    bytes[12..16].copy_from_slice(&order.put_u32(crtc));
    bytes[16..20].copy_from_slice(&order.put_u32(mode));
    bytes[20..22].copy_from_slice(&order.put_u16(rotation));
    bytes[24..26].copy_from_slice(&order.put_u16(x as u16));
    bytes[26..28].copy_from_slice(&order.put_u16(y as u16));
    bytes[28..30].copy_from_slice(&order.put_u16(width));
    bytes[30..32].copy_from_slice(&order.put_u16(height));
    bytes
}

#[allow(clippy::too_many_arguments)]
fn rr_output_change(
    order: ByteOrder,
    sequence: u16,
    event_code: u8,
    timestamp: u32,
    window: u32,
    output: u32,
    crtc: u32,
    mode: u32,
    rotation: u16,
    connection: u8,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = event_code;
    bytes[1] = 1;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(timestamp));
    bytes[8..12].copy_from_slice(&order.put_u32(timestamp));
    bytes[12..16].copy_from_slice(&order.put_u32(window));
    bytes[16..20].copy_from_slice(&order.put_u32(output));
    bytes[20..24].copy_from_slice(&order.put_u32(crtc));
    bytes[24..28].copy_from_slice(&order.put_u32(mode));
    bytes[28..30].copy_from_slice(&order.put_u16(rotation));
    bytes[30] = connection;
    bytes[31] = 0;
    bytes
}

fn rr_output_property(
    order: ByteOrder,
    sequence: u16,
    event_code: u8,
    timestamp: u32,
    window: u32,
    output: u32,
    atom: u32,
    status: u8,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = event_code;
    bytes[1] = 2;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(window));
    bytes[8..12].copy_from_slice(&order.put_u32(output));
    bytes[12..16].copy_from_slice(&order.put_u32(atom));
    bytes[16..20].copy_from_slice(&order.put_u32(timestamp));
    bytes[20] = status;
    bytes
}

fn active_mapping(
    topology: &Topology,
    normalized: &Normalized,
) -> Vec<(u32, u64, i32, i32, u32, u32, u32, u32, u32, u32, u32)> {
    topology
        .outputs
        .iter()
        .enumerate()
        .filter(|(_, output)| output.active())
        .map(|(index, output)| {
            let rect = normalized
                .rects
                .get(index)
                .and_then(|rect| *rect)
                .unwrap_or((0, 0, 0, 0));
            (
                output.output_id,
                output.generation,
                rect.0,
                rect.1,
                rect.2,
                rect.3,
                output.scale_num,
                output.scale_den,
                output.rotation,
                output.pixel_width,
                output.pixel_height,
            )
        })
        .collect()
}

/// Root pixel storage planned for one committed geometry change.
struct RootBackingPlan {
    pixels: Option<WindowPixels>,
    old_bytes: usize,
    new_bytes: usize,
}

/// How a pending display request is settled on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WireOutcome {
    Accepted,
    Rejected,
    Cancelled,
    Timeout,
}

impl Server {
    pub fn logical_display_enabled(&self) -> bool {
        self.display.enabled
    }

    pub fn is_running(&self) -> bool {
        !self.is_stopped() && !self.is_failed()
    }

    pub fn display_topology_generation(&self) -> u64 {
        self.display.topology.topology_generation
    }

    pub fn display_config_stamp(&self) -> u32 {
        self.display.config_stamp
    }

    pub fn display_outputs(&self) -> &[Output] {
        &self.display.topology.outputs
    }

    /// The clock display deadlines and commit timestamps read.  A test harness can
    /// pin it so boundary assertions do not depend on real-time scheduling.
    pub(crate) fn display_now_ns(&self) -> u64 {
        self.test_clock_ns.unwrap_or_else(monotonic_now_ns)
    }

    /// Test harness hook, not part of the C ABI: pin this instance's monotonic
    /// clock and refresh the readiness timer for the new deadline distance.
    #[doc(hidden)]
    pub fn set_test_monotonic_clock_ns(&mut self, now_ns: u64) {
        self.test_clock_ns = Some(now_ns);
        self.gpu.set_test_clock_ns(now_ns);
        self.gpu.sync_readback_gate();
        self.refresh_poll_timer();
    }

    /// Test harness hook, not part of the C ABI: force root backing allocation
    /// to take the allocator error path on this instance.
    #[doc(hidden)]
    pub fn set_test_root_backing_allocation_failure(&mut self, fail: bool) {
        self.test_fail_root_backing_allocation = fail;
    }

    /// Plan the root backing for a committed root geometry change before any
    /// side effect (C-X06-COMMIT).  `None` means the size is unchanged and the
    /// committed pixels stay in place.
    fn plan_root_backing(&self, width: u32, height: u32) -> Result<RootBackingPlan, ()> {
        let (old_width, old_height) = self
            .windows
            .get(&self.root)
            .map(|root| (u32::from(root.width), u32::from(root.height)))
            .unwrap_or((width, height));
        if (old_width, old_height) == (width, height) {
            return Ok(RootBackingPlan {
                pixels: None,
                old_bytes: 0,
                new_bytes: 0,
            });
        }
        let old_bytes = old_width as usize * old_height as usize * 4;
        let new_bytes = width as usize * height as usize * 4;
        if new_bytes > old_bytes {
            let growth = new_bytes - old_bytes;
            if growth
                > self
                    .host
                    .limits
                    .max_pixmap_bytes
                    .saturating_sub(self.retained_bytes_used)
            {
                return Err(());
            }
        }
        let len = width as usize * height as usize;
        let pixels = if self.test_fail_root_backing_allocation {
            WindowPixels::zeroed_injected_failure(len)
        } else {
            WindowPixels::zeroed(len)
        }
        .map_err(|_| ())?;
        Ok(RootBackingPlan {
            pixels: Some(pixels),
            old_bytes,
            new_bytes,
        })
    }

    /// Reserve the one tag 4 slot before wire delivery or cleanup can consume
    /// it, so a successful commit always has its notification (C-X06-COMMIT).
    fn reserve_topology_changed(&mut self, topology: &Topology) -> bool {
        if !self.v2_slot_available() {
            return false;
        }
        let commit_ns = self.display_now_ns();
        self.push_v2_event_at(
            V2Event::TopologyChanged(TopologyChangedEvent {
                instance_generation: self.wm.instance_generation,
                topology_generation: topology.topology_generation,
                outputs: topology.outputs.clone(),
                root_width: topology.root_width,
                root_height: topology.root_height,
                root_width_mm: topology.root_width_mm,
                root_height_mm: topology.root_height_mm,
            }),
            commit_ns,
        )
    }

    /// Reserve one ordinary queue slot for a display event (C-X06-WRITE /
    /// C-X06-COMMIT): never a lifecycle or policy backlog slot.
    pub(crate) fn v2_slot_available(&self) -> bool {
        self.wm.events.len() < self.host.limits.max_pending_events
            && self.wm.backlog.is_empty()
            && self.wm.policy_backlog.is_empty()
    }

    pub(crate) fn push_v2_event_at(&mut self, event: V2Event, monotonic_ns: u64) -> bool {
        if self.wm.events.len() >= self.host.limits.max_pending_events {
            return false;
        }
        let sequence = self.wm.next_event_sequence;
        self.wm.next_event_sequence = sequence.wrapping_add(1);
        self.wm.events.push_back(crate::wm::QueuedV2Event {
            sequence,
            monotonic_ns,
            event,
        });
        true
    }

    pub(crate) fn has_active_display_output(&self) -> bool {
        !self.display.enabled
            || self
                .display
                .topology
                .outputs
                .iter()
                .any(|output| output.active())
    }

    pub fn display_normalized(&self) -> Normalized {
        normalize(&self.display.topology.outputs).unwrap_or_default()
    }

    pub(crate) fn display_output_index_by_xid(&self, output_xid: u32) -> Option<usize> {
        self.display.topology.outputs.iter().position(|output| {
            self.display
                .output_xid(output)
                .map(|xid| xid == output_xid)
                .unwrap_or(false)
        })
    }

    pub(crate) fn display_output_index_by_crtc(&self, crtc_xid: u32) -> Option<usize> {
        self.display.topology.outputs.iter().position(|output| {
            self.display
                .crtc_xid(output)
                .map(|xid| xid == crtc_xid)
                .unwrap_or(false)
        })
    }

    pub(crate) fn display_mode_for_xid(&self, mode_xid: u32) -> Option<(u32, u32, u32)> {
        self.display
            .mode_ids
            .iter()
            .find(|(_, xid)| **xid == mode_xid)
            .map(|(triple, _)| *triple)
    }

    pub(crate) fn display_output_name(output_id: u32) -> Vec<u8> {
        format!("X11-{output_id}").into_bytes()
    }

    pub(crate) fn display_mode_name(triple: (u32, u32, u32)) -> Vec<u8> {
        format!("{}x{}@{}mHz", triple.0, triple.1, triple.2).into_bytes()
    }

    /// Next committed configuration stamp: at least one tick past the
    /// previous one and never behind the X server clock (C-X06-QUERY).
    fn next_display_stamp(&self) -> u32 {
        let previous = self.display.config_stamp;
        let mut next = previous.wrapping_add(1);
        if next == 0 {
            next = 1;
        }
        if (self.now.wrapping_sub(next) as i32) > 0 {
            if self.now == 0 {
                1
            } else {
                self.now
            }
        } else {
            next
        }
    }

    pub(crate) fn display_settle_expired(&mut self) -> bool {
        let Some(pending) = self.display.pending.as_ref() else {
            return false;
        };
        if self.display_now_ns() < pending.deadline_ns {
            return false;
        }
        let pending = self.display.pending.take().expect("pending request");
        let stamp = self.display.config_stamp;
        self.send_display_wire_result(
            pending.client,
            pending.request_kind,
            pending.sequence,
            WireOutcome::Timeout,
            stamp,
        );
        self.resume_display_client(pending.client);
        true
    }

    pub(crate) fn display_next_delay(&self) -> Option<Duration> {
        let pending = self.display.pending.as_ref()?;
        Some(Duration::from_nanos(
            pending.deadline_ns.saturating_sub(self.display_now_ns()),
        ))
    }

    /// Disconnect cleanup: an initiating connection drops its pending display
    /// decision without a wire result; the queued tag 3 stays untouched.
    pub(crate) fn cancel_display_for_client(&mut self, client: ClientId) {
        if let Some(pending) = self.display.pending.as_ref() {
            if pending.client == client {
                self.display.pending = None;
            }
        }
    }

    /// Admission of one legal RandR write request (C-X06-WRITE).
    pub(crate) fn admit_display_request(
        &mut self,
        client: ClientId,
        sequence: u16,
        request_kind: u32,
        outputs: Vec<Output>,
        root: [u32; 4],
    ) -> DisplayAdmission {
        if self.display.pending.is_some() {
            return DisplayAdmission::Busy;
        }
        if !self.v2_slot_available() {
            return DisplayAdmission::Alloc;
        }
        let Some(request_id) = self.display.last_request_id.checked_add(1) else {
            return DisplayAdmission::Alloc;
        };
        let admission_ns = self.display_now_ns();
        let deadline_ns = admission_ns.saturating_add(DEADLINE_NS);
        let expected = self.display.topology.topology_generation;
        let event = DisplayConfigRequestEvent {
            instance_generation: self.wm.instance_generation,
            request_id,
            sequence: self.current_request_sequence,
            request_kind,
            expected_topology_generation: expected,
            deadline_monotonic_ns: deadline_ns,
            outputs: outputs.clone(),
            root_width: root[0],
            root_height: root[1],
            root_width_mm: root[2],
            root_height_mm: root[3],
        };
        if !self.push_v2_event_at(V2Event::DisplayConfigRequest(event), admission_ns) {
            return DisplayAdmission::Alloc;
        }
        self.display.last_request_id = request_id;
        self.display.pending = Some(PendingDisplayRequest {
            request_id,
            client,
            sequence,
            request_kind,
            expected_topology_generation: expected,
            deadline_ns,
            outputs,
            root_width: root[0],
            root_height: root[1],
            root_width_mm: root[2],
            root_height_mm: root[3],
            delivered: false,
        });
        if let Some(entry) = self.clients.get_mut(&client) {
            entry.paused = true;
            entry.display_pause = true;
        }
        self.sync_output_interest();
        DisplayAdmission::Admitted
    }

    pub(crate) fn resume_display_client(&mut self, client: ClientId) {
        let mut resumed = false;
        if let Some(entry) = self.clients.get_mut(&client) {
            if entry.display_pause {
                entry.display_pause = false;
                entry.paused = false;
                entry.resumed_priority = true;
                resumed = true;
            }
        }
        if resumed {
            self.sync_output_interest();
            if self.has_runnable_work() {
                if let Some(poll) = self.poll.as_mut() {
                    let _ = poll.arm();
                }
            }
        }
    }

    pub(crate) fn record_display_decision(&mut self, request_id: u64) {
        if self.display.recent_set.insert(request_id) {
            self.display.recent_ended.push_back(request_id);
        }
        while self.display.recent_ended.len() > RECENT_DISPLAY_DECISIONS {
            if let Some(old) = self.display.recent_ended.pop_front() {
                self.display.recent_set.remove(&old);
            }
        }
    }

    fn send_display_wire_result(
        &mut self,
        client: ClientId,
        kind: u32,
        sequence: u16,
        outcome: WireOutcome,
        stamp: u32,
    ) {
        let Some(order) = self.clients.get(&client).and_then(|entry| entry.order) else {
            return;
        };
        let Some(major) = self
            .registry
            .find_name(b"RANDR")
            .map(|extension| extension.major_opcode)
        else {
            return;
        };
        match kind {
            REQUEST_KIND_SET_CRTC_CONFIG => {
                let status = if outcome == WireOutcome::Accepted {
                    0
                } else {
                    3
                };
                if let Ok(bytes) = encode_set_crtc_config_reply(
                    order,
                    sequence,
                    &SetCrtcConfigReply {
                        status,
                        timestamp: stamp,
                    },
                ) {
                    self.queue(client, bytes);
                }
            }
            REQUEST_KIND_SET_SCREEN_SIZE | REQUEST_KIND_SET_OUTPUT_PRIMARY => {
                let minor = if kind == REQUEST_KIND_SET_SCREEN_SIZE {
                    7
                } else {
                    30
                };
                match outcome {
                    WireOutcome::Accepted => {}
                    WireOutcome::Rejected | WireOutcome::Cancelled => {
                        self.send_error(client, ERROR_ACCESS, sequence, 0, major, minor)
                    }
                    WireOutcome::Timeout => {
                        self.send_error(client, ERROR_IMPLEMENTATION, sequence, 0, major, minor)
                    }
                }
            }
            _ => {}
        }
    }

    /// Settle a pending decision before a successful host submission: an
    /// expired request settles as a timeout, otherwise as a policy cancel.
    fn settle_pending_for_commit(&mut self) {
        let Some(pending) = self.display.pending.take() else {
            return;
        };
        let stamp = self.display.config_stamp;
        let outcome = if self.display_now_ns() >= pending.deadline_ns {
            WireOutcome::Timeout
        } else {
            WireOutcome::Cancelled
        };
        self.send_display_wire_result(
            pending.client,
            pending.request_kind,
            pending.sequence,
            outcome,
            stamp,
        );
        self.resume_display_client(pending.client);
    }

    /// Compare the requested generation with the committed one without reading
    /// the submitted layout (C-X06-ABI).
    pub fn submit_topology_expected(&self, expected: u64) -> u32 {
        if !self.display.enabled {
            return V2_INVALID;
        }
        if self.display.topology.topology_generation == expected {
            V2_OK
        } else {
            V2_STALE
        }
    }

    /// Validate, reserve and commit a full topology replacement (C-X06-ABI,
    /// C-X06-COMMIT).  The ABI adapter has already compared `expected`.
    pub fn submit_topology_v2(
        &mut self,
        new_generation: u64,
        root: [u32; 4],
        outputs: Vec<Output>,
    ) -> u32 {
        if !self.display.enabled {
            return V2_INVALID;
        }
        let current = self.display.topology.topology_generation;
        let Some(next_generation) = current.checked_add(1) else {
            return V2_LIMIT;
        };
        if new_generation != next_generation {
            return V2_INVALID;
        }
        let previous = self.display.topology.clone();
        if validate_topology(&previous, new_generation, root, &outputs).is_err() {
            return V2_INVALID;
        }
        let next_topology = Topology {
            topology_generation: new_generation,
            root_width: root[0],
            root_height: root[1],
            root_width_mm: root[2],
            root_height_mm: root[3],
            outputs,
        };
        let Some((ids, modes, next_xid)) = plan_resources(
            &previous,
            &self.display.identity_ids,
            &self.display.mode_ids,
            &next_topology,
            self.display.next_server_xid,
        ) else {
            return V2_LIMIT;
        };
        let Ok(root_backing) = self.plan_root_backing(root[0], root[1]) else {
            return V2_LIMIT;
        };
        if !self.reserve_topology_changed(&next_topology) {
            return V2_LIMIT;
        }
        self.settle_pending_for_commit();
        let stamp = self.next_display_stamp();
        self.commit_display(
            next_topology,
            ids,
            modes,
            next_xid,
            stamp,
            root_backing,
            None,
        );
        V2_OK
    }

    /// First classification rows of the `xsv_resolve_display_config_v2`
    /// decision table (C-X06-WRITE), before the output array is read.
    pub fn display_resolve_classify(&self, request_id: u64, expected: u64) -> u32 {
        if !self.display.enabled {
            return V2_INVALID;
        }
        if request_id == 0 || request_id > self.display.last_request_id {
            return V2_NOT_FOUND;
        }
        if self.display.recent_set.contains(&request_id) {
            return V2_NOT_FOUND;
        }
        let Some(pending) = self.display.pending.as_ref() else {
            return V2_STALE;
        };
        if pending.request_id != request_id {
            return V2_STALE;
        }
        if self.display_now_ns() >= pending.deadline_ns {
            return V2_STALE;
        }
        if expected != pending.expected_topology_generation
            || pending.expected_topology_generation != self.display.topology.topology_generation
        {
            return V2_STALE;
        }
        if !pending.delivered {
            return V2_INVALID;
        }
        V2_OK
    }

    /// Apply one host display decision after the ABI adapter validated the
    /// record shape (C-X06-WRITE).
    pub fn resolve_display_config_v2(
        &mut self,
        decision: u32,
        request_id: u64,
        expected: u64,
        new_generation: u64,
        outputs: Vec<Output>,
    ) -> u32 {
        let stage = self.display_resolve_classify(request_id, expected);
        if stage != V2_OK {
            return stage;
        }
        let Some(pending) = self.display.pending.as_ref() else {
            return V2_STALE;
        };
        if decision > 1 {
            return V2_INVALID;
        }
        if decision == 0 {
            if new_generation != 0 || !outputs.is_empty() {
                return V2_INVALID;
            }
            let pending = self.display.pending.take().expect("pending request");
            self.record_display_decision(pending.request_id);
            let stamp = self.display.config_stamp;
            self.send_display_wire_result(
                pending.client,
                pending.request_kind,
                pending.sequence,
                WireOutcome::Rejected,
                stamp,
            );
            self.resume_display_client(pending.client);
            return V2_OK;
        }
        let pending = pending.clone();
        let Some(accepted_generation) = pending.expected_topology_generation.checked_add(1) else {
            return V2_LIMIT;
        };
        if new_generation != accepted_generation {
            return V2_INVALID;
        }
        if outputs.len() != pending.outputs.len() {
            return V2_INVALID;
        }
        if outputs
            .iter()
            .zip(pending.outputs.iter())
            .any(|(given, candidate)| given != candidate)
        {
            return V2_INVALID;
        }
        let previous = self.display.topology.clone();
        let next_topology = Topology {
            topology_generation: accepted_generation,
            root_width: pending.root_width,
            root_height: pending.root_height,
            root_width_mm: pending.root_width_mm,
            root_height_mm: pending.root_height_mm,
            outputs: pending.outputs.clone(),
        };
        let Some((ids, modes, next_xid)) = plan_resources(
            &previous,
            &self.display.identity_ids,
            &self.display.mode_ids,
            &next_topology,
            self.display.next_server_xid,
        ) else {
            return V2_LIMIT;
        };
        let Ok(root_backing) =
            self.plan_root_backing(next_topology.root_width, next_topology.root_height)
        else {
            return V2_LIMIT;
        };
        if !self.reserve_topology_changed(&next_topology) {
            return V2_LIMIT;
        }
        let pending = self.display.pending.take().expect("pending request");
        self.record_display_decision(pending.request_id);
        let stamp = self.next_display_stamp();
        self.send_display_wire_result(
            pending.client,
            pending.request_kind,
            pending.sequence,
            WireOutcome::Accepted,
            stamp,
        );
        self.resume_display_client(pending.client);
        self.commit_display(
            next_topology,
            ids,
            modes,
            next_xid,
            stamp,
            root_backing,
            Some((pending.client, pending.sequence)),
        );
        V2_OK
    }

    fn commit_display(
        &mut self,
        next_topology: Topology,
        ids: BTreeMap<(u32, u64), (u32, u32)>,
        modes: BTreeMap<(u32, u32, u32), u32>,
        next_xid: u32,
        stamp: u32,
        root_backing: RootBackingPlan,
        origin: Option<(ClientId, u16)>,
    ) {
        let previous = self.display.topology.clone();
        let previous_ids = self.display.identity_ids.clone();
        let previous_modes = self.display.mode_ids.clone();
        let previous_norm = normalize(&previous.outputs).unwrap_or_default();
        let next_norm = normalize(&next_topology.outputs).unwrap_or_default();
        let diff = compute_diff(
            &previous,
            &previous_ids,
            &previous_modes,
            &previous_norm,
            &next_topology,
            &ids,
            &modes,
            &next_norm,
        );
        let root_geometry_changed = previous.root_width != next_topology.root_width
            || previous.root_height != next_topology.root_height;
        self.display.topology = next_topology.clone();
        self.display.identity_ids = ids;
        self.display.mode_ids = modes;
        self.display.next_server_xid = next_xid;
        self.display.config_stamp = stamp;
        if (stamp.wrapping_sub(self.now) as i32) > 0 {
            self.now = stamp;
        }
        self.root_width = next_topology.root_width as u16;
        self.root_height = next_topology.root_height as u16;
        self.root_width_mm = next_topology.root_width_mm as u16;
        self.root_height_mm = next_topology.root_height_mm as u16;
        if let Some(pixels) = root_backing.pixels {
            self.retained_bytes_used = self
                .retained_bytes_used
                .saturating_sub(root_backing.old_bytes)
                .saturating_add(root_backing.new_bytes);
            if let Some(root) = self.windows.get_mut(&self.root) {
                root.pixels = pixels;
            }
        }
        if let Some(root) = self.windows.get_mut(&self.root) {
            root.width = next_topology.root_width as u16;
            root.height = next_topology.root_height as u16;
        }
        let old_active = previous.outputs.iter().any(|output| output.active());
        let new_active = next_topology.outputs.iter().any(|output| output.active());
        let mapping_changed =
            active_mapping(&previous, &previous_norm) != active_mapping(&next_topology, &next_norm);
        self.display_input_topology_changed(
            mapping_changed,
            old_active && !new_active,
            !old_active && new_active,
        );
        self.send_display_notifications(&diff, stamp);
        if root_geometry_changed {
            self.send_root_configure_notify(origin);
        }
    }

    /// Core `StructureNotify` on the root follows a committed root resize
    /// (C-X06-COMMIT / C-12).  Root position and border never change.
    fn send_root_configure_notify(&mut self, current: Option<(ClientId, u16)>) {
        let root = self.root;
        let Some(window) = self.windows.get(&root) else {
            return;
        };
        let width = window.width;
        let height = window.height;
        let mut targets: Vec<ClientId> = window
            .selections
            .iter()
            .filter(|(_, mask)| *mask & STRUCTURE_NOTIFY != 0)
            .map(|(client, _)| *client)
            .collect();
        targets.sort_unstable();
        targets.dedup();
        for target in targets {
            self.send_event(target, current, |order, sequence| {
                configure_notify(order, sequence, root, root, (0, 0, width, height, 0), 0)
            });
        }
    }

    fn send_display_notifications(&mut self, diff: &DisplayDiff, stamp: u32) {
        let Some(event_base) = self
            .registry
            .find_name(b"RANDR")
            .and_then(|extension| extension.event_base)
        else {
            return;
        };
        let mut subscriptions: Vec<(ClientId, Vec<(u32, u16)>)> = Vec::new();
        for (client_id, client) in &self.clients {
            if client.state != crate::server::ClientState::Active {
                continue;
            }
            let mut windows: Vec<(u32, u16)> = client
                .randr
                .selections
                .iter()
                .filter(|(window, _)| self.windows.contains_key(window))
                .map(|(window, mask)| (*window, *mask))
                .collect();
            if windows.is_empty() {
                continue;
            }
            windows.sort_by_key(|(window, _)| *window);
            subscriptions.push((*client_id, windows));
        }
        if subscriptions.is_empty() {
            return;
        }
        let root = self.root;
        let width = self.root_width;
        let height = self.root_height;
        let mwidth = self.root_width_mm;
        let mheight = self.root_height_mm;
        if diff.screen_change {
            for (client_id, windows) in &subscriptions {
                for (window, mask) in windows {
                    if mask & 0x1 == 0 {
                        continue;
                    }
                    self.send_event(*client_id, None, |order, sequence| {
                        rr_screen_change_notify(
                            order, sequence, event_base, stamp, root, *window, width, height,
                            mwidth, mheight,
                        )
                    });
                }
            }
        }
        for change in &diff.crtc_changes {
            for (client_id, windows) in &subscriptions {
                for (window, mask) in windows {
                    if mask & 0x2 == 0 {
                        continue;
                    }
                    self.send_event(*client_id, None, |order, sequence| {
                        rr_crtc_change(
                            order,
                            sequence,
                            event_base + 1,
                            stamp,
                            *window,
                            change.crtc,
                            change.mode,
                            change.rotation,
                            change.x,
                            change.y,
                            change.width,
                            change.height,
                        )
                    });
                }
            }
        }
        for change in &diff.output_changes {
            for (client_id, windows) in &subscriptions {
                for (window, mask) in windows {
                    if mask & 0x4 == 0 {
                        continue;
                    }
                    self.send_event(*client_id, None, |order, sequence| {
                        rr_output_change(
                            order,
                            sequence,
                            event_base + 1,
                            stamp,
                            *window,
                            change.output,
                            change.crtc,
                            change.mode,
                            change.rotation,
                            change.connection,
                        )
                    });
                }
            }
        }
        if diff.property_changes.is_empty() {
            return;
        }
        let Ok(atom) = self.atoms.intern(b"XSV_SCALE", false) else {
            return;
        };
        for change in &diff.property_changes {
            for (client_id, windows) in &subscriptions {
                for (window, mask) in windows {
                    if mask & 0x8 == 0 {
                        continue;
                    }
                    self.send_event(*client_id, None, |order, sequence| {
                        rr_output_property(
                            order,
                            sequence,
                            event_base + 1,
                            stamp,
                            *window,
                            change.output,
                            atom,
                            change.status,
                        )
                    });
                }
            }
        }
    }
}

/// Result of admitting one client display write request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DisplayAdmission {
    Admitted,
    /// Another display decision is still pending: answer as a policy reject.
    Busy,
    /// No queue slot or request identity: answer `BadAlloc`.
    Alloc,
}

/// Re-exported status code for generated tests that drive the core directly.
pub const DISPLAY_OK: u32 = V2_OK;
pub const DISPLAY_INVALID: u32 = V2_INVALID;
pub const DISPLAY_LIMIT: u32 = V2_LIMIT;
pub const DISPLAY_STALE: u32 = V2_STALE;
pub const DISPLAY_NOT_FOUND: u32 = V2_NOT_FOUND;
