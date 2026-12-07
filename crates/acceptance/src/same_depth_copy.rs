//! Same-depth `CopyArea` at the off-screen pixmap depths (C-13, C-146–C-148;
//! AC-186, TC-293).
//!
//! Requests and replies are assembled and inspected independently in
//! `core_wire`; expected pixels come from the frozen contracts.

use xserver_core::{Server, ENABLED_SHM, ENABLED_XFIXES_DAMAGE};

use crate::core_wire;
use crate::ensure;
use crate::session::{self, Client};
use crate::shape_wire::rect as shape_rect;
use crate::shm_wire;
use crate::wirebytes::Order;
use crate::xfixes_damage_wire as damage_wire;
use crate::xfixes_region::{attach, commit};

const COPY_DEPTHS: [u8; 3] = [4, 8, 32];

fn depth_mask(depth: u8) -> u32 {
    if depth >= 32 {
        u32::MAX
    } else {
        (1u32 << depth) - 1
    }
}

fn create_pixmap(
    client: &mut Client,
    server: &mut Server,
    depth: u8,
    id: u32,
    width: u16,
    height: u16,
) {
    let order = client.order;
    let root = client.root;
    client.send_and_pump(
        server,
        &core_wire::create_pixmap(order, depth, id, root, width, height),
    );
}

fn create_gc(
    client: &mut Client,
    server: &mut Server,
    gc: u32,
    drawable: u32,
    mask: u32,
    values: &[u32],
) {
    let order = client.order;
    client.send_and_pump(
        server,
        &core_wire::create_gc(order, gc, drawable, mask, values),
    );
}

fn change_gc(client: &mut Client, server: &mut Server, gc: u32, mask: u32, values: &[u32]) {
    let order = client.order;
    client.send_and_pump(server, &core_wire::change_gc(order, gc, mask, values));
}

fn fill(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    gc: u32,
    foreground: u32,
    rectangles: &[(i16, i16, u16, u16)],
) {
    change_gc(client, server, gc, core_wire::GC_FOREGROUND, &[foreground]);
    let order = client.order;
    client.send_and_pump(
        server,
        &core_wire::poly_fill_rectangles(order, drawable, gc, rectangles),
    );
}

/// One pixel through `ZPixmap` read-back at the drawable depth.
fn read_pixel(
    client: &mut Client,
    server: &mut Server,
    drawable: u32,
    depth: u8,
    x: i16,
    y: i16,
) -> Result<u32, String> {
    let order = client.order;
    let reply = client.roundtrip_reply(
        server,
        &core_wire::get_image(order, 2, drawable, x, y, 1, 1, 0xFFFF_FFFF),
    );
    ensure!(
        reply[0] == 1,
        "GetImage failed with type {} code {} major {}",
        reply[0],
        reply[1],
        reply[10]
    );
    let image = core_wire::parse_image(order, &reply);
    ensure!(
        image.depth == depth,
        "read depth {} != {depth}",
        image.depth
    );
    if depth <= 8 {
        ensure!(!image.data.is_empty(), "GetImage returned no pixel");
        Ok(u32::from(image.data[0]))
    } else {
        ensure!(image.data.len() >= 4, "GetImage returned no pixel");
        Ok(u32::from_le_bytes([
            image.data[0],
            image.data[1],
            image.data[2],
            image.data[3],
        ]))
    }
}

fn expect_error(
    client: &mut Client,
    server: &mut Server,
    request: &[u8],
    code: u8,
    context: &str,
) -> Result<(), String> {
    client.send_and_pump(server, request);
    let packet = client.packet();
    let error = session::parse_error(client.order, &packet);
    ensure!(
        error.code == code,
        "{context}: expected error {code}, got {}",
        error.code
    );
    Ok(())
}

/// TC-293: a copy between equal-depth pixmaps translates, clips, reads
/// pre-copy pixels and keeps only the drawable's depth bits.
pub fn same_depth_copies__translate_clip_and_mask_by_depth() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        for depth in COPY_DEPTHS {
            let mut server = session::default_server();
            let mut client = Client::connect(&mut server, order);
            let mask = depth_mask(depth);

            let source = client.xid(0x0700 + u32::from(depth));
            let gc = client.xid(0x0710 + u32::from(depth));
            create_pixmap(&mut client, &mut server, depth, source, 16, 8);
            create_gc(
                &mut client,
                &mut server,
                gc,
                source,
                core_wire::GC_GRAPHICS_EXPOSURES,
                &[0],
            );
            // Depth 32 carries a bit above the 24-bit window mask, so the
            // copy has to preserve bits the window path would drop.
            let high_bit = if depth >= 32 { 0x0100_0000 } else { 0 };
            for x in 0..16i16 {
                fill(
                    &mut client,
                    &mut server,
                    source,
                    gc,
                    0x0010_0000 + x as u32 + high_bit,
                    &[(x, 0, 1, 8)],
                );
            }

            let destination = client.xid(0x0720 + u32::from(depth));
            create_pixmap(&mut client, &mut server, depth, destination, 20, 10);
            commit(
                &mut client,
                &mut server,
                &core_wire::copy_area(order, source, destination, gc, 0, 0, 2, 1, 16, 8),
            )?;
            ensure!(
                read_pixel(&mut client, &mut server, destination, depth, 2, 1)?
                    == ((0x0010_0000 + high_bit) & mask),
                "{order:?} depth {depth}: copied origin is wrong"
            );
            ensure!(
                read_pixel(&mut client, &mut server, destination, depth, 9, 1)?
                    == ((0x0010_0007 + high_bit) & mask),
                "{order:?} depth {depth}: translated column is wrong"
            );
            ensure!(
                read_pixel(&mut client, &mut server, destination, depth, 17, 8)?
                    == ((0x0010_000F + high_bit) & mask),
                "{order:?} depth {depth}: copied far corner is wrong"
            );
            ensure!(
                read_pixel(&mut client, &mut server, destination, depth, 0, 0)? == 0,
                "{order:?} depth {depth}: copy wrote outside the request"
            );

            // Overlap reads pre-copy pixels.
            commit(
                &mut client,
                &mut server,
                &core_wire::copy_area(order, source, source, gc, 0, 0, 4, 0, 12, 8),
            )?;
            ensure!(
                read_pixel(&mut client, &mut server, source, depth, 8, 0)?
                    == ((0x0010_0004 + high_bit) & mask),
                "{order:?} depth {depth}: overlapping copy read a rewritten source"
            );

            // A fully clipped copy writes nothing.
            let before = read_pixel(&mut client, &mut server, destination, depth, 0, 0)?;
            commit(
                &mut client,
                &mut server,
                &core_wire::copy_area(order, source, destination, gc, 0, 0, -40, 0, 8, 2),
            )?;
            ensure!(
                read_pixel(&mut client, &mut server, destination, depth, 0, 0)? == before,
                "{order:?} depth {depth}: fully clipped copy wrote pixels"
            );
        }
    }
    Ok(())
}

/// TC-293: the GC function and plane mask act on the depth-limited pixels.
pub fn same_depth_copies__apply_gc_function_and_plane_mask() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        for depth in COPY_DEPTHS {
            let mut server = session::default_server();
            let mut client = Client::connect(&mut server, order);
            let mask = depth_mask(depth);

            let source = client.xid(0x0740 + u32::from(depth));
            let gc = client.xid(0x0750 + u32::from(depth));
            create_pixmap(&mut client, &mut server, depth, source, 4, 2);
            create_gc(&mut client, &mut server, gc, source, 0, &[]);
            fill(
                &mut client,
                &mut server,
                source,
                gc,
                0x0015_5AAA & mask,
                &[(0, 0, 4, 2)],
            );

            let destination = client.xid(0x0760 + u32::from(depth));
            create_pixmap(&mut client, &mut server, depth, destination, 4, 2);
            fill(
                &mut client,
                &mut server,
                destination,
                gc,
                0x0003_0F0F & mask,
                &[(0, 0, 4, 2)],
            );

            // XOR with a partial plane mask: selected bits flip, the rest stay.
            let planes = (0x0000_00FF & mask).max(1);
            change_gc(
                &mut client,
                &mut server,
                gc,
                core_wire::GC_FUNCTION | core_wire::GC_PLANE_MASK,
                &[6, planes],
            );
            commit(
                &mut client,
                &mut server,
                &core_wire::copy_area(order, source, destination, gc, 0, 0, 0, 0, 4, 2),
            )?;
            let expected = ((0x0015_5AAA ^ 0x0003_0F0F) & planes) | (0x0003_0F0F & !planes);
            ensure!(
                read_pixel(&mut client, &mut server, destination, depth, 1, 1)?
                    == (expected & mask),
                "{order:?} depth {depth}: XOR/plane-mask result is wrong"
            );
        }
    }
    Ok(())
}

/// TC-293: holes keep the destination pixels on a pixmap, and exposures
/// report only the hole; DAMAGE covers the written pixels only.
pub fn same_depth_copies__report_holes_and_damage_by_depth() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        for depth in COPY_DEPTHS {
            let mut server = session::default_server();
            let mut client = Client::connect(&mut server, order);
            let mask = depth_mask(depth);

            let source = client.xid(0x0780 + u32::from(depth));
            let gc = client.xid(0x0790 + u32::from(depth));
            create_pixmap(&mut client, &mut server, depth, source, 16, 4);
            create_gc(&mut client, &mut server, gc, source, 0, &[]);
            fill(
                &mut client,
                &mut server,
                source,
                gc,
                0x0011_1111 & mask,
                &[(0, 0, 16, 4)],
            );

            let destination = client.xid(0x07A0 + u32::from(depth));
            create_pixmap(&mut client, &mut server, depth, destination, 12, 4);
            fill(
                &mut client,
                &mut server,
                destination,
                gc,
                0x0000_0022 & mask,
                &[(0, 0, 12, 4)],
            );

            // Start at source x=12 so the last four columns are holes.
            commit(
                &mut client,
                &mut server,
                &core_wire::copy_area(order, source, destination, gc, 12, 0, 0, 0, 8, 2),
            )?;
            ensure!(
                read_pixel(&mut client, &mut server, destination, depth, 0, 0)?
                    == (0x0011_1111 & mask),
                "{order:?} depth {depth}: in-bounds copy is wrong"
            );
            ensure!(
                read_pixel(&mut client, &mut server, destination, depth, 5, 0)?
                    == (0x0000_0022 & mask),
                "{order:?} depth {depth}: hole changed the destination"
            );
            let event = client.event();
            let exposure = core_wire::parse_graphics_exposure(order, &event);
            ensure!(
                exposure.drawable == destination
                    && exposure.major == 62
                    && exposure.minor == 0
                    && exposure.count == 0
                    && exposure.x == 4
                    && exposure.y == 0
                    && exposure.width == 4
                    && exposure.height == 2,
                "{order:?} depth {depth}: hole exposure is {exposure:?}"
            );

            // In-bounds copy reports NoExposure.
            commit(
                &mut client,
                &mut server,
                &core_wire::copy_area(order, source, destination, gc, 0, 0, 0, 0, 8, 2),
            )?;
            let event = client.event();
            let (_, drawable, major) = core_wire::parse_no_exposure(order, &event);
            ensure!(
                drawable == destination && major == 62,
                "{order:?} depth {depth}: NoExposure names {drawable:#x}/{major}"
            );

            // DAMAGE reports only the copied rectangle on the destination.
            let mut damage_server = session::server_with_extensions(ENABLED_XFIXES_DAMAGE);
            let pair = attach(&mut damage_server, order);
            let damage = pair.damage_major;
            let xfixes = pair.xfixes_major;
            let mut reader = pair.client;
            reader.roundtrip(
                &mut damage_server,
                &damage_wire::query_version(order, xfixes, 0, 2, 0),
            );
            reader.roundtrip(
                &mut damage_server,
                &damage_wire::damage_query_version(order, damage, 1, 1),
            );
            let src = reader.xid(0x07B0 + u32::from(depth));
            let dst = reader.xid(0x07C0 + u32::from(depth));
            let dgc = reader.xid(0x07D0 + u32::from(depth));
            create_pixmap(&mut reader, &mut damage_server, depth, src, 16, 4);
            create_pixmap(&mut reader, &mut damage_server, depth, dst, 12, 4);
            create_gc(&mut reader, &mut damage_server, dgc, src, 0, &[]);
            fill(
                &mut reader,
                &mut damage_server,
                src,
                dgc,
                0x0011_1111 & mask,
                &[(0, 0, 16, 4)],
            );
            let monitor = reader.xid(0x07E0 + u32::from(depth));
            commit(
                &mut reader,
                &mut damage_server,
                &damage_wire::damage_create(order, damage, monitor, dst, 0),
            )?;
            commit(
                &mut reader,
                &mut damage_server,
                &core_wire::copy_area(order, src, dst, dgc, 12, 0, 0, 0, 8, 2),
            )?;
            let base = damage_server
                .registry()
                .find_name(b"DAMAGE")
                .and_then(|extension| extension.event_base)
                .expect("DAMAGE event base");
            let mut seen = Vec::new();
            while reader.has_pending() {
                let bytes = reader.event();
                if bytes[0] == base {
                    seen.push(damage_wire::parse_damage_event(order, &bytes));
                }
            }
            ensure!(
                seen.len() == 1
                    && seen[0].drawable == dst
                    && seen[0].area.x == 0
                    && seen[0].area.y == 0
                    && seen[0].area.width == 4
                    && seen[0].area.height == 2,
                "{order:?} depth {depth}: pixmap damage is {seen:?}"
            );
        }
    }
    Ok(())
}

/// TC-293: equal-depth copies succeed where the old contract refused them,
/// and the remaining refusals stay.
pub fn same_depth_copies__replace_the_equal_non_24_refusal() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::default_server();
        let mut client = Client::connect(&mut server, order);

        let deep = client.xid(0x0800);
        let deep_gc = client.xid(0x0801);
        let deep_other = client.xid(0x0802);
        create_pixmap(&mut client, &mut server, 32, deep, 4, 4);
        create_pixmap(&mut client, &mut server, 32, deep_other, 4, 4);
        create_gc(&mut client, &mut server, deep_gc, deep, 0, &[]);
        fill(
            &mut client,
            &mut server,
            deep,
            deep_gc,
            0x00AB_CDEF,
            &[(0, 0, 4, 4)],
        );
        commit(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, deep, deep_other, deep_gc, 0, 0, 0, 0, 4, 4),
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, deep_other, 32, 2, 2)? == 0x00AB_CDEF,
            "{order:?}: depth-32 pixmap copy was refused or lost pixels"
        );

        // A depth-1 bitmap stays outside the copy promise.
        let bitmap = client.xid(0x0810);
        let bitmap_gc = client.xid(0x0811);
        create_pixmap(&mut client, &mut server, 1, bitmap, 8, 8);
        create_gc(&mut client, &mut server, bitmap_gc, bitmap, 0, &[]);
        expect_error(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, bitmap, bitmap, bitmap_gc, 0, 0, 0, 0, 4, 4),
            17,
            "CopyArea between depth-1 bitmaps",
        )?;

        // Unequal depths and a GC of another depth keep their errors.
        expect_error(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, deep, bitmap, deep_gc, 0, 0, 0, 0, 4, 4),
            8,
            "CopyArea across unequal depths",
        )?;
        let shallow = client.xid(0x0820);
        let shallow_gc = client.xid(0x0821);
        create_pixmap(&mut client, &mut server, 8, shallow, 4, 4);
        create_gc(&mut client, &mut server, shallow_gc, shallow, 0, &[]);
        expect_error(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, deep, deep_other, shallow_gc, 0, 0, 0, 0, 4, 4),
            8,
            "CopyArea with a GC of another depth",
        )?;
    }
    Ok(())
}

/// TC-293: a shared depth-32 pixmap participates as a copy source, and the
/// copy writes the same bytes the segment holds.
pub fn same_depth_copies__accept_shared_depth_32_sources() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::server_with_extensions(ENABLED_SHM);
        let mut client = Client::connect(&mut server, order);
        let (major, _, _) =
            session::extension_identity(&mut client, &mut server, order, b"MIT-SHM")
                .expect("MIT-SHM is discoverable");
        let segment = shm_wire::Segment::create(4096);
        let (stride, bytes_per_pixel) = shm_wire::packed_layout(8, 32);
        let mut rows = vec![0u8; stride * 4];
        for row in 0..4usize {
            for column in 0..8usize {
                let value = 0x0010_0000u32 + (row * 8 + column) as u32;
                let offset = row * stride + column * bytes_per_pixel;
                rows[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
        }
        segment.write(16, &rows);
        let seg = client.xid(0x0840);
        commit(
            &mut client,
            &mut server,
            &shm_wire::attach(order, major, seg, segment.shmid(), 0),
        )?;
        let shared = client.xid(0x0841);
        let root = client.root;
        commit(
            &mut client,
            &mut server,
            &shm_wire::create_pixmap(order, major, shared, root, 8, 4, 32, seg, 16),
        )?;
        let gc = client.xid(0x0842);
        create_gc(&mut client, &mut server, gc, shared, 0, &[]);
        let destination = client.xid(0x0843);
        create_pixmap(&mut client, &mut server, 32, destination, 8, 4);
        commit(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, shared, destination, gc, 0, 0, 0, 0, 8, 4),
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, destination, 32, 0, 0)? == 0x0010_0000,
            "{order:?}: shared depth-32 source lost its first pixel"
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 32, 7, 3)? == 0x0010_001F,
            "{order:?}: shared depth-32 source lost its far corner"
        );
    }
    Ok(())
}

/// TC-293: a GC region clip still limits a same-depth copy at depth 8.
pub fn same_depth_copies__respect_the_gc_region_clip() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let mut server = session::server_with_extensions(ENABLED_XFIXES_DAMAGE);
        let pair = attach(&mut server, order);
        let xfixes = pair.xfixes_major;
        let mut client = pair.client;
        client.roundtrip(
            &mut server,
            &damage_wire::query_version(order, xfixes, 0, 2, 0),
        );
        let source = client.xid(0x0850);
        let gc = client.xid(0x0851);
        create_pixmap(&mut client, &mut server, 8, source, 8, 8);
        create_gc(&mut client, &mut server, gc, source, 0, &[]);
        fill(
            &mut client,
            &mut server,
            source,
            gc,
            0x0000_0033,
            &[(0, 0, 8, 8)],
        );
        let destination = client.xid(0x0852);
        create_pixmap(&mut client, &mut server, 8, destination, 8, 8);
        fill(
            &mut client,
            &mut server,
            destination,
            gc,
            0x0000_0044,
            &[(0, 0, 8, 8)],
        );
        let region = client.xid(0x0853);
        commit(
            &mut client,
            &mut server,
            &damage_wire::create_region(order, xfixes, region, &[shape_rect(0, 0, 4, 8)]),
        )?;
        commit(
            &mut client,
            &mut server,
            &damage_wire::set_gc_clip_region(order, xfixes, gc, region, 0, 0),
        )?;
        commit(
            &mut client,
            &mut server,
            &core_wire::copy_area(order, source, destination, gc, 0, 0, 0, 0, 8, 8),
        )?;
        commit(
            &mut client,
            &mut server,
            &damage_wire::set_gc_clip_region(order, xfixes, gc, 0, 0, 0),
        )?;
        ensure!(
            read_pixel(&mut client, &mut server, destination, 8, 1, 1)? == 0x0000_0033,
            "{order:?}: GC region clip did not admit the copied half"
        );
        ensure!(
            read_pixel(&mut client, &mut server, destination, 8, 6, 1)? == 0x0000_0044,
            "{order:?}: GC region clip did not exclude the other half"
        );
    }
    Ok(())
}
