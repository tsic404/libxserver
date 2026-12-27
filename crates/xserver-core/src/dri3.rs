//! DRI3 1.2/1.4 request handlers (C-X03-WIRE).
//!
//! DRI3 only imports and exports buffers and shared fences; it never produces
//! a host frame.  Buffer imports and exports are charged to the GPU broker's
//! unique-allocation ledger.

use std::cell::RefCell;
use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::rc::Rc;

use xserver_wire::dri3::{
    decode_dri3_buffer_from_pixmap_request, decode_dri3_buffers_from_pixmap_request,
    decode_dri3_fd_from_fence_request, decode_dri3_fence_from_fd_request,
    decode_dri3_free_syncobj_request, decode_dri3_get_supported_modifiers_request,
    decode_dri3_import_syncobj_request, decode_dri3_open_request,
    decode_dri3_pixmap_from_buffer_request, decode_dri3_pixmap_from_buffers_request,
    decode_dri3_query_version_request, decode_dri3_set_drm_device_in_use_request,
    encode_dri3_buffer_from_pixmap_reply, encode_dri3_buffers_from_pixmap_reply,
    encode_dri3_get_supported_modifiers_reply, encode_dri3_query_version_reply,
    encode_dri3_single_fd_reply, Dri3BufferFromPixmapReply, Dri3BuffersFromPixmapReply,
};
use xserver_wire::generated::core::{
    ERROR_ACCESS, ERROR_ALLOC, ERROR_DRAWABLE, ERROR_IDCHOICE, ERROR_MATCH, ERROR_PIXMAP,
    ERROR_REQUEST, ERROR_VALUE, ERROR_WINDOW,
};
use xserver_wire::ByteOrder;

use crate::gpu::{dup_cloexec, GpuError, GpuPixmapBacking, SharedFence, MODIFIER_INVALID};
use crate::server::{owns_xid, ClientId, Pixmap, Server};
use crate::sync::{FenceRecord, SyncobjRecord};

pub(crate) fn version_at_least(version: (u32, u32), major: u32, minor: u32) -> bool {
    version.0 > major || (version.0 == major && version.1 >= minor)
}

pub(crate) fn cap_pair(client: (u32, u32), server: (u32, u32)) -> (u32, u32) {
    if client.0 < server.0 {
        client
    } else if client.0 > server.0 {
        server
    } else {
        (server.0, client.1.min(server.1))
    }
}

fn gpu_error_code(error: GpuError) -> u8 {
    error.wire_code()
}

impl Server {
    fn dri3_server_cap(&self) -> (u32, u32) {
        self.registry
            .find_name(b"DRI3")
            .map(|extension| {
                (
                    u32::from(extension.descriptor.major_version),
                    u32::from(extension.descriptor.minor_version),
                )
            })
            .unwrap_or((1, 4))
    }

    pub(crate) fn dri3_negotiated(&self, id: ClientId) -> (u32, u32) {
        self.clients
            .get(&id)
            .and_then(|client| client.dri3_version)
            .unwrap_or((0, 0))
    }

    pub(crate) fn handle_dri3(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        if minor == 0 {
            self.dri3_query_version(id, order, sequence, opcode, frame);
            return;
        }
        let negotiated = self.dri3_negotiated(id);
        let allowed = match minor {
            1..=5 => version_at_least(negotiated, 1, 0),
            6..=8 => version_at_least(negotiated, 1, 2),
            9 => self.gpu.timeline && version_at_least(negotiated, 1, 3),
            10 | 11 => version_at_least(negotiated, 1, 4),
            _ => false,
        };
        if !allowed {
            self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, minor);
            return;
        }
        match minor {
            1 => self.dri3_open(id, order, sequence, opcode, frame),
            2 => self.dri3_pixmap_from_buffer(id, order, sequence, opcode, frame),
            3 => self.dri3_buffer_from_pixmap(id, order, sequence, opcode, frame),
            4 => self.dri3_fence_from_fd(id, order, sequence, opcode, frame),
            5 => self.dri3_fd_from_fence(id, order, sequence, opcode, frame),
            6 => self.dri3_get_supported_modifiers(id, order, sequence, opcode, frame),
            7 => self.dri3_pixmap_from_buffers(id, order, sequence, opcode, frame),
            8 => self.dri3_buffers_from_pixmap(id, order, sequence, opcode, frame),
            9 => self.dri3_set_drm_device_in_use(id, order, sequence, opcode, frame),
            10 => self.dri3_import_syncobj(id, order, sequence, opcode, frame),
            11 => self.dri3_free_syncobj(id, order, sequence, opcode, frame),
            _ => self.send_error(id, ERROR_REQUEST, sequence, 0, opcode, minor),
        }
    }

    fn dri3_query_version(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_dri3_query_version_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 0, error);
                return;
            }
        };
        let cap = self.dri3_server_cap();
        let negotiated = cap_pair((request.major_version, request.minor_version), cap);
        if let Some(client) = self.clients.get_mut(&id) {
            client.dri3_version = Some(negotiated);
        }
        match encode_dri3_query_version_reply(order, sequence, negotiated.0, negotiated.1) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 0, error),
        }
    }

    fn dri3_open(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_dri3_open_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 1, error);
                return;
            }
        };
        if !self.drawable_exists(request.drawable) {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, opcode, 1);
            return;
        }
        if request.provider != 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.provider, opcode, 1);
            return;
        }
        let Some(fd) = self.gpu.open_render_node() else {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 1);
            return;
        };
        let bytes = encode_dri3_single_fd_reply(order, sequence);
        self.queue_reply_with_fd(id, bytes, fd.into_raw_fd());
    }

    fn dri3_check_new_pixmap(
        &mut self,
        id: ClientId,
        sequence: u16,
        pixmap: u32,
        opcode: u8,
        minor: u16,
    ) -> bool {
        if !self.xwm_resource_room(id)
            || self.max_pixmaps > 0 && self.pixmaps.len() >= self.max_pixmaps
        {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, minor);
            return false;
        }
        let eligible = self
            .clients
            .get(&id)
            .map(|client| owns_xid(client, pixmap) && !self.resource_used(pixmap))
            .unwrap_or(false);
        if !eligible {
            self.send_error(id, ERROR_IDCHOICE, sequence, pixmap, opcode, minor);
            return false;
        }
        true
    }

    fn dri3_insert_pixmap(
        &mut self,
        id: ClientId,
        pixmap: u32,
        width: u16,
        height: u16,
        depth: u8,
        backing: GpuPixmapBacking,
    ) {
        let identity = self.next_pixmap_identity;
        self.next_pixmap_identity += 1;
        self.pixmaps.insert(
            pixmap,
            Pixmap {
                identity,
                owner: id,
                width,
                height,
                depth,
                pixels: Rc::new(RefCell::new(Vec::new())),
                bitmap: None,
                bytes: 0,
                shared: None,
                gpu: Some(backing),
            },
        );
        self.consume_grant(id, pixmap);
    }

    fn dri3_pixmap_from_buffer(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_dri3_pixmap_from_buffer_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 2, error);
                return;
            }
        };
        if !self.dri3_check_new_pixmap(id, sequence, request.pixmap, opcode, 2) {
            return;
        }
        if !self.drawable_exists(request.drawable) {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, opcode, 2);
            return;
        }
        if self
            .gpu
            .format_for_depth(request.depth, request.bpp)
            .is_none()
        {
            self.send_error(id, ERROR_MATCH, sequence, request.pixmap, opcode, 2);
            return;
        }
        if request.width == 0 || request.height == 0 || request.stride == 0 {
            self.send_error(id, ERROR_VALUE, sequence, request.width as u32, opcode, 2);
            return;
        }
        let Some(fd) = self.take_request_fd() else {
            self.send_error(id, ERROR_VALUE, sequence, 0, opcode, 2);
            return;
        };
        // SAFETY: the descriptor was transferred with this request.
        let owned = unsafe { OwnedFd::from_raw_fd(fd) };
        let strides = [u32::from(request.stride), 0, 0, 0];
        let offsets = [0u32; 4];
        let backing = match self.gpu.import_backing(
            request.width,
            request.height,
            request.depth,
            request.bpp,
            MODIFIER_INVALID,
            1,
            &strides,
            &offsets,
            vec![owned],
            true,
        ) {
            Ok(backing) => backing,
            Err(error) => {
                self.send_error(
                    id,
                    gpu_error_code(error),
                    sequence,
                    request.pixmap,
                    opcode,
                    2,
                );
                return;
            }
        };
        self.dri3_insert_pixmap(
            id,
            request.pixmap,
            request.width,
            request.height,
            request.depth,
            backing,
        );
    }

    fn dri3_pixmap_from_buffers(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_dri3_pixmap_from_buffers_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 7, error);
                return;
            }
        };
        if !self.dri3_check_new_pixmap(id, sequence, request.pixmap, opcode, 7) {
            return;
        }
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 7);
            return;
        }
        if request.width == 0
            || request.height == 0
            || request.num_buffers == 0
            || request.num_buffers > 4
        {
            self.send_error(id, ERROR_VALUE, sequence, request.pixmap, opcode, 7);
            return;
        }
        if self
            .gpu
            .format_for_depth(request.depth, request.bpp)
            .is_none()
        {
            self.send_error(id, ERROR_MATCH, sequence, request.pixmap, opcode, 7);
            return;
        }
        if request.modifier == MODIFIER_INVALID
            && (request.num_buffers != 1 || request.offsets[0] != 0)
        {
            self.send_error(id, ERROR_MATCH, sequence, request.pixmap, opcode, 7);
            return;
        }
        let count = usize::from(request.num_buffers);
        let mut fds = Vec::with_capacity(count);
        for _ in 0..count {
            let Some(fd) = self.take_request_fd() else {
                drop(fds);
                self.send_error(id, ERROR_VALUE, sequence, 0, opcode, 7);
                return;
            };
            // SAFETY: the descriptor was transferred with this request.
            fds.push(unsafe { OwnedFd::from_raw_fd(fd) });
        }
        let backing = match self.gpu.import_backing(
            request.width,
            request.height,
            request.depth,
            request.bpp,
            request.modifier,
            request.num_buffers,
            &request.strides,
            &request.offsets,
            fds,
            false,
        ) {
            Ok(backing) => backing,
            Err(error) => {
                self.send_error(
                    id,
                    gpu_error_code(error),
                    sequence,
                    request.pixmap,
                    opcode,
                    7,
                );
                return;
            }
        };
        self.dri3_insert_pixmap(
            id,
            request.pixmap,
            request.width,
            request.height,
            request.depth,
            backing,
        );
    }

    /// Return the pixmap's GPU backing, materializing a software pixmap onto
    /// the authorized device on first export (C-X03-WIRE).
    fn dri3_pixmap_backing(
        &mut self,
        id: ClientId,
        sequence: u16,
        pixmap: u32,
        opcode: u8,
        minor: u16,
    ) -> Option<GpuPixmapBacking> {
        let (width, height, depth, pixels) = match self.pixmaps.get(&pixmap) {
            Some(record) if record.is_gpu_backed() => {
                return record.gpu.clone();
            }
            Some(record) => {
                let width = record.width;
                let height = record.height;
                let depth = record.depth;
                let mut pixels = Vec::with_capacity(usize::from(width) * usize::from(height));
                for index in 0..usize::from(width) * usize::from(height) {
                    pixels.push(record.read_pixel(index));
                }
                (width, height, depth, pixels)
            }
            None => {
                self.send_error(id, ERROR_PIXMAP, sequence, pixmap, opcode, minor);
                return None;
            }
        };
        if depth != 24 && depth != 32 {
            self.send_error(id, ERROR_MATCH, sequence, pixmap, opcode, minor);
            return None;
        }
        // A previously exported fd may still be held by the client, so a new
        // export allocates a fresh immutable device copy (C-X03-COMMIT).
        let backing = match self
            .gpu
            .export_backing_from_pixels(width, height, depth, 32, &pixels)
        {
            Ok(backing) => backing,
            Err(error) => {
                self.send_error(id, gpu_error_code(error), sequence, pixmap, opcode, minor);
                return None;
            }
        };
        if let Some(record) = self.pixmaps.get_mut(&pixmap) {
            record.gpu = Some(backing.clone());
        }
        Some(backing)
    }

    fn dri3_buffer_from_pixmap(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_dri3_buffer_from_pixmap_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 3, error);
                return;
            }
        };
        let Some(backing) = self.dri3_pixmap_backing(id, sequence, request.pixmap, opcode, 3)
        else {
            return;
        };
        let single_linear = backing.plane_count == 1
            && (backing.modifier == crate::gpu::MODIFIER_LINEAR
                || backing.modifier == MODIFIER_INVALID);
        if !single_linear {
            self.send_error(id, ERROR_MATCH, sequence, request.pixmap, opcode, 3);
            return;
        }
        let Ok(stride) = u16::try_from(backing.strides[0]) else {
            self.send_error(id, ERROR_MATCH, sequence, request.pixmap, opcode, 3);
            return;
        };
        let size = backing
            .allocations
            .first()
            .map(|allocation| allocation.len)
            .unwrap_or_else(|| u64::from(backing.strides[0]) * u64::from(backing.height));
        let Ok(size) = u32::try_from(size) else {
            self.send_error(id, ERROR_ALLOC, sequence, request.pixmap, opcode, 3);
            return;
        };
        let Some(fds) = backing.export_fds() else {
            self.send_error(id, ERROR_ALLOC, sequence, request.pixmap, opcode, 3);
            return;
        };
        let Some(fd) = fds.into_iter().next() else {
            self.send_error(id, ERROR_ALLOC, sequence, request.pixmap, opcode, 3);
            return;
        };
        let reply = Dri3BufferFromPixmapReply {
            size,
            width: backing.width,
            height: backing.height,
            stride,
            depth: backing.depth,
            bpp: backing.bpp,
        };
        match encode_dri3_buffer_from_pixmap_reply(order, sequence, &reply) {
            Ok(bytes) => {
                let raw = fd.into_raw_fd();
                self.queue_reply_with_fd(id, bytes, raw);
            }
            Err(error) => {
                drop(fd);
                self.send_wire_error(id, order, sequence, opcode, 3, error);
            }
        }
    }

    fn dri3_buffers_from_pixmap(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_dri3_buffers_from_pixmap_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 8, error);
                return;
            }
        };
        let Some(backing) = self.dri3_pixmap_backing(id, sequence, request.pixmap, opcode, 8)
        else {
            return;
        };
        let plane_count = backing.plane_count as usize;
        if plane_count == 0 || plane_count > 4 {
            self.send_error(id, ERROR_MATCH, sequence, request.pixmap, opcode, 8);
            return;
        }
        let Some(fds) = backing.export_fds() else {
            self.send_error(id, ERROR_ALLOC, sequence, request.pixmap, opcode, 8);
            return;
        };
        if fds.len() != plane_count {
            self.send_error(id, ERROR_MATCH, sequence, request.pixmap, opcode, 8);
            return;
        }
        let reply = Dri3BuffersFromPixmapReply {
            width: backing.width,
            height: backing.height,
            modifier: backing.modifier,
            depth: backing.depth,
            bpp: backing.bpp,
            strides: backing.strides[..plane_count].to_vec(),
            offsets: backing.offsets[..plane_count].to_vec(),
        };
        match encode_dri3_buffers_from_pixmap_reply(order, sequence, &reply) {
            Ok(bytes) => {
                let raw: Vec<i32> = fds.into_iter().map(IntoRawFd::into_raw_fd).collect();
                self.queue_reply_with_fds(id, bytes, raw);
            }
            Err(error) => {
                drop(fds);
                self.send_wire_error(id, order, sequence, opcode, 8, error);
            }
        }
    }

    fn dri3_fence_from_fd(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_dri3_fence_from_fd_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 4, error);
                return;
            }
        };
        if !self.drawable_exists(request.drawable) {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, opcode, 4);
            return;
        }
        let eligible = self
            .clients
            .get(&id)
            .map(|client| owns_xid(client, request.fence) && !self.resource_used(request.fence))
            .unwrap_or(false);
        if !eligible {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.fence, opcode, 4);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 4);
            return;
        }
        let Some(fd) = self.take_request_fd() else {
            self.send_error(id, ERROR_VALUE, sequence, 0, opcode, 4);
            return;
        };
        // SAFETY: the descriptor was transferred with this request.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // DRI3 fence FDs are X shared fences (xshmfence); sync_file and
        // anonymous/pipe descriptors are illegal here (C-X03-WIRE).
        let Some(shared) = SharedFence::new(fd) else {
            self.send_error(id, ERROR_VALUE, sequence, request.fence, opcode, 4);
            return;
        };
        if request.initially_triggered {
            shared.trigger();
        }
        self.sync.fences.insert(
            request.fence,
            FenceRecord {
                owner: id,
                triggered: request.initially_triggered,
                shared: Some(shared),
            },
        );
        self.consume_grant(id, request.fence);
    }

    fn dri3_fd_from_fence(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_dri3_fd_from_fence_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 5, error);
                return;
            }
        };
        if !self.drawable_exists(request.drawable) {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, opcode, 5);
            return;
        }
        let Some(record) = self.sync.fences.get(&request.fence) else {
            self.send_error(id, ERROR_VALUE, sequence, request.fence, opcode, 5);
            return;
        };
        if record.owner != id {
            self.send_error(id, ERROR_ACCESS, sequence, request.fence, opcode, 5);
            return;
        }
        let Some(fd) = record.shared_fd() else {
            self.send_error(id, ERROR_VALUE, sequence, request.fence, opcode, 5);
            return;
        };
        let dup = match dup_cloexec(fd) {
            Ok(dup) => dup,
            Err(_) => {
                self.send_error(id, ERROR_ALLOC, sequence, request.fence, opcode, 5);
                return;
            }
        };
        let bytes = encode_dri3_single_fd_reply(order, sequence);
        self.queue_reply_with_fd(id, bytes, dup.into_raw_fd());
    }

    fn dri3_get_supported_modifiers(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_dri3_get_supported_modifiers_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 6, error);
                return;
            }
        };
        let Some(window) = self.windows.get(&request.window) else {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 6);
            return;
        };
        let window_fourcc = self.gpu.format_for_depth(window.depth, 32);
        let request_fourcc = self.gpu.format_for_depth(request.depth, request.bpp);
        if window_fourcc.is_none() || window_fourcc != request_fourcc {
            self.send_error(id, ERROR_MATCH, sequence, request.window, opcode, 6);
            return;
        }
        let modifiers = self.gpu.supported_modifiers(request_fourcc.unwrap_or(0));
        match encode_dri3_get_supported_modifiers_reply(order, sequence, &modifiers, &modifiers) {
            Ok(bytes) => self.queue(id, bytes),
            Err(error) => self.send_wire_error(id, order, sequence, opcode, 6, error),
        }
    }

    fn dri3_set_drm_device_in_use(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_dri3_set_drm_device_in_use_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 9, error);
                return;
            }
        };
        if !self.windows.contains_key(&request.window) {
            self.send_error(id, ERROR_WINDOW, sequence, request.window, opcode, 9);
            return;
        }
        // The device is owned by the host authorization; the 1.4 tier always
        // refuses the client's device claim without mutating state.
        self.send_error(id, ERROR_ACCESS, sequence, request.window, opcode, 9);
    }

    fn dri3_import_syncobj(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_dri3_import_syncobj_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 10, error);
                return;
            }
        };
        let eligible = self
            .clients
            .get(&id)
            .map(|client| owns_xid(client, request.syncobj) && !self.resource_used(request.syncobj))
            .unwrap_or(false);
        if !eligible {
            self.send_error(id, ERROR_IDCHOICE, sequence, request.syncobj, opcode, 10);
            return;
        }
        if !self.xwm_resource_room(id) {
            self.send_error(id, ERROR_ALLOC, sequence, 0, opcode, 10);
            return;
        }
        if !self.drawable_exists(request.drawable) {
            self.send_error(id, ERROR_DRAWABLE, sequence, request.drawable, opcode, 10);
            return;
        }
        let Some(fd) = self.take_request_fd() else {
            self.send_error(id, ERROR_VALUE, sequence, 0, opcode, 10);
            return;
        };
        // SAFETY: the descriptor was transferred with this request.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        let (device_id, handle, dup) = match self.gpu.import_syncobj_fd(fd) {
            Ok(record) => record,
            Err(error) => {
                self.send_error(
                    id,
                    gpu_error_code(error),
                    sequence,
                    request.syncobj,
                    opcode,
                    10,
                );
                return;
            }
        };
        self.sync.syncobjs.insert(
            request.syncobj,
            SyncobjRecord {
                owner: id,
                device_id,
                handle,
                fd: dup,
                mock_point: 0,
            },
        );
        self.consume_grant(id, request.syncobj);
    }

    fn dri3_free_syncobj(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        frame: &[u8],
    ) {
        let request = match decode_dri3_free_syncobj_request(order, frame) {
            Ok(request) => request,
            Err(error) => {
                self.send_wire_error(id, order, sequence, opcode, 11, error);
                return;
            }
        };
        match self.sync.syncobjs.get(&request.syncobj) {
            None => {
                self.send_error(id, ERROR_VALUE, sequence, request.syncobj, opcode, 11);
                return;
            }
            Some(record) if record.owner != id => {
                self.send_error(id, ERROR_ACCESS, sequence, request.syncobj, opcode, 11);
                return;
            }
            Some(_) => {}
        }
        self.sync.syncobjs.remove(&request.syncobj);
        self.present_syncobj_destroyed(request.syncobj);
    }
}
