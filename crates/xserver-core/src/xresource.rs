//! Read-only XRes 1.2 discovery and instance resource counts (C-X08-XRES).
//!
//! Discovery is selected explicitly by the host; this module only serves the
//! three admitted query minors and never exposes PID, single-XID inspection,
//! cross-instance ranges or writable resource state.

use xserver_wire::generated::core::ERROR_VALUE;
use xserver_wire::{ByteOrder, Cursor, WireError, WireResult, Writer};

use crate::atoms::Atoms;
use crate::server::{Client, ClientId, ClientState, Server};
use crate::setup::{ARGB_VISUAL, ROOT_COLORMAP, ROOT_VISUAL, ROOT_WINDOW};

/// Every type Atom name in the table, already in the bytewise order the
/// create-time preload must use (C-X08-XRES).
pub(crate) const XRESOURCE_TYPE_NAMES: [&[u8]; 15] = [
    b"COLORMAP",
    b"CURSOR",
    b"DAMAGE",
    b"DRI3_SYNCOBJ",
    b"FONT",
    b"GC",
    b"GLYPHSET",
    b"PICTURE",
    b"PIXMAP",
    b"PRESENT_EVENT",
    b"REGION",
    b"SHMSEG",
    b"SYNC_COUNTER",
    b"SYNC_FENCE",
    b"WINDOW",
];

enum XResourceFailure {
    Wire(WireError),
    BadValue(u32),
}

impl From<WireError> for XResourceFailure {
    fn from(error: WireError) -> Self {
        Self::Wire(error)
    }
}

impl Server {
    /// Reserve every XRes type Atom before the first client is accepted.
    /// The transaction is atomic: an exhausted Atom table leaves no partial
    /// names behind so instance creation can report `XSV_V2_LIMIT` cleanly.
    pub fn preload_xresource_type_atoms(&mut self) -> Result<(), ()> {
        self.atoms
            .intern_many_atomic(&XRESOURCE_TYPE_NAMES)
            .map(|_| ())
    }

    /// Test harness hook, not part of the C ABI: leave exactly `headroom`
    /// fresh Atom IDs for the next preload transaction.
    #[cfg(any(test, feature = "test-hooks"))]
    #[doc(hidden)]
    pub fn set_test_atom_headroom(&mut self, headroom: u32) {
        self.atoms.set_atom_headroom_for_test(headroom);
    }

    pub(crate) fn handle_xresource(
        &mut self,
        id: ClientId,
        order: ByteOrder,
        sequence: u16,
        opcode: u8,
        minor: u16,
        frame: &[u8],
    ) {
        let result = match minor {
            0 => self.xresource_query_version(order, sequence, frame),
            1 => self.xresource_query_clients(order, sequence, frame),
            2 => self.xresource_query_client_resources(order, sequence, frame),
            _ => Err(XResourceFailure::Wire(WireError::bad_request(
                "X-Resource request minor",
            ))),
        };
        match result {
            Ok(bytes) => self.queue(id, bytes),
            Err(XResourceFailure::Wire(error)) => {
                self.send_wire_error(id, order, sequence, opcode, minor, error)
            }
            Err(XResourceFailure::BadValue(xid)) => {
                self.send_error(id, ERROR_VALUE, sequence, xid, opcode, minor)
            }
        }
    }

    fn xresource_query_version(
        &self,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) -> Result<Vec<u8>, XResourceFailure> {
        let mut cursor = xresource_request_cursor(order, 0, frame)?;
        let client_major = cursor.read_u8()?;
        let client_minor = cursor.read_u8()?;
        cursor.skip(2)?;
        require_body_consumed(&cursor)?;
        let (major, minor) = negotiate_xresource_version(client_major, client_minor);
        let mut writer = Writer::reply(order, 0, sequence, 32)?;
        writer.write_u16(major)?;
        writer.write_u16(minor)?;
        Ok(writer.finish())
    }

    fn xresource_query_clients(
        &self,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) -> Result<Vec<u8>, XResourceFailure> {
        let cursor = xresource_request_cursor(order, 1, frame)?;
        require_body_consumed(&cursor)?;
        let mut clients: Vec<(u32, u32)> = self
            .clients
            .values()
            .filter(|client| xresource_client_active(client))
            .map(|client| (client.base, client.mask))
            .collect();
        clients.sort_unstable_by_key(|(base, _)| *base);
        let total = 32 + clients.len() * 8;
        let mut writer = Writer::reply(order, 0, sequence, total)?;
        writer.write_u32(clients.len() as u32)?;
        writer.pad(20)?;
        for (base, mask) in clients {
            writer.write_u32(base)?;
            writer.write_u32(mask)?;
        }
        Ok(writer.finish())
    }

    fn xresource_query_client_resources(
        &self,
        order: ByteOrder,
        sequence: u16,
        frame: &[u8],
    ) -> Result<Vec<u8>, XResourceFailure> {
        let mut cursor = xresource_request_cursor(order, 2, frame)?;
        let xid = cursor.read_u32()?;
        require_body_consumed(&cursor)?;
        let Some(owner) = self.xresource_selector_owner(xid) else {
            return Err(XResourceFailure::BadValue(xid));
        };
        let rows = self.xresource_counts(owner);
        let total = 32 + rows.len() * 8;
        let mut writer = Writer::reply(order, 0, sequence, total)?;
        writer.write_u32(rows.len() as u32)?;
        writer.pad(20)?;
        for (atom, count) in rows {
            writer.write_u32(atom)?;
            writer.write_u32(count)?;
        }
        Ok(writer.finish())
    }

    fn xresource_selector_owner(&self, xid: u32) -> Option<ClientId> {
        if xid == 0 || is_server_xid(xid) {
            return None;
        }
        self.clients.iter().find_map(|(id, client)| {
            (xresource_client_active(client) && (xid & !client.mask) == client.base).then_some(*id)
        })
    }

    fn xresource_counts(&self, owner: ClientId) -> Vec<(u32, u32)> {
        let mut rows = Vec::new();
        let atoms = &self.atoms;
        push_resource_row(
            &mut rows,
            atoms,
            b"COLORMAP",
            self.colormaps
                .values()
                .filter(|resource| resource.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"CURSOR",
            self.cursors
                .values()
                .filter(|resource| resource.image.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"DAMAGE",
            self.damage_monitors
                .values()
                .filter(|resource| resource.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"DRI3_SYNCOBJ",
            self.sync
                .syncobjs
                .values()
                .filter(|resource| resource.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"FONT",
            self.fonts
                .values()
                .filter(|resource| resource.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"GC",
            self.gcs
                .values()
                .filter(|resource| resource.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"GLYPHSET",
            self.glyph_sets
                .values()
                .filter(|resource| resource.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"PICTURE",
            self.pictures
                .values()
                .filter(|resource| resource.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"PIXMAP",
            self.pixmaps
                .values()
                .filter(|resource| resource.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"PRESENT_EVENT",
            self.present_contexts
                .values()
                .filter(|resource| resource.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"REGION",
            self.regions
                .values()
                .filter(|resource| resource.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"SHMSEG",
            self.clients
                .get(&owner)
                .map_or(0, |client| client.shm.attachments.len()),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"SYNC_COUNTER",
            self.sync
                .counters
                .values()
                .filter(|resource| resource.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"SYNC_FENCE",
            self.sync
                .fences
                .values()
                .filter(|resource| resource.owner == owner)
                .count(),
        );
        push_resource_row(
            &mut rows,
            atoms,
            b"WINDOW",
            self.windows
                .values()
                .filter(|window| window.owner == Some(owner))
                .count(),
        );
        rows
    }
}

fn negotiate_xresource_version(client_major: u8, client_minor: u8) -> (u16, u16) {
    let requested = (u16::from(client_major), u16::from(client_minor));
    if requested < (1, 2) {
        requested
    } else {
        (1, 2)
    }
}

fn xresource_request_cursor<'a>(
    order: ByteOrder,
    minor: u16,
    frame: &'a [u8],
) -> WireResult<Cursor<'a>> {
    let normal_units = match minor {
        0 | 2 => 2,
        1 => 1,
        _ => return Err(WireError::bad_request("X-Resource request minor")),
    };
    let mut cursor = Cursor::new(frame, order);
    let header = cursor.request_header(minor as u8, true)?;
    let (declared, expected) = if header.units == 0 {
        let declared = order.u32([frame[4], frame[5], frame[6], frame[7]]);
        (declared as usize, normal_units + 1)
    } else {
        (usize::from(header.units), normal_units)
    };
    if declared != expected || frame.len() != expected * 4 {
        return Err(WireError::bad_length(
            "X-Resource request length",
            declared as u32,
        ));
    }
    Ok(cursor)
}

fn require_body_consumed(cursor: &Cursor<'_>) -> WireResult<()> {
    if cursor.remaining() != 0 {
        return Err(WireError::bad_length(
            "X-Resource trailing payload",
            cursor.position() as u32,
        ));
    }
    Ok(())
}

fn xresource_client_active(client: &Client) -> bool {
    client.state == ClientState::Active && !client.pending_cleanup
}

fn is_server_xid(xid: u32) -> bool {
    matches!(xid, ROOT_WINDOW | ROOT_VISUAL | ROOT_COLORMAP | ARGB_VISUAL)
}

fn push_resource_row(rows: &mut Vec<(u32, u32)>, atoms: &Atoms, name: &[u8], count: usize) {
    if count == 0 {
        return;
    }
    let Some(atom) = atoms.id(name) else {
        return;
    };
    if let Ok(count) = u32::try_from(count) {
        rows.push((atom, count));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{xresource_extension, ExtensionRegistry};
    use crate::server::ServerConfig;

    fn xresource_server() -> Server {
        let mut registry = ExtensionRegistry::new();
        registry
            .register(xresource_extension())
            .expect("descriptor complete");
        let mut config = ServerConfig::new(b"cookie");
        config.registry = registry;
        config.root_width = 1;
        config.root_height = 1;
        Server::new(config).expect("XRes registry fits")
    }

    #[test]
    fn version_reply__caps_requested_version_at_one_two() {
        assert_eq!(negotiate_xresource_version(0, 0), (0, 0));
        assert_eq!(negotiate_xresource_version(1, 0), (1, 0));
        assert_eq!(negotiate_xresource_version(1, 1), (1, 1));
        assert_eq!(negotiate_xresource_version(1, 255), (1, 2));
        assert_eq!(negotiate_xresource_version(2, 0), (1, 2));
    }

    #[test]
    fn type_names__are_complete_and_in_bytewise_order() {
        assert_eq!(XRESOURCE_TYPE_NAMES.len(), 15);
        assert!(
            XRESOURCE_TYPE_NAMES
                .windows(2)
                .all(|pair| pair[0] < pair[1]),
            "type names must be strictly bytewise sorted"
        );
        let mut unique = XRESOURCE_TYPE_NAMES.to_vec();
        unique.sort_unstable();
        unique.dedup();
        assert_eq!(unique.len(), XRESOURCE_TYPE_NAMES.len());
    }

    #[test]
    fn preload__reuses_predefined_ids_and_rolls_back_when_exhausted() {
        let mut server = xresource_server();
        let colormap = server.atoms.id(b"COLORMAP").expect("predefined COLORMAP");
        let pixmap = server.atoms.id(b"PIXMAP").expect("predefined PIXMAP");
        let window = server.atoms.id(b"WINDOW").expect("predefined WINDOW");
        assert_eq!(server.atoms.id(b"GC"), None);
        server
            .preload_xresource_type_atoms()
            .expect("fresh atom table has room");
        for name in XRESOURCE_TYPE_NAMES {
            let id = server.atoms.id(name).expect("type atom must be defined");
            assert_eq!(server.atoms.name(id), Some(name));
        }
        assert_eq!(server.atoms.id(b"COLORMAP"), Some(colormap));
        assert_eq!(server.atoms.id(b"PIXMAP"), Some(pixmap));
        assert_eq!(server.atoms.id(b"WINDOW"), Some(window));

        for headroom in [1u32, 9] {
            let mut short = xresource_server();
            let predefined: Vec<(&[u8], Option<u32>)> =
                [&b"COLORMAP"[..], b"CURSOR", b"FONT", b"PIXMAP", b"WINDOW"]
                    .into_iter()
                    .map(|name| (name, short.atoms.id(name)))
                    .collect();
            short.set_test_atom_headroom(headroom);
            assert!(short.preload_xresource_type_atoms().is_err());
            for (name, id) in predefined {
                assert_eq!(short.atoms.id(name), id);
            }
            for name in XRESOURCE_TYPE_NAMES {
                if !matches!(
                    name,
                    b"COLORMAP" | b"CURSOR" | b"FONT" | b"PIXMAP" | b"WINDOW"
                ) {
                    assert_eq!(
                        short.atoms.id(name),
                        None,
                        "headroom {headroom}: failed preload left {} in atom table",
                        String::from_utf8_lossy(name)
                    );
                }
            }
            let probe = short.atoms.intern(b"ProbeAfterFailedPreload", false);
            assert_eq!(probe, Ok(u32::MAX - headroom));
        }
    }

    #[test]
    fn request_cursor__accepts_normal_and_extended_shapes_only() {
        let normal_version = [128, 0, 2, 0, 1, 2, 0, 0];
        let cursor = xresource_request_cursor(ByteOrder::Little, 0, &normal_version)
            .expect("normal version request");
        assert_eq!(cursor.position(), 4);
        let extended_version = [128, 0, 0, 0, 3, 0, 0, 0, 1, 2, 0, 0];
        let cursor = xresource_request_cursor(ByteOrder::Little, 0, &extended_version)
            .expect("extended version request");
        assert_eq!(cursor.position(), 8);

        let normal_clients = [128, 1, 1, 0];
        assert!(xresource_request_cursor(ByteOrder::Little, 1, &normal_clients).is_ok());
        let extended_clients = [128, 1, 0, 0, 2, 0, 0, 0];
        assert!(xresource_request_cursor(ByteOrder::Little, 1, &extended_clients).is_ok());

        let normal_resources = [128, 2, 2, 0, 1, 2, 3, 4];
        assert!(xresource_request_cursor(ByteOrder::Little, 2, &normal_resources).is_ok());
        let extended_resources = [128, 2, 0, 0, 3, 0, 0, 0, 1, 2, 3, 4];
        assert!(xresource_request_cursor(ByteOrder::Little, 2, &extended_resources).is_ok());

        let wrong = [128, 0, 1, 0];
        assert_eq!(
            xresource_request_cursor(ByteOrder::Little, 0, &wrong)
                .expect_err("short version request")
                .kind,
            xserver_wire::WireErrorKind::BadLength
        );
        let wrong_extended = [128, 0, 0, 0, 4, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            xresource_request_cursor(ByteOrder::Little, 0, &wrong_extended)
                .expect_err("oversized extended request")
                .kind,
            xserver_wire::WireErrorKind::BadLength
        );
    }

    #[test]
    fn xresource_descriptor__declares_only_the_admitted_read_only_queries() {
        let descriptor = xresource_extension();
        assert_eq!(descriptor.name, "X-Resource");
        assert_eq!((descriptor.major_version, descriptor.minor_version), (1, 2));
        assert_eq!(descriptor.request_minors, vec![0, 1, 2]);
        assert_eq!((descriptor.event_range, descriptor.error_range), (0, 0));
        assert!(descriptor.is_complete());
    }
}
