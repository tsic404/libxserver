//! XFIXES and DAMAGE codec checks against independently assembled records
//! (AC-75).
//!
//! The generated codecs are compared with bytes built from the upstream XML
//! layouts; no expected byte comes from the server codecs themselves.

use xserver_wire::generated::extension::{
    decode_add_request, decode_copy_region_request, decode_create_region_request,
    decode_create_request, decode_damage_query_version_request, decode_destroy_region_request,
    decode_destroy_request, decode_fetch_region_reply, decode_fetch_region_request,
    decode_intersect_region_request, decode_region_extents_request,
    decode_set_gcclip_region_request, decode_subtract_region_request, decode_subtract_request,
    decode_translate_region_request, decode_union_region_request,
    decode_xfixes_query_version_request, encode_damage_query_version_reply,
    encode_fetch_region_reply, encode_xfixes_query_version_reply, DamageQueryVersionReply,
    FetchRegionReply, XFixesQueryVersionReply, RECTANGLE,
};
use xserver_wire::WireErrorKind;

use crate::ensure;
use crate::wirebytes::{Order, Raw};

const MAJOR: u8 = 200;

fn decode_error_kind<F>(result: Result<F, xserver_wire::WireError>) -> Option<WireErrorKind> {
    result.err().map(|error| error.kind)
}

fn frame(order: Order, minor: u8, units: u16, body: Raw) -> Vec<u8> {
    Raw::new()
        .u8(MAJOR)
        .u8(minor)
        .u16(order, units)
        .raw(&body.done())
        .done()
}

pub fn run() -> Result<(), String> {
    for order in [Order::Le, Order::Be] {
        let wire = order.wire();

        // XFIXES QueryVersion.
        let request = Raw::new().u32(order, 6).u32(order, 0).done();
        let request = frame(order, 0, 3, Raw::new().raw(&request));
        let decoded = decode_xfixes_query_version_request(wire, &request)
            .map_err(|error| format!("{order:?} XFIXES QueryVersion: {error}"))?;
        ensure!(
            decoded.client_major_version == 6 && decoded.client_minor_version == 0,
            "{order:?} XFIXES QueryVersion fields"
        );
        let reply = XFixesQueryVersionReply {
            major_version: 2,
            minor_version: 0,
        };
        let encoded = encode_xfixes_query_version_reply(wire, 7, &reply)
            .map_err(|error| error.to_string())?;
        let expected = Raw::new()
            .u8(1)
            .u8(0)
            .u16(order, 7)
            .u32(order, 0)
            .u32(order, 2)
            .u32(order, 0)
            .pad(16)
            .done();
        ensure!(
            encoded == expected,
            "{order:?} XFIXES QueryVersion reply bytes differ"
        );

        // DAMAGE QueryVersion.
        let request = Raw::new().u32(order, 1).u32(order, 2).done();
        let request = frame(order, 0, 3, Raw::new().raw(&request));
        let decoded = decode_damage_query_version_request(wire, &request)
            .map_err(|error| format!("{order:?} DAMAGE QueryVersion: {error}"))?;
        ensure!(
            decoded.client_major_version == 1 && decoded.client_minor_version == 2,
            "{order:?} DAMAGE QueryVersion fields"
        );
        let encoded = encode_damage_query_version_reply(
            wire,
            9,
            &DamageQueryVersionReply {
                major_version: 1,
                minor_version: 1,
            },
        )
        .map_err(|error| error.to_string())?;
        let expected = Raw::new()
            .u8(1)
            .u8(0)
            .u16(order, 9)
            .u32(order, 0)
            .u32(order, 1)
            .u32(order, 1)
            .pad(16)
            .done();
        ensure!(
            encoded == expected,
            "{order:?} DAMAGE QueryVersion reply bytes differ"
        );

        // CreateRegion: empty and populated lists with signed/unsigned fields.
        let empty = frame(order, 5, 2, Raw::new().u32(order, 0x1234_5678));
        let decoded = decode_create_region_request(wire, &empty)
            .map_err(|error| format!("{order:?} empty CreateRegion: {error}"))?;
        ensure!(
            decoded.region == 0x1234_5678 && decoded.rectangles.is_empty(),
            "{order:?} empty CreateRegion fields"
        );
        let body = Raw::new()
            .u32(order, 0x0BAD_F00D)
            .i16(order, -32768)
            .i16(order, 32767)
            .u16(order, 65535)
            .u16(order, 1)
            .i16(order, 1)
            .i16(order, -1)
            .u16(order, 0)
            .u16(order, 65535);
        let request = frame(order, 5, 6, body);
        let decoded = decode_create_region_request(wire, &request)
            .map_err(|error| format!("{order:?} populated CreateRegion: {error}"))?;
        ensure!(
            decoded.region == 0x0BAD_F00D
                && decoded.rectangles
                    == vec![
                        RECTANGLE {
                            x: -32768,
                            y: 32767,
                            width: 65535,
                            height: 1
                        },
                        RECTANGLE {
                            x: 1,
                            y: -1,
                            width: 0,
                            height: 65535
                        }
                    ],
            "{order:?} populated CreateRegion fields"
        );

        // A complete frame ending in a partial rectangle is a length error.
        let partial = frame(
            order,
            5,
            4,
            Raw::new()
                .u32(order, 0x55)
                .i16(order, 1)
                .i16(order, 2)
                .u16(order, 3),
        );
        ensure!(
            decode_error_kind(decode_create_region_request(wire, &partial))
                == Some(WireErrorKind::BadLength),
            "{order:?} partial CreateRegion was accepted"
        );

        // Single-region requests.
        let decoded = decode_destroy_region_request(
            wire,
            &frame(order, 10, 2, Raw::new().u32(order, 0x1111)),
        )
        .map_err(|error| error.to_string())?;
        ensure!(decoded.region == 0x1111, "{order:?} DestroyRegion");

        let decoded = decode_copy_region_request(
            wire,
            &frame(order, 12, 3, Raw::new().u32(order, 1).u32(order, 2)),
        )
        .map_err(|error| error.to_string())?;
        ensure!(
            decoded.source == 1 && decoded.destination == 2,
            "{order:?} CopyRegion"
        );

        for (minor, kind) in [
            (13u8, "UnionRegion"),
            (14, "IntersectRegion"),
            (15, "SubtractRegion"),
        ] {
            let request = frame(
                order,
                minor,
                4,
                Raw::new().u32(order, 10).u32(order, 20).u32(order, 30),
            );
            let fields = match minor {
                13 => {
                    let decoded = decode_union_region_request(wire, &request)
                        .map_err(|error| format!("{order:?} {kind}: {error}"))?;
                    (decoded.source1, decoded.source2, decoded.destination)
                }
                14 => {
                    let decoded = decode_intersect_region_request(wire, &request)
                        .map_err(|error| format!("{order:?} {kind}: {error}"))?;
                    (decoded.source1, decoded.source2, decoded.destination)
                }
                _ => {
                    let decoded = decode_subtract_region_request(wire, &request)
                        .map_err(|error| format!("{order:?} {kind}: {error}"))?;
                    (decoded.source1, decoded.source2, decoded.destination)
                }
            };
            ensure!(fields == (10, 20, 30), "{order:?} {kind} fields");
        }

        let decoded = decode_translate_region_request(
            wire,
            &frame(
                order,
                17,
                3,
                Raw::new()
                    .u32(order, 0x2222)
                    .i16(order, -32768)
                    .i16(order, 32767),
            ),
        )
        .map_err(|error| error.to_string())?;
        ensure!(
            decoded.region == 0x2222 && decoded.dx == -32768 && decoded.dy == 32767,
            "{order:?} TranslateRegion"
        );

        let decoded = decode_region_extents_request(
            wire,
            &frame(order, 18, 3, Raw::new().u32(order, 3).u32(order, 4)),
        )
        .map_err(|error| error.to_string())?;
        ensure!(
            decoded.source == 3 && decoded.destination == 4,
            "{order:?} RegionExtents"
        );

        let decoded = decode_set_gcclip_region_request(
            wire,
            &frame(
                order,
                20,
                4,
                Raw::new()
                    .u32(order, 0x3333)
                    .u32(order, 0x4444)
                    .i16(order, -1)
                    .i16(order, 32767),
            ),
        )
        .map_err(|error| error.to_string())?;
        ensure!(
            decoded.gc == 0x3333
                && decoded.region == 0x4444
                && decoded.x_origin == -1
                && decoded.y_origin == 32767,
            "{order:?} SetGCClipRegion"
        );

        // FetchRegion request and reply.
        let decoded =
            decode_fetch_region_request(wire, &frame(order, 19, 2, Raw::new().u32(order, 0x5555)))
                .map_err(|error| error.to_string())?;
        ensure!(decoded.region == 0x5555, "{order:?} FetchRegion request");

        let reply = FetchRegionReply {
            extents: RECTANGLE {
                x: -2,
                y: -3,
                width: 8,
                height: 9,
            },
            rectangles: vec![
                RECTANGLE {
                    x: -2,
                    y: -3,
                    width: 4,
                    height: 2,
                },
                RECTANGLE {
                    x: 2,
                    y: 1,
                    width: 4,
                    height: 5,
                },
            ],
        };
        let encoded =
            encode_fetch_region_reply(wire, 11, &reply).map_err(|error| error.to_string())?;
        let expected = Raw::new()
            .u8(1)
            .u8(0)
            .u16(order, 11)
            .u32(order, 4)
            .i16(order, -2)
            .i16(order, -3)
            .u16(order, 8)
            .u16(order, 9)
            .pad(16)
            .i16(order, -2)
            .i16(order, -3)
            .u16(order, 4)
            .u16(order, 2)
            .i16(order, 2)
            .i16(order, 1)
            .u16(order, 4)
            .u16(order, 5)
            .done();
        ensure!(
            encoded == expected,
            "{order:?} FetchRegion reply header, length, extents or rectangles differ"
        );
        let decoded = decode_fetch_region_reply(wire, &expected)
            .map_err(|error| format!("{order:?} FetchRegion reply: {error}"))?;
        ensure!(
            decoded == reply,
            "{order:?} FetchRegion reply round-trip differs"
        );

        // DAMAGE requests.
        let decoded = decode_create_request(
            wire,
            &frame(
                order,
                1,
                4,
                Raw::new()
                    .u32(order, 0x6666)
                    .u32(order, 0x7777)
                    .u8(3)
                    .pad(3),
            ),
        )
        .map_err(|error| error.to_string())?;
        ensure!(
            decoded.damage == 0x6666 && decoded.drawable == 0x7777 && decoded.level == 3,
            "{order:?} damage Create"
        );

        let decoded =
            decode_destroy_request(wire, &frame(order, 2, 2, Raw::new().u32(order, 0x8888)))
                .map_err(|error| error.to_string())?;
        ensure!(decoded.damage == 0x8888, "{order:?} damage Destroy");

        let decoded = decode_subtract_request(
            wire,
            &frame(
                order,
                3,
                4,
                Raw::new().u32(order, 0x9999).u32(order, 1).u32(order, 2),
            ),
        )
        .map_err(|error| error.to_string())?;
        ensure!(
            decoded.damage == 0x9999 && decoded.repair == 1 && decoded.parts == 2,
            "{order:?} damage Subtract"
        );

        let decoded = decode_add_request(
            wire,
            &frame(
                order,
                4,
                3,
                Raw::new().u32(order, 0xAAAA).u32(order, 0xBBBB),
            ),
        )
        .map_err(|error| error.to_string())?;
        ensure!(
            decoded.drawable == 0xAAAA && decoded.region == 0xBBBB,
            "{order:?} damage Add"
        );
    }
    Ok(())
}
