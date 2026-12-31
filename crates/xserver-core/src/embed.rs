//! Embedded host drive loop, surface/frame delivery, and input routing
//! (C-14 - C-25).
//!
//! Every host-facing behavior lives here so `server.rs` keeps the wire state
//! machine and core session drive unchanged.  The store is inert unless the
//! instance was created in embedded mode.

use std::collections::BTreeSet;
use std::os::unix::io::FromRawFd;
use std::sync::Arc;
use xserver_wire::generated::core::{
    decode_get_input_focus_request, decode_get_keyboard_mapping_request,
    decode_get_modifier_mapping_request, decode_get_pointer_mapping_request,
    decode_grab_keyboard_request, decode_grab_pointer_request, decode_query_keymap_request,
    decode_query_pointer_request, decode_set_input_focus_request, decode_ungrab_keyboard_request,
    decode_ungrab_pointer_request, encode_get_input_focus_reply, encode_get_keyboard_mapping_reply,
    encode_get_modifier_mapping_reply, encode_get_pointer_mapping_reply, encode_grab_pointer_reply,
    encode_query_keymap_reply, encode_query_pointer_reply, GetInputFocusReply,
    GetKeyboardMappingReply, GetModifierMappingReply, GetPointerMappingReply, GrabPointerReply,
    QueryKeymapReply, QueryPointerReply, ERROR_ACCESS, ERROR_IMPLEMENTATION, ERROR_MATCH,
    ERROR_VALUE, ERROR_WINDOW,
};

use xserver_wire::ByteOrder;

use crate::host::{
    coalesce_damage, Damage, HostEvent, LeaseKind, Status, SurfaceId, SurfaceRect, Upsert,
};
use crate::input::{
    crossing_event, focus_event, key_button_motion_event, FocusTarget, InputRecord, KeyboardGrab,
    PointerGrab, RevertTo, BUTTON_PRESS_MASK, BUTTON_RELEASE_MASK, ENTER_WINDOW_MASK,
    FOCUS_CHANGE_MASK, KEY_PRESS_MASK, KEY_RELEASE_MASK, LEAVE_WINDOW_MASK, NOTIFY_NONLINEAR,
    NOTIFY_NORMAL, POINTER_MOTION_MASK,
};
use crate::pairing::{PressControl, PressFamily, PressLocation};
use crate::server::{ClientId, ClientState, Server};
use crate::wm::V2Event;

const KEY_PRESS: u8 = 2;
const KEY_RELEASE: u8 = 3;
const BUTTON_PRESS: u8 = 4;
const BUTTON_RELEASE: u8 = 5;
const MOTION_NOTIFY: u8 = 6;
const ENTER_NOTIFY: u8 = 7;
const LEAVE_NOTIFY: u8 = 8;
const FOCUS_IN: u8 = 9;
const FOCUS_OUT: u8 = 10;

const GRAB_SUCCESS: u8 = 0;
const GRAB_ALREADY_GRABBED: u8 = 1;
const GRAB_NOT_VIEWABLE: u8 = 3;

const INPUT_MOTION: u32 = 1;
const INPUT_BUTTON_PRESS: u32 = 2;
const INPUT_BUTTON_RELEASE: u32 = 3;
const INPUT_KEY_PRESS: u32 = 4;
const INPUT_KEY_RELEASE: u32 = 5;
const INPUT_ACTIVATE: u32 = 6;
const INPUT_DEACTIVATE: u32 = 7;

impl Server {
    // ---------------------------------------------------------------- host hooks

    pub(crate) fn host_mapped_window(&mut self, xid: u32) {
        if !self.host.embedded {
            return;
        }
        let Some((
            parent,
            input_only,
            x,
            y,
            width,
            height,
            override_redirect,
            depth,
            existing,
            window_generation,
            window_owner_ref,
        )) = self.windows.get(&xid).map(|window| {
            (
                window.parent,
                window.input_only,
                window.x,
                window.y,
                window.width,
                window.height,
                window.override_redirect,
                window.depth,
                window.surface,
                window.identity,
                window.creator_ref,
            )
        })
        else {
            return;
        };
        if parent == self.root && !input_only {
            let stacking = self.stacking_index(xid);
            let rect = SurfaceRect {
                x: x as i32,
                y: y as i32,
                width: width as u32,
                height: height as u32,
            };
            // A depth-32 surface exports premultiplied alpha, so the
            // frame format is fixed by the window's depth.
            let format = if depth == 32 {
                crate::host::FRAME_FORMAT_ARGB8888
            } else {
                crate::host::FRAME_FORMAT_BGRX8888
            };
            let surface = match existing {
                Some(id) => id,
                None => {
                    let Some(id) = self.host.register_surface(
                        xid,
                        rect,
                        stacking,
                        override_redirect,
                        None,
                        format,
                        window_generation,
                        window_owner_ref,
                    ) else {
                        return;
                    };
                    if let Some(window) = self.windows.get_mut(&xid) {
                        window.surface = Some(id);
                    }
                    id
                }
            };
            let resized = self
                .host
                .surfaces
                .get(&surface)
                .map(|record| (record.rect.width, record.rect.height) != (rect.width, rect.height))
                .unwrap_or(false);
            if resized {
                // The new UPSERT describes new dimensions, so a queued
                // old-size snapshot must not outlive it (C-X04-FRAME).
                self.drop_v2_frames(surface);
            }
            if let Some(record) = self.host.surfaces.get_mut(&surface) {
                record.rect = rect;
                record.stacking = stacking;
                record.is_override_redirect = override_redirect;
                record.format = format;
                record.window_generation = window_generation;
                record.window_owner_ref = window_owner_ref;
            }
            self.clear_frame_base(surface);
            self.host.push_upsert(
                surface,
                Upsert {
                    rect,
                    stacking,
                    is_override_redirect: override_redirect,
                    transient: None,
                },
            );
            // `push_upsert` resets damage; the first frame is the whole surface.
            if let Some(record) = self.host.surfaces.get_mut(&surface) {
                record.mapped = true;
                record.damage = vec![Damage {
                    x: 0,
                    y: 0,
                    width: rect.width,
                    height: rect.height,
                }];
                record.software_damage = vec![Damage {
                    x: 0,
                    y: 0,
                    width: rect.width,
                    height: rect.height,
                }];
            }
            // The v2 stream carries `SURFACE_UPSERT` before the generation's
            // first `FRAME` (C-X04-FRAME), so the policy event is queued first.
            self.wm_surface_upserted(
                xid,
                surface.0,
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                stacking,
                override_redirect,
            );
            self.refresh_surface(surface);
            return;
        }
        self.damage_ancestor_surface(xid);
    }

    pub(crate) fn host_unmapped_window(&mut self, xid: u32) {
        self.invalidate_unviewable_press_proofs();
        if !self.host.embedded {
            return;
        }
        if let Some(surface) = self.windows.get(&xid).and_then(|window| window.surface) {
            // Release the undelivered frames before queueing the HIDE: it must
            // not lose its slot to a frame it is about to discard (C-X04-FRAME).
            self.drop_v2_frames(surface);
            self.host.retire_leases_of_kind(surface, LeaseKind::Buffer);
            if self.abi_major == 2 {
                // HIDE retires the delivered read tickets while keeping their
                // storage readable for the old generation (C-X03-COMMIT).
                self.host.retire_leases_of_kind(surface, LeaseKind::Frame);
            }
            self.stale_fallbacks_for_surface(surface);
            self.wm_surface_hidden(xid, surface.0);
            self.clear_frame_base(surface);
            self.host.push_hide(surface);
        } else {
            self.damage_ancestor_surface(xid);
        }
    }

    /// Called before the window is removed so focus and crossing events still
    /// reach the retiring window (C-16, C-20).
    pub(crate) fn host_will_destroy_window(&mut self, xid: u32) {
        if !self.host.embedded {
            return;
        }
        if let Some(window) = self.windows.get_mut(&xid) {
            window.mapped = false;
        }
        self.invalidate_unviewable_press_proofs();
        self.recompute_pointer();
        self.revalidate_focus();
        self.drop_grabs_on(xid);
        self.drop_unviewable_grabs();
    }

    pub(crate) fn host_destroyed_window(
        &mut self,
        xid: u32,
        surface: Option<SurfaceId>,
        _mapped: bool,
        parent: u32,
    ) {
        if !self.host.embedded {
            return;
        }
        if let Some(surface) = surface {
            self.drop_v2_frames(surface);
            self.stale_fallbacks_for_surface(surface);
            self.clear_frame_base(surface);
            self.host.push_destroy(surface);
            return;
        }
        let _ = xid;
        if parent != self.root && self.windows.contains_key(&parent) {
            self.damage_ancestor_surface(parent);
        }
    }

    pub(crate) fn host_tree_changed(&mut self) {
        if !self.host.embedded {
            return;
        }
        self.recompute_pointer();
        self.revalidate_focus();
        self.drop_unviewable_grabs();
        self.invalidate_unviewable_press_proofs();
    }

    /// Release the grabs a closing client owned (C-11).
    pub(crate) fn host_client_gone(&mut self, id: ClientId) {
        if !self.host.embedded {
            return;
        }
        if self
            .host
            .seat
            .pointer_grab
            .map(|grab| grab.owner == id)
            .unwrap_or(false)
        {
            self.host.seat.set_pointer_grab(None);
        }
        if self
            .host
            .seat
            .keyboard_grab
            .map(|grab| grab.owner == id)
            .unwrap_or(false)
        {
            self.host.seat.set_keyboard_grab(None);
        }
        self.host_tree_changed();
    }

    /// A grab ends when its grab window is no longer viewable.
    fn drop_unviewable_grabs(&mut self) {
        if let Some(grab) = self.host.seat.pointer_grab {
            if !self.window_viewable(grab.window) {
                self.host.seat.set_pointer_grab(None);
            }
        }
        if let Some(grab) = self.host.seat.keyboard_grab {
            if !self.window_viewable(grab.window) {
                self.host.seat.set_keyboard_grab(None);
            }
        }
    }

    /// A committed geometry change updates the owning surface (C-105, C-16).
    pub(crate) fn host_window_configured(&mut self, xid: u32) {
        if !self.host.embedded {
            return;
        }
        let root_child = self
            .windows
            .get(&xid)
            .map(|window| window.parent == self.root && !window.input_only)
            .unwrap_or(false);
        // A hidden top level has no exported surface; a configure of it must
        // not announce one (C-V2-LIFECYCLE notifications start at visibility).
        let visible = self.windows.get(&xid).map(|w| w.mapped).unwrap_or(false);
        if root_child && !visible {
            return;
        }
        if root_child {
            self.host_mapped_window(xid);
        } else {
            self.damage_ancestor_surface(xid);
        }
    }

    /// Damage the nearest owning surface with window-local rectangles, in the
    /// surface's own coordinates (C-16, C-25).  Coordinates stay 32-bit: a
    /// clipped span, or a child placed beyond `i16::MAX`, must not be narrowed
    /// on its way into the damage list.
    pub(crate) fn host_draw_window(&mut self, xid: u32, rects: &[Damage]) {
        if !self.host.embedded {
            return;
        }
        let Some((surface, surface_xid)) = self.surface_for_window(xid) else {
            return;
        };
        if !self
            .host
            .surfaces
            .get(&surface)
            .map(|record| record.mapped)
            .unwrap_or(false)
        {
            return;
        }
        let (Some(surface_origin), Some(window_origin)) = (
            self.window_root_origin(surface_xid),
            self.window_root_origin(xid),
        ) else {
            return;
        };
        let Some((width, height)) = self
            .host
            .surfaces
            .get(&surface)
            .map(|record| (record.rect.width, record.rect.height))
        else {
            return;
        };
        let mut damage: Vec<Damage> = rects
            .iter()
            .map(|rect| Damage {
                x: window_origin.0 - surface_origin.0 + rect.x,
                y: window_origin.1 - surface_origin.1 + rect.y,
                width: rect.width,
                height: rect.height,
            })
            .collect();
        coalesce_damage(&mut damage, width, height);
        if let Some(record) = self.host.surfaces.get_mut(&surface) {
            record.damage.extend(damage.iter().copied());
            coalesce_damage(&mut record.damage, width, height);
            record.software_damage.extend(damage);
            coalesce_damage(&mut record.software_damage, width, height);
            record.frame_base_failed = false;
        }
        self.refresh_surface(surface);
    }

    /// Record software-drawn damage in surface coordinates without queueing
    /// a frame (used when a Present has no visible write, C-X03-COMMIT).
    pub(crate) fn mark_software_damage(&mut self, xid: u32, region: &crate::region::Region) {
        if !self.host.embedded {
            return;
        }
        let Some((surface, surface_xid)) = self.surface_for_window(xid) else {
            return;
        };
        if !self
            .host
            .surfaces
            .get(&surface)
            .map(|record| record.mapped)
            .unwrap_or(false)
        {
            return;
        }
        let (Some(surface_origin), Some(window_origin)) = (
            self.window_root_origin(surface_xid),
            self.window_root_origin(xid),
        ) else {
            return;
        };
        let Some((width, height)) = self
            .host
            .surfaces
            .get(&surface)
            .map(|record| (record.rect.width, record.rect.height))
        else {
            return;
        };
        let mut damage: Vec<Damage> = region
            .rects()
            .iter()
            .map(|rect| Damage {
                x: window_origin.0 - surface_origin.0 + rect.x,
                y: window_origin.1 - surface_origin.1 + rect.y,
                width: rect.width,
                height: rect.height,
            })
            .collect();
        coalesce_damage(&mut damage, width, height);
        if let Some(record) = self.host.surfaces.get_mut(&surface) {
            record.software_damage.extend(damage);
            coalesce_damage(&mut record.software_damage, width, height);
            record.frame_base_failed = false;
        }
    }

    pub(crate) fn damage_ancestor_surface(&mut self, xid: u32) {
        let Some((surface, _)) = self.surface_for_window(xid) else {
            return;
        };
        let Some(record) = self.host.surfaces.get_mut(&surface) else {
            return;
        };
        let (width, height) = (record.rect.width, record.rect.height);
        if record.mapped {
            record.damage = vec![Damage {
                x: 0,
                y: 0,
                width,
                height,
            }];
            record.software_damage = vec![Damage {
                x: 0,
                y: 0,
                width,
                height,
            }];
        }
        self.refresh_surface(surface);
    }
    /// Full invalidation of one surface: its cached frame no longer reflects
    /// the compositor tree (C-16).
    pub(crate) fn damage_surface_full(&mut self, surface: SurfaceId) {
        let Some(record) = self.host.surfaces.get_mut(&surface) else {
            return;
        };
        let (width, height) = (record.rect.width, record.rect.height);
        if record.mapped {
            record.damage = vec![Damage {
                x: 0,
                y: 0,
                width,
                height,
            }];
            record.software_damage = vec![Damage {
                x: 0,
                y: 0,
                width,
                height,
            }];
        }
        self.refresh_surface(surface);
    }

    /// Root-child window that owns `xid`'s top-level surface.
    pub(crate) fn top_level_surface_owner(&self, xid: u32) -> Option<u32> {
        self.surface_for_window(xid).map(|(_, owner)| owner)
    }

    /// Re-sync host surface stacking with the current root-child order after a
    /// restack and let the host observe each changed index (C-16, ABI v2).
    pub(crate) fn host_resync_surface_stacking(&mut self) {
        if !self.host.embedded {
            return;
        }
        let Some(root) = self.windows.get(&self.root) else {
            return;
        };
        let children = root.children.clone();
        let mut changed = Vec::new();
        for (index, xid) in children.iter().enumerate() {
            let Some(window) = self.windows.get(xid) else {
                continue;
            };
            if window.input_only || !window.mapped {
                continue;
            }
            let Some(surface) = window.surface else {
                continue;
            };
            let stacking = index as u32;
            let needs_upsert = self
                .host
                .surfaces
                .get(&surface)
                .map(|record| record.stacking != stacking)
                .unwrap_or(false);
            if !needs_upsert {
                continue;
            }
            let rect = SurfaceRect {
                x: window.x as i32,
                y: window.y as i32,
                width: window.width as u32,
                height: window.height as u32,
            };
            let override_redirect = window.override_redirect;
            if let Some(record) = self.host.surfaces.get_mut(&surface) {
                record.stacking = stacking;
            }
            changed.push((*xid, surface, rect, stacking, override_redirect));
        }
        for (xid, surface, rect, stacking, override_redirect) in changed {
            self.clear_frame_base(surface);
            self.host.push_upsert(
                surface,
                Upsert {
                    rect,
                    stacking,
                    is_override_redirect: override_redirect,
                    transient: None,
                },
            );
            self.wm_surface_upserted(
                xid,
                surface.0,
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                stacking,
                override_redirect,
            );
            // `push_upsert` drops queued frames and clears damage; the host
            // still needs a frame for the new stacking generation, so the
            // surface is repainted in full (C-16).
            if let Some(record) = self.host.surfaces.get_mut(&surface) {
                record.damage = vec![Damage {
                    x: 0,
                    y: 0,
                    width: rect.width,
                    height: rect.height,
                }];
                record.software_damage = vec![Damage {
                    x: 0,
                    y: 0,
                    width: rect.width,
                    height: rect.height,
                }];
            }
            self.refresh_surface(surface);
        }
    }

    /// A committed visible shape change damages the owning surface and reruns
    /// pointer routing (C-42, C-41).
    pub(crate) fn host_shape_changed(&mut self, xid: u32) {
        if !self.host.embedded {
            return;
        }
        self.damage_ancestor_surface(xid);
        if self.host.seat.active {
            self.recompute_pointer();
        }
    }

    fn stacking_index(&self, xid: u32) -> u32 {
        self.windows
            .get(&self.root)
            .and_then(|root| root.children.iter().position(|child| *child == xid))
            .unwrap_or(0) as u32
    }

    /// Nearest root-child ancestor (or the window itself) that owns a surface.
    pub(crate) fn surface_for_window(&self, xid: u32) -> Option<(SurfaceId, u32)> {
        let mut current = xid;
        loop {
            if current == self.root {
                return None;
            }
            let window = self.windows.get(&current)?;
            if window.parent == self.root {
                return window.surface.map(|surface| (surface, current));
            }
            current = window.parent;
        }
    }

    /// Capture accumulated damage as one CPU frame when credit allows (C-17).
    pub(crate) fn frame_base_snapshot(
        &self,
        surface: SurfaceId,
    ) -> Option<std::rc::Rc<crate::gpu::GpuSnapshot>> {
        let queued = self
            .wm
            .events
            .iter()
            .find_map(|queued| match &queued.event {
                V2Event::Buffer(event) if event.surface == surface.0 => {
                    Some(std::rc::Rc::clone(&event.snapshot))
                }
                _ => None,
            });
        queued.or_else(|| {
            self.host
                .surfaces
                .get(&surface)
                .and_then(|record| record.last_buffer_snapshot.clone())
        })
    }

    pub(crate) fn refresh_surface(&mut self, surface: SurfaceId) {
        if self
            .host
            .surfaces
            .get(&surface)
            .is_none_or(|record| record.damage.is_empty() || record.present_base_fallback)
        {
            return;
        }
        let replacing = self.abi_major == 2
            && self.wm.events.iter().any(|queued| match &queued.event {
                V2Event::Frame(frame) => frame.surface == surface.0,
                V2Event::Buffer(event) => event.surface == surface.0,
                _ => false,
            });
        let acceptable = if self.abi_major == 2 {
            replacing || self.host.can_accept_v2_frame(surface)
        } else {
            self.host.can_accept_frame(surface)
        };
        if !acceptable {
            return;
        }
        let Some((xid, width, height, format)) = self.host.surfaces.get(&surface).map(|record| {
            (
                record.xid,
                record.rect.width,
                record.rect.height,
                record.format,
            )
        }) else {
            return;
        };
        if width == 0 || height == 0 {
            return;
        }
        let expected = width as usize * height as usize * 4;
        let current_base_id = self.frame_base_snapshot(surface).map(|s| s.buffer_id());
        // Mixed-content frames need the authoritative GPU base when no CPU
        // cache exists.  The readback is bounded work: until it completes the
        // owner thread keeps serving other connections (C-X03-FALLBACK).
        let has_cache = self.host.surfaces.get(&surface).is_some_and(|record| {
            record.frame.as_ref().is_some_and(|cache| {
                cache.width == width
                    && cache.height == height
                    && cache.pixels.len() == expected
                    && cache.surface == surface
                    && cache.window_generation == record.window_generation
                    && cache.base_buffer_id == current_base_id
            })
        });
        if !has_cache {
            let base_eligible = self.host.surfaces.get(&surface).is_some_and(|record| {
                !record.frame_base_failed
                    && record.pending_frame_base.is_none()
                    && !record.present_base_fallback
            });
            let snapshot = base_eligible
                .then(|| self.frame_base_snapshot(surface))
                .flatten()
                .filter(|snapshot| snapshot.width() == width && snapshot.height() == height);
            if let Some(snapshot) = snapshot {
                if !snapshot.acquire_ready() {
                    return;
                }
                let pending = self
                    .host
                    .surfaces
                    .get(&surface)
                    .map(|record| (record.frame_base_job, record.window_generation));
                if let Some((None, generation)) = pending {
                    let job = self
                        .gpu
                        .initiate_snapshot_readback(&snapshot, self.display_now_ns());
                    if let Some(record) = self.host.surfaces.get_mut(&surface) {
                        record.frame_base_job = Some(crate::host::FrameBaseJob {
                            job,
                            generation,
                            width,
                            height,
                            base_buffer_id: snapshot.buffer_id(),
                        });
                    }
                    self.refresh_poll_timer();
                }
                return;
            }
            // The authoritative GPU base could not be read back: keep it and
            // the pending software damage instead of composing from stale CPU
            // backing until a new base or new damage drives recovery.
            if self
                .host
                .surfaces
                .get(&surface)
                .is_some_and(|record| record.frame_base_failed)
                && self.frame_base_snapshot(surface).is_some()
            {
                return;
            }
        }
        let changed = self
            .host
            .surfaces
            .get_mut(&surface)
            .map(|record| {
                let changed = std::mem::take(&mut record.damage);
                record.software_damage.extend(changed.iter().copied());
                coalesce_damage(&mut record.software_damage, width, height);
                changed
            })
            .unwrap_or_default();
        // A FRAME after a delivered BUFFER, or after a resize, diverges from
        // the surface the host is showing (C-X03-COMMIT).
        let needs_full = self
            .host
            .surfaces
            .get(&surface)
            .map(|record| {
                record.last_kind == Some(LeaseKind::Buffer)
                    || record.last_size.is_some_and(|last| last != (width, height))
            })
            .unwrap_or(false);
        let damage = if needs_full {
            vec![Damage {
                x: 0,
                y: 0,
                width,
                height,
            }]
        } else {
            changed.clone()
        };
        // Damage lists every change since the last composed frame, so only
        // those pixels need recomposition.  Rebuilding the whole surface on
        // each request makes incremental uploads quadratic: GTK4 without SHM
        // streams a repaint as ~3-row `PutImage` bands.
        //
        // The cache is taken out first so the damaged pixels can still be
        // sampled from `&self`; a geometry change or a dropped cache (HIDE)
        // falls back to a full recomposition.
        let cached = self
            .host
            .surfaces
            .get_mut(&surface)
            .and_then(|record| record.frame.take())
            .filter(|cache| {
                let window_generation = self
                    .host
                    .surfaces
                    .get(&surface)
                    .map(|record| record.window_generation)
                    .unwrap_or_default();
                cache.width == width
                    && cache.height == height
                    && cache.pixels.len() == expected
                    && cache.surface == surface
                    && cache.window_generation == window_generation
                    && cache.base_buffer_id == current_base_id
            });
        let had_cache = cached.is_some();
        let pending_base = self
            .host
            .surfaces
            .get(&surface)
            .and_then(|record| record.pending_frame_base.clone());
        let software_damage = self
            .host
            .surfaces
            .get(&surface)
            .map(|record| record.software_damage.clone())
            .unwrap_or_default();
        let used_gpu_base = had_cache || pending_base.is_some();
        let mut pixels = match cached {
            // The cache shares its buffer with the queued or delivered frame;
            // recomposing in place would rewrite pixels the host still reads.
            Some(cache) => match Arc::try_unwrap(cache.pixels) {
                Ok(pixels) => pixels,
                Err(shared) => shared.as_ref().clone(),
            },
            None if pending_base.is_some() => pending_base.unwrap_or_else(|| vec![0; expected]),
            None => {
                let mut composed = Vec::with_capacity(expected);
                for y in 0..height as i32 {
                    for x in 0..width as i32 {
                        let pixel = self.window_pixel(xid, x, y).unwrap_or(0);
                        composed.extend_from_slice(&pixel.to_le_bytes());
                    }
                }
                composed
            }
        };
        let paint_rects: Vec<Damage> = if had_cache {
            changed
        } else if used_gpu_base {
            software_damage
        } else {
            Vec::new()
        };
        for rect in &paint_rects {
            let x0 = rect.x.max(0).min(width as i32);
            let y0 = rect.y.max(0).min(height as i32);
            let x1 = rect
                .x
                .saturating_add(rect.width as i32)
                .max(x0)
                .min(width as i32);
            let y1 = rect
                .y
                .saturating_add(rect.height as i32)
                .max(y0)
                .min(height as i32);
            for y in y0..y1 {
                for x in x0..x1 {
                    let pixel = self.window_pixel(xid, x, y).unwrap_or(0);
                    let offset = (y as usize * width as usize + x as usize) * 4;
                    pixels[offset..offset + 4].copy_from_slice(&pixel.to_le_bytes());
                }
            }
        }
        if format == crate::host::FRAME_FORMAT_ARGB8888 {
            premultiply_export(&mut pixels);
        }
        // The cache, the queued frame and the delivered lease share one
        // allocation, so the pool charge of the snapshot is also the charge of
        // every later reader of it (frame storage).
        let frame = Arc::new(pixels);
        if let Some(record) = self.host.surfaces.get_mut(&surface) {
            record.pending_frame_base = None;
            let (window_generation, base_buffer_id) = (record.window_generation, current_base_id);
            let base_buffer_id = if used_gpu_base { base_buffer_id } else { None };
            record.frame = Some(crate::host::FrameCache {
                width,
                height,
                pixels: Arc::clone(&frame),
                surface,
                window_generation,
                base_buffer_id,
            });
        }
        if self.abi_major == 2 {
            self.queue_v2_frame(surface, frame, damage);
        } else {
            self.host.push_frame(surface, frame, damage);
        }
    }

    /// Queue one software snapshot of `surface` on the v2 stream
    /// (C-X04-FRAME).  Replacing an undelivered candidate keeps its queue slot
    /// and credit but allocates a fresh token and unified frame sequence.
    fn queue_v2_frame(&mut self, surface: SurfaceId, pixels: Arc<Vec<u8>>, damage: Vec<Damage>) {
        let retained = damage.clone();
        let existing = self
            .wm
            .events
            .iter()
            .position(|queued| match &queued.event {
                V2Event::Frame(frame) => frame.surface == surface.0,
                V2Event::Buffer(event) => event.surface == surface.0,
                _ => false,
            });
        if let Some(index) = existing {
            let (old_kind, old_frame_bytes, old_damage, old_size) =
                match &self.wm.events[index].event {
                    V2Event::Frame(frame) => (
                        LeaseKind::Frame,
                        frame.pixel_bytes(),
                        frame.damage.clone(),
                        Some((frame.width, frame.height)),
                    ),
                    V2Event::Buffer(event) => (
                        LeaseKind::Buffer,
                        0,
                        event.damage.clone(),
                        Some((event.snapshot.width(), event.snapshot.height())),
                    ),
                    _ => unreachable!(),
                };
            if !self.host.can_replace_v2_candidate_with_bytes(
                surface,
                old_kind,
                old_frame_bytes,
                LeaseKind::Frame,
            ) {
                self.restore_damage(surface, retained);
                return;
            }
            let Some((token, frame_sequence)) = self.host.next_v2_candidate_identity(surface)
            else {
                self.restore_damage(surface, retained);
                return;
            };
            let Some((xid, window_generation, window_owner_ref, width, height, format)) =
                self.host.surfaces.get(&surface).map(|record| {
                    (
                        record.xid,
                        record.window_generation,
                        record.window_owner_ref,
                        record.rect.width,
                        record.rect.height,
                        record.format,
                    )
                })
            else {
                self.restore_damage(surface, retained);
                return;
            };
            let mut merged = if old_kind == LeaseKind::Buffer
                || old_size.is_some_and(|size| size != (width, height))
            {
                vec![Damage {
                    x: 0,
                    y: 0,
                    width,
                    height,
                }]
            } else {
                let mut merged = old_damage;
                merged.extend(damage.clone());
                merged
            };
            coalesce_damage(&mut merged, width, height);
            let Some(queued) = self.wm.events.remove(index) else {
                self.restore_damage(surface, retained);
                return;
            };
            if let V2Event::Buffer(event) = &queued.event {
                self.retain_unsettled_snapshot(&event.snapshot);
            }
            if !self.host.switch_v2_candidate_storage(
                surface,
                old_kind,
                old_frame_bytes,
                LeaseKind::Frame,
            ) {
                self.wm.events.insert(index, queued);
                self.restore_damage(surface, retained);
                return;
            }
            self.wm.events.insert(
                index,
                crate::wm::QueuedV2Event {
                    event: V2Event::Frame(crate::wm::SoftwareFrame {
                        instance_generation: self.wm.instance_generation,
                        surface: surface.0,
                        xid,
                        window_generation,
                        window_owner_ref,
                        frame_sequence,
                        format,
                        width,
                        height,
                        stride: width * 4,
                        byte_len: pixels.len() as u64,
                        token,
                        pixels,
                        damage: merged,
                    }),
                    ..queued
                },
            );
            if let Some(record) = self.host.surfaces.get_mut(&surface) {
                record.damage.clear();
            }
            self.stale_fallbacks_for_surface(surface);
            return;
        }
        let Some((xid, window_generation, window_owner_ref, width, height, format)) =
            self.host.surfaces.get(&surface).map(|record| {
                (
                    record.xid,
                    record.window_generation,
                    record.window_owner_ref,
                    record.rect.width,
                    record.rect.height,
                    record.format,
                )
            })
        else {
            return;
        };
        if width == 0 || height == 0 {
            return;
        }
        let announced = self
            .host
            .surfaces
            .get(&surface)
            .map(|record| record.mapped && record.announced)
            .unwrap_or(false);
        if !announced {
            // The generation's UPSERT has not reached the host yet; the frame
            // is regenerable, its damage is not (C-X04-FRAME).
            self.restore_damage(surface, retained);
            return;
        }
        let queue_room = self.wm.events.len() < self.host.limits.max_pending_events;
        let Some((token, frame_sequence, bytes)) = self.host.reserve_v2_frame(surface, queue_room)
        else {
            // No credit, queue room or pool space right now: keep the damage so
            // the next dequeue or lease return delivers it (frame storage).
            // The freshly composed buffer is not queued and not counted, so it
            // must not stay resident either.
            self.host.drop_idle_cache(surface);
            self.restore_damage(surface, retained);
            return;
        };
        let event = V2Event::Frame(crate::wm::SoftwareFrame {
            instance_generation: self.wm.instance_generation,
            surface: surface.0,
            xid,
            window_generation,
            window_owner_ref,
            frame_sequence,
            format,
            width,
            height,
            stride: width * 4,
            byte_len: pixels.len() as u64,
            token,
            pixels,
            damage,
        });
        if !self.push_v2_event(event) {
            // The queue filled up between the reservation and the push: give
            // the reservation back and keep the damage for the next attempt
            // (frame storage).
            self.host.release_v2_frame(surface, bytes);
            self.host.drop_idle_cache(surface);
            self.restore_damage(surface, retained);
            return;
        }
        self.stale_fallbacks_for_surface(surface);
    }

    /// Put retained damage back on a surface whose snapshot could not be
    /// queued, merging it with anything drawn in the meantime.
    pub(crate) fn restore_damage(&mut self, surface: SurfaceId, damage: Vec<Damage>) {
        let Some(record) = self.host.surfaces.get_mut(&surface) else {
            return;
        };
        let (width, height) = (record.rect.width, record.rect.height);
        record.damage.extend(damage.iter().copied());
        crate::host::coalesce_damage(&mut record.damage, width, height);
        record.software_damage.extend(damage);
        crate::host::coalesce_damage(&mut record.software_damage, width, height);
    }

    /// Discard the undelivered software frames of one surface and release
    /// their frame-pool charge (`SURFACE_HIDE`/`SURFACE_DESTROY` semantics).
    pub(crate) fn drop_v2_frames(&mut self, surface: SurfaceId) {
        let mut dropped: Vec<usize> = Vec::new();
        let mut dropped_buffers = Vec::new();
        self.wm.events.retain(|queued| match &queued.event {
            V2Event::Frame(frame) if frame.surface == surface.0 => {
                dropped.push(frame.pixel_bytes());
                false
            }
            V2Event::Buffer(event) if event.surface == surface.0 => {
                dropped_buffers.push(std::rc::Rc::clone(&event.snapshot));
                false
            }
            _ => true,
        });
        for bytes in dropped {
            self.host.release_v2_frame(surface, bytes);
        }
        for snapshot in dropped_buffers {
            self.retain_unsettled_snapshot(&snapshot);
            self.host.release_v2_buffer(surface);
        }
    }

    /// Keep an undelivered or replaced snapshot charged until its acquire
    /// fence actually signals (C-X03-BUDGET).
    pub(crate) fn retain_unsettled_snapshot(
        &mut self,
        snapshot: &std::rc::Rc<crate::gpu::GpuSnapshot>,
    ) {
        let now = self.display_now_ns();
        self.gpu
            .retain_unsettled_snapshot(std::rc::Rc::clone(snapshot), now);
    }

    /// Retain every undelivered Buffer snapshot before the event queue is
    /// cleared by stop/fatal.
    pub(crate) fn retain_all_queued_buffer_snapshots(&mut self) {
        let snapshots: Vec<std::rc::Rc<crate::gpu::GpuSnapshot>> = self
            .wm
            .events
            .iter()
            .filter_map(|queued| match &queued.event {
                V2Event::Buffer(event) => Some(std::rc::Rc::clone(&event.snapshot)),
                _ => None,
            })
            .collect();
        for snapshot in snapshots {
            self.retain_unsettled_snapshot(&snapshot);
        }
    }

    // ------------------------------------------------------------ host event reads

    pub fn peek_host_event(&self) -> Option<&HostEvent> {
        self.host.peek_event()
    }

    /// Dequeue one host event.  Draining the queue can free the read interest
    /// and wake counter that were withdrawn while it was full, so restore
    /// them here: the host's `poll -> dispatch -> drain` loop must find the
    /// borrowed descriptor ready again without an extra dispatch call.
    pub fn pop_host_event(&mut self) -> Option<HostEvent> {
        let event = self.host.pop_event();
        if event.is_some() && !self.host.events_full() {
            self.sync_output_interest();
            if self.has_runnable_work() {
                if let Some(poll) = self.poll.as_mut() {
                    let _ = poll.arm();
                }
            }
        }
        event
    }

    // --------------------------------------------------------------- dispatch loop

    pub fn dispatch(&mut self, budget: u32) -> Status {
        if self.host.fatal {
            return Status::Fatal;
        }
        if self.host.stopped {
            return Status::Ok;
        }
        if let Some(poll) = self.poll.as_mut() {
            if poll.validate().is_err() {
                self.enter_fatal();
                return Status::Fatal;
            }
            poll.drain();
        }
        // Parked SYNC waits, on-demand readbacks and settled release fences
        // advance before due Present work (C-X03-WIRE, C-X03-FALLBACK).
        self.flush_due_sync();
        self.advance_fallbacks();
        self.advance_deferred_source_ends();
        self.gpu.reap_pending_releases();
        // Due Present work is runnable without any host frame input (C-107).
        self.flush_due_present();
        self.resume_gpu_presents();
        let mut used = 0u32;
        // An expired display decision settles before any other request
        // (C-X06-WRITE); it consumes one unit of the same budget.
        if used < budget && self.display_settle_expired() {
            used += 1;
        }
        while used < budget {
            if self.host.seat.cancel_pending {
                self.commit_cancellation();
                used += 1;
                continue;
            }
            if self.host.seat.activate_pending {
                self.commit_activation();
                used += 1;
                continue;
            }
            if let Some(record) = self.next_seat_record() {
                self.apply_seat_record(record);
                used += 1;
                continue;
            }
            if self.dispatch_one_step() {
                used += 1;
                continue;
            }
            break;
        }
        // A rejected Setup leaves no resources to unwind; close the client as
        // soon as its failure envelope is flushed so a peer that never
        // disconnects cannot keep a client slot (design :108, :141).
        self.reap();
        self.sync_output_interest();
        // Readiness is renewed while work can still advance: committed events,
        // a batch remainder or a released connection (C-V2-LIFECYCLE).
        if self.has_runnable_work()
            || self.gpu.fallback_poll_ready(self.display_now_ns())
            || !self.deferred_source_ends.is_empty()
            || self.abi_major == 2 && (!self.wm.events.is_empty() || self.event_work_pending())
        {
            if let Some(poll) = self.poll.as_mut() {
                let _ = poll.arm();
            }
        }
        self.refresh_poll_timer();
        Status::Ok
    }

    /// Arm the readiness descriptor for the next presentation tick or
    /// display-decision deadline (C-107, C-X06-WRITE).
    pub(crate) fn refresh_poll_timer(&mut self) {
        let present = self.present_next_delay();
        let display = self.display_next_delay();
        let sync = self.sync_next_delay();
        let fallback = self.gpu.next_fallback_delay(self.display_now_ns());
        let mut next = present;
        for candidate in [display, sync, fallback] {
            next = match (next, candidate) {
                (Some(current), Some(candidate)) => Some(current.min(candidate)),
                (Some(current), None) => Some(current),
                (None, Some(candidate)) => Some(candidate),
                (None, None) => None,
            };
        }
        self.last_poll_timer_delay_ns =
            next.map(|delay| delay.as_nanos().min(u64::MAX as u128) as u64);
        // A pinned test clock does not advance the kernel timerfd: keep a
        // positive clock-derived delay off the real timer while recording the
        // production scheduling value above.  A zero delay still arms so the
        // readiness descriptor wakes at the deadline.
        let arm = match self.test_clock_ns {
            Some(_) => {
                let mut arm = present;
                for candidate in [display, sync, fallback].into_iter().flatten() {
                    if candidate.is_zero() {
                        arm = Some(match arm {
                            Some(current) => current.min(candidate),
                            None => candidate,
                        });
                    }
                }
                arm
            }
            None => next,
        };
        // DRI3 shared X fences are shared memory, not pollable sync_files;
        // their value is refreshed on dispatch and before Present commit.
        let mut fence_fds: Vec<std::os::unix::io::RawFd> = Vec::new();
        fence_fds.extend(self.gpu.pending_release_fds());
        fence_fds.extend(self.gpu.pending_acquire_fds());
        fence_fds.extend(self.gpu.pending_readback_fds());
        fence_fds.extend(self.pending_frame_base_fds());
        fence_fds.extend(self.pending_source_end_fds());
        if let Some(poll) = self.poll.as_mut() {
            poll.set_fence_fds(&fence_fds);
            let _ = poll.set_timer(arm);
        }
    }

    /// Production poll timer delay computed by the last refresh; test
    /// harnesses compare it without sleeping.
    #[doc(hidden)]
    pub fn poll_timer_delay_ns(&self) -> Option<u64> {
        self.last_poll_timer_delay_ns
    }

    /// External descriptors the poll set currently watches for readiness.
    #[doc(hidden)]
    pub fn poll_fence_fds(&self) -> Vec<i32> {
        self.poll
            .as_ref()
            .map_or_else(Vec::new, |poll| poll.fence_fds())
    }

    /// Whether the readiness descriptor is armed for a wakeup.
    #[doc(hidden)]
    pub fn poll_armed(&self) -> bool {
        self.poll.as_ref().is_some_and(|poll| poll.armed())
    }

    fn dispatch_one_step(&mut self) -> bool {
        let ids: Vec<ClientId> = self.clients.keys().copied().collect();
        // ABI v1 keeps the old gate: with the host event queue at the bound,
        // dispatch stops consuming requests instead of dropping notifications
        // (C-14, C-25).  ABI v2 keeps reading so non-lifecycle work moves;
        // lifecycle requests are paused per connection instead
        // (C-V2-LIFECYCLE).
        let queue_full = self.abi_major == 1 && self.host.events_full();
        let admit_requests = !queue_full;
        // A connection that closed with buffered or paused input cancels its
        // work here, before a newly freed slot lets that input run.
        if self.abi_major == 2 && self.prune_disconnected_input() {
            return true;
        }
        if self.abi_major == 2 && self.lifecycle_admission_open() {
            if let Some(id) = ids.iter().copied().find(|id| {
                self.clients
                    .get(id)
                    .is_some_and(|client| client.pending_cleanup)
            }) {
                self.finish_deferred_cleanup(id);
                return true;
            }
        }
        if admit_requests {
            let mut ordered = ids.clone();
            ordered.sort_by_key(|id| {
                !self
                    .clients
                    .get(id)
                    .is_some_and(|client| client.resumed_priority)
            });
            for id in ordered {
                if self.client_available_for_work(id) {
                    let progressed = self.process_one(id);
                    if let Some(client) = self.clients.get_mut(&id) {
                        client.resumed_priority = false;
                    }
                    if progressed {
                        return true;
                    }
                }
            }
        }
        for id in &ids {
            if self.flush_chunk(*id) {
                return true;
            }
        }
        if admit_requests {
            for id in &ids {
                if self.client_available_for_work(*id) && self.read_chunk(*id) {
                    return true;
                }
            }
        }
        false
    }

    /// A paused connection keeps its buffered input but stops consuming it; a
    /// held-back cleanup keeps only its resources.
    fn client_available_for_work(&self, id: ClientId) -> bool {
        self.clients
            .get(&id)
            .map(|client| !client.paused && !client.gpu_pause && !client.pending_cleanup)
            .unwrap_or(false)
    }

    /// Whether a connection is holding lifecycle work that a freed queue slot
    /// can unblock.
    pub(crate) fn lifecycle_work_waiting(&self) -> bool {
        self.abi_major == 2
            && self
                .clients
                .values()
                .any(|client| (client.paused && !client.display_pause) || client.pending_cleanup)
    }

    /// Resume the work a dequeued event unblocks: the batch remainder goes into
    /// the queue, held-back connections are released and readiness is restored
    /// without waiting for new writes or a returned lease (C-V2-LIFECYCLE).
    pub(crate) fn resume_lifecycle_work(&mut self) {
        if self.lifecycle_admission_open() {
            for client in self.clients.values_mut() {
                if client.paused && !client.display_pause {
                    client.resumed_priority = true;
                    client.paused = false;
                }
            }
        }
        if self.poll.is_none() {
            return;
        }
        self.sync_output_interest();
        let runnable = self.has_runnable_work()
            || self.abi_major == 2 && (!self.wm.events.is_empty() || self.event_work_pending());
        if runnable {
            if let Some(poll) = self.poll.as_mut() {
                let _ = poll.arm();
            }
        }
    }

    /// Track real readiness: `EPOLLOUT` while output is queued, and no read
    /// interest for a connection whose requests are held back (C-14, C-25).
    pub(crate) fn sync_output_interest(&mut self) {
        if self.poll.is_none() {
            return;
        }
        // ABI v1 stops consuming requests at the host event bound, so a full
        // queue withdraws read interest instead of waking dispatch for work it
        // will refuse (C-14, C-25).
        let input_blocked = self.abi_major != 2 && self.host.events_full();
        // A connection parked on Await/AwaitFence keeps reading only while its
        // bounded parked buffer still has room (C-X03-WIRE).
        let parked_blocked: BTreeSet<ClientId> = self
            .clients
            .keys()
            .copied()
            .filter(|id| self.sync_paused(*id) && self.sync_read_allowance(*id) == 0)
            .collect();
        let mut updates = Vec::new();
        for (id, client) in self.clients.iter_mut() {
            let readable = !input_blocked
                && !client.paused
                && !client.gpu_pause
                && !client.pending_cleanup
                && !parked_blocked.contains(id);
            let writable = client.output_pos < client.output.len();
            if writable != client.wants_write || readable != client.wants_read {
                client.wants_write = writable;
                client.wants_read = readable;
                use std::os::unix::io::AsRawFd;
                updates.push((client.stream.as_raw_fd(), readable, writable));
            }
        }
        if let Some(poll) = self.poll.as_mut() {
            for (fd, readable, writable) in updates {
                let _ = poll.set_interest(fd, readable, writable);
            }
        }
    }

    pub(crate) fn has_runnable_work(&self) -> bool {
        if self.host.seat.cancel_pending || self.host.seat.activate_pending {
            return true;
        }
        let seat = &self.host.seat;
        if self.input_pairing || self.host_input_enabled() {
            if seat
                .frozen
                .iter()
                .any(|record| !self.seat_record_is_frozen(*record))
            {
                return true;
            }
            if seat
                .queue
                .iter()
                .any(|record| !self.seat_record_is_frozen(*record))
            {
                return true;
            }
            if self.host_input_pending_scroll_runnable() {
                return true;
            }
        } else if !seat.queue.is_empty() {
            return true;
        }
        if !self.wm.events.is_empty() || self.event_work_pending() {
            return true;
        }
        if self.abi_major == 2 {
            // A connection waits on the lifecycle budget; counting it while
            // that budget is closed would arm the loop for no progress.
            if self.lifecycle_admission_open()
                && self.clients.values().any(|client| {
                    (client.paused && !client.display_pause) || client.pending_cleanup
                })
            {
                return true;
            }
        } else if self.host.events_full() {
            // ABI v1 refuses new requests at the bound, so the full queue is
            // back-pressure, not work (C-14, C-25).
            return false;
        }
        self.clients
            .iter()
            .filter(|(_, client)| !client.paused && !client.gpu_pause && !client.pending_cleanup)
            .any(|(id, _)| self.client_complete_frame(*id))
    }

    pub(crate) fn client_complete_frame(&self, id: ClientId) -> bool {
        let Some(client) = self.clients.get(&id) else {
            return false;
        };
        let available = client.decoder.pending_bytes();
        if available < 4 {
            return false;
        }
        if client.state == ClientState::AwaitingSetup {
            let header = client.decoder.peek(12);
            if header.len() < 12 {
                return false;
            }
            let order = match header[0] {
                b'l' => ByteOrder::Little,
                b'B' => ByteOrder::Big,
                _ => return true,
            };
            let name = order.u16([header[6], header[7]]) as usize;
            let data = order.u16([header[8], header[9]]) as usize;
            let total = 12 + name.div_ceil(4) * 4 + data.div_ceil(4) * 4;
            return available >= total;
        }
        let header = client.decoder.peek(4);
        if header.len() < 4 {
            return false;
        }
        let order = client.order.unwrap_or(ByteOrder::Little);
        let units = order.u16([header[2], header[3]]);
        if units == 0 {
            if !client.big_requests {
                return true;
            }
            if available < 8 {
                return false;
            }
            let big = client.decoder.peek(8);
            let total = order.u32([big[4], big[5], big[6], big[7]]);
            if total < 2 {
                return true;
            }
            return available >= total as usize * 4;
        }
        available >= units as usize * 4
    }

    // ------------------------------------------------------------------- input

    pub fn inject_input(
        &mut self,
        kind: u32,
        x: i32,
        y: i32,
        keycode: u32,
        button: u32,
        time_ms: u64,
    ) -> Status {
        if self.host.fatal {
            return Status::Fatal;
        }
        if self.host.stopped {
            return Status::Invalid;
        }
        let time = time_ms as u32;
        match kind {
            INPUT_ACTIVATE => {
                if self.host.seat.active
                    || self.host.seat.activate_pending
                    || self.host.seat.cancel_pending
                {
                    return Status::Busy;
                }
                self.host.seat.set_host_time(time_ms);
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.host.seat.activate_pending = true;
                self.wake();
                Status::Ok
            }
            INPUT_DEACTIVATE => {
                self.host.seat.set_host_time(time_ms);
                self.host.seat.cancel_pending = true;
                self.host.seat.activate_pending = false;
                self.host.seat.queue.clear();
                self.host.seat.frozen.clear();
                self.wake();
                Status::Ok
            }
            INPUT_MOTION | INPUT_BUTTON_PRESS | INPUT_BUTTON_RELEASE | INPUT_KEY_PRESS
            | INPUT_KEY_RELEASE => {
                if !self.host.seat.active
                    || self.host.seat.cancel_pending
                    || (self.display.enabled && !self.has_active_display_output())
                {
                    return Status::Busy;
                }
                if self.host_input_queue_full() {
                    return Status::Limit;
                }
                let record = match kind {
                    INPUT_MOTION => InputRecord::Motion {
                        x,
                        y,
                        time,
                        host_time_ms: time_ms,
                    },
                    INPUT_BUTTON_PRESS => {
                        let Ok(button) = u8::try_from(button) else {
                            return Status::Invalid;
                        };
                        if button == 0 {
                            return Status::Invalid;
                        }
                        InputRecord::ButtonPress {
                            button,
                            x,
                            y,
                            time,
                            host_time_ms: time_ms,
                        }
                    }
                    INPUT_BUTTON_RELEASE => {
                        let Ok(button) = u8::try_from(button) else {
                            return Status::Invalid;
                        };
                        InputRecord::ButtonRelease {
                            button,
                            x,
                            y,
                            time,
                            host_time_ms: time_ms,
                        }
                    }
                    INPUT_KEY_PRESS => {
                        let Ok(keycode) = u8::try_from(keycode) else {
                            return Status::Invalid;
                        };
                        if keycode == 0 {
                            return Status::Invalid;
                        }
                        InputRecord::KeyPress {
                            keycode,
                            x,
                            y,
                            time,
                            host_time_ms: time_ms,
                        }
                    }
                    _ => {
                        let Ok(keycode) = u8::try_from(keycode) else {
                            return Status::Invalid;
                        };
                        InputRecord::KeyRelease {
                            keycode,
                            x,
                            y,
                            time,
                            host_time_ms: time_ms,
                        }
                    }
                };
                self.host.seat.queue.push_back(record);
                self.wake();
                Status::Ok
            }
            _ => Status::Invalid,
        }
    }

    pub(crate) fn wake(&mut self) {
        if let Some(poll) = self.poll.as_mut() {
            let _ = poll.arm();
        }
    }

    /// Re-arm the readiness descriptor and wake the host when a queued
    /// authoritative-base fallback may now have capacity or a release point
    /// to observe (C-X03-BUDGET).
    pub(crate) fn wake_base_fallbacks(&mut self) {
        if self
            .present_work
            .iter()
            .any(|work| work.base_fallback.is_some())
        {
            self.refresh_poll_timer();
            self.wake();
        }
    }

    fn commit_activation(&mut self) {
        self.host.seat.activate_pending = false;
        self.host.seat.cancel_pending = false;
        self.host.seat.active = true;
        self.host.seat.period = self.host.seat.period.wrapping_add(1).max(1);
        self.host.seat.device_generation = self.host.seat.device_generation.wrapping_add(1).max(1);
        self.host.seat.queue.clear();
        self.host.seat.frozen.clear();
        self.host_input_activation_reset();
        self.host.seat.pointer_path.clear();
        self.recompute_pointer();
    }

    fn commit_cancellation(&mut self) {
        self.host.seat.cancel_pending = false;
        if !self.host.seat.active {
            self.host.seat.activate_pending = false;
            self.host.seat.queue.clear();
            self.host.seat.frozen.clear();
            self.host_input_finalize_cancel();
            self.clear_presses();
            return;
        }
        let cancel_time = self.host.seat.time_ms;
        let previous = self.xkb_snapshot();
        self.host_input_precancel(cancel_time);
        let state = self.host.seat.state_mask();
        let buttons: Vec<u8> = self.host.seat.buttons.iter().copied().collect();
        let keys: Vec<u8> = self.host.seat.keys.iter().copied().collect();
        for button in buttons {
            self.emit_button(button, false, state, None);
        }
        for keycode in keys {
            self.emit_key(keycode, false, state, None);
        }
        self.host.seat.set_pointer_grab(None);
        self.host.seat.set_keyboard_grab(None);
        // A cancelled seat releases the XI2 grab with the core grabs (C-178).
        self.clear_xi2_grab();
        let path = std::mem::take(&mut self.host.seat.pointer_path);
        for window in path.iter().rev().copied() {
            if self.windows.contains_key(&window) {
                self.emit_crossing(window, LEAVE_NOTIFY, NOTIFY_NONLINEAR, NOTIFY_NORMAL);
            }
        }
        if let FocusTarget::Window(window) = self.host.seat.focus {
            if self.windows.contains_key(&window) {
                self.emit_focus(window, FOCUS_OUT, NOTIFY_NONLINEAR, NOTIFY_NORMAL);
            }
        }
        self.host.seat.buttons.clear();
        self.host.seat.keys.clear();
        self.host.seat.focus = FocusTarget::None;
        self.host.seat.revert = RevertTo::None;
        self.host.seat.active = false;
        self.host.seat.activate_pending = false;
        self.host.seat.queue.clear();
        self.host.seat.frozen.clear();
        self.host.seat.device_generation = self.host.seat.device_generation.wrapping_add(1).max(1);
        // A cancellation is a committed state change with no input cause
        // (C-94, C-99); state notifies precede device/hierarchy changes.
        self.xkb_notify_state(previous, 0, 0);
        self.host_input_finalize_cancel();
        self.clear_presses();
    }

    fn seat_record_is_frozen(&self, record: InputRecord) -> bool {
        if !self.input_pairing && !self.host_input_enabled() {
            return false;
        }
        if matches!(record, InputRecord::HostInputTouch { .. }) {
            return false;
        }
        self.host_record_is_frozen(record)
    }

    fn next_seat_record(&mut self) -> Option<InputRecord> {
        let runnable_scroll_devices = self.host_input_runnable_scroll_devices();
        if let Some(index) = self.host.seat.frozen.iter().position(|record| {
            !self.seat_record_is_frozen(*record)
                && !crate::host_input::host_input_record_device(*record)
                    .is_some_and(|device| runnable_scroll_devices.contains(&device))
        }) {
            return self.host.seat.frozen.remove(index);
        }
        if let Some(record) = self.host_input_take_scroll_record() {
            return Some(record);
        }
        while let Some(record) = self.host.seat.queue.pop_front() {
            if self.seat_record_is_frozen(record) {
                if let Some(press_id) = record.press_id() {
                    if let Some(press) = self.pressing.presses.get_mut(&press_id) {
                        if press.location == PressLocation::Queued {
                            press.location = PressLocation::Frozen;
                        }
                    }
                }
                self.host.seat.frozen.push_back(record);
                continue;
            }
            return Some(record);
        }
        None
    }

    fn apply_seat_record(&mut self, record: InputRecord) {
        let pointer_button = matches!(
            record,
            InputRecord::ButtonPress { .. }
                | InputRecord::ButtonRelease { .. }
                | InputRecord::TrackedButtonPress { .. }
                | InputRecord::HostInputButtonPress { .. }
                | InputRecord::HostButtonRelease { .. }
        );
        let keyboard_transition = matches!(
            record,
            InputRecord::KeyPress { .. }
                | InputRecord::KeyRelease { .. }
                | InputRecord::TrackedKeyPress { .. }
                | InputRecord::HostInputKeyPress { .. }
                | InputRecord::HostInputKeyRelease { .. }
        );
        let pointer_allow_one = self.host.seat.pointer_allow_one;
        let keyboard_allow_one = self.host.seat.keyboard_allow_one;
        let pointer_grab_generation = self.host.seat.pointer_grab.map(|grab| grab.generation);
        let keyboard_grab_generation = self.host.seat.keyboard_grab.map(|grab| grab.generation);
        self.apply_input(record);
        if pointer_button {
            let reported = self.pointer_reported_generation;
            let mut latch = false;
            if let Some(grab) = self.host.seat.pointer_grab.as_mut() {
                if pointer_grab_generation == Some(grab.generation)
                    && reported == Some(grab.generation)
                    && (pointer_allow_one
                        || (grab.passive
                            && grab.pointer_mode == 0
                            && grab.pointer_freeze_event.is_none()))
                {
                    grab.pointer_freeze_event = Some(record);
                    latch = pointer_allow_one;
                }
            }
            if latch {
                self.host.seat.pointer_allow_one = false;
            }
        }
        if keyboard_transition {
            let reported = self.keyboard_reported_generation;
            let mut latch = false;
            if let Some(grab) = self.host.seat.keyboard_grab.as_mut() {
                if keyboard_grab_generation == Some(grab.generation)
                    && reported == Some(grab.generation)
                    && (keyboard_allow_one
                        || (grab.passive
                            && grab.keyboard_mode == 0
                            && grab.keyboard_freeze_event.is_none()))
                {
                    grab.keyboard_freeze_event = Some(record);
                    latch = keyboard_allow_one;
                }
            }
            if latch {
                self.host.seat.keyboard_allow_one = false;
            }
        }
    }

    fn clamp_root(&self, x: i32, y: i32) -> (i32, i32) {
        (
            x.clamp(0, i32::from(self.root_width.saturating_sub(1))),
            y.clamp(0, i32::from(self.root_height.saturating_sub(1))),
        )
    }

    /// Apply the input-visible part of a topology commit (C-X06-COMMIT):
    /// entering no-active outputs settles held buttons/keys and grabs without
    /// revoking the seat; a mapping change discards queued old-coordinate
    /// records; restoring outputs reopens normal input.
    pub(crate) fn display_input_topology_changed(
        &mut self,
        mapping_changed: bool,
        became_no_active: bool,
        became_active: bool,
    ) {
        if became_no_active {
            let state = self.host.seat.state_mask();
            let previous = self.xkb_snapshot();
            let time = self.host.seat.time_ms;
            self.host_input_precancel(time);
            self.host_input.input_touches.clear();
            self.host.seat.queue.clear();
            self.host.seat.frozen.clear();
            let buttons: Vec<u8> = self.host.seat.buttons.iter().copied().collect();
            let keys: Vec<u8> = self.host.seat.keys.iter().copied().collect();
            for button in buttons {
                self.emit_button(button, false, state, None);
            }
            for keycode in keys {
                self.emit_key(keycode, false, state, None);
            }
            self.host.seat.buttons.clear();
            self.host.seat.keys.clear();
            self.host.seat.set_pointer_grab(None);
            self.host.seat.set_keyboard_grab(None);
            self.clear_xi2_grab();
            let path = std::mem::take(&mut self.host.seat.pointer_path);
            for window in path.iter().rev().copied() {
                if self.windows.contains_key(&window) {
                    self.emit_crossing(window, LEAVE_NOTIFY, NOTIFY_NONLINEAR, NOTIFY_NORMAL);
                }
            }
            self.xkb_notify_state(previous, 0, 0);
            self.clear_presses();
        } else if mapping_changed {
            // Unsubmitted pointer/key records referenced the old mapping.
            let dropped: Vec<InputRecord> = self
                .host
                .seat
                .queue
                .iter()
                .chain(self.host.seat.frozen.iter())
                .copied()
                .collect();
            let dropped_presses: BTreeSet<u64> = dropped
                .iter()
                .filter_map(|record| record.press_id())
                .collect();
            let settlements = self.host_input_mapping_settlements(&dropped);
            let mut dropped_touch_begins = BTreeSet::new();
            let mut dropped_touch_ends = Vec::new();
            for record in &dropped {
                if let InputRecord::HostInputTouch {
                    device,
                    touchid,
                    kind,
                    time,
                    ..
                } = *record
                {
                    if kind == crate::host_input::HOST_INPUT_KIND_TOUCH_BEGIN as u8 {
                        dropped_touch_begins.insert((device, touchid));
                    } else if kind == crate::host_input::HOST_INPUT_KIND_TOUCH_END as u8 {
                        dropped_touch_ends.push((device, touchid, time));
                    }
                }
            }
            self.host.seat.queue.clear();
            self.host.seat.frozen.clear();
            self.host_input.scroll_pending.clear();
            self.discard_press_credentials(&dropped_presses);
            self.host_input_settle_dropped_touches(&dropped_touch_begins, &dropped_touch_ends);
            for record in settlements {
                self.apply_seat_record(record);
            }
        }
        if became_active && self.host.seat.active {
            self.recompute_pointer();
        }
    }

    pub(crate) fn apply_input(&mut self, record: InputRecord) {
        self.pointer_reported_generation = None;
        self.keyboard_reported_generation = None;
        if !self.host.seat.active {
            return;
        }
        let wire_time = record.time();
        self.host.seat.host_time_ms = self.host.seat.host_time_ms.max(record.host_time_ms());
        self.host.seat.time_ms = wire_time;
        let previous = self.xkb_snapshot();
        if self.host_input_enabled() {
            match record {
                InputRecord::Motion { .. }
                | InputRecord::ButtonPress { .. }
                | InputRecord::ButtonRelease { .. }
                | InputRecord::TrackedButtonPress { .. } => {
                    self.host_input_ensure_builtin_source(true);
                }
                InputRecord::KeyPress { .. }
                | InputRecord::KeyRelease { .. }
                | InputRecord::TrackedKeyPress { .. } => {
                    self.host_input_ensure_builtin_source(false);
                }
                _ => {}
            }
        }
        match record {
            InputRecord::Motion { x, y, .. } => {
                let (x, y) = self.clamp_root(x, y);
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
                self.emit_pointer_event(MOTION_NOTIFY, 0, POINTER_MOTION_MASK);
            }
            InputRecord::ButtonPress { button, x, y, .. } => {
                let (x, y) = self.clamp_root(x, y);
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
                if self.host_input_enabled() {
                    if self.host_input_held_source(true, button).is_some()
                        || self.host.seat.buttons.contains(&button)
                    {
                        return;
                    }
                    let state = self.host.seat.state_mask();
                    self.emit_button(button, true, state, None);
                    self.host.seat.buttons.insert(button);
                    self.host_input_record_held(true, button, crate::xinput::MASTER_POINTER);
                } else {
                    let state = self.host.seat.state_mask();
                    self.emit_button(button, true, state, None);
                    self.host.seat.buttons.insert(button);
                }
            }
            InputRecord::TrackedButtonPress {
                press_id,
                button,
                x,
                y,
                ..
            } => {
                let (x, y) = self.clamp_root(x, y);
                if !self.pressing.presses.contains_key(&press_id) {
                    return;
                }
                if (self.host_input_enabled()
                    && self.host_input_held_source(true, button).is_some())
                    || self.host.seat.buttons.contains(&button)
                {
                    self.pressing.presses.remove(&press_id);
                    return;
                }
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
                if self.host_input_enabled() {
                    if let Some(press) = self.pressing.presses.get_mut(&press_id) {
                        press.location = PressLocation::Down;
                    }
                    self.pressing.controls.insert(
                        PressControl::button(crate::xinput::MASTER_POINTER, button),
                        press_id,
                    );
                    let state = self.host.seat.state_mask();
                    self.emit_button(button, true, state, Some(press_id));
                    self.host.seat.buttons.insert(button);
                    self.host_input_record_held(true, button, crate::xinput::MASTER_POINTER);
                } else {
                    let state = self.host.seat.state_mask();
                    if let Some(press) = self.pressing.presses.get_mut(&press_id) {
                        press.location = PressLocation::Down;
                    }
                    self.pressing.controls.insert(
                        PressControl::button(crate::xinput::MASTER_POINTER, button),
                        press_id,
                    );
                    self.emit_button(button, true, state, Some(press_id));
                    self.host.seat.buttons.insert(button);
                }
            }
            InputRecord::ButtonRelease { button, x, y, .. } => {
                let (x, y) = self.clamp_root(x, y);
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                self.recompute_pointer();
                if self.host_input_enabled() {
                    if self.host_input_held_source(true, button)
                        != Some(crate::xinput::MASTER_POINTER)
                    {
                        return;
                    }
                    let state = self.host.seat.state_mask();
                    self.emit_button(button, false, state, None);
                    self.close_press_on_control_release(PressControl::button(
                        crate::xinput::MASTER_POINTER,
                        button,
                    ));
                    self.host.seat.buttons.remove(&button);
                    self.host_input_clear_held(true, button);
                    self.host_end_core_pointer_grab_if_released();
                } else {
                    let state = self.host.seat.state_mask();
                    if self.host.seat.buttons.contains(&button) {
                        self.emit_button(button, false, state, None);
                        self.close_press_on_control_release(PressControl::button(
                            crate::xinput::MASTER_POINTER,
                            button,
                        ));
                        self.host.seat.buttons.remove(&button);
                        self.host_end_core_pointer_grab_if_released();
                    }
                }
            }
            InputRecord::KeyPress { keycode, x, y, .. } => {
                let (x, y) = self.clamp_root(x, y);
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                if self.host_input_enabled() {
                    if self.host_input_held_source(false, keycode).is_some()
                        || self.host.seat.keys.contains(&keycode)
                    {
                        return;
                    }
                    let state = self.host.seat.state_mask();
                    self.emit_key(keycode, true, state, None);
                    self.host.seat.keys.insert(keycode);
                    self.host_input_record_held(false, keycode, crate::xinput::MASTER_KEYBOARD);
                } else {
                    let state = self.host.seat.state_mask();
                    self.emit_key(keycode, true, state, None);
                    self.host.seat.keys.insert(keycode);
                }
            }
            InputRecord::TrackedKeyPress {
                press_id,
                keycode,
                x,
                y,
                ..
            } => {
                let (x, y) = self.clamp_root(x, y);
                if !self.pressing.presses.contains_key(&press_id) {
                    return;
                }
                if (self.host_input_enabled()
                    && self.host_input_held_source(false, keycode).is_some())
                    || self.host.seat.keys.contains(&keycode)
                {
                    self.pressing.presses.remove(&press_id);
                    return;
                }
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                if self.host_input_enabled() {
                    if let Some(press) = self.pressing.presses.get_mut(&press_id) {
                        press.location = PressLocation::Down;
                    }
                    self.pressing.controls.insert(
                        PressControl::key(crate::xinput::MASTER_KEYBOARD, keycode),
                        press_id,
                    );
                    let state = self.host.seat.state_mask();
                    self.emit_key(keycode, true, state, Some(press_id));
                    self.host.seat.keys.insert(keycode);
                    self.host_input_record_held(false, keycode, crate::xinput::MASTER_KEYBOARD);
                } else {
                    let state = self.host.seat.state_mask();
                    if let Some(press) = self.pressing.presses.get_mut(&press_id) {
                        press.location = PressLocation::Down;
                    }
                    self.pressing.controls.insert(
                        PressControl::key(crate::xinput::MASTER_KEYBOARD, keycode),
                        press_id,
                    );
                    self.emit_key(keycode, true, state, Some(press_id));
                    self.host.seat.keys.insert(keycode);
                }
            }
            InputRecord::KeyRelease { keycode, x, y, .. } => {
                let (x, y) = self.clamp_root(x, y);
                self.host.seat.pointer_x = x;
                self.host.seat.pointer_y = y;
                if self.host_input_enabled() {
                    if self.host_input_held_source(false, keycode)
                        != Some(crate::xinput::MASTER_KEYBOARD)
                    {
                        return;
                    }
                    let state = self.host.seat.state_mask();
                    self.emit_key(keycode, false, state, None);
                    self.close_press_on_control_release(PressControl::key(
                        crate::xinput::MASTER_KEYBOARD,
                        keycode,
                    ));
                    self.host.seat.keys.remove(&keycode);
                    self.host_input_clear_held(false, keycode);
                    self.host_end_core_keyboard_grab_if_released();
                } else {
                    let state = self.host.seat.state_mask();
                    if self.host.seat.keys.contains(&keycode) {
                        self.emit_key(keycode, false, state, None);
                        self.close_press_on_control_release(PressControl::key(
                            crate::xinput::MASTER_KEYBOARD,
                            keycode,
                        ));
                        self.host.seat.keys.remove(&keycode);
                        self.host_end_core_keyboard_grab_if_released();
                    }
                }
            }
            InputRecord::HostInputMotion { .. }
            | InputRecord::HostInputButtonPress { .. }
            | InputRecord::HostButtonRelease { .. }
            | InputRecord::HostInputKeyPress { .. }
            | InputRecord::HostInputKeyRelease { .. }
            | InputRecord::HostInputScroll { .. }
            | InputRecord::HostInputScrollButton { .. }
            | InputRecord::HostInputTouch { .. }
            | InputRecord::HostInputSetGroup { .. } => {
                self.apply_host_input_record(record);
            }
        }
        // Key and button commits drive the XKB snapshot independently of
        // which client, if any, received the core event (C-94, C-99).
        let (event_type, detail) = match record {
            InputRecord::Motion { .. }
            | InputRecord::HostInputMotion { .. }
            | InputRecord::HostInputScroll { .. }
            | InputRecord::HostInputScrollButton { .. }
            | InputRecord::HostInputTouch { .. } => (0, 0),
            InputRecord::ButtonPress { button, .. }
            | InputRecord::TrackedButtonPress { button, .. }
            | InputRecord::HostInputButtonPress { button, .. } => (4, button),
            InputRecord::ButtonRelease { button, .. }
            | InputRecord::HostButtonRelease { button, .. } => (5, button),
            InputRecord::KeyPress { keycode, .. }
            | InputRecord::TrackedKeyPress { keycode, .. }
            | InputRecord::HostInputKeyPress { keycode, .. } => (2, keycode),
            InputRecord::KeyRelease { keycode, .. }
            | InputRecord::HostInputKeyRelease { keycode, .. } => (3, keycode),
            InputRecord::HostInputSetGroup { .. } => (0, 0),
        };
        self.xkb_notify_state(previous, event_type, detail);
    }

    pub(crate) fn pointer_target(&self) -> u32 {
        let root = self.windows.get(&self.root);
        if root.is_none() {
            return self.root;
        }
        self.hit_test(self.host.seat.pointer_x, self.host.seat.pointer_y)
    }

    pub(crate) fn hit_test_at(&self, x: i32, y: i32) -> u32 {
        self.hit_test(x, y)
    }

    /// The window under the logical pointer, for passive-grab lookup.
    pub(crate) fn pointer_window(&self) -> u32 {
        self.pointer_target()
    }

    /// The window a key event is delivered to, for passive-grab lookup.
    pub(crate) fn key_target(&self) -> u32 {
        match self.host.seat.focus {
            FocusTarget::None => self.root,
            FocusTarget::PointerRoot => self.pointer_target(),
            FocusTarget::Window(window) => window,
        }
    }

    /// Actual window an XI2 record would target for release routing.
    pub(crate) fn xi2_event_target(&self, pointer: bool) -> Option<u32> {
        if pointer {
            return Some(self.pointer_target());
        }
        match self.host.seat.focus {
            FocusTarget::None => None,
            FocusTarget::PointerRoot => Some(self.pointer_target()),
            FocusTarget::Window(window) => Some(window),
        }
    }

    fn hit_test(&self, x: i32, y: i32) -> u32 {
        self.hit_test_relative(self.root, x, y)
    }

    fn hit_test_relative(&self, window: u32, x: i32, y: i32) -> u32 {
        let Some(record) = self.windows.get(&window) else {
            return window;
        };
        for child_id in record.children.iter().rev() {
            let Some(child) = self.windows.get(child_id) else {
                continue;
            };
            if !child.mapped {
                continue;
            }
            let border = child.border_width as i32;
            let left = child.x as i32;
            let top = child.y as i32;
            let right = left + child.width as i32 + border * 2;
            let bottom = top + child.height as i32 + border * 2;
            if x < left || y < top || x >= right || y >= bottom {
                continue;
            }
            let inner_x = x - left - border;
            let inner_y = y - top - border;
            if !self.effective_input_contains(*child_id, inner_x, inner_y) {
                continue;
            }
            if inner_x >= 0
                && inner_y >= 0
                && inner_x < child.width as i32
                && inner_y < child.height as i32
            {
                return self.hit_test_relative(*child_id, inner_x, inner_y);
            }
            return *child_id;
        }
        window
    }

    fn pointer_chain(&self, target: u32) -> Vec<u32> {
        let mut chain = Vec::new();
        let mut current = target;
        loop {
            chain.push(current);
            if current == self.root {
                break;
            }
            let Some(window) = self.windows.get(&current) else {
                break;
            };
            current = window.parent;
        }
        chain.reverse();
        chain
    }

    pub(crate) fn recompute_pointer(&mut self) {
        if !self.host.seat.active {
            return;
        }
        let target = self.pointer_target();
        let new_chain = self.pointer_chain(target);
        let old_chain = std::mem::take(&mut self.host.seat.pointer_path);
        let common = old_chain
            .iter()
            .zip(new_chain.iter())
            .take_while(|(left, right)| left == right)
            .count();
        for window in old_chain[common..].iter().rev().copied() {
            if self.windows.contains_key(&window) {
                self.emit_crossing(window, LEAVE_NOTIFY, NOTIFY_NONLINEAR, NOTIFY_NORMAL);
            }
        }
        if self.host.seat.focus == FocusTarget::PointerRoot && old_chain.len() > common {
            if let Some(window) = old_chain.last().copied() {
                if self.windows.contains_key(&window) {
                    self.emit_focus(window, FOCUS_OUT, NOTIFY_NONLINEAR, NOTIFY_NORMAL);
                }
            }
        }
        for window in new_chain[common..].iter().copied() {
            if self.windows.contains_key(&window) {
                self.emit_crossing(window, ENTER_NOTIFY, NOTIFY_NONLINEAR, NOTIFY_NORMAL);
            }
        }
        if self.host.seat.focus == FocusTarget::PointerRoot && new_chain.len() > common {
            if let Some(window) = new_chain.last().copied() {
                if self.windows.contains_key(&window) {
                    self.emit_focus(window, FOCUS_IN, NOTIFY_NONLINEAR, NOTIFY_NORMAL);
                }
            }
        }
        self.host.seat.pointer_path = new_chain;
    }

    fn emit_crossing(&mut self, window: u32, kind: u8, detail: u8, mode: u8) {
        let bit = if kind == ENTER_NOTIFY {
            ENTER_WINDOW_MASK
        } else {
            LEAVE_WINDOW_MASK
        };
        let Some(origin) = self.window_root_origin(window) else {
            return;
        };
        let root = self.root;
        let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
        let state = self.host.seat.state_mask();
        let time = self.host.seat.time_ms;
        self.deliver_to_window(window, bit, |order, sequence| {
            crossing_event(
                order,
                kind,
                detail,
                sequence,
                time,
                root,
                window,
                0,
                (pointer.0 as i16, pointer.1 as i16),
                ((pointer.0 - origin.0) as i16, (pointer.1 - origin.1) as i16),
                state,
                mode,
            )
        });
        // The same crossing as an XI2 record for clients that selected it
        // (C-176).  Pointer crossings name the master pointer.
        let evtype = if kind == ENTER_NOTIFY {
            crate::xinput::ENTER
        } else {
            crate::xinput::LEAVE
        };
        self.emit_xi2_crossing(
            evtype,
            mode,
            detail,
            crate::xinput::MASTER_POINTER,
            window,
            false,
        );
    }

    fn emit_focus(&mut self, window: u32, kind: u8, detail: u8, mode: u8) {
        if !self.windows.contains_key(&window) {
            return;
        }
        self.deliver_to_window(window, FOCUS_CHANGE_MASK, |order, sequence| {
            focus_event(order, kind, detail, sequence, window, mode)
        });
        // XI2 focus records name the master keyboard (C-176).
        let evtype = if kind == FOCUS_IN {
            crate::xinput::FOCUS_IN
        } else {
            crate::xinput::FOCUS_OUT
        };
        self.emit_xi2_crossing(
            evtype,
            mode,
            detail,
            crate::xinput::MASTER_KEYBOARD,
            window,
            true,
        );
    }

    fn emit_pointer_event(&mut self, kind: u8, detail: u8, mask: u32) {
        // The XI2 motion record is independent of the core selection that
        // routes the core event (C-175, C-176).
        let xi2_window = self.pointer_target();
        // Motion carries the two relative axes the device pair advertises
        // (C-177); a relative delta is zero for a reported absolute position.
        self.emit_xi2_device(
            crate::xinput::MOTION,
            0,
            crate::xinput::MASTER_POINTER,
            xi2_window,
            vec![0, 0],
            None,
        );
        let Some((window, owner)) = self.pointer_route(mask) else {
            return;
        };
        let Some(origin) = self.window_root_origin(window) else {
            return;
        };
        let root = self.root;
        let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
        let state = self.host.seat.state_mask();
        let time = self.host.seat.time_ms;
        self.deliver_targeted_event(window, owner, mask, |order, sequence| {
            key_button_motion_event(
                order,
                kind,
                detail,
                sequence,
                time,
                root,
                window,
                0,
                (pointer.0 as i16, pointer.1 as i16),
                ((pointer.0 - origin.0) as i16, (pointer.1 - origin.1) as i16),
                state,
            )
        });
    }

    /// Active pointer grab chooses between the pointer window and the grab
    /// window, honoring the grab's own event mask; a released grab restores
    /// ordinary hit-based routing (C-20).
    pub(crate) fn pointer_route(&self, mask: u32) -> Option<(u32, Option<ClientId>)> {
        self.pointer_route_at(mask, self.pointer_target())
    }

    fn pointer_route_at(&self, mask: u32, pointer_window: u32) -> Option<(u32, Option<ClientId>)> {
        if self.replay_ignore & 1 != 0 {
            return self
                .window_selects(pointer_window, mask)
                .then_some((pointer_window, None));
        }
        let Some(grab) = self.host.seat.pointer_grab else {
            return self
                .window_selects(pointer_window, mask)
                .then_some((pointer_window, None));
        };
        if self.input_pairing {
            if grab.owner_events && self.window_selects_for(grab.owner, pointer_window, mask) {
                return Some((pointer_window, Some(grab.owner)));
            }
            return (grab.event_mask & mask != 0).then_some((grab.window, Some(grab.owner)));
        }
        if grab.owner_events && self.window_selects_for(grab.owner, pointer_window, mask) {
            return Some((pointer_window, None));
        }
        if self.window_selects_for(grab.owner, grab.window, mask) {
            return Some((grab.window, None));
        }
        if grab.event_mask & mask != 0 {
            return Some((grab.window, Some(grab.owner)));
        }
        None
    }

    pub(crate) fn core_pointer_route_targets(
        &self,
        mask: u32,
    ) -> std::collections::BTreeSet<(ClientId, u32)> {
        let Some((window, owner)) = self.pointer_route(mask) else {
            return std::collections::BTreeSet::new();
        };
        match owner {
            Some(client) => [(client, window)].into_iter().collect(),
            None => self
                .window_selectors(window, mask)
                .into_iter()
                .map(|client| (client, window))
                .collect(),
        }
    }

    pub(crate) fn core_keyboard_route_targets(
        &self,
        mask: u32,
    ) -> std::collections::BTreeSet<(ClientId, u32)> {
        let target = match self.host.seat.focus {
            FocusTarget::None => return std::collections::BTreeSet::new(),
            FocusTarget::PointerRoot => self.pointer_target(),
            FocusTarget::Window(window) => window,
        };
        let Some((window, owner)) = self.key_route(target, mask) else {
            return std::collections::BTreeSet::new();
        };
        match owner {
            Some(client) => [(client, window)].into_iter().collect(),
            None => self
                .window_selectors(window, mask)
                .into_iter()
                .map(|client| (client, window))
                .collect(),
        }
    }

    fn key_route(&self, target: u32, mask: u32) -> Option<(u32, Option<ClientId>)> {
        let grab = if self.replay_ignore & 2 != 0 {
            None
        } else {
            self.host.seat.keyboard_grab
        };
        match grab {
            Some(grab) if !grab.owner_events => {
                if self.window_selects_for(grab.owner, grab.window, mask) {
                    Some((grab.window, Some(grab.owner)))
                } else {
                    None
                }
            }
            _ => {
                let mut current = Some(target);
                let mut chosen = None;
                while let Some(window) = current {
                    let selected = match grab {
                        Some(grab) => self.window_selects_for(grab.owner, window, mask),
                        None => self.window_selects(window, mask),
                    };
                    if selected {
                        chosen = Some(window);
                        break;
                    }
                    if window == self.root {
                        break;
                    }
                    current = self.windows.get(&window).map(|record| record.parent);
                }
                match (chosen, grab) {
                    (Some(window), grab) => Some((window, grab.map(|grab| grab.owner))),
                    (None, Some(grab)) => {
                        if self.window_selects_for(grab.owner, grab.window, mask) {
                            Some((grab.window, Some(grab.owner)))
                        } else {
                            None
                        }
                    }
                    (None, None) => None,
                }
            }
        }
    }

    fn deliver_targeted_event<F>(
        &mut self,
        window: u32,
        owner: Option<ClientId>,
        mask: u32,
        mut encode: F,
    ) where
        F: FnMut(ByteOrder, u16) -> [u8; 32],
    {
        if let Some(client) = owner {
            self.send_event(client, None, |order, sequence| encode(order, sequence));
        } else {
            self.deliver_to_window(window, mask, |order, sequence| encode(order, sequence));
        }
    }

    pub(crate) fn emit_button(
        &mut self,
        button: u8,
        press: bool,
        state: u16,
        press_id: Option<u64>,
    ) {
        let mut passive_activation: Option<u64> = None;
        if press && self.replay_ignore & 1 == 0 && self.host.seat.pointer_grab.is_none() {
            if let Some(grab) = self.passive_button_grab(button, state) {
                let generation = self.next_grab_generation();
                self.host.seat.set_pointer_grab(Some(PointerGrab {
                    owner: grab.owner,
                    window: grab.window,
                    owner_events: grab.owner_events,
                    event_mask: u32::from(grab.event_mask),
                    passive: true,
                    implicit: false,
                    pointer_mode: grab.pointer_mode,
                    keyboard_mode: grab.keyboard_mode,
                    generation,
                    grab_time: self.host.seat.host_time_ms,
                    pointer_thawed: false,
                    keyboard_thawed: false,
                    pointer_freeze_event: None,
                    keyboard_freeze_event: None,
                }));
                passive_activation = Some(generation);
            }
        }
        if !press && !self.input_pairing && self.host.seat.buttons.is_empty() {
            if self
                .host
                .seat
                .pointer_grab
                .map(|grab| grab.passive)
                .unwrap_or(false)
            {
                self.host.seat.set_pointer_grab(None);
            }
        }
        let kind = if press { BUTTON_PRESS } else { BUTTON_RELEASE };
        let mask = if press {
            BUTTON_PRESS_MASK
        } else {
            BUTTON_RELEASE_MASK
        };
        let xi2_evtype = if press {
            crate::xinput::BUTTON_PRESS
        } else {
            crate::xinput::BUTTON_RELEASE
        };
        let xi2_window = self.pointer_target();
        self.emit_xi2_device(
            xi2_evtype,
            u32::from(button),
            crate::xinput::MASTER_POINTER,
            xi2_window,
            Vec::new(),
            if press { press_id } else { None },
        );
        let grab_before = self.host.seat.pointer_grab;
        let mut record_grab_generation = grab_before.map(|grab| grab.generation);
        let mut delivered_passive = false;
        if let Some((window, owner)) = self.pointer_route(mask) {
            let recipients = match owner {
                Some(client) => vec![client],
                None => self.window_selectors(window, mask),
            };
            if !recipients.is_empty() {
                if press
                    && self.input_pairing
                    && grab_before.is_none()
                    && self.replay_ignore & 1 == 0
                {
                    let owner_client = recipients[0];
                    let selection = self
                        .windows
                        .get(&window)
                        .and_then(|record| record.selections.get(&owner_client))
                        .copied()
                        .unwrap_or(0);
                    let generation = self.next_grab_generation();
                    self.host.seat.set_pointer_grab(Some(PointerGrab {
                        owner: owner_client,
                        window,
                        owner_events: selection & (1 << 24) != 0,
                        event_mask: selection,
                        passive: false,
                        implicit: true,
                        pointer_mode: 1,
                        keyboard_mode: 1,
                        generation,
                        grab_time: self.host.seat.host_time_ms,
                        pointer_thawed: false,
                        keyboard_thawed: false,
                        pointer_freeze_event: None,
                        keyboard_freeze_event: None,
                    }));
                    record_grab_generation = Some(generation);
                }
                if let Some(origin) = self.window_root_origin(window) {
                    let root = self.root;
                    let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
                    let time = self.host.seat.time_ms;
                    for target in recipients {
                        self.send_event(target, None, |order, sequence| {
                            key_button_motion_event(
                                order,
                                kind,
                                button,
                                sequence,
                                time,
                                root,
                                window,
                                0,
                                (pointer.0 as i16, pointer.1 as i16),
                                ((pointer.0 - origin.0) as i16, (pointer.1 - origin.1) as i16),
                                state,
                            )
                        });
                        let delivered = self
                            .clients
                            .get(&target)
                            .map(|client| client.state == ClientState::Active && !client.overflow)
                            .unwrap_or(false);
                        if delivered
                            && self.replay_ignore & 1 == 0
                            && grab_before.map(|grab| grab.owner) == Some(target)
                        {
                            self.pointer_reported_generation =
                                grab_before.map(|grab| grab.generation);
                        }
                        if let Some(press_id) = press_id {
                            if press && delivered {
                                self.record_press_recipient(
                                    press_id,
                                    target,
                                    window,
                                    PressFamily::Core,
                                    crate::xinput::MASTER_POINTER,
                                    crate::xinput::MASTER_POINTER,
                                    None,
                                    record_grab_generation,
                                );
                            }
                        }
                        if press
                            && delivered
                            && passive_activation.is_some()
                            && grab_before.map(|grab| grab.owner) == Some(target)
                        {
                            delivered_passive = true;
                        }
                    }
                }
            }
        }
        if press && delivered_passive {
            if let Some(generation) = passive_activation {
                let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
                let time = self.host.seat.time_ms;
                let record = match press_id {
                    Some(press_id) => InputRecord::TrackedButtonPress {
                        press_id,
                        button,
                        x: pointer.0,
                        y: pointer.1,
                        time,
                        host_time_ms: self.host.seat.host_time_ms,
                    },
                    None => InputRecord::ButtonPress {
                        button,
                        x: pointer.0,
                        y: pointer.1,
                        time,
                        host_time_ms: self.host.seat.host_time_ms,
                    },
                };
                if let Some(grab) = self.host.seat.pointer_grab.as_mut() {
                    if grab.generation == generation && grab.pointer_mode == 0 {
                        grab.pointer_freeze_event = Some(record);
                    }
                }
            }
        }
        if !press && self.input_pairing && self.host.seat.buttons.is_empty() {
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
    }

    pub(crate) fn emit_key(&mut self, keycode: u8, press: bool, state: u16, press_id: Option<u64>) {
        let mut passive_activation: Option<u64> = None;
        if press && self.replay_ignore & 2 == 0 && self.host.seat.keyboard_grab.is_none() {
            if let Some(grab) = self.passive_key_grab(keycode, state) {
                let generation = self.next_grab_generation();
                self.host.seat.set_keyboard_grab(Some(KeyboardGrab {
                    owner: grab.owner,
                    window: grab.window,
                    owner_events: grab.owner_events,
                    passive: true,
                    pointer_mode: grab.pointer_mode,
                    keyboard_mode: grab.keyboard_mode,
                    trigger_key: Some(keycode),
                    generation,
                    grab_time: self.host.seat.host_time_ms,
                    pointer_thawed: false,
                    keyboard_thawed: false,
                    keyboard_freeze_event: None,
                }));
                passive_activation = Some(generation);
            }
        }
        if !press && !self.input_pairing && self.host.seat.keys.is_empty() {
            if self
                .host
                .seat
                .keyboard_grab
                .map(|grab| grab.passive)
                .unwrap_or(false)
            {
                self.host.seat.set_keyboard_grab(None);
            }
        }
        let kind = if press { KEY_PRESS } else { KEY_RELEASE };
        let mask = if press {
            KEY_PRESS_MASK
        } else {
            KEY_RELEASE_MASK
        };
        let target = match self.host.seat.focus {
            FocusTarget::None => None,
            FocusTarget::PointerRoot => Some(self.pointer_target()),
            FocusTarget::Window(window) => Some(window),
        };
        let xi2_evtype = if press {
            crate::xinput::KEY_PRESS
        } else {
            crate::xinput::KEY_RELEASE
        };
        let grab_before = if self.replay_ignore & 2 != 0 {
            None
        } else {
            self.host.seat.keyboard_grab
        };
        let mut delivered_passive = false;
        if let Some(target) = target {
            let xi2_grab_before = self.xi2_grab_for(crate::xinput::MASTER_KEYBOARD).is_some();
            self.emit_xi2_device(
                xi2_evtype,
                u32::from(keycode),
                crate::xinput::MASTER_KEYBOARD,
                target,
                Vec::new(),
                if press { press_id } else { None },
            );
            let xi2_grab_handled =
                xi2_grab_before || self.xi2_grab_for(crate::xinput::MASTER_KEYBOARD).is_some();
            let core_route = if xi2_grab_handled {
                None
            } else {
                self.key_route(target, mask)
            };
            if let Some((window, owner)) = core_route {
                let recipients = match owner {
                    Some(client) => vec![client],
                    None => self.window_selectors(window, mask),
                };
                if !recipients.is_empty() {
                    if let Some(origin) = self.window_root_origin(window) {
                        let record_grab_generation = grab_before.map(|grab| grab.generation);
                        let root = self.root;
                        let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
                        let time = self.host.seat.time_ms;
                        for target in recipients {
                            self.send_event(target, None, |order, sequence| {
                                key_button_motion_event(
                                    order,
                                    kind,
                                    keycode,
                                    sequence,
                                    time,
                                    root,
                                    window,
                                    0,
                                    (pointer.0 as i16, pointer.1 as i16),
                                    ((pointer.0 - origin.0) as i16, (pointer.1 - origin.1) as i16),
                                    state,
                                )
                            });
                            let delivered = self
                                .clients
                                .get(&target)
                                .map(|client| {
                                    client.state == ClientState::Active && !client.overflow
                                })
                                .unwrap_or(false);
                            if delivered
                                && self.replay_ignore & 2 == 0
                                && grab_before.map(|grab| grab.owner) == Some(target)
                            {
                                self.keyboard_reported_generation =
                                    grab_before.map(|grab| grab.generation);
                            }
                            if let Some(press_id) = press_id {
                                if press && delivered {
                                    self.record_press_recipient(
                                        press_id,
                                        target,
                                        window,
                                        PressFamily::Core,
                                        crate::xinput::MASTER_KEYBOARD,
                                        crate::xinput::MASTER_KEYBOARD,
                                        None,
                                        record_grab_generation,
                                    );
                                }
                            }
                            if press
                                && delivered
                                && passive_activation.is_some()
                                && grab_before.map(|grab| grab.owner) == Some(target)
                            {
                                delivered_passive = true;
                            }
                        }
                    }
                }
            }
        }
        if press && delivered_passive {
            if let Some(generation) = passive_activation {
                let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
                let time = self.host.seat.time_ms;
                let record = match press_id {
                    Some(press_id) => InputRecord::TrackedKeyPress {
                        press_id,
                        keycode,
                        x: pointer.0,
                        y: pointer.1,
                        time,
                        host_time_ms: self.host.seat.host_time_ms,
                    },
                    None => InputRecord::KeyPress {
                        keycode,
                        x: pointer.0,
                        y: pointer.1,
                        time,
                        host_time_ms: self.host.seat.host_time_ms,
                    },
                };
                if let Some(grab) = self.host.seat.keyboard_grab.as_mut() {
                    if grab.generation == generation && grab.keyboard_mode == 0 {
                        grab.keyboard_freeze_event = Some(record);
                    }
                }
            }
        }
        if !press && self.input_pairing {
            let ends = self
                .host
                .seat
                .keyboard_grab
                .map(|grab| {
                    grab.passive
                        && (grab.trigger_key == Some(keycode)
                            || (grab.trigger_key.is_none() && self.host.seat.keys.is_empty()))
                })
                .unwrap_or(false);
            if ends {
                self.host.seat.set_keyboard_grab(None);
            }
        }
    }

    fn window_selects(&self, window: u32, mask: u32) -> bool {
        self.windows
            .get(&window)
            .map(|record| record.selections.values().any(|value| value & mask != 0))
            .unwrap_or(false)
    }

    /// Selection of one client on one window, used for grab delivery.
    pub(crate) fn window_selects_for(&self, client: ClientId, window: u32, mask: u32) -> bool {
        self.windows
            .get(&window)
            .and_then(|record| record.selections.get(&client))
            .map(|value| value & mask != 0)
            .unwrap_or(false)
    }

    pub(crate) fn window_selectors(&self, window: u32, mask: u32) -> Vec<ClientId> {
        self.windows
            .get(&window)
            .map(|record| {
                record
                    .selections
                    .iter()
                    .filter(|(client, value)| {
                        **value & mask != 0
                            && self
                                .clients
                                .get(client)
                                .map(|entry| entry.state == ClientState::Active)
                                .unwrap_or(false)
                    })
                    .map(|(client, _)| *client)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn deliver_to_window<F>(&mut self, window: u32, mask: u32, mut encode: F)
    where
        F: FnMut(ByteOrder, u16) -> [u8; 32],
    {
        let targets: Vec<ClientId> = self
            .windows
            .get(&window)
            .map(|record| {
                record
                    .selections
                    .iter()
                    .filter(|(_, value)| **value & mask != 0)
                    .map(|(client, _)| *client)
                    .collect()
            })
            .unwrap_or_default();
        for target in targets {
            self.send_event(target, None, |order, sequence| encode(order, sequence));
        }
    }

    // ------------------------------------------------------------------- focus

    pub(crate) fn set_focus(&mut self, target: FocusTarget) {
        let old = self.host.seat.focus;
        if old == target {
            return;
        }
        if let FocusTarget::Window(window) = old {
            if self.windows.contains_key(&window) {
                self.emit_focus(window, FOCUS_OUT, NOTIFY_NONLINEAR, NOTIFY_NORMAL);
            }
        }
        self.host.seat.focus = target;
        match target {
            FocusTarget::Window(window) => {
                self.emit_focus(window, FOCUS_IN, NOTIFY_NONLINEAR, NOTIFY_NORMAL)
            }
            FocusTarget::PointerRoot => {
                let pointer = self.pointer_target();
                self.emit_focus(pointer, FOCUS_IN, NOTIFY_NONLINEAR, NOTIFY_NORMAL);
            }
            FocusTarget::None => {}
        }
    }

    fn revalidate_focus(&mut self) {
        let FocusTarget::Window(window) = self.host.seat.focus else {
            return;
        };
        if self.window_viewable(window) {
            return;
        }
        if self.windows.contains_key(&window) {
            self.emit_focus(window, FOCUS_OUT, NOTIFY_NONLINEAR, NOTIFY_NORMAL);
        }
        let revert = self.host.seat.revert;
        let next = match revert {
            RevertTo::None => FocusTarget::None,
            RevertTo::PointerRoot => FocusTarget::PointerRoot,
            RevertTo::Parent => {
                let mut current = self.windows.get(&window).map(|record| record.parent);
                let mut found = FocusTarget::None;
                while let Some(candidate) = current {
                    if self.window_viewable(candidate) {
                        found = FocusTarget::Window(candidate);
                        break;
                    }
                    if candidate == self.root {
                        break;
                    }
                    current = self.windows.get(&candidate).map(|record| record.parent);
                }
                found
            }
        };
        self.host.seat.focus = next;
        match next {
            FocusTarget::Window(window) => {
                self.emit_focus(window, FOCUS_IN, NOTIFY_NONLINEAR, NOTIFY_NORMAL)
            }
            FocusTarget::PointerRoot => {
                let pointer = self.pointer_target();
                self.emit_focus(pointer, FOCUS_IN, NOTIFY_NONLINEAR, NOTIFY_NORMAL);
            }
            FocusTarget::None => {}
        }
    }

    pub(crate) fn drop_grabs_on(&mut self, window: u32) {
        if self
            .host
            .seat
            .pointer_grab
            .map(|grab| grab.window == window)
            .unwrap_or(false)
        {
            self.host.seat.pointer_grab = None;
            self.host.seat.pointer_allow_one = false;
        }
        if self
            .host
            .seat
            .keyboard_grab
            .map(|grab| grab.window == window)
            .unwrap_or(false)
        {
            self.host.seat.keyboard_grab = None;
            self.host.seat.keyboard_allow_one = false;
        }
    }

    pub(crate) fn set_input_focus(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_set_input_focus_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 42, 0, error);
                return;
            }
        };
        if !self.host.seat.active {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, 0, 42, 0);
            return;
        }
        let Some(revert) = RevertTo::from_wire(request.revert_to) else {
            self.send_error(id, ERROR_VALUE, sequence, request.revert_to as u32, 42, 0);
            return;
        };
        let target = match FocusTarget::from_wire(request.focus) {
            FocusTarget::Window(window) if !self.windows.contains_key(&window) => {
                self.send_error(id, ERROR_WINDOW, sequence, window, 42, 0);
                return;
            }
            FocusTarget::Window(window) => {
                if !self.window_viewable(window) {
                    self.send_error(id, ERROR_MATCH, sequence, window, 42, 0);
                    return;
                }
                FocusTarget::Window(window)
            }
            other => other,
        };
        self.host.seat.revert = revert;
        self.set_focus(target);
    }

    pub(crate) fn get_input_focus(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        if let Err(error) = decode_get_input_focus_request(order, frame) {
            self.send_wire_error(id, order, sequence, 43, 0, error);
            return;
        }
        let (focus, revert) = self.host.seat.reported_focus();
        let reply = GetInputFocusReply {
            revert_to: revert,
            focus,
        };
        match encode_get_input_focus_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 43, 0, error),
        }
    }

    pub(crate) fn query_pointer(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_query_pointer_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 38, 0, error);
                return;
            }
        };
        let Some(origin) = self.window_root_origin(request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, 38, 0);
            return;
        };
        let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
        let win_x = pointer.0 - origin.0;
        let win_y = pointer.1 - origin.1;
        let child = self.translate_child(request.window, win_x, win_y);
        let mask = if self.host.seat.active {
            self.host.seat.state_mask()
        } else {
            0
        };
        let reply = QueryPointerReply {
            same_screen: 1,
            root: self.root,
            child,
            root_x: pointer.0 as i16,
            root_y: pointer.1 as i16,
            win_x: win_x as i16,
            win_y: win_y as i16,
            mask,
        };
        match encode_query_pointer_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 38, 0, error),
        }
    }

    pub(crate) fn query_keymap(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        if let Err(error) = decode_query_keymap_request(order, frame) {
            self.send_wire_error(id, order, sequence, 44, 0, error);
            return;
        }
        let mut keys = vec![0u8; 32];
        if self.host.seat.active {
            for keycode in &self.host.seat.keys {
                let index = *keycode as usize;
                keys[index / 8] |= 1 << (index % 8);
            }
        }
        let reply = QueryKeymapReply { keys };
        match encode_query_keymap_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 44, 0, error),
        }
    }

    /// `GetPointerMapping` (117): the single seat's X button mapping in wire
    /// order (C-172).  Buttons 1-5 map to themselves; the read changes no
    /// state and emits no event, and no remapping or XTEST injection exists.
    pub(crate) fn get_pointer_mapping(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        if let Err(error) = decode_get_pointer_mapping_request(order, frame) {
            self.send_wire_error(id, order, sequence, 117, 0, error);
            return;
        }
        let reply = GetPointerMappingReply {
            map: vec![1, 2, 3, 4, 5],
        };
        match encode_get_pointer_mapping_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 117, 0, error),
        }
    }

    /// `GetKeyboardMapping` (101): the fixed core keysyms for the requested
    /// keycode span (C-180).  Both the first keycode and the span must fit the
    /// setup range 8-255; the reply carries two levels per keycode.  The read
    /// changes no state and emits no event.
    pub(crate) fn get_keyboard_mapping(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let width = if self.host_input_enabled() {
            self.host_input.keymap.num_groups.saturating_mul(2)
        } else {
            2
        };
        let request = match decode_get_keyboard_mapping_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 101, 0, error);
                return;
            }
        };
        if request.first_keycode < crate::xkb::MIN_KEYCODE {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.first_keycode as u32,
                101,
                0,
            );
            return;
        }
        // An empty read names no span; otherwise the last keycode must stay in
        // the setup range (C-180).
        if request.count > 0
            && request.first_keycode as u16 + request.count as u16 - 1
                > crate::xkb::MAX_KEYCODE as u16
        {
            self.send_error(id, ERROR_VALUE, sequence, request.count as u32, 101, 0);
            return;
        }
        let mut keysyms = Vec::with_capacity(request.count as usize * usize::from(width));
        for offset in 0..request.count {
            let keycode = request.first_keycode + offset;
            if self.host_input_enabled() {
                for group in 0..self.host_input.keymap.num_groups {
                    keysyms
                        .extend_from_slice(&self.host_input.keymap.level_symbols(keycode, group));
                }
            } else {
                keysyms.extend_from_slice(&crate::xkb::core_keysyms(keycode));
            }
        }
        let reply = GetKeyboardMappingReply {
            keysyms_per_keycode: width,
            keysyms,
        };
        match encode_get_keyboard_mapping_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 101, 0, error),
        }
    }

    /// `GetModifierMapping` (119): the fixed C-89 modifier rows, two keycodes
    /// per modifier and zero padding (C-179).  The read changes no state and
    /// emits no event.
    pub(crate) fn get_modifier_mapping(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        if let Err(error) = decode_get_modifier_mapping_request(order, frame) {
            self.send_wire_error(id, order, sequence, 119, 0, error);
            return;
        }
        if self.host_input_enabled() {
            let mut rows = vec![Vec::new(); 8];
            for keycode in crate::xkb::MIN_KEYCODE..=crate::xkb::MAX_KEYCODE {
                let real_mods = self.host_input.keymap.real_mods(keycode);
                for (index, row) in rows.iter_mut().enumerate() {
                    if real_mods & (1 << index) != 0 {
                        row.push(keycode);
                    }
                }
            }
            let width = rows.iter().map(Vec::len).max().unwrap_or(0) as u8;
            let mut keycodes = Vec::with_capacity(rows.len() * usize::from(width));
            for row in rows {
                let padding = usize::from(width) - row.len();
                keycodes.extend_from_slice(&row);
                keycodes.resize(keycodes.len() + padding, 0);
            }
            let reply = GetModifierMappingReply {
                keycodes_per_modifier: width,
                keycodes,
            };
            match encode_get_modifier_mapping_reply(order, sequence, &reply) {
                Ok(bytes) => self.queue(id, bytes),
                Err(error) => self.send_wire_error(id, order, sequence, 119, 0, error),
            }
            return;
        }
        let keycodes = crate::input::modifier_keycodes()
            .into_iter()
            .flatten()
            .collect();
        let reply = GetModifierMappingReply {
            keycodes_per_modifier: 2,
            keycodes,
        };
        match encode_get_modifier_mapping_reply(order, sequence, &reply) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 119, 0, error),
        }
    }

    pub(crate) fn grab_pointer(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_grab_pointer_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 26, 0, error);
                return;
            }
        };
        if !self.host.seat.active {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, 0, 26, 0);
            return;
        }
        if !self.windows.contains_key(&request.grab_window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.grab_window, 26, 0);
            return;
        }
        if !self.window_viewable(request.grab_window) {
            let reply = GrabPointerReply {
                status: GRAB_NOT_VIEWABLE,
            };
            match encode_grab_pointer_reply(order, sequence, &reply) {
                Ok(bytes) => self.queue(id, bytes),
                Err(error) => self.send_wire_error(id, order, sequence, 26, 0, error),
            }
            return;
        }
        if request.pointer_mode > 1 || request.keyboard_mode > 1 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.pointer_mode as u32,
                26,
                0,
            );
            return;
        }
        if request.confine_to != 0 || request.cursor != 0 {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, 0, 26, 0);
            return;
        }
        let status = if self.host.seat.pointer_grab.is_some()
            || self.host.seat.keyboard_grab.is_some()
            || self.xi2_grab_for(crate::xinput::MASTER_POINTER).is_some()
        {
            GRAB_ALREADY_GRABBED
        } else {
            let generation = self.next_grab_generation();
            let grab_time = if request.time == 0 {
                self.host.seat.host_time_ms
            } else {
                self.host.seat.host_time_for_wire(request.time)
            };
            self.host.seat.set_pointer_grab(Some(PointerGrab {
                owner: id,
                window: request.grab_window,
                owner_events: request.owner_events != 0,
                event_mask: u32::from(request.event_mask),
                passive: false,
                implicit: false,
                pointer_mode: request.pointer_mode,
                keyboard_mode: request.keyboard_mode,
                generation,
                grab_time,
                pointer_thawed: false,
                keyboard_thawed: false,
                pointer_freeze_event: None,
                keyboard_freeze_event: None,
            }));
            GRAB_SUCCESS
        };
        match encode_grab_pointer_reply(order, sequence, &GrabPointerReply { status }) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, 26, 0, error),
        }
    }

    pub(crate) fn ungrab_pointer(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        if let Err(error) = decode_ungrab_pointer_request(order, frame) {
            self.send_wire_error(id, order, sequence, 27, 0, error);
            return;
        }
        if self
            .host
            .seat
            .pointer_grab
            .map(|grab| grab.owner == id)
            .unwrap_or(false)
        {
            self.host.seat.set_pointer_grab(None);
        }
    }

    pub(crate) fn grab_keyboard(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        let request = match decode_grab_keyboard_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, 31, 0, error);
                return;
            }
        };
        if !self.host.seat.active {
            self.send_error(id, ERROR_IMPLEMENTATION, sequence, 0, 31, 0);
            return;
        }
        if !self.windows.contains_key(&request.grab_window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.grab_window, 31, 0);
            return;
        }
        if !self.window_viewable(request.grab_window) {
            self.send_error(id, ERROR_MATCH, sequence, request.grab_window, 31, 0);
            return;
        }
        if request.pointer_mode > 1 || request.keyboard_mode > 1 {
            self.send_error(
                id,
                ERROR_VALUE,
                sequence,
                request.keyboard_mode as u32,
                31,
                0,
            );
            return;
        }
        if self.host.seat.keyboard_grab.is_some()
            || self.xi2_grab_for(crate::xinput::MASTER_KEYBOARD).is_some()
        {
            self.send_error(id, ERROR_ACCESS, sequence, 0, 31, 0);
            return;
        }
        let generation = self.next_grab_generation();
        let grab_time = if request.time == 0 {
            self.host.seat.host_time_ms
        } else {
            self.host.seat.host_time_for_wire(request.time)
        };
        self.host.seat.set_keyboard_grab(Some(KeyboardGrab {
            owner: id,
            window: request.grab_window,
            owner_events: request.owner_events != 0,
            passive: false,
            pointer_mode: request.pointer_mode,
            keyboard_mode: request.keyboard_mode,
            trigger_key: None,
            generation,
            grab_time,
            pointer_thawed: false,
            keyboard_thawed: false,
            keyboard_freeze_event: None,
        }));
    }

    pub(crate) fn ungrab_keyboard(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) {
        if let Err(error) = decode_ungrab_keyboard_request(order, frame) {
            self.send_wire_error(id, order, sequence, 32, 0, error);
            return;
        }
        if self
            .host
            .seat
            .keyboard_grab
            .map(|grab| grab.owner == id)
            .unwrap_or(false)
        {
            self.host.seat.set_keyboard_grab(None);
        }
    }

    // ------------------------------------------------------------ frame returns

    /// Pixels of a delivered frame lease (C-17).  `pop_host_event` moves the
    /// buffer into the lease, so the returned event carries no pixels.
    pub fn frame_pixels(&self, token: u64) -> Option<&[u8]> {
        self.host
            .leases
            .get(&token)
            .map(|lease| lease.pixels.as_slice())
    }

    /// Surface-local damage of one delivered snapshot, valid until its token
    /// returns (C-X04-FRAME).
    pub fn lease_damage(&self, token: u64) -> Option<&[Damage]> {
        self.host
            .leases
            .get(&token)
            .map(|lease| lease.damage.as_slice())
    }

    pub fn finish_frame(&mut self, token: u64) -> Status {
        match self.host.finish_frame(token) {
            Ok((retired, surface)) => {
                if retired {
                    Status::Stale
                } else {
                    // Freed credit delivers damage retained while the bound
                    // was exhausted (C-17).
                    if !self.host.stopped && !self.host.fatal {
                        self.refresh_surface(surface);
                        self.wake_base_fallbacks();
                    }
                    Status::Ok
                }
            }
            Err(()) => Status::NotFound,
        }
    }

    /// Return one delivered v2 lease (C-X04-FRAME, C-X03-ABI).  `FRAME`
    /// accepts only `release_sync_fd == -1`; `BUFFER` accepts `-1` or a valid
    /// release fence descriptor whose charge and storage stay until it is
    /// ready.  A known token with an unusable descriptor returns `V2_INVALID`
    /// and keeps the lease and the caller's fd.
    pub fn finish_lease_v2(&mut self, token: u64, release_sync_fd: i32) -> u32 {
        let Some(lease) = self.host.leases.get(&token) else {
            return crate::wm::V2_NOT_FOUND;
        };
        if lease.kind == LeaseKind::Frame {
            if release_sync_fd != -1 {
                return crate::wm::V2_INVALID;
            }
            let (_, retired, _) = self.host.finish_lease(token).expect("lease exists");
            // A freed snapshot delivers the accumulated damage without new
            // drawing (frame storage).  A retired ticket releases the same
            // bytes, so the replacement Surface's deferred first frame is
            // retried here too.
            if !self.host.stopped && !self.host.fatal {
                self.resume_gpu_presents();
                self.retry_pending_frames();
                self.wake_base_fallbacks();
            }
            return if retired {
                crate::wm::V2_STALE
            } else {
                crate::wm::V2_OK
            };
        }
        let pending_fd = if release_sync_fd == -1 {
            None
        } else {
            // Production accepts only a real kernel sync_file; pipes, memfds,
            // shared fences and anonymous inodes are rejected before the
            // caller's descriptor or lease is touched (C-X03-ABI, C-X03-WIRE).
            if !crate::gpu::is_valid_release_fence_fd(release_sync_fd) {
                return crate::wm::V2_INVALID;
            }
            // SAFETY: the descriptor was validated live above; ownership
            // transfers to the library on a settled return.
            Some(unsafe { std::os::fd::OwnedFd::from_raw_fd(release_sync_fd) })
        };
        let Some((retired, surface, snapshot)) = self.host.finish_buffer_lease(token) else {
            return crate::wm::V2_NOT_FOUND;
        };
        self.cancel_fallback_reservation(token);
        if let Some(fd) = pending_fd {
            self.gpu
                .pending_releases
                .push(crate::gpu::PendingRelease { fd, snapshot });
        } else if let Some(snapshot) = snapshot {
            let now = self.display_now_ns();
            self.gpu.retain_unsettled_snapshot(snapshot, now);
        }
        self.refresh_poll_timer();
        if self.gpu.fallback_poll_ready(self.display_now_ns())
            || self
                .present_work
                .iter()
                .any(|work| work.base_fallback.is_some())
        {
            self.wake();
        }
        let _ = surface;
        self.resume_gpu_presents();
        if !self.host.stopped && !self.host.fatal {
            self.retry_pending_frames();
        }
        if retired {
            crate::wm::V2_STALE
        } else {
            crate::wm::V2_OK
        }
    }

    /// On-demand full-damage CPU `FRAME` for one delivered `BUFFER` token
    /// (C-X03-FALLBACK).  The original read ticket stays open; the returned
    /// sequence is written only once the `FRAME` is actually queued.
    pub fn buffer_fallback_v2(&mut self, token: u64, sequence_out: &mut u64) -> u32 {
        let Some(lease) = self.host.leases.get(&token) else {
            return crate::wm::V2_NOT_FOUND;
        };
        if lease.kind == LeaseKind::Frame {
            return crate::wm::V2_INVALID;
        }
        if self.gpu.fallback_used.contains(&token) {
            return crate::wm::V2_NOT_FOUND;
        }
        let surface = lease.surface;
        let retired = lease.retired;
        let snapshot = match lease.snapshot.as_ref() {
            Some(snapshot) => std::rc::Rc::clone(snapshot),
            None => return crate::wm::V2_NOT_FOUND,
        };
        if let Some(job) = self.gpu.fallback_jobs.get(&token) {
            match &job.state {
                crate::gpu::FallbackState::Reading => {
                    let now = self.display_now_ns();
                    if now.saturating_sub(job.registered_ns) >= crate::sync::WAIT_DEADLINE_NS {
                        if let Some(job) = self.gpu.fallback_jobs.get_mut(&token) {
                            job.state = crate::gpu::FallbackState::Invalid;
                        }
                        self.gpu.cancel_fallback_worker(token);
                        self.reconcile_fallback_reservations();
                        return crate::wm::V2_INVALID;
                    }
                    // The readback advances on poll readiness in
                    // `advance_fallbacks`; this ABI entry never blocks on the
                    // device (C-X03-FALLBACK).
                    return crate::wm::V2_AGAIN;
                }
                crate::gpu::FallbackState::Invalid => return crate::wm::V2_INVALID,
                crate::gpu::FallbackState::Pending => {
                    let now = self.display_now_ns();
                    if now.saturating_sub(job.registered_ns) >= crate::sync::WAIT_DEADLINE_NS {
                        if let Some(job) = self.gpu.fallback_jobs.get_mut(&token) {
                            job.state = crate::gpu::FallbackState::Invalid;
                        }
                        self.gpu.cancel_fallback_worker(token);
                        self.reconcile_fallback_reservations();
                        return crate::wm::V2_INVALID;
                    }
                    return crate::wm::V2_AGAIN;
                }
                crate::gpu::FallbackState::Stale => return crate::wm::V2_STALE,
                crate::gpu::FallbackState::Ready(_) => {}
            }
        }
        let superseded = retired
            || match self.host.surfaces.get(&surface) {
                None => true,
                Some(record) => {
                    !record.mapped
                        || !record.announced
                        || record.frame_sequence > snapshot.frame_sequence
                }
            };
        if superseded {
            self.mark_fallback_stale(token);
            return crate::wm::V2_STALE;
        }
        if !self.gpu.fallback_jobs.contains_key(&token) {
            let Some(record) = self.host.surfaces.get(&surface) else {
                return crate::wm::V2_STALE;
            };
            let bytes = (record.rect.width as usize)
                .checked_mul(record.rect.height as usize)
                .and_then(|count| count.checked_mul(4));
            let Some(bytes) = bytes else {
                return crate::wm::V2_LIMIT;
            };
            if !self.host.reserve_fallback_frame(surface, bytes) {
                return crate::wm::V2_LIMIT;
            }
            let now = self.display_now_ns();
            self.gpu.fallback_jobs.insert(
                token,
                crate::gpu::FallbackJob {
                    surface,
                    snapshot: Some(snapshot),
                    reserved_bytes: bytes,
                    registered_ns: now,
                    state: crate::gpu::FallbackState::Reading,
                    released: false,
                    completion: None,
                    signal: None,
                    cancel: None,
                    hold: Default::default(),
                    pbo: None,
                    queued: None,
                },
            );
            if self.gpu.fallback_poll_ready(now) {
                self.wake();
            }
            self.refresh_poll_timer();
            return crate::wm::V2_AGAIN;
        }
        if self.wm.events.len() >= self.host.limits.max_pending_events {
            return crate::wm::V2_AGAIN;
        }
        let Some(pixels) = self
            .gpu
            .fallback_jobs
            .get(&token)
            .and_then(|job| match &job.state {
                crate::gpu::FallbackState::Ready(pixels) => Some(pixels.clone()),
                _ => None,
            })
        else {
            return crate::wm::V2_AGAIN;
        };
        let Some((xid, window_generation, window_owner_ref, width, height, format)) =
            self.host.surfaces.get(&surface).map(|record| {
                (
                    record.xid,
                    record.window_generation,
                    record.window_owner_ref,
                    record.rect.width,
                    record.rect.height,
                    record.format,
                )
            })
        else {
            self.mark_fallback_stale(token);
            return crate::wm::V2_STALE;
        };
        if pixels.len() != width as usize * height as usize * 4 {
            self.mark_fallback_stale(token);
            return crate::wm::V2_STALE;
        }
        // The FRAME must not overtake committed lifecycle notifications
        // already waiting behind the host queue (C-X03-FALLBACK).
        if !self.wm.backlog.is_empty() || !self.wm.policy_backlog.is_empty() {
            return crate::wm::V2_AGAIN;
        }
        let Some((frame_token, frame_sequence)) = self.host.commit_reserved_fallback_frame(surface)
        else {
            self.mark_fallback_stale(token);
            return crate::wm::V2_STALE;
        };
        let frame = Arc::new(pixels);
        let event = V2Event::Frame(crate::wm::SoftwareFrame {
            instance_generation: self.wm.instance_generation,
            surface: surface.0,
            xid,
            window_generation,
            window_owner_ref,
            frame_sequence,
            format,
            width,
            height,
            stride: width * 4,
            byte_len: frame.len() as u64,
            token: frame_token,
            pixels: frame,
            damage: vec![Damage {
                x: 0,
                y: 0,
                width,
                height,
            }],
        });
        if !self.push_v2_event(event) {
            // The queue room check above makes this unreachable; keep the
            // reserved slot for a later retry if the queue shrank anyway.
            return crate::wm::V2_AGAIN;
        }
        self.gpu.fallback_jobs.remove(&token);
        self.gpu.fallback_used.insert(token);
        self.wake();
        self.refresh_poll_timer();
        *sequence_out = frame_sequence;
        crate::wm::V2_OK
    }

    /// Mark any unresolved fallback of a surface stale and return its reserved
    /// software frame slot (C-X03-FALLBACK).
    pub(crate) fn stale_fallbacks_for_surface(&mut self, surface: SurfaceId) {
        self.gpu.stale_fallbacks_for_surface(surface);
        self.reconcile_fallback_reservations();
    }

    fn mark_fallback_stale(&mut self, token: u64) {
        let mut release = None;
        if let Some(job) = self.gpu.fallback_jobs.get_mut(&token) {
            if !matches!(job.state, crate::gpu::FallbackState::Invalid) {
                job.state = crate::gpu::FallbackState::Stale;
            }
            if !job.released {
                job.released = true;
                release = Some((job.surface, job.reserved_bytes));
            }
        }
        if let Some((surface, bytes)) = release {
            self.host.release_fallback_frame(surface, bytes);
        }
    }

    fn reconcile_fallback_reservations(&mut self) {
        let mut pending = Vec::new();
        for job in self.gpu.fallback_jobs.values_mut() {
            if !job.released
                && matches!(
                    job.state,
                    crate::gpu::FallbackState::Invalid | crate::gpu::FallbackState::Stale
                )
            {
                job.released = true;
                pending.push((job.surface, job.reserved_bytes));
            }
        }
        for (surface, bytes) in pending {
            self.host.release_fallback_frame(surface, bytes);
        }
    }

    fn cancel_fallback_reservation(&mut self, token: u64) {
        let Some(job) = self.gpu.take_fallback(token) else {
            return;
        };
        if !job.released {
            self.host
                .release_fallback_frame(job.surface, job.reserved_bytes);
        }
        if let Some(snapshot) = job.snapshot {
            if snapshot.acquire_ready() {
                return;
            }
            self.gpu
                .cancelled_readbacks
                .push(crate::gpu::CancelledReadback { snapshot });
        }
    }

    fn cancel_all_fallbacks(&mut self) {
        let jobs: Vec<crate::gpu::FallbackJob> = std::mem::take(&mut self.gpu.fallback_jobs)
            .into_values()
            .collect();
        for job in jobs {
            if !job.released {
                self.host
                    .release_fallback_frame(job.surface, job.reserved_bytes);
            }
            if let Some(snapshot) = job.snapshot {
                if snapshot.acquire_ready() {
                    continue;
                }
                self.gpu
                    .cancelled_readbacks
                    .push(crate::gpu::CancelledReadback { snapshot });
            }
        }
        self.gpu.cancel_pending_work();
    }

    /// Advance registered fallback readbacks and reap settled release fences.
    pub(crate) fn advance_fallbacks(&mut self) {
        let now = self.display_now_ns();
        self.gpu.advance_source_readbacks(now);
        self.release_settled_software_refunds();
        let pending_bases: Vec<(SurfaceId, crate::host::FrameBaseJob)> = self
            .host
            .surfaces
            .iter()
            .filter_map(|(id, record)| record.frame_base_job.map(|entry| (*id, entry)))
            .collect();
        for (surface, entry) in pending_bases {
            let state = self.gpu.poll_source_readback(entry.job);
            match state {
                crate::gpu::SourceReadbackState::Initiated
                | crate::gpu::SourceReadbackState::SubmittedUnproven => {}
                crate::gpu::SourceReadbackState::Ready(pixels) => {
                    self.gpu.cancel_source_readback(entry.job);
                    let current_base = self
                        .frame_base_snapshot(surface)
                        .map(|snapshot| snapshot.buffer_id());
                    let matches_entry = current_base == Some(entry.base_buffer_id);
                    let bytes = pixels.map(|pixels| {
                        let mut bytes = Vec::with_capacity(pixels.len() * 4);
                        for pixel in pixels {
                            bytes.extend_from_slice(&pixel.to_le_bytes());
                        }
                        bytes
                    });
                    let mut applied = false;
                    if let Some(record) = self.host.surfaces.get_mut(&surface) {
                        if record.mapped
                            && record.frame_base_job == Some(entry)
                            && record.window_generation == entry.generation
                            && record.rect.width == entry.width
                            && record.rect.height == entry.height
                            && matches_entry
                        {
                            record.frame_base_job = None;
                            if bytes.is_some() {
                                record.pending_frame_base = bytes;
                                record.frame_base_failed = false;
                                applied = true;
                            } else {
                                // Failure preserves the authoritative snapshot
                                // and pending damage for a later recovery.
                                record.frame_base_failed = true;
                            }
                        }
                    }
                    if applied {
                        self.refresh_surface(surface);
                    }
                }
                crate::gpu::SourceReadbackState::TimedOut => {
                    self.gpu.cancel_source_readback(entry.job);
                    if let Some(record) = self.host.surfaces.get_mut(&surface) {
                        if record.mapped
                            && record.frame_base_job == Some(entry)
                            && record.window_generation == entry.generation
                            && record.rect.width == entry.width
                            && record.rect.height == entry.height
                        {
                            record.frame_base_job = None;
                            record.frame_base_failed = true;
                        }
                    }
                }
            }
        }
        let awaiting_base: Vec<SurfaceId> = self
            .host
            .surfaces
            .iter()
            .filter(|(id, record)| {
                record.mapped
                    && !record.damage.is_empty()
                    && record.frame.is_none()
                    && record.frame_base_job.is_none()
                    && record.pending_frame_base.is_none()
                    && !record.frame_base_failed
                    && !record.present_base_fallback
                    && self
                        .frame_base_snapshot(**id)
                        .is_some_and(|snapshot| snapshot.acquire_ready())
            })
            .map(|(id, _)| *id)
            .collect();
        for surface in awaiting_base {
            self.refresh_surface(surface);
        }
        self.gpu.advance_fallbacks(now);
        self.reconcile_fallback_reservations();
    }

    pub(crate) fn clear_frame_base(&mut self, surface: SurfaceId) {
        let entry = self.host.surfaces.get_mut(&surface).and_then(|record| {
            record.pending_frame_base = None;
            record.frame_base_failed = false;
            record.present_base_fallback = false;
            record.frame_base_job.take()
        });
        if let Some(entry) = entry {
            self.gpu.cancel_source_readback(entry.job);
        }
    }

    /// Acquire descriptors whose readiness unblocks a mixed-content frame.
    pub(crate) fn pending_frame_base_fds(&self) -> Vec<std::os::fd::RawFd> {
        let mut fds: Vec<std::os::fd::RawFd> = self
            .host
            .surfaces
            .iter()
            .filter(|(_, record)| {
                record.mapped
                    && !record.damage.is_empty()
                    && record.frame.is_none()
                    && record.frame_base_job.is_none()
                    && record.pending_frame_base.is_none()
                    && !record.frame_base_failed
                    && !record.present_base_fallback
            })
            .filter_map(|(id, _)| self.frame_base_snapshot(*id))
            .filter(|snapshot| !snapshot.acquire_ready())
            .filter_map(|snapshot| snapshot.acquire_fd_raw())
            .collect();
        fds.extend(
            self.present_work
                .iter()
                .filter_map(|work| work.base_fallback.as_ref())
                .filter(|fallback| fallback.base_bytes.is_none() && fallback.base_job.is_none())
                .filter(|fallback| !fallback.snapshot.acquire_ready())
                .filter_map(|fallback| fallback.snapshot.acquire_fd_raw()),
        );
        fds
    }

    /// Deliver retained damage for every surface the pool or credit bound
    /// deferred, without waiting for another drawing request.
    pub fn retry_pending_frames(&mut self) {
        let pending: Vec<SurfaceId> = self
            .host
            .surfaces
            .iter()
            .filter(|(_, record)| record.mapped && !record.damage.is_empty())
            .map(|(id, _)| *id)
            .collect();
        for surface in pending {
            self.refresh_surface(surface);
        }
    }

    // ------------------------------------------------------------------ teardown

    pub fn stop_instance(&mut self) -> Status {
        if self.host.fatal {
            return Status::Ok;
        }
        if self.host.stopped {
            return Status::Ok;
        }
        self.close_all_clients();
        self.retain_all_queued_buffer_snapshots();
        self.wm.events.clear();
        self.clear_pending_lifecycle();
        self.present_cancel_all();
        self.gpu.stale_all_fallbacks();
        self.cancel_all_fallbacks();
        self.host.retire_all();
        self.host.seat = Default::default();
        self.clear_presses();
        self.replay_ignore = 0;
        self.host.stopped = true;
        Status::Ok
    }

    pub fn enter_fatal(&mut self) {
        if self.host.fatal {
            return;
        }
        self.close_all_clients();
        self.retain_all_queued_buffer_snapshots();
        self.wm.events.clear();
        self.clear_pending_lifecycle();
        self.present_cancel_all();
        self.gpu.stale_all_fallbacks();
        self.cancel_all_fallbacks();
        self.host.retire_all();
        self.host.seat = Default::default();
        self.clear_presses();
        self.replay_ignore = 0;
        self.host.fatal = true;
        self.host.stopped = false;
    }

    fn close_all_clients(&mut self) {
        // Termination is not a disconnect: a connection held back by the
        // lifecycle budget still has to close before `destroy` succeeds
        // (C-19, C-V2-LIFECYCLE termination).
        let ids: Vec<ClientId> = self.clients.keys().copied().collect();
        for id in ids {
            self.drop_client_now(id);
        }
        self.reap();
    }

    /// Borrowed level-triggered descriptor, or -1 when not embedded.
    pub fn poll_descriptor(&self) -> i32 {
        self.poll
            .as_ref()
            .map(|poll| poll.as_raw_fd())
            .unwrap_or(-1)
    }

    /// ABI major this instance was created with: 2 selects the v2 event
    /// stream, 1 keeps the v1 CPU lease stream.
    pub fn abi_major(&self) -> u32 {
        self.abi_major
    }

    pub fn is_stopped(&self) -> bool {
        self.host.stopped
    }

    pub fn is_failed(&self) -> bool {
        self.host.fatal
    }

    pub fn leases_outstanding(&self) -> usize {
        self.host.outstanding_leases()
            + self.gpu.pending_releases.len()
            + self.gpu.cancelled_readbacks_pending()
            + self.gpu.base_readers_outstanding()
            + self.gpu.cancelled_pbo_readbacks_pending()
            + self.gpu.retired_worker_readbacks_pending()
            + self.gpu.source_readback_readers_pending()
            + self.deferred_source_ends.len()
    }

    /// Test harness hook: `(software_bytes, frame_pool_bytes,
    /// v2_queued_frames, leases)` so tests can assert budgets stay unchanged.
    pub fn test_software_budget(&self) -> (usize, usize, usize, usize) {
        (
            self.retained_bytes_used,
            self.host.frame_pool_used(),
            self.host.v2_queued_frames,
            self.host.leases.len(),
        )
    }

    /// Test harness hook: identity of the queued undelivered v2 BUFFER for a
    /// window's Surface as `(token, frame_sequence, present_serial)`.
    pub fn test_queued_v2_buffer_identity(&self, window: u32) -> Option<(u64, u64, u32)> {
        let (surface, _) = self.surface_for_window(window)?;
        self.wm
            .events
            .iter()
            .find_map(|queued| match &queued.event {
                crate::wm::V2Event::Buffer(event) if event.surface == surface.0 => {
                    Some((event.token, event.frame_sequence, event.present_serial))
                }
                _ => None,
            })
    }

    /// Reap settled release fences and internal readers before a destroy
    /// attempt (C-19); no fence is synthesised as ready (C-X03-BUDGET).
    pub fn reap_for_destroy(&mut self) {
        self.gpu.reap_pending_releases();
        self.advance_fallbacks();
        self.advance_deferred_source_ends();
    }
}

/// Clamp one exported ARGB snapshot to the premultiplied invariant the host
/// decodes from `format` alone: a channel never exceeds `Alpha`, and a zero
/// `Alpha` contributes zero colour (C-X04-FRAME).  Core drawing can write
/// arbitrary bits into a depth-32 drawable, so the snapshot is normalised
/// instead of trusting them; already-premultiplied samples are unchanged.
pub(crate) fn premultiply_export(pixels: &mut [u8]) {
    for pixel in pixels.chunks_exact_mut(4) {
        let alpha = pixel[3];
        if alpha == 0 {
            pixel[0] = 0;
            pixel[1] = 0;
            pixel[2] = 0;
        } else {
            for channel in &mut pixel[..3] {
                if *channel > alpha {
                    *channel = alpha;
                }
            }
        }
    }
}

impl Server {
    pub(crate) fn emit_host_core_pointer(
        &mut self,
        kind: u8,
        detail: u8,
        mask: u32,
    ) -> Vec<(ClientId, u32)> {
        let target = self.pointer_target();
        let state = self.host.seat.state_mask();
        let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
        self.emit_host_core_pointer_at(kind, detail, mask, target, state, pointer)
    }

    pub(crate) fn emit_host_core_pointer_at(
        &mut self,
        kind: u8,
        detail: u8,
        mask: u32,
        pointer_window: u32,
        state: u16,
        pointer: (i32, i32),
    ) -> Vec<(ClientId, u32)> {
        let mut delivered = Vec::new();
        let grab_before = self.host.seat.pointer_grab;
        let mut passive_generation = None;
        if kind == 4 && self.replay_ignore & 1 == 0 && grab_before.is_none() {
            if let Some(grab) = self.passive_button_grab_at(detail, state, pointer_window) {
                let generation = self.next_grab_generation();
                self.host.seat.set_pointer_grab(Some(PointerGrab {
                    owner: grab.owner,
                    window: grab.window,
                    owner_events: grab.owner_events,
                    event_mask: u32::from(grab.event_mask),
                    passive: true,
                    implicit: false,
                    pointer_mode: grab.pointer_mode,
                    keyboard_mode: grab.keyboard_mode,
                    generation,
                    grab_time: self.host.seat.host_time_ms,
                    pointer_thawed: false,
                    keyboard_thawed: false,
                    pointer_freeze_event: None,
                    keyboard_freeze_event: None,
                }));
                passive_generation = Some(generation);
            }
        }
        let Some((window, owner)) = self.pointer_route_at(mask, pointer_window) else {
            return delivered;
        };
        let recipients = match owner {
            Some(client) => vec![client],
            None => self.window_selectors(window, mask),
        };
        if kind == 4
            && (self.input_pairing || self.host_input_enabled())
            && self.replay_ignore & 1 == 0
            && self.host.seat.pointer_grab.is_none()
            && !recipients.is_empty()
        {
            let owner_client = recipients[0];
            let selection = self
                .windows
                .get(&window)
                .and_then(|record| record.selections.get(&owner_client))
                .copied()
                .unwrap_or(0);
            let generation = self.next_grab_generation();
            self.host.seat.set_pointer_grab(Some(PointerGrab {
                owner: owner_client,
                window,
                owner_events: selection & (1 << 24) != 0,
                event_mask: selection,
                passive: false,
                implicit: true,
                pointer_mode: 1,
                keyboard_mode: 1,
                generation,
                grab_time: self.host.seat.host_time_ms,
                pointer_thawed: false,
                keyboard_thawed: false,
                pointer_freeze_event: None,
                keyboard_freeze_event: None,
            }));
        }
        let Some(origin) = self.window_root_origin(window) else {
            return delivered;
        };
        let root = self.root;
        let time = self.host.seat.time_ms;
        for target in recipients {
            self.send_event(target, None, |order, sequence| {
                key_button_motion_event(
                    order,
                    kind,
                    detail,
                    sequence,
                    time,
                    root,
                    window,
                    0,
                    (pointer.0 as i16, pointer.1 as i16),
                    ((pointer.0 - origin.0) as i16, (pointer.1 - origin.1) as i16),
                    state,
                )
            });
            let ok = self
                .clients
                .get(&target)
                .map(|client| client.state == ClientState::Active && !client.overflow)
                .unwrap_or(false);
            if ok {
                if passive_generation.is_some() && owner == Some(target) {
                    self.pointer_reported_generation = passive_generation;
                }
                delivered.push((target, window));
            }
        }
        delivered
    }

    pub(crate) fn emit_host_core_key(
        &mut self,
        keycode: u8,
        press: bool,
        state: u16,
    ) -> Vec<(ClientId, u32)> {
        let target = match self.host.seat.focus {
            FocusTarget::None => return Vec::new(),
            FocusTarget::PointerRoot => self.pointer_target(),
            FocusTarget::Window(window) => window,
        };
        let pointer = (self.host.seat.pointer_x, self.host.seat.pointer_y);
        self.emit_host_core_key_at(keycode, press, state, target, pointer)
    }

    pub(crate) fn emit_host_core_key_at(
        &mut self,
        keycode: u8,
        press: bool,
        state: u16,
        target: u32,
        pointer: (i32, i32),
    ) -> Vec<(ClientId, u32)> {
        let mut delivered = Vec::new();
        let kind = if press { KEY_PRESS } else { KEY_RELEASE };
        let mask = if press {
            KEY_PRESS_MASK
        } else {
            KEY_RELEASE_MASK
        };
        let grab_before = self.host.seat.keyboard_grab;
        let mut passive_generation = None;
        if press && self.replay_ignore & 2 == 0 && grab_before.is_none() {
            if let Some(grab) = self.passive_key_grab_at(keycode, state, target) {
                let generation = self.next_grab_generation();
                self.host.seat.set_keyboard_grab(Some(KeyboardGrab {
                    owner: grab.owner,
                    window: grab.window,
                    owner_events: grab.owner_events,
                    passive: true,
                    pointer_mode: grab.pointer_mode,
                    keyboard_mode: grab.keyboard_mode,
                    trigger_key: Some(keycode),
                    generation,
                    grab_time: self.host.seat.host_time_ms,
                    pointer_thawed: false,
                    keyboard_thawed: false,
                    keyboard_freeze_event: None,
                }));
                passive_generation = Some(generation);
            }
        }
        let Some((window, owner)) = self.key_route(target, mask) else {
            return delivered;
        };
        let recipients = match owner {
            Some(client) => vec![client],
            None => self.window_selectors(window, mask),
        };
        let Some(origin) = self.window_root_origin(window) else {
            return delivered;
        };
        let root = self.root;
        let time = self.host.seat.time_ms;
        for target in recipients {
            self.send_event(target, None, |order, sequence| {
                key_button_motion_event(
                    order,
                    kind,
                    keycode,
                    sequence,
                    time,
                    root,
                    window,
                    0,
                    (pointer.0 as i16, pointer.1 as i16),
                    ((pointer.0 - origin.0) as i16, (pointer.1 - origin.1) as i16),
                    state,
                )
            });
            let ok = self
                .clients
                .get(&target)
                .map(|client| client.state == ClientState::Active && !client.overflow)
                .unwrap_or(false);
            if ok {
                if passive_generation.is_some() && owner == Some(target) {
                    self.keyboard_reported_generation = passive_generation;
                }
                delivered.push((target, window));
            }
        }
        delivered
    }
    pub(crate) fn host_end_core_pointer_grab_if_released(&mut self) {
        if !self.host.seat.buttons.is_empty() {
            return;
        }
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

    pub(crate) fn host_end_core_keyboard_grab_if_released(&mut self) {
        if !self.host.seat.keys.is_empty() {
            return;
        }
        if self
            .host
            .seat
            .keyboard_grab
            .map(|grab| grab.passive)
            .unwrap_or(false)
        {
            self.host.seat.set_keyboard_grab(None);
        }
    }
}
