//! AC-23 layer evidence for ADR-002.
//!
//! The capability layer owns resources, surfaces, frames and input; it has no
//! X11 endpoint and no discovery behavior.  Registration and discovery live in
//! the protocol session, which only answers an adopted client's requests.

use std::os::unix::fs::FileTypeExt;

use xserver_core::host::{HostState, Limits, SurfaceRect, Upsert};
use xserver_core::{Server, ServerConfig};

const COOKIE: &[u8] = b"layer-boundary";

#[test]
fn capability_host_state__emits_only_host_notification_tags() {
    let mut host = HostState::new(Limits::default(), true);
    let rect = SurfaceRect {
        x: 4,
        y: 8,
        width: 32,
        height: 16,
    };
    let surface = host
        .register_surface(
            0x0100_0000,
            rect,
            0,
            false,
            None,
            xserver_core::host::FRAME_FORMAT_BGRX8888,
            1,
            0,
        )
        .expect("surface identity");

    host.push_upsert(
        surface,
        Upsert {
            rect,
            stacking: 0,
            is_override_redirect: false,
            transient: None,
        },
    );
    assert_eq!(host.pop_event().expect("upsert").tag(), 3);

    host.push_hide(surface);
    assert_eq!(host.pop_event().expect("hide").tag(), 1);

    host.push_frame(
        surface,
        std::sync::Arc::new(vec![0; 32 * 16 * 4]),
        Vec::new(),
    );
    assert_eq!(host.pop_event().expect("frame").tag(), 4);

    host.push_destroy(surface);
    assert_eq!(host.pop_event().expect("destroy").tag(), 2);

    // The capability event surface is exactly the four host tags: it has no
    // extension list or discovery record to emit.
    assert!(host.pop_event().is_none(), "capability layer queued more");
}

#[test]
fn embedded_capability_instance__owns_no_socket_endpoint_before_adoption() {
    let mut config = ServerConfig::new(COOKIE.to_vec());
    config.embedded = true;
    let mut server = Server::new(config).expect("embedded instance");

    let fd = server.poll_descriptor();
    assert!(fd >= 0, "embedded instance has no poll descriptor");
    let kind = std::fs::metadata(format!("/proc/self/fd/{fd}"))
        .expect("poll descriptor is open")
        .file_type();
    assert!(!kind.is_socket(), "capability layer owns a socket endpoint");

    // Nothing is advertised or accepted until the host adopts a connected
    // stream; discovery is a protocol-session behavior.
    assert_eq!(server.client_count(), 0);
    assert!(server.pop_host_event().is_none());
}
