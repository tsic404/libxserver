//! `core_modern` request family (Core, transport and resources).
//!
//! These requests are admitted only when the instance selects the
//! `core_modern` profile; the core-only surface keeps answering `BadRequest`
//! for them.  Every handler validates the whole request, checks ownership and
//! limits, and only then commits state, so a rejected request leaves the tree,
//! properties and pixels unchanged.

use xserver_wire::generated::core::{
    decode_change_save_set_request, decode_circulate_window_request,
    decode_destroy_subwindows_request, decode_grab_button_request, decode_grab_key_request,
    decode_list_properties_request, decode_reparent_window_request, decode_ungrab_button_request,
    decode_ungrab_key_request, decode_unmap_subwindows_request, decode_warp_pointer_request,
};
use xserver_wire::ByteOrder;

use crate::input::InputRecord;
use crate::server::{
    unmap_notify, ClientId, PassiveGrab, PassiveGrabKey, PASSIVE_BUTTON, PASSIVE_KEY,
    STRUCTURE_NOTIFY, SUBSTRUCTURE_NOTIFY,
};
use xserver_wire::generated::core::{
    ERROR_ACCESS, ERROR_MATCH, ERROR_REQUEST, ERROR_VALUE, ERROR_WINDOW,
};

/// Core `AnyModifier` bit in a passive-grab modifier mask.
const ANY_MODIFIER: u16 = 1 << 15;

/// Core `AnyButton`/`AnyKey`.
const ANY_CODE: u8 = 0;

/// `CirculateNotify.place` values.
const PLACE_TOP: u8 = 0;
const PLACE_BOTTOM: u8 = 1;

impl crate::server::Server {
    /// `DestroySubwindows` (5): destroy every immediate child, each with its
    /// own `DestroyNotify`, exactly like a client `DestroyWindow` per child.
    pub(crate) fn destroy_subwindows(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_destroy_subwindows_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 5, 0, error);
                return;
            }
        };
        let Some(parent) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 5, 0);
            return;
        };
        let children = parent.children.clone();
        for child in children {
            if self.windows.contains_key(&child) {
                self.destroy_window_tree(child, Some((id, sequence)));
            }
        }
    }

    /// `ChangeSaveSet` (6): only another client's live window may join the
    /// caller's save set.  The caller's own window and the root answer
    /// `BadMatch` and change nothing.
    pub(crate) fn change_save_set(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_change_save_set_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 6, 0, error);
                return;
            }
        };
        if request.mode > 1 {
            self.send_error(id, ERROR_VALUE, sequence, request.mode as u32, 6, 0);
            return;
        }
        let Some(window) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 6, 0);
            return;
        };
        if request.window == self.root || window.owner == Some(id) {
            self.send_error(id, ERROR_MATCH, sequence, request.window, 6, 0);
            return;
        }
        if let Some(client) = self.clients.get_mut(&id) {
            if request.mode == 0 {
                client.save_set.insert(request.window);
            } else {
                client.save_set.remove(&request.window);
            }
        }
    }

    /// `ReparentWindow` (7): move a window under another parent at the
    /// requested interior position, emitting `UnmapNotify`/`ReparentNotify`/
    /// `MapNotify` in that order and re-evaluating viewability.  A cycle, a
    /// self-parent, an `InputOutput` window under an `InputOnly` parent and
    /// the root answer `BadMatch` before any tree change.
    pub(crate) fn reparent_window(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_reparent_window_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 7, 0, error);
                return;
            }
        };
        if request.window == self.root {
            self.send_error(id, ERROR_MATCH, sequence, request.window, 7, 0);
            return;
        }
        let Some(window) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 7, 0);
            return;
        };
        let Some(parent) = self.windows.get(&request.parent) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.parent, 7, 0);
            return;
        };
        if request.parent == request.window || self.is_descendant(request.parent, request.window) {
            self.send_error(id, ERROR_MATCH, sequence, request.parent, 7, 0);
            return;
        }
        if !window.input_only && parent.input_only {
            self.send_error(id, ERROR_MATCH, sequence, request.parent, 7, 0);
            return;
        }
        let old_parent = window.parent;
        let was_mapped = window.mapped;
        let override_redirect = window.override_redirect;
        // Remember the old top-level surface before the move: its cached frame
        // still holds the child's pixels until it is invalidated (C-16).
        let old_top_surface = if was_mapped {
            self.top_level_surface_owner(request.window)
                .and_then(|owner| self.windows.get(&owner).and_then(|window| window.surface))
        } else {
            None
        };
        if was_mapped {
            if let Some(window) = self.windows.get_mut(&request.window) {
                window.mapped = false;
            }
            self.emit_structure_event(
                request.window,
                old_parent,
                id,
                sequence,
                |order, seq, event| unmap_notify(order, seq, event, request.window),
            );
        }
        if let Some(parent) = self.windows.get_mut(&old_parent) {
            parent.children.retain(|child| *child != request.window);
        }
        if let Some(window) = self.windows.get_mut(&request.window) {
            window.parent = request.parent;
            window.x = request.x;
            window.y = request.y;
        }
        if let Some(parent) = self.windows.get_mut(&request.parent) {
            parent.children.push(request.window);
        }
        self.emit_structure_event(
            request.window,
            request.parent,
            id,
            sequence,
            |order, seq, event| {
                reparent_notify(
                    order,
                    seq,
                    event,
                    request.window,
                    request.parent,
                    request.x,
                    request.y,
                    override_redirect,
                )
            },
        );
        if was_mapped {
            if self.map_window_entry(id, sequence, request.window, 7)
                && self.window_viewable(request.window)
            {
                self.expose_newly_visible(id, sequence, request.window);
            }
        }
        // A root-child surface follows root-child membership only: the old
        // exported identity ends with the move, so the same transaction hides
        // it and releases the record it occupied (C-V2-LIFECYCLE, C-16).
        if old_parent == self.root && request.parent != self.root {
            let retired = self
                .windows
                .get(&request.window)
                .map(|window| (window.surface, window.identity, window.creator_ref));
            match retired {
                Some((Some(surface), identity, creator_ref)) => {
                    // The identity never comes back, so the move retires it:
                    // one `DESTROY` for it (never a `HIDE`), and the record,
                    // its XID index and its delivered leases go with it.
                    self.drop_v2_frames(surface);
                    self.wm_window_destroyed(
                        request.window,
                        identity,
                        creator_ref,
                        Some(surface.0),
                    );
                    self.host_destroyed_window(
                        request.window,
                        Some(surface),
                        was_mapped,
                        old_parent,
                    );
                }
                _ => self.damage_ancestor_surface(request.window),
            }
            if let Some(window) = self.windows.get_mut(&request.window) {
                window.surface = None;
            }
        }
        if was_mapped {
            let new_top_surface = self
                .top_level_surface_owner(request.window)
                .and_then(|owner| self.windows.get(&owner).and_then(|window| window.surface));
            if let Some(old_surface) = old_top_surface {
                if Some(old_surface) != new_top_surface {
                    // The old top-level surface no longer contains the child,
                    // so its cached frame must drop the child's pixels (C-16).
                    self.damage_surface_full(old_surface);
                }
            }
            if let Some(new_surface) = new_top_surface {
                self.damage_surface_full(new_surface);
            }
        }
        self.host_tree_changed();
    }

    /// `UnmapSubwindows` (11): unmap every mapped immediate child, each with
    /// its own `UnmapNotify`, without touching the parent.
    pub(crate) fn unmap_subwindows(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_unmap_subwindows_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 11, 0, error);
                return;
            }
        };
        let Some(parent) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 11, 0);
            return;
        };
        let children = parent.children.clone();
        for child in children {
            let mapped = self
                .windows
                .get(&child)
                .map(|window| window.mapped)
                .unwrap_or(false);
            if mapped {
                self.unmap_entry(id, sequence, child);
            }
        }
    }

    /// The reordering a `CirculateWindow` request would apply: the moved
    /// child, whether it lands on top, and the parent's resulting child
    /// order.  `None` when no mapped child qualifies.  The handler applies
    /// this plan and the admission check shares it, so both agree on whether
    /// any exported root surface changes its stacking index.
    pub(crate) fn circulate_plan(
        &self,
        parent_id: u32,
        direction: u32,
    ) -> Option<(u32, bool, Vec<u32>)> {
        let parent = self.windows.get(&parent_id)?;
        let mapped: Vec<u32> = parent
            .children
            .iter()
            .copied()
            .filter(|child| {
                self.windows
                    .get(child)
                    .map(|window| window.mapped)
                    .unwrap_or(false)
            })
            .collect();
        let (target, top) = if direction == 0 {
            (*mapped.first()?, true)
        } else if direction == 1 {
            (*mapped.last()?, false)
        } else {
            return None;
        };
        let mut order = parent.children.clone();
        order.retain(|child| *child != target);
        if top {
            order.push(target);
        } else {
            order.insert(0, target);
        }
        Some((target, top, order))
    }

    /// `CirculateWindow` (13): raise the lowest mapped child or lower the
    /// highest mapped child, then report `CirculateNotify`.
    pub(crate) fn circulate_window(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_circulate_window_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 13, 0, error);
                return;
            }
        };
        if request.direction > 1 {
            self.send_error(id, ERROR_VALUE, sequence, request.direction as u32, 13, 0);
            return;
        }
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 13, 0);
            return;
        }
        let Some((target, top, order)) =
            self.circulate_plan(request.window, u32::from(request.direction))
        else {
            return;
        };
        if let Some(parent) = self.windows.get_mut(&request.window) {
            parent.children = order;
        }
        let place = if top { PLACE_TOP } else { PLACE_BOTTOM };
        self.emit_structure_event(target, request.window, id, sequence, |order, seq, event| {
            circulate_notify(order, seq, event, target, place)
        });
        // Root-child stacking moved: refresh the host surfaces and let them
        // observe the new index (C-16, ABI v2).
        self.host_resync_surface_stacking();
        self.host_tree_changed();
    }

    /// `ListProperties` (21): the atom IDs currently committed on the window.
    pub(crate) fn list_properties(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_list_properties_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 21, 0, error);
                return;
            }
        };
        let Some(window) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 21, 0);
            return;
        };
        let atoms: Vec<u32> = window.properties.keys().copied().collect();
        let mut reply = vec![0u8; 32];
        reply[0] = 1;
        reply[2..4].copy_from_slice(&order.put_u16(sequence));
        reply[4..8].copy_from_slice(&order.put_u32(atoms.len() as u32));
        reply[8..10].copy_from_slice(&order.put_u16(atoms.len() as u16));
        for atom in atoms {
            reply.extend_from_slice(&order.put_u32(atom));
        }
        self.queue(id, reply);
    }

    /// `GrabButton` (28): register one passive button grab.  A conflicting
    /// grab by another connection answers `Access`; the existing grab stays.
    pub(crate) fn grab_button(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_grab_button_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 28, 0, error);
                return;
            }
        };
        if request.pointer_mode > 1 || request.keyboard_mode > 1 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.pointer_mode as u32,
                28,
                0,
            );
            return;
        }
        if !self.windows.contains_key(&request.grab_window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.grab_window, 28, 0);
            return;
        }
        // The admitted subset confines no grab and binds no cursor.
        if request.confine_to != 0 || request.cursor != 0 {
            self.send_error(id, ERROR_REQUEST, sequence, 0, 28, 0);
            return;
        }
        if request.modifiers & !(ANY_MODIFIER | 0x00FF) != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.modifiers as u32, 28, 0);
            return;
        }
        let key = PassiveGrabKey {
            window: request.grab_window,
            // `AnyModifier` is a matching mode, not a modifier bit; keeping
            // it lets activation and conflict apply Core semantics.
            modifiers: request.modifiers,
            device: PASSIVE_BUTTON,
            code: request.button,
        };
        if self.passive_conflict(&key, id) {
            self.send_error(id, ERROR_ACCESS, sequence, 0, 28, 0);
            return;
        }
        self.passive_grabs.insert(
            key,
            PassiveGrab {
                owner: id,
                window: request.grab_window,
                owner_events: request.owner_events != 0,
                event_mask: request.event_mask,
                pointer_mode: request.pointer_mode,
                keyboard_mode: request.keyboard_mode,
            },
        );
    }

    /// `UngrabButton` (29): remove the caller's matching passive button grab.
    pub(crate) fn ungrab_button(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_ungrab_button_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 29, 0, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.grab_window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.grab_window, 29, 0);
            return;
        }
        if request.modifiers & !(ANY_MODIFIER | 0x00FF) != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.modifiers as u32, 29, 0);
            return;
        }
        self.remove_passive_grab(
            id,
            PASSIVE_BUTTON,
            request.grab_window,
            request.button,
            request.modifiers,
        );
    }

    /// `GrabKey` (33): register one passive key grab with the same conflict
    /// rule as `GrabButton`.
    pub(crate) fn grab_key(&mut self, id: ClientId, order: ByteOrder, sequence: u16, frame: &[u8]) {
        let request = match decode_grab_key_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 33, 0, error);
                return;
            }
        };
        if request.pointer_mode > 1 || request.keyboard_mode > 1 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.pointer_mode as u32,
                33,
                0,
            );
            return;
        }
        if !self.windows.contains_key(&request.grab_window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.grab_window, 33, 0);
            return;
        }
        if request.modifiers & !(ANY_MODIFIER | 0x00FF) != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.modifiers as u32, 33, 0);
            return;
        }
        let key = PassiveGrabKey {
            window: request.grab_window,
            modifiers: request.modifiers,
            device: PASSIVE_KEY,
            code: request.key,
        };
        if self.passive_conflict(&key, id) {
            self.send_error(id, ERROR_ACCESS, sequence, 0, 33, 0);
            return;
        }
        self.passive_grabs.insert(
            key,
            PassiveGrab {
                owner: id,
                window: request.grab_window,
                owner_events: request.owner_events != 0,
                event_mask: 0,
                pointer_mode: request.pointer_mode,
                keyboard_mode: request.keyboard_mode,
            },
        );
    }

    /// `UngrabKey` (34): remove the caller's matching passive key grab.
    pub(crate) fn ungrab_key(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_ungrab_key_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 34, 0, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.grab_window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.grab_window, 34, 0);
            return;
        }
        if request.modifiers & !(ANY_MODIFIER | 0x00FF) != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.modifiers as u32, 34, 0);
            return;
        }
        self.remove_passive_grab(
            id,
            PASSIVE_KEY,
            request.grab_window,
            request.key,
            request.modifiers,
        );
    }

    /// `WarpPointer` (41): move the logical X pointer inside the authorized
    /// session.  Without an active seat nothing moves; a `src_window`
    /// rectangle that does not contain the pointer also moves nothing.
    pub(crate) fn warp_pointer(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_warp_pointer_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 41, 0, error);
                return;
            }
        };
        if request.src_window != 0 && !self.windows.contains_key(&request.src_window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.src_window, 41, 0);
            return;
        }
        if request.dst_window != 0 && !self.windows.contains_key(&request.dst_window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.dst_window, 41, 0);
            return;
        }
        if !self.host.seat.active {
            return;
        }
        if request.src_window != 0 {
            let Some(window) = self.windows.get(&request.src_window) else {
                return;
            };
            let width = if request.src_width == 0 {
                i32::from(window.width) - i32::from(request.src_x)
            } else {
                i32::from(request.src_width)
            };
            let height = if request.src_height == 0 {
                i32::from(window.height) - i32::from(request.src_y)
            } else {
                i32::from(request.src_height)
            };
            let inside = self
                .window_root_origin(request.src_window)
                .map(|(x, y)| {
                    let pointer_x = self.host.seat.pointer_x;
                    let pointer_y = self.host.seat.pointer_y;
                    pointer_x >= x + i32::from(request.src_x)
                        && pointer_y >= y + i32::from(request.src_y)
                        && pointer_x < x + i32::from(request.src_x) + width
                        && pointer_y < y + i32::from(request.src_y) + height
                })
                .unwrap_or(false);
            if !inside {
                return;
            }
        }
        let (target_x, target_y) = if request.dst_window == 0 {
            (i32::from(request.dst_x), i32::from(request.dst_y))
        } else {
            match self.window_root_origin(request.dst_window) {
                Some((x, y)) => (x + i32::from(request.dst_x), y + i32::from(request.dst_y)),
                None => return,
            }
        };
        let max_x = i32::from(self.root_width) - 1;
        let max_y = i32::from(self.root_height) - 1;
        let x = target_x.clamp(0, max_x.max(0));
        let y = target_y.clamp(0, max_y.max(0));
        self.apply_input(InputRecord::Motion {
            x,
            y,
            time: self.host.seat.time_ms,
            host_time_ms: self.host.seat.host_time_ms,
        });
    }

    /// Whether `candidate` is `window` or lies below it in the tree.
    pub(crate) fn is_descendant(&self, candidate: u32, window: u32) -> bool {
        let mut current = candidate;
        loop {
            if current == window {
                return true;
            }
            if current == self.root {
                return false;
            }
            let Some(record) = self.windows.get(&current) else {
                return false;
            };
            current = record.parent;
        }
    }

    /// Unmap one window and report it exactly like a client `UnmapWindow`.
    fn unmap_entry(&mut self, id: ClientId, sequence: u16, window_id: u32) {
        let Some(window) = self.windows.get_mut(&window_id) else {
            return;
        };
        window.mapped = false;
        let parent = window.parent;
        self.emit_structure_event(window_id, parent, id, sequence, |order, seq, event| {
            unmap_notify(order, seq, event, window_id)
        });
        self.drop_grabs_on(window_id);
        self.host_unmapped_window(window_id);
        self.host_tree_changed();
    }

    /// Deliver one structure event to the window's `StructureNotify`
    /// subscribers and the parent's `SubstructureNotify` subscribers.
    fn emit_structure_event<F>(
        &mut self,
        window: u32,
        parent: u32,
        current: ClientId,
        sequence: u16,
        build: F,
    ) where
        F: Fn(ByteOrder, u16, u32) -> [u8; 32],
    {
        let mut targets = Vec::new();
        if let Some(record) = self.windows.get(&window) {
            for (client, mask) in &record.selections {
                if mask & STRUCTURE_NOTIFY != 0 {
                    targets.push((*client, window));
                }
            }
        }
        if let Some(record) = self.windows.get(&parent) {
            for (client, mask) in &record.selections {
                if mask & SUBSTRUCTURE_NOTIFY != 0 {
                    targets.push((*client, parent));
                }
            }
        }
        targets.sort_unstable();
        targets.dedup();
        for (target, event) in targets {
            self.send_event(target, Some((current, sequence)), |order, seq| {
                build(order, seq, event)
            });
        }
    }

    /// A passive grab conflicts when another connection already holds an
    /// overlapping window, device, code and modifier combination.  `0` is
    /// `AnyButton`/`AnyKey` and `AnyModifier` overlaps every modifier set,
    /// both as in Core.
    fn passive_conflict(&self, key: &PassiveGrabKey, owner: ClientId) -> bool {
        self.passive_grabs.iter().any(|(existing, grab)| {
            existing.device == key.device
                && existing.window == key.window
                && grab.owner != owner
                && (existing.code == key.code || existing.code == ANY_CODE || key.code == ANY_CODE)
                && (existing.modifiers == key.modifiers
                    || existing.modifiers & ANY_MODIFIER != 0
                    || key.modifiers & ANY_MODIFIER != 0)
        })
    }

    fn remove_passive_grab(
        &mut self,
        owner: ClientId,
        device: u8,
        window: u32,
        code: u8,
        modifiers: u16,
    ) {
        let any_modifier = modifiers & ANY_MODIFIER != 0;
        self.passive_grabs.retain(|key, grab| {
            if grab.owner != owner || key.device != device || key.window != window {
                return true;
            }
            if code != ANY_CODE && key.code != ANY_CODE && key.code != code {
                return true;
            }
            if any_modifier {
                return false;
            }
            key.modifiers != modifiers
        });
    }

    /// Drop every passive grab registered on a window that is going away.
    pub(crate) fn drop_passive_grabs_on(&mut self, window: u32) {
        self.passive_grabs.retain(|key, _| key.window != window);
    }

    /// Drop every passive grab a closing connection owns (cleanup).
    pub(crate) fn drop_passive_grabs_for(&mut self, owner: ClientId) {
        self.passive_grabs.retain(|_, grab| grab.owner != owner);
    }

    /// One grab on `window` matching `code` and the active `state`: an exact
    /// modifier grab wins over an `AnyModifier` grab, as in Core.
    fn matching_passive_grab(
        &self,
        device: u8,
        window: u32,
        code: u8,
        modifiers: u16,
    ) -> Option<PassiveGrab> {
        let mut fallback = None;
        for (key, grab) in &self.passive_grabs {
            if key.device != device
                || key.window != window
                || (key.code != code && key.code != ANY_CODE)
            {
                continue;
            }
            if key.modifiers & !ANY_MODIFIER == modifiers {
                return Some(*grab);
            }
            if key.modifiers & ANY_MODIFIER != 0 {
                fallback = Some(*grab);
            }
        }
        fallback
    }

    /// The passive button grab that applies to `button` in `state`, searching
    /// from `pointer_window` upward (activation).
    pub(crate) fn passive_button_grab(&self, button: u8, state: u16) -> Option<PassiveGrab> {
        self.passive_button_grab_at(button, state, self.pointer_window())
    }

    pub(crate) fn passive_button_grab_at(
        &self,
        button: u8,
        state: u16,
        pointer_window: u32,
    ) -> Option<PassiveGrab> {
        let modifiers = state & 0x00FF;
        let mut current = Some(pointer_window);
        while let Some(window) = current {
            if !self.xi2_replay_skips_window(window) {
                if let Some(grab) =
                    self.matching_passive_grab(PASSIVE_BUTTON, window, button, modifiers)
                {
                    return Some(grab);
                }
            }
            if window == self.root {
                break;
            }
            current = self.windows.get(&window).map(|record| record.parent);
        }
        None
    }

    /// The passive key grab that applies to `keycode` in `state`, searching
    /// from `target` upward.
    pub(crate) fn passive_key_grab(&self, keycode: u8, state: u16) -> Option<PassiveGrab> {
        self.passive_key_grab_at(keycode, state, self.key_target())
    }

    pub(crate) fn passive_key_grab_at(
        &self,
        keycode: u8,
        state: u16,
        target: u32,
    ) -> Option<PassiveGrab> {
        let modifiers = state & 0x00FF;
        let mut current = Some(target);
        while let Some(window) = current {
            if !self.xi2_replay_skips_window(window) {
                if let Some(grab) =
                    self.matching_passive_grab(PASSIVE_KEY, window, keycode, modifiers)
                {
                    return Some(grab);
                }
            }
            if window == self.root {
                break;
            }
            current = self.windows.get(&window).map(|record| record.parent);
        }
        None
    }
}

/// `ReparentNotify` (21).
#[allow(clippy::too_many_arguments)]
fn reparent_notify(
    order: ByteOrder,
    sequence: u16,
    event: u32,
    window: u32,
    parent: u32,
    x: i16,
    y: i16,
    override_redirect: bool,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 21;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(event));
    bytes[8..12].copy_from_slice(&order.put_u32(window));
    bytes[12..16].copy_from_slice(&order.put_u32(parent));
    bytes[16..18].copy_from_slice(&order.put_u16(x as u16));
    bytes[18..20].copy_from_slice(&order.put_u16(y as u16));
    bytes[20] = override_redirect as u8;
    bytes
}

/// `CirculateNotify` (26).
fn circulate_notify(
    order: ByteOrder,
    sequence: u16,
    event: u32,
    window: u32,
    place: u8,
) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[0] = 26;
    bytes[2..4].copy_from_slice(&order.put_u16(sequence));
    bytes[4..8].copy_from_slice(&order.put_u32(event));
    bytes[8..12].copy_from_slice(&order.put_u32(window));
    bytes[16] = place;
    bytes
}

impl crate::server::Server {
    /// Move the closing connection's save-set windows to the closest ancestor
    /// that is not being destroyed, preserving their root-space origin.
    pub(crate) fn release_save_set(&mut self, id: ClientId) {
        let save_set: Vec<u32> = self
            .clients
            .get(&id)
            .map(|client| client.save_set.iter().copied().collect())
            .unwrap_or_default();
        for window_id in save_set {
            let Some(window) = self.windows.get(&window_id) else {
                continue;
            };
            if window.owner == Some(id) {
                continue;
            }
            let current_parent = window.parent;
            let mut ancestor = current_parent;
            loop {
                if ancestor == self.root {
                    break;
                }
                let Some(record) = self.windows.get(&ancestor) else {
                    break;
                };
                if record.owner != Some(id) {
                    break;
                }
                ancestor = record.parent;
            }
            if ancestor != current_parent && self.windows.contains_key(&ancestor) {
                let Some(old_origin) = self.window_root_origin(window_id) else {
                    continue;
                };
                let Some(parent_origin) = self.window_root_origin(ancestor) else {
                    continue;
                };
                let border = i32::from(
                    self.windows
                        .get(&window_id)
                        .map(|record| record.border_width)
                        .unwrap_or(0),
                );
                let x = old_origin.0 - parent_origin.0 - border;
                let y = old_origin.1 - parent_origin.1 - border;
                if let Some(parent) = self.windows.get_mut(&current_parent) {
                    parent.children.retain(|child| *child != window_id);
                }
                if let Some(parent) = self.windows.get_mut(&ancestor) {
                    parent.children.push(window_id);
                }
                let override_redirect = self
                    .windows
                    .get(&window_id)
                    .map(|record| record.override_redirect)
                    .unwrap_or(false);
                if let Some(window) = self.windows.get_mut(&window_id) {
                    window.parent = ancestor;
                    window.x = x.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                    window.y = y.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                }
                let x = self
                    .windows
                    .get(&window_id)
                    .map(|record| record.x)
                    .unwrap_or(0);
                let y = self
                    .windows
                    .get(&window_id)
                    .map(|record| record.y)
                    .unwrap_or(0);
                self.emit_structure_event(window_id, ancestor, id, 0, |order, seq, event| {
                    reparent_notify(
                        order,
                        seq,
                        event,
                        window_id,
                        ancestor,
                        x,
                        y,
                        override_redirect,
                    )
                });
            }
            // The creator is going away; the saved window survives as a
            // root-owned window instead of a dangling owner, even when its
            // parent did not change.
            if let Some(window) = self.windows.get_mut(&window_id) {
                window.owner = None;
            }
            self.host_tree_changed();
        }
    }
}
