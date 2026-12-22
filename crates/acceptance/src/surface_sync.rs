//! Embedded host surface synchronisation for `core_modern` restacking (C-16).
//!
//! These carriers read the host's own `Upsert`/`Frame` events and, on an ABI
//! major 2 instance, the `SURFACE_UPSERT` stream, so stale stacking, a missing
//! frame or a frame that still holds a moved child fails.

use crate::core_wire::{self, WindowAttributes};
use crate::ensure;
use crate::session::{Client, COOKIE};
use crate::wirebytes::Order;
use xserver_core::wm::V2Event;
use xserver_core::{
    big_requests_extension, ExtensionRegistry, HostEvent, Server, ServerConfig, PROFILE_CORE_MODERN,
};

const INPUT_OUTPUT: u16 = 1;

fn embedded_server(abi_major: u32) -> Server {
    let mut registry = ExtensionRegistry::new();
    registry
        .register(big_requests_extension())
        .expect("BIG-REQUESTS descriptor is complete");
    let mut config = ServerConfig::new(COOKIE);
    config.registry = registry;
    config.root_width = 200;
    config.root_height = 160;
    config.profiles = PROFILE_CORE_MODERN;
    config.embedded = true;
    config.abi_major = abi_major;
    Server::new(config).expect("embedded core_modern profile starts")
}

fn create_and_map(
    client: &mut Client,
    server: &mut Server,
    order: Order,
    wid: u32,
    parent: u32,
    x: i16,
    y: i16,
    width: u16,
    height: u16,
    background: u32,
) {
    let mut attributes = WindowAttributes::default();
    attributes.background_pixel = Some(background);
    client.send_and_pump(
        server,
        &core_wire::create_window(
            order,
            wid,
            parent,
            x,
            y,
            width,
            height,
            0,
            INPUT_OUTPUT,
            &attributes,
        ),
    );
    client.send_and_pump(server, &core_wire::map_window(order, wid));
}

/// One host event in delivery order.
#[derive(PartialEq, Debug)]
enum HostStep {
    Upsert(xserver_core::SurfaceId, u32),
    Frame(xserver_core::SurfaceId, u32, u32, Vec<u8>),
}

/// One `SURFACE_UPSERT` record of the v2 stream: sequence, surface id, xid,
/// window generation, instance generation and stacking index.
type UpsertRecord = (u64, u64, u32, u64, u64, u32);

/// Drain the v2 stream in order, reading frame pixels before returning the
/// lease so the next frame can be produced, and collect the surface records.
/// A v2 instance delivers its software frames on that stream
/// (`XSV_EVENT_V2_FRAME`).
fn drain_stream(server: &mut Server, upserts: &mut Vec<UpsertRecord>) -> Vec<HostStep> {
    let mut steps = Vec::new();
    while let Some(queued) = server.pop_v2_event() {
        match queued.event {
            V2Event::SurfaceUpsert {
                instance_generation,
                surface,
                xid,
                window_generation,
                stacking,
                ..
            } => {
                upserts.push((
                    queued.sequence,
                    surface,
                    xid,
                    window_generation,
                    instance_generation,
                    stacking,
                ));
                steps.push(HostStep::Upsert(xserver_core::SurfaceId(surface), stacking));
            }
            V2Event::Frame(frame) => {
                let pixels = server
                    .frame_pixels(frame.token)
                    .map(<[u8]>::to_vec)
                    .unwrap_or_default();
                let _ = server.finish_lease_v2(frame.token, -1);
                steps.push(HostStep::Frame(
                    xserver_core::SurfaceId(frame.surface),
                    frame.width,
                    frame.height,
                    pixels,
                ));
            }
            _ => {}
        }
    }
    steps
}

/// Drain the stream this instance actually delivers on and keep its ordered
/// host steps: ABI major 2 uses the v2 stream, ABI major 1 the v1 queue.
fn host_steps(server: &mut Server) -> Vec<HostStep> {
    if server.abi_major() == 2 {
        return drain_stream(server, &mut Vec::new());
    }
    let mut steps = Vec::new();
    while let Some(event) = server.pop_host_event() {
        match event {
            HostEvent::Upsert { surface, upsert } => {
                steps.push(HostStep::Upsert(surface, upsert.stacking));
            }
            HostEvent::Frame {
                surface,
                token,
                width,
                height,
                ..
            } => {
                let pixels = server
                    .frame_pixels(token.0)
                    .map(<[u8]>::to_vec)
                    .unwrap_or_default();
                let _ = server.finish_frame(token.0);
                steps.push(HostStep::Frame(surface, width, height, pixels));
            }
            _ => {}
        }
    }
    steps
}

fn last_frame(steps: &[HostStep], surface: xserver_core::SurfaceId) -> Option<(u32, u32, Vec<u8>)> {
    steps.iter().rev().find_map(|step| match step {
        HostStep::Frame(framed, width, height, pixels) if *framed == surface => {
            Some((*width, *height, pixels.clone()))
        }
        _ => None,
    })
}

fn frame_after_upsert(steps: &[HostStep], surface: xserver_core::SurfaceId) -> bool {
    let Some(upsert_at) = steps
        .iter()
        .position(|step| matches!(step, HostStep::Upsert(framed, _) if *framed == surface))
    else {
        return false;
    };
    steps[upsert_at..]
        .iter()
        .any(|step| matches!(step, HostStep::Frame(framed, ..) if *framed == surface))
}

fn pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> u32 {
    let offset = ((y * width + x) * 4) as usize;
    u32::from_le_bytes([
        pixels[offset],
        pixels[offset + 1],
        pixels[offset + 2],
        pixels[offset + 3],
    ])
}

/// `CirculateWindow` updates host stacking, repaints the changed surfaces and
/// advances the v2 `SURFACE_UPSERT` sequence without a preceding drain.
pub fn circulate__updates_host_surface_stacking() -> Result<(), String> {
    let order = Order::Le;
    let mut server = embedded_server(2);
    let mut client = Client::connect(&mut server, order);
    let root = client.root;
    let bottom_xid = client.xid(2);
    let top_xid = client.xid(3);
    create_and_map(
        &mut client,
        &mut server,
        order,
        bottom_xid,
        root,
        0,
        0,
        20,
        20,
        0x0011_2233,
    );
    create_and_map(
        &mut client,
        &mut server,
        order,
        top_xid,
        root,
        30,
        0,
        20,
        20,
        0x0044_5566,
    );
    // Read the mapping generation from the v2 stream but leave the host event
    // queue untouched: the restack must repaint the mapped surfaces without a
    // pre-drain.
    let mut mapped: Vec<UpsertRecord> = Vec::new();
    let _ = drain_stream(&mut server, &mut mapped);
    let last_map_sequence = mapped.iter().map(|entry| entry.0).max().unwrap_or(0);
    ensure!(
        mapped.len() == 2,
        "expected two mapping SURFACE_UPSERT events: {mapped:?}"
    );
    let bottom = mapped
        .iter()
        .find(|entry| entry.2 == bottom_xid)
        .ok_or("no mapping event for the bottom window")?;
    let top = mapped
        .iter()
        .find(|entry| entry.2 == top_xid)
        .ok_or("no mapping event for the top window")?;
    ensure!(
        bottom.5 == 0 && top.5 == 1,
        "mapping stacking was not bottom=0/top=1: {mapped:?}"
    );

    client.send_and_pump(
        &mut server,
        &crate::core_modern::circulate_window(order, 0, root),
    );
    let mut restacked: Vec<UpsertRecord> = Vec::new();
    let steps = drain_stream(&mut server, &mut restacked);
    for (label, surface, expected_stacking) in [("bottom", bottom.1, 1u32), ("top", top.1, 0u32)] {
        let surface = xserver_core::SurfaceId(surface);
        let last_upsert = steps
            .iter()
            .rposition(|step| matches!(step, HostStep::Upsert(framed, _) if *framed == surface))
            .ok_or(format!("{label} surface has no restack UPSERT"))?;
        ensure!(
            steps[last_upsert] == HostStep::Upsert(surface, expected_stacking),
            "{label} surface restacked to the wrong index"
        );
        // Old queued frames are dropped, so nothing for this surface is
        // delivered between the mapping and the new UPSERT.
        ensure!(
            !steps[..last_upsert]
                .iter()
                .any(|step| matches!(step, HostStep::Frame(framed, ..) if *framed == surface)),
            "a stale {label} frame was delivered before the new UPSERT"
        );
        ensure!(
            steps[last_upsert..]
                .iter()
                .any(|step| matches!(step, HostStep::Frame(framed, ..) if *framed == surface)),
            "the {label} surface received no frame after its new UPSERT"
        );
    }

    // The v2 stream carries the same change per surface: the new stacking,
    // stable generations and a strictly increasing sequence.
    ensure!(
        restacked.len() == 2,
        "expected two restack SURFACE_UPSERT events: {restacked:?}"
    );
    ensure!(
        restacked[0].0 > last_map_sequence && restacked[0].0 < restacked[1].0,
        "SURFACE_UPSERT sequence did not advance: {restacked:?}"
    );
    for entry in &restacked {
        let (mapping_sequence, _, xid, window_generation, instance_generation, _) = mapped
            .iter()
            .find(|mapped| mapped.1 == entry.1)
            .ok_or("restack event named an unknown surface")?;
        ensure!(*xid == entry.2, "SURFACE_UPSERT changed the window id");
        ensure!(
            *window_generation == entry.3,
            "SURFACE_UPSERT changed the window generation"
        );
        ensure!(
            *instance_generation == entry.4,
            "SURFACE_UPSERT changed the instance generation"
        );
        ensure!(
            entry.0 > *mapping_sequence,
            "SURFACE_UPSERT did not advance past the mapping sequence"
        );
        let expected = if entry.2 == bottom_xid { 1 } else { 0 };
        ensure!(
            entry.5 == expected,
            "SURFACE_UPSERT stacking for {} was {} instead of {expected}",
            entry.2,
            entry.5
        );
    }
    Ok(())
}

/// Reparenting a mapped child invalidates the surface it left and repaints the
/// surface it joined.
pub fn reparent__invalidates_the_old_top_level_surface() -> Result<(), String> {
    let order = Order::Le;
    let mut server = embedded_server(1);
    let mut client = Client::connect(&mut server, order);
    let root = client.root;
    let left = client.xid(2);
    let right = client.xid(3);
    let child = client.xid(4);
    create_and_map(
        &mut client,
        &mut server,
        order,
        left,
        root,
        0,
        0,
        40,
        30,
        0x0010_1010,
    );
    create_and_map(
        &mut client,
        &mut server,
        order,
        right,
        root,
        60,
        0,
        40,
        30,
        0x0020_2020,
    );
    let mapped = host_steps(&mut server);
    let mut surfaces: Vec<xserver_core::SurfaceId> = mapped
        .iter()
        .filter_map(|step| match step {
            HostStep::Upsert(surface, _) => Some(*surface),
            _ => None,
        })
        .collect();
    surfaces.sort_unstable();
    surfaces.dedup();
    ensure!(
        surfaces.len() == 2,
        "expected two root surfaces: {surfaces:?}"
    );
    create_and_map(
        &mut client,
        &mut server,
        order,
        child,
        left,
        5,
        5,
        10,
        10,
        0x00ab_cdef,
    );
    let painted = host_steps(&mut server);
    let left_surface = surfaces
        .iter()
        .copied()
        .find(|surface| {
            last_frame(&painted, *surface)
                .map(|(width, _, pixels)| pixel(&pixels, width, 5, 5) == 0x00ab_cdef)
                .unwrap_or(false)
        })
        .ok_or("no surface showed the mapped child")?;
    let right_surface = surfaces
        .iter()
        .copied()
        .find(|surface| *surface != left_surface)
        .ok_or("no second root surface")?;

    // Move the mapped child to the other root child.
    client.send_and_pump(
        &mut server,
        &crate::core_modern::reparent_window(order, child, right, 5, 5),
    );
    let moved = host_steps(&mut server);
    let (old_width, _, old_pixels) =
        last_frame(&moved, left_surface).ok_or("the old surface produced no frame")?;
    ensure!(
        pixel(&old_pixels, old_width, 5, 5) != 0x00ab_cdef,
        "the old top-level surface kept the moved child's pixels"
    );
    ensure!(
        pixel(&old_pixels, old_width, 5, 5) == 0x0010_1010,
        "the old surface did not repaint its own background"
    );
    let (new_width, _, new_pixels) =
        last_frame(&moved, right_surface).ok_or("the new surface produced no frame")?;
    ensure!(
        pixel(&new_pixels, new_width, 5, 5) == 0x00ab_cdef,
        "the new top-level surface did not receive the moved child's pixels"
    );
    Ok(())
}
