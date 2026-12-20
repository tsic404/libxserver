//! Unit tests for the enclosing module.

use super::*;
use xserver_core::profile::{ENABLED_XC_MISC, ENABLED_XKB};

const COOKIE: &[u8] = b"abi-cookie";

fn config(version: u32, size: u32) -> XsvConfig {
    XsvConfig {
        v1: XsvConfigV1 {
            size,
            abi_version: version,
            root_width: 640,
            root_height: 480,
            max_clients: 4,
            max_request_units: MIN_REQUEST_UNITS,
            max_pixmap_bytes: 640 * 480 * 4,
            max_surfaces: 4,
            frame_credit: 1,
            max_leases: 4,
            max_queued_input: 4,
            max_output_bytes: 4096,
            cookie: COOKIE.as_ptr(),
            cookie_len: COOKIE.len() as u32,
            reserved: 0,
        },
        enabled_extensions: 0,
    }
}

fn create(config: &XsvConfig) -> Result<*mut XsvInstance, u32> {
    let mut out = std::ptr::null_mut();
    let code = xsv_create(config, &mut out);
    if code == status(Status::Ok) {
        Ok(out)
    } else {
        assert!(out.is_null(), "a rejected create returned an instance");
        Err(code)
    }
}

fn teardown(instance: *mut XsvInstance) {
    assert_eq!(xsv_stop(instance), status(Status::Ok));
    assert_eq!(xsv_destroy(instance), status(Status::Ok));
}

#[test]
fn version_1_record__ignores_trailing_bytes_and_creates_core_only() {
    // Version 1 callers stop at the v0 record; the appended field is not
    // read even when the storage carries it (C-32).
    let mut cfg = config(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    cfg.enabled_extensions = u32::MAX;
    let instance = create(&cfg).expect("version 1 record");
    // SAFETY: `create` returned a live instance for this owner thread.
    assert!(unsafe { (*instance).server.registry().extensions().is_empty() });
    assert_eq!(xsv_abi_version(), ABI_VERSION);
    teardown(instance);
}

#[test]
fn version_2_zero_selection__creates_core_only_instance() {
    let cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
    let instance = create(&cfg).expect("selection 0");
    // SAFETY: `create` returned a live instance for this owner thread.
    assert!(unsafe { (*instance).server.registry().extensions().is_empty() });
    teardown(instance);
}

#[test]
fn version_2_xc_misc_selection__creates_instance_with_xc_misc() {
    let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
    cfg.enabled_extensions = ENABLED_XC_MISC;
    let instance = create(&cfg).expect("XC-MISC selection");
    // SAFETY: `create` returned a live instance for this owner thread.
    let registry = unsafe { &(*instance).server.registry() };
    let extensions = registry.extensions();
    assert_eq!(extensions.len(), 1);
    assert_eq!(extensions[0].descriptor.name, "XC-MISC");
    assert_eq!(extensions[0].descriptor.major_version, 1);
    assert_eq!(extensions[0].descriptor.minor_version, 1);
    teardown(instance);
}

#[test]
fn version_2_xkb_selection__creates_instance_with_xkeyboard() {
    let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
    cfg.enabled_extensions = ENABLED_XKB;
    let instance = create(&cfg).expect("XKEYBOARD selection");
    // SAFETY: `create` returned a live instance for this owner thread.
    let registry = unsafe { &(*instance).server.registry() };
    let extensions = registry.extensions();
    assert_eq!(extensions.len(), 1);
    assert_eq!(extensions[0].descriptor.name, "XKEYBOARD");
    assert_eq!(extensions[0].descriptor.major_version, 1);
    assert_eq!(extensions[0].descriptor.minor_version, 0);
    assert_eq!(extensions[0].descriptor.request_minors.len(), 12);
    teardown(instance);
}

#[test]
fn version_2_randr_selection__creates_instance_with_randr() {
    let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
    cfg.enabled_extensions = xserver_core::ENABLED_RANDR;
    let instance = create(&cfg).expect("RANDR selection");
    // SAFETY: `create` returned a live instance for this owner thread.
    let registry = unsafe { &(*instance).server.registry() };
    let extensions = registry.extensions();
    assert_eq!(extensions.len(), 1);
    assert_eq!(extensions[0].descriptor.name, "RANDR");
    assert_eq!(extensions[0].descriptor.major_version, 1);
    assert_eq!(extensions[0].descriptor.minor_version, 6);
    assert_eq!(extensions[0].descriptor.request_minors.len(), 17);
    teardown(instance);
}

#[test]
fn version_2_xi2_selection__creates_instance_with_the_shared_envelope() {
    // The `xi2` bit selects XInputExtension plus the shared Generic Event
    // Extension and depends on no other bit (C-174).
    let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
    cfg.enabled_extensions = xserver_core::ENABLED_XI2;
    let instance = create(&cfg).expect("xi2 selection");
    // SAFETY: `create` returned a live instance for this owner thread.
    let registry = unsafe { &(*instance).server.registry() };
    let names: Vec<&str> = registry
        .extensions()
        .iter()
        .map(|extension| extension.descriptor.name.as_str())
        .collect();
    assert_eq!(names, ["Generic Event Extension", "XInputExtension"]);
    let xinput = registry
        .find_name(b"XInputExtension")
        .expect("XInputExtension registered");
    assert_eq!(xinput.descriptor.major_version, 2);
    assert_eq!(xinput.descriptor.minor_version, 0);
    assert_eq!(xinput.descriptor.error_range, 5);
    assert_eq!(xinput.event_base, None);
    teardown(instance);

    // Both producers on one selection still register the envelope once.
    cfg.enabled_extensions = xserver_core::ENABLED_XI2
        | xserver_core::ENABLED_PRESENT
        | xserver_core::ENABLED_XFIXES_DAMAGE;
    let instance = create(&cfg).expect("xi2 with present");
    // SAFETY: `create` returned a live instance for this owner thread.
    let registry = unsafe { &(*instance).server.registry() };
    let names: Vec<&str> = registry
        .extensions()
        .iter()
        .map(|extension| extension.descriptor.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "DAMAGE",
            "Generic Event Extension",
            "Present",
            "XFIXES",
            "XInputExtension"
        ]
    );
    teardown(instance);
}

#[test]
fn version_2_unknown_bits__return_invalid_without_instance() {
    let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
    cfg.enabled_extensions = 1 << 31;
    assert!(matches!(
        create(&cfg),
        Err(code) if code == status(Status::Invalid)
    ));
}

#[test]
fn present_selection__needs_the_xfixes_pair_and_registers_the_envelope() {
    // The Present bit alone does not select its XFIXES dependency (C-100).
    let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
    cfg.enabled_extensions = xserver_core::ENABLED_PRESENT;
    assert!(matches!(
        create(&cfg),
        Err(code) if code == status(Status::Invalid)
    ));
    cfg.enabled_extensions = xserver_core::ENABLED_PRESENT | xserver_core::ENABLED_XFIXES_DAMAGE;
    let instance = create(&cfg).expect("present selection");
    // SAFETY: `create` returned a live instance for this owner thread.
    let registry = unsafe { &(*instance).server.registry() };
    let names: Vec<&str> = registry
        .extensions()
        .iter()
        .map(|extension| extension.descriptor.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["DAMAGE", "Generic Event Extension", "Present", "XFIXES"]
    );
    teardown(instance);
}

#[test]
fn version_2_truncated_record__returns_invalid_without_instance() {
    // The version 2 record requires the appended field (C-32).
    let cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V1_BYTES as u32);
    assert!(matches!(
        create(&cfg),
        Err(code) if code == status(Status::Invalid)
    ));
}

#[test]
fn public_config_record__matches_header_offsets() {
    assert_eq!(std::mem::size_of::<XsvConfigV1>(), CONFIG_V1_BYTES);
    // `enabled_extensions` follows the v1 prefix, and the C record pads to
    // its pointer alignment.
    assert_eq!(std::mem::size_of::<XsvConfig>(), CONFIG_V2_BYTES + 4);
}

// ---------------------------------------------------------- lifecycle units
//
// The C-host contract carriers under `tests/acceptance/` also exercise
// these paths through the installed library and an independent C host.
// These tests keep the record-shape and lifecycle rules runnable in
// `cargo test`, where the host fixtures are not built.

const INPUT_MOTION: u32 = 1;
const INPUT_ACTIVATE: u32 = 6;
const INPUT_DEACTIVATE: u32 = 7;

fn fresh_instance(version: u32, size: u32) -> *mut XsvInstance {
    create(&config(version, size)).expect("baseline instance")
}

fn empty_event_record(size: u32, version: u32) -> XsvEvent {
    // SAFETY: every-zero is a valid C-layout record; each caller writes
    // the prefix the ABI reads before the call.
    let mut event: XsvEvent = unsafe { std::mem::zeroed() };
    event.header.size = size;
    event.header.abi_version = version;
    event
}

fn empty_input_record() -> XsvInput {
    // SAFETY: same contract as `empty_event_record`.
    let mut input: XsvInput = unsafe { std::mem::zeroed() };
    input.size = INPUT_BYTES as u32;
    input.abi_version = ABI_VERSION;
    input
}

#[test]
fn empty_event_queue__reports_again_without_writing_the_record() {
    let instance = fresh_instance(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    let mut event = empty_event_record(HEADER_BYTES as u32, ABI_VERSION);
    // Sentinels differ from every documented field value, so a branch that
    // clears or fills the record on a refused read changes them.
    event.header.tag = 0xDEAD_BEEF;
    event.header.reserved = 0xFEED_FACE;
    event.data.reserved = [0xA5A5_A5A5_A5A5_A5A5; 13];
    assert_eq!(xsv_next_event(instance, &mut event), status(Status::Again));
    assert_eq!(
        (event.header.tag, event.header.reserved),
        (0xDEAD_BEEF, 0xFEED_FACE),
        "a refused read rewrote the header"
    );
    // SAFETY: the union holds this `Copy` field; reading it back is defined.
    let payload = unsafe { event.data.reserved };
    assert!(
        payload.iter().all(|word| *word == 0xA5A5_A5A5_A5A5_A5A5),
        "a refused read rewrote the payload"
    );
    teardown(instance);
}

#[test]
fn short_or_misversioned_event_records__return_invalid_before_dispatch() {
    let instance = fresh_instance(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    let mut short = empty_event_record(HEADER_BYTES as u32 - 1, ABI_VERSION);
    short.header.tag = 0xDEAD_BEEF;
    assert_eq!(
        xsv_next_event(instance, &mut short),
        status(Status::Invalid)
    );
    assert_eq!(
        short.header.tag, 0xDEAD_BEEF,
        "a rejected short record was rewritten"
    );
    let mut stale = empty_event_record(HEADER_BYTES as u32, ABI_VERSION + 1);
    stale.header.tag = 0xDEAD_BEEF;
    assert_eq!(
        xsv_next_event(instance, &mut stale),
        status(Status::Invalid)
    );
    assert_eq!(
        stale.header.tag, 0xDEAD_BEEF,
        "a rejected stale-version record was rewritten"
    );
    assert_eq!(
        xsv_next_event(instance, std::ptr::null_mut()),
        status(Status::Invalid)
    );
    teardown(instance);
}

#[test]
fn frame_outcome_outside_presented_or_dropped__returns_invalid() {
    let instance = fresh_instance(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    assert_eq!(xsv_frame_done(instance, 1, 0), status(Status::Invalid));
    assert_eq!(xsv_frame_done(instance, 1, 3), status(Status::Invalid));
    // A well-formed outcome for a lease the host never issued.
    assert_eq!(
        xsv_frame_done(instance, 1, PRESENTED),
        status(Status::NotFound)
    );
    teardown(instance);
}

#[test]
fn input_record_shape__rejects_short_wrong_version_and_flags() {
    let instance = fresh_instance(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    let mut input = empty_input_record();
    input.kind = INPUT_MOTION;
    input.size = INPUT_BYTES as u32 - 1;
    assert_eq!(xsv_inject_input(instance, &input), status(Status::Invalid));
    input.size = INPUT_BYTES as u32;
    input.abi_version = ABI_VERSION + 1;
    assert_eq!(xsv_inject_input(instance, &input), status(Status::Invalid));
    input.abi_version = ABI_VERSION;
    input.flags = 1;
    assert_eq!(xsv_inject_input(instance, &input), status(Status::Invalid));
    assert_eq!(
        xsv_inject_input(instance, std::ptr::null()),
        status(Status::Invalid)
    );
    teardown(instance);
}

#[test]
fn seat_activation__gates_ordinary_input_until_a_dispatch_commits_it() {
    let instance = fresh_instance(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    let mut input = empty_input_record();
    input.kind = INPUT_MOTION;
    assert_eq!(xsv_inject_input(instance, &input), status(Status::Busy));
    input.kind = INPUT_ACTIVATE;
    assert_eq!(xsv_inject_input(instance, &input), status(Status::Ok));
    // The activation is queued, not committed: an implementation that never
    // applies it keeps refusing ordinary input after the dispatch.
    input.kind = INPUT_MOTION;
    assert_eq!(xsv_inject_input(instance, &input), status(Status::Busy));
    assert_eq!(xsv_dispatch(instance, 1), status(Status::Ok));
    input.x = 3;
    input.y = 4;
    assert_eq!(
        xsv_inject_input(instance, &input),
        status(Status::Ok),
        "ordinary input after the dispatch committed the activation"
    );
    input.kind = INPUT_ACTIVATE;
    assert_eq!(xsv_inject_input(instance, &input), status(Status::Busy));
    input.kind = INPUT_DEACTIVATE;
    assert_eq!(xsv_inject_input(instance, &input), status(Status::Ok));
    assert_eq!(xsv_dispatch(instance, 1), status(Status::Ok));
    input.kind = INPUT_MOTION;
    assert_eq!(
        xsv_inject_input(instance, &input),
        status(Status::Busy),
        "ordinary input after the dispatch committed the cancellation"
    );
    teardown(instance);
}

#[test]
fn dispatch_without_clients__accepts_zero_budget_and_keeps_a_poll_descriptor() {
    let instance = fresh_instance(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    assert_eq!(xsv_dispatch(instance, 0), status(Status::Ok));
    assert!(
        xsv_poll_fd(instance) >= 0,
        "embedded instance has no poll fd"
    );
    assert_eq!(xsv_poll_fd(std::ptr::null()), -1);
    teardown(instance);
}

#[test]
fn destroy_before_stop__returns_invalid_and_keeps_the_instance_usable() {
    let instance = fresh_instance(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    assert_eq!(xsv_destroy(instance), status(Status::Invalid));
    assert!(
        xsv_poll_fd(instance) >= 0,
        "refused destroy freed the instance"
    );
    assert_eq!(xsv_stop(instance), status(Status::Ok));
    assert_eq!(xsv_destroy(instance), status(Status::Ok));
}

#[test]
fn stop_twice__stays_ok_until_destroy() {
    let instance = fresh_instance(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    assert_eq!(xsv_stop(instance), status(Status::Ok));
    assert_eq!(xsv_stop(instance), status(Status::Ok));
    assert_eq!(xsv_destroy(instance), status(Status::Ok));
}

#[test]
fn null_config__returns_invalid_and_clears_the_out_pointer() {
    let mut out: *mut XsvInstance = std::ptr::NonNull::<XsvInstance>::dangling().as_ptr();
    assert_eq!(
        xsv_create(std::ptr::null(), &mut out),
        status(Status::Invalid)
    );
    assert!(out.is_null(), "a rejected create published an instance");
    assert_eq!(xsv_stop(std::ptr::null_mut()), status(Status::Invalid));
    assert_eq!(xsv_destroy(std::ptr::null_mut()), status(Status::Invalid));
    assert_eq!(
        xsv_dispatch(std::ptr::null_mut(), 1),
        status(Status::Invalid)
    );
    assert_eq!(
        xsv_adopt_client(std::ptr::null_mut(), -1),
        status(Status::Invalid)
    );
}

/// A fresh private directory under the system temp directory.
///
/// The name carries the pid and an attempt counter, and `create_dir` is the
/// exclusive step: an existing entry is never reused or truncated.
fn exclusive_temp_dir() -> std::path::PathBuf {
    let mut attempt = 0u32;
    loop {
        let candidate =
            std::env::temp_dir().join(format!("xsv-adopt-{}-{attempt}", std::process::id()));
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                return candidate
                    .canonicalize()
                    .expect("canonicalize the caller's directory")
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => attempt += 1,
            Err(error) => panic!("create the caller's directory: {error}"),
        }
    }
}

/// The directory and file the rejected-adoption fixture owns.
///
/// Cleanup is registered only after the exclusive open succeeds, so a path that
/// was already occupied is left untouched. `Drop` runs on both the passing and
/// the failing path and removes exactly the two entries this fixture created.
struct OwnedFile {
    dir: std::path::PathBuf,
    path: std::path::PathBuf,
}

impl OwnedFile {
    /// Create `descriptor.bin` exclusively inside `dir`.
    ///
    /// Returns the open handle for the caller's descriptor and the guard that
    /// owns it. The file is opened before the guard exists, so a failed open
    /// (`AlreadyExists`) takes no ownership and removes nothing.
    fn create_in(dir: &std::path::Path) -> std::io::Result<(std::fs::File, Self)> {
        let path = dir.join("descriptor.bin");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        Ok((
            file,
            Self {
                dir: dir.to_path_buf(),
                path,
            },
        ))
    }
}

impl Drop for OwnedFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_dir(&self.dir);
    }
}

#[test]
fn adopt_non_socket_descriptor__returns_invalid_and_keeps_the_descriptor_open() {
    use std::os::unix::io::{FromRawFd, IntoRawFd};

    let instance = fresh_instance(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    // The descriptor number alone proves nothing here: a parallel test may be
    // handed the same number after a wrongful close. A private file behind the
    // descriptor names the resource this test owns; the fixture creates the
    // directory and the file exclusively and removes only what it created.
    let dir = exclusive_temp_dir();
    let path = dir.join("descriptor.bin");
    let (file, owned) = match OwnedFile::create_in(&dir) {
        Ok(pair) => pair,
        Err(error) => {
            let _ = std::fs::remove_dir(&dir);
            panic!("create the caller's file exclusively: {error}");
        }
    };
    let fd = file.into_raw_fd();
    assert_eq!(xsv_adopt_client(instance, fd), status(Status::Invalid));
    // Observe the caller's descriptor through procfs instead of re-adopting
    // it: a call that closed it, or a number now owned by another test, fails
    // this assertion before anything is closed or rebuilt.
    let target = std::fs::read_link(format!("/proc/self/fd/{fd}")).ok();
    assert_eq!(
        target.as_deref(),
        Some(path.as_path()),
        "a rejected adoption closed the caller's descriptor"
    );
    // SAFETY: the identity check above proved the descriptor is still open and
    // still names this test's file, so only its owner closes it.
    drop(unsafe { std::fs::File::from_raw_fd(fd) });
    drop(owned);
    assert_eq!(xsv_adopt_client(instance, -1), status(Status::Invalid));
    teardown(instance);
}

#[test]
fn owned_file__keeps_an_existing_entry_when_the_exclusive_open_fails() {
    let dir = exclusive_temp_dir();
    let path = dir.join("descriptor.bin");
    std::fs::write(&path, b"foreign").expect("pre-create the foreign entry");

    let error = OwnedFile::create_in(&dir)
        .err()
        .expect("the exclusive open must fail on an occupied path");
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    let preserved = std::fs::read(&path).unwrap_or_default();
    assert_eq!(
        preserved, b"foreign",
        "a failed exclusive open removed an entry this fixture did not create"
    );

    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn adopted_stream__closes_when_the_instance_stops() {
    use std::io::Read;
    use std::os::unix::io::IntoRawFd;
    use std::time::Duration;

    let instance = fresh_instance(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    let (server_end, mut client_end) = std::os::unix::net::UnixStream::pair().expect("socketpair");
    client_end
        .set_read_timeout(Some(Duration::from_secs(2)))
        .expect("read timeout");
    assert_eq!(
        xsv_adopt_client(instance, server_end.into_raw_fd()),
        status(Status::Ok)
    );
    assert_eq!(xsv_dispatch(instance, 0), status(Status::Ok));
    assert_eq!(xsv_stop(instance), status(Status::Ok));
    let mut byte = [0u8; 1];
    match client_end.read(&mut byte) {
        Ok(0) => {}
        Ok(_) => panic!("stop left the adopted connection readable"),
        Err(error) => panic!("stop did not close the adopted connection: {error}"),
    }
    assert_eq!(xsv_destroy(instance), status(Status::Ok));
}

#[test]
fn root_larger_than_the_pixmap_budget__returns_invalid_without_instance() {
    let mut cfg = config(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    cfg.v1.max_pixmap_bytes = 1;
    assert_eq!(create(&cfg).unwrap_err(), status(Status::Invalid));
}

#[test]
fn reserved_zero_dimensions_and_zero_limits__return_invalid_without_instance() {
    let mut cfg = config(CONFIG_VERSION, CONFIG_V1_BYTES as u32);
    cfg.v1.reserved = 1;
    assert_eq!(create(&cfg).unwrap_err(), status(Status::Invalid));
    cfg.v1.reserved = 0;
    cfg.v1.root_width = 0;
    assert_eq!(create(&cfg).unwrap_err(), status(Status::Invalid));
    cfg.v1.root_width = 640;
    cfg.v1.max_clients = 0;
    assert_eq!(create(&cfg).unwrap_err(), status(Status::Invalid));
}

#[test]
fn incomplete_glyph_handler__creation_reports_invalid_without_an_instance() {
    let mut cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
    cfg.enabled_extensions = xserver_core::ENABLED_RENDER;
    // The complete set creates, so each refusal names the stripped handler.
    let instance = create(&cfg).expect("the complete RENDER set creates");
    teardown(instance);
    for minor in [17u8, 19, 20, 22, 23, 24, 25] {
        STRIPPED_RENDER_MINOR.with(|cell| cell.set(Some(minor)));
        let mut out = std::ptr::NonNull::<XsvInstance>::dangling().as_ptr();
        let code = xsv_create(&cfg, &mut out);
        STRIPPED_RENDER_MINOR.with(|cell| cell.set(None));
        assert_eq!(
            code,
            status(Status::Invalid),
            "minor {minor}: the creation entry accepted an incomplete set"
        );
        assert!(
            out.is_null(),
            "minor {minor}: the creation entry returned an instance"
        );
    }
}

#[test]
fn instance_without_input_pairing_rejects_pairing_entries() {
    let cfg = config(CONFIG_VERSION_EXTENSIONS, CONFIG_V2_BYTES as u32);
    let instance = create(&cfg).expect("core-only instance");
    assert_eq!(
        xsv_inject_tracked_press_v2(instance, std::ptr::null(), std::ptr::null_mut()),
        status(Status::Invalid)
    );
    assert_eq!(
        xsv_finish_tracked_press_v2(
            instance,
            std::ptr::null(),
            std::ptr::null_mut() as *mut XsvPressResultV2
        ),
        status(Status::Invalid)
    );
    teardown(instance);
}
