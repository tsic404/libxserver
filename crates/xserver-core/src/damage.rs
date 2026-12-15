//! DAMAGE 1.1 monitors, report levels, and DamageNotify delivery (C-77–C-83).
//!
//! A monitor belongs to one connection and watches one drawable.  Damage comes
//! from committed pixel writes and from `Add`, never from host frames or
//! visibility changes.  Each level keeps the accumulation its contract needs
//! and reports in drawable-local coordinates.

use xserver_wire::generated::core::{
    ERROR_ALLOC, ERROR_DRAWABLE, ERROR_IDCHOICE, ERROR_MATCH, ERROR_REQUEST, ERROR_VALUE,
};
use xserver_wire::generated::extension::{
    decode_add_request, decode_create_request, decode_damage_query_version_request,
    decode_destroy_request, decode_subtract_request, encode_damage_query_version_reply,
    DamageQueryVersionReply,
};
use xserver_wire::ByteOrder;

use crate::region::{Region, RegionRect};
use crate::server::{ClientId, Server};

pub(crate) const LEVEL_RAW_RECTANGLES: u8 = 0;
pub(crate) const LEVEL_DELTA_RECTANGLES: u8 = 1;
pub(crate) const LEVEL_BOUNDING_BOX: u8 = 2;
pub(crate) const LEVEL_NON_EMPTY: u8 = 3;

/// More-rectangles bit in the event's level byte (C-80).
const MORE_BIT: u8 = 0x80;

pub(crate) struct DamageMonitor {
    pub(crate) owner: ClientId,
    pub(crate) drawable: u32,
    pub(crate) level: u8,
    /// Accumulated coverage for every level except RawRectangles (C-80).
    pub(crate) accumulated: Region,
    /// Extents already reported to a `BoundingBox` monitor (C-80).
    pub(crate) reported_extents: Option<RegionRect>,
}

/// One report in the monitor's contracted form.
enum Report {
    Rectangles(Region),
    Bounding(RegionRect),
    WholeDrawable,
}

impl Server {
    fn damage_error_code(&self) -> u8 {
        self.registry
            .find_name(b"DAMAGE")
            .and_then(|extension| extension.error_base)
            .unwrap_or(128)
    }

    fn bad_damage(&mut self, id: ClientId, sequence: u16, bad: u32, opcode: u8, minor: u16) {
        let code = self.damage_error_code();
        self.send_error(id, code, sequence, bad, opcode, minor);
    }

    fn damage_negotiated(&self, id: ClientId) -> bool {
        self.clients
            .get(&id)
            .and_then(|client| client.damage_version)
            .map(|(major, _)| major >= 1)
            .unwrap_or(false)
    }

    fn damage_add_ready(&self, id: ClientId) -> bool {
        self.clients
            .get(&id)
            .and_then(|client| client.damage_version)
            .map(|(major, minor)| major > 1 || (major == 1 && minor >= 1))
            .unwrap_or(false)
    }

    /// Drawable-local interior bounds; `InputOnly` windows have no pixels.
    pub(crate) fn damage_bounds(&self, drawable: u32) -> Option<Region> {
        if let Some(window) = self.windows.get(&drawable) {
            if window.input_only {
                return None;
            }
            return Some(Region::from_rect(RegionRect::new(
                0,
                0,
                window.width as u32,
                window.height as u32,
            )));
        }
        self.pixmaps.get(&drawable).map(|pixmap| {
            Region::from_rect(RegionRect::new(
                0,
                0,
                pixmap.width as u32,
                pixmap.height as u32,
            ))
        })
    }

    /// Interior origin relative to the screen for windows, `(0, 0)` for
    /// pixmaps (C-82).
    fn damage_geometry(&self, drawable: u32) -> (i16, i16, u16, u16) {
        if let Some(window) = self.windows.get(&drawable) {
            let (x, y) = self.window_root_origin(drawable).unwrap_or((0, 0));
            return (x as i16, y as i16, window.width, window.height);
        }
        self.pixmaps
            .get(&drawable)
            .map(|pixmap| (0, 0, pixmap.width, pixmap.height))
            .unwrap_or((0, 0, 0, 0))
    }

    pub(crate) fn handle_damage(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        match minor {
            0 => self.damage_query_version(id, order, sequence, opcode, minor, frame),
            1 | 2 | 3 | 4 => {
                if !self.damage_negotiated(id) {
                    // Negotiation must precede every other request (C-77).
                    self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, minor);
                    return;
                }
                match minor {
                    1 => self.damage_create(id, order, sequence, opcode, frame),
                    2 => self.damage_destroy(id, order, sequence, opcode, frame),
                    3 => self.damage_subtract(id, order, sequence, opcode, frame),
                    _ => {
                        if !self.damage_add_ready(id) {
                            self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, minor);
                            return;
                        }
                        self.damage_add(id, order, sequence, opcode, frame)
                    }
                }
            }
            _ => self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, minor),
        }
    }

    fn damage_query_version(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let request = match decode_damage_query_version_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error);
                return;
            }
        };
        // Cap the pair at 1.1 in major/minor order (C-77).
        let (major, version_minor) = if request.client_major_version < 1 {
            (
                request.client_major_version,
                request.client_minor_version.min(u16::MAX as u32),
            )
        } else if request.client_major_version == 1 {
            (1, request.client_minor_version.min(1))
        } else {
            (1, 1)
        };
        if let Some(client) = self.clients.get_mut(&id) {
            client.damage_version = Some((major as u16, version_minor as u16));
        }
        let reply = DamageQueryVersionReply {
            major_version: major,
            minor_version: version_minor,
        };
        match encode_damage_query_version_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, minor, error),
        }
    }

    fn damage_create(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_create_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 1, error);
                return;
            }
        };
        let claimed = self
            .clients
            .get(&id)
            .map(|client| {
                request.damage != 0
                    && (request.damage & !client.mask) == client.base
                    && !self.resource_used(request.damage)
            })
            .unwrap_or(false);
        if !claimed {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.damage, opcode, 1);
            return;
        }
        let input_only = self
            .windows
            .get(&request.drawable)
            .map(|window| window.input_only);
        if input_only.is_none() && !self.pixmaps.contains_key(&request.drawable) {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, opcode, 1);
            return;
        }
        if input_only == Some(true) {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, opcode, 1);
            return;
        }
        if request.level > LEVEL_NON_EMPTY {
            self.send_error(id, ERROR_VALUE, sequence, request.level as u32, opcode, 1);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 1);
            return;
        }
        self.damage_monitors.insert(
            request.damage,
            DamageMonitor {
                owner: id,
                drawable: request.drawable,
                level: request.level,
                accumulated: Region::empty(),
                reported_extents: None,
            },
        );
        self.consume_grant(id, request.damage);
        // A viewable window starts with its visible interior as damage (C-79).
        if self
            .windows
            .get(&request.drawable)
            .map(|window| !window.input_only)
            .unwrap_or(false)
            && self.window_viewable(request.drawable)
        {
            let interior = Region::from_rect(RegionRect::new(
                0,
                0,
                self.windows
                    .get(&request.drawable)
                    .map(|window| window.width as u32)
                    .unwrap_or(0),
                self.windows
                    .get(&request.drawable)
                    .map(|window| window.height as u32)
                    .unwrap_or(0),
            ));
            let visible = interior.intersect(&self.effective_clip_region(request.drawable));
            self.record_damage(request.damage, &visible, Some((id, sequence)));
        }
    }

    fn damage_destroy(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_destroy_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 2, error);
                return;
            }
        };
        if self
            .damage_monitors
            .get(&request.damage)
            .map(|monitor| monitor.owner != id)
            .unwrap_or(true)
        {
            self.bad_damage(id, sequence, request.damage, opcode, 2);
            return;
        }
        self.damage_monitors.remove(&request.damage);
    }

    fn damage_subtract(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_subtract_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 3, error);
                return;
            }
        };
        let (owner, level) = match self.damage_monitors.get(&request.damage) {
            Some(monitor) => (monitor.owner, monitor.level),
            None => {
                self.bad_damage(id, sequence, request.damage, opcode, 3);
                return;
            }
        };
        if owner != id {
            self.bad_damage(id, sequence, request.damage, opcode, 3);
            return;
        }
        if request.repair != 0 && !self.region_owned(id, request.repair) {
            self.bad_region(id, sequence, request.repair, opcode, 3);
            return;
        }
        if request.parts != 0 && !self.region_owned(id, request.parts) {
            self.bad_region(id, sequence, request.parts, opcode, 3);
            return;
        }
        if level == LEVEL_RAW_RECTANGLES {
            // RawRectangles keeps no accumulation; operands are still
            // validated, but neither `parts` nor an event changes (C-81).
            return;
        }
        // Read `repair` before replacing any aliasing `parts` (C-81).
        let repair = if request.repair == 0 {
            None
        } else {
            self.region_value(request.repair)
        };
        let Some(monitor) = self.damage_monitors.get(&request.damage) else {
            return;
        };
        let removed = match &repair {
            Some(repair) => monitor.accumulated.intersect(repair),
            None => monitor.accumulated.clone(),
        };
        let remainder = monitor.accumulated.subtract(&removed);
        if let Some(monitor) = self.damage_monitors.get_mut(&request.damage) {
            monitor.accumulated = remainder.clone();
            monitor.reported_extents = None;
        }
        if request.parts != 0 {
            if let Some(resource) = self.regions.get_mut(&request.parts) {
                resource.region = removed;
            }
        }
        if remainder.is_empty() {
            return;
        }
        let report = match level {
            LEVEL_DELTA_RECTANGLES => Report::Rectangles(remainder),
            LEVEL_BOUNDING_BOX => {
                let extents = remainder.extents().unwrap_or(RegionRect::new(0, 0, 0, 0));
                if let Some(monitor) = self.damage_monitors.get_mut(&request.damage) {
                    monitor.reported_extents = Some(extents);
                }
                Report::Bounding(extents)
            }
            _ => Report::WholeDrawable,
        };
        self.send_damage_report(request.damage, report, Some((id, sequence)));
    }

    fn damage_add(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_add_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 4, error);
                return;
            }
        };
        let input_only = self
            .windows
            .get(&request.drawable)
            .map(|window| window.input_only);
        if input_only.is_none() && !self.pixmaps.contains_key(&request.drawable) {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, opcode, 4);
            return;
        }
        if input_only == Some(true) {
            self.send_error(id, ERROR_MATCH, sequence, request.drawable, opcode, 4);
            return;
        }
        if request.region == 0 || !self.region_owned(id, request.region) {
            self.bad_region(id, sequence, request.region, opcode, 4);
            return;
        }
        let Some(bounds) = self.damage_bounds(request.drawable) else {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, opcode, 4);
            return;
        };
        let region = self
            .region_value(request.region)
            .unwrap_or_default()
            .intersect(&bounds);
        self.damage_drawable(request.drawable, &region, Some((id, sequence)));
    }

    /// Record one committed damage source against every monitor of a drawable.
    pub(crate) fn damage_drawable(
        &mut self,
        drawable: u32,
        region: &Region,
        current: Option<(ClientId, u16)>,
    ) {
        if region.is_empty() {
            return;
        }
        let monitors: Vec<u32> = self
            .damage_monitors
            .iter()
            .filter(|(_, monitor)| monitor.drawable == drawable)
            .map(|(id, _)| *id)
            .collect();
        for id in monitors {
            self.record_damage(id, &region, current);
        }
    }

    fn record_damage(
        &mut self,
        monitor_id: u32,
        region: &Region,
        current: Option<(ClientId, u16)>,
    ) {
        // No coverage means no report at any level, including the initial
        // visible area of a mapped window whose effective clip is empty
        // (C-79, C-80).
        if region.is_empty() {
            return;
        }
        let Some(monitor) = self.damage_monitors.get_mut(&monitor_id) else {
            return;
        };
        let level = monitor.level;
        let report = match level {
            LEVEL_RAW_RECTANGLES => Report::Rectangles(region.clone()),
            LEVEL_DELTA_RECTANGLES => {
                let fresh = region.subtract(&monitor.accumulated);
                monitor.accumulated = monitor.accumulated.union(region);
                if fresh.is_empty() {
                    return;
                }
                Report::Rectangles(fresh)
            }
            LEVEL_BOUNDING_BOX => {
                monitor.accumulated = monitor.accumulated.union(region);
                let extents = monitor
                    .accumulated
                    .extents()
                    .unwrap_or(RegionRect::new(0, 0, 0, 0));
                if monitor.reported_extents == Some(extents) {
                    return;
                }
                monitor.reported_extents = Some(extents);
                Report::Bounding(extents)
            }
            _ => {
                let was_empty = monitor.accumulated.is_empty();
                monitor.accumulated = monitor.accumulated.union(region);
                if !was_empty {
                    return;
                }
                Report::WholeDrawable
            }
        };
        self.send_damage_report(monitor_id, report, current);
    }

    fn send_damage_report(
        &mut self,
        monitor_id: u32,
        report: Report,
        current: Option<(ClientId, u16)>,
    ) {
        let Some(monitor) = self.damage_monitors.get(&monitor_id) else {
            return;
        };
        let owner = monitor.owner;
        let drawable = monitor.drawable;
        let level = monitor.level;
        let Some(event_base) = self
            .registry
            .find_name(b"DAMAGE")
            .and_then(|extension| extension.event_base)
        else {
            return;
        };
        let timestamp = self.host.seat.time_ms;
        let geometry = self.damage_geometry(drawable);
        let mut areas = Vec::new();
        match report {
            Report::Rectangles(region) => {
                areas.extend(region.rects().iter().copied());
            }
            Report::Bounding(extents) => areas.push(extents),
            Report::WholeDrawable => {
                areas.push(RegionRect::new(0, 0, geometry.2 as u32, geometry.3 as u32))
            }
        }
        let areas = wire_damage_areas(areas);
        if areas.is_empty() {
            return;
        }
        let last = areas.len().saturating_sub(1);
        for (index, area) in areas.iter().enumerate() {
            let more = index != last;
            self.send_event(owner, current, |order, sequence| {
                damage_notify(
                    order, sequence, event_base, level, more, drawable, monitor_id, timestamp,
                    *area, geometry,
                )
            });
        }
    }

    /// End monitors whose drawable no longer exists (C-78).
    pub(crate) fn drop_damage_monitors(&mut self, drawable: u32) {
        self.damage_monitors
            .retain(|_, monitor| monitor.drawable != drawable);
    }

    /// End the monitors a closing connection owned (C-78).
    pub(crate) fn drop_client_damage(&mut self, id: ClientId) {
        self.damage_monitors
            .retain(|_, monitor| monitor.owner != id);
    }
}

/// Map a logical DAMAGE report to the wire form (ADR-011 A).  Every exact
/// rectangle is kept when all origins and extents fit.  Otherwise one
/// enclosing rectangle carries the tight bounds, moving only a minimum axis
/// coordinate greater than 32767 back to 32767 and keeping both far edges; it
/// may include pixels outside the effective draw clip and always clears `more`.
fn wire_damage_areas(areas: Vec<RegionRect>) -> Vec<RegionRect> {
    if areas.is_empty() {
        return Vec::new();
    }
    let exact = areas.iter().all(|area| {
        i16::try_from(area.x).is_ok()
            && i16::try_from(area.y).is_ok()
            && area.width <= u32::from(u16::MAX)
            && area.height <= u32::from(u16::MAX)
    });
    if exact {
        return areas;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for area in &areas {
        x0 = x0.min(area.x);
        y0 = y0.min(area.y);
        x1 = x1.max(area.x.saturating_add(area.width as i32));
        y1 = y1.max(area.y.saturating_add(area.height as i32));
    }
    let x0 = x0.min(i32::from(i16::MAX));
    let y0 = y0.min(i32::from(i16::MAX));
    let width = (x1 - x0).clamp(0, i32::from(u16::MAX)) as u32;
    let height = (y1 - y0).clamp(0, i32::from(u16::MAX)) as u32;
    vec![RegionRect::new(x0, y0, width, height)]
}

#[allow(clippy::too_many_arguments)]
fn damage_notify(
    order: ByteOrder,
    sequence: u16,
    event_base: u8,
    level: u8,
    more: bool,
    drawable: u32,
    damage: u32,
    timestamp: u32,
    area: RegionRect,
    geometry: (i16, i16, u16, u16),
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = event_base;
    bytes[1] = level | if more { MORE_BIT } else { 0 };
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(drawable));
    bytes[8..12].copy_from_slice(&order.put_u32(damage));
    bytes[12..16].copy_from_slice(&order.put_u32(timestamp));
    bytes[16..18].copy_from_slice(&order.put_u16(area.x as u16));
    bytes[18..20].copy_from_slice(&order.put_u16(area.y as u16));
    bytes[20..22].copy_from_slice(&order.put_u16(area.width as u16));
    bytes[22..24].copy_from_slice(&order.put_u16(area.height as u16));
    bytes[24..26].copy_from_slice(&order.put_u16(geometry.0 as u16));
    bytes[26..28].copy_from_slice(&order.put_u16(geometry.1 as u16));
    bytes[28..30].copy_from_slice(&order.put_u16(geometry.2));
    bytes[30..32].copy_from_slice(&order.put_u16(geometry.3));
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_damage_areas__keeps_an_exact_crossing() {
        let areas = wire_damage_areas(vec![RegionRect::new(3, 32761, 2, 18)]);
        assert_eq!(
            (areas[0].x, areas[0].y, areas[0].width, areas[0].height),
            (3, 32761, 2, 18)
        );
    }

    #[test]
    fn wire_damage_areas__uses_one_enclosing_rectangle_for_wide_bottom() {
        let areas = wire_damage_areas(vec![
            RegionRect::new(3, 32759, 12, 2),
            RegionRect::new(3, 32761, 2, 18),
            RegionRect::new(13, 32761, 2, 18),
            RegionRect::new(3, 32779, 12, 2),
        ]);
        assert_eq!(areas.len(), 1);
        assert_eq!(
            (areas[0].x, areas[0].y, areas[0].width, areas[0].height),
            (3, 32759, 12, 22)
        );
    }

    #[test]
    fn wire_damage_areas__moves_only_the_high_minimum_origin() {
        let areas = wire_damage_areas(vec![RegionRect::new(3, 32779, 12, 2)]);
        assert_eq!(areas.len(), 1);
        assert_eq!(
            (areas[0].x, areas[0].y, areas[0].width, areas[0].height),
            (3, 32767, 12, 14)
        );
    }
}
