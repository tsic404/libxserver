//! X04 MIT-SHM `shm_fd` tier: `AttachFd` and `CreateSegment`.

#[test]
fn attach_fd__maps_the_descriptor_bytes_into_the_attachment() -> Result<(), String> {
    // TC-X04: the received descriptor is mapped and its bytes are readable.
    acceptance::shm_descriptor::attach_fd__maps_the_descriptor_bytes_into_the_attachment()
}

#[test]
fn create_segment__returns_a_mapped_descriptor() -> Result<(), String> {
    // AC-X04: a generated segment returns a descriptor the server also maps.
    acceptance::shm_descriptor::create_segment__returns_a_mapped_descriptor()
}

#[test]
fn attach_fd__without_a_descriptor_binds_nothing() -> Result<(), String> {
    // AC-X04: a failed validation binds no segment and closes the descriptor.
    acceptance::shm_descriptor::attach_fd__without_a_descriptor_binds_nothing()
}

#[test]
fn fd_minors__stay_bad_request_without_the_profile() -> Result<(), String> {
    // C-129: the SysV tier keeps answering BadRequest for the FD minors.
    acceptance::shm_descriptor::fd_minors__stay_bad_request_without_the_profile()
}

#[test]
fn attach_fd__read_only_descriptor_is_admitted() -> Result<(), String> {
    // AC-X04: the read-only attachment and its lifecycle.
    acceptance::shm_descriptor::attach_fd__read_only_descriptor_is_admitted()
}

#[test]
fn attach_fd__unsealable_backing_is_rejected() -> Result<(), String> {
    // X04 backing lifetime: a file that cannot be sealed never becomes a
    // server mapping.
    acceptance::shm_descriptor::attach_fd__unsealable_backing_is_rejected()
}

#[test]
fn attach_fd__accepted_backing_refuses_a_shrink() -> Result<(), String> {
    // X04 backing lifetime: the received memfd is sealed before it is mapped.
    acceptance::shm_descriptor::attach_fd__accepted_backing_refuses_a_shrink()
}

#[test]
fn create_segment__sealed_backing_refuses_a_shrink() -> Result<(), String> {
    // X04 backing lifetime: the descriptor leaves sealed.
    acceptance::shm_descriptor::create_segment__sealed_backing_refuses_a_shrink()
}
