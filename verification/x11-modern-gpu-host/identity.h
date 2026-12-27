/*
 * Installed-package and deployment identity for D/U evidence.
 *
 * D requires the official Arch Linux x86_64 xserver-abi package, the fixed
 * library/header paths, a traceable library build ID, and no DT_SONAME.  U is
 * run from the same deployment, so these fields let two evidence sets prove
 * they used the same package, library and header.
 */
#ifndef GPU_HOST_IDENTITY_H
#define GPU_HOST_IDENTITY_H

#include <stddef.h>
#include <stdint.h>

typedef struct {
    int package_present;
    char package_name[64];
    char package_version[64];
    char package_arch[32];
    char library_path[256];
    uint64_t library_size;
    char library_sha256[65];
    char library_build_id[129];
    int dt_soname_present;
    char dt_soname[128];
    char header_path[256];
    uint64_t header_size;
    char header_sha256[65];
    char fixture_revision[96];
    int elf_inspection_ok;
    int complete;
    char error[256];
} host_identity;

void host_identity_collect(host_identity *identity);
void host_identity_json(const host_identity *identity, char *buffer, size_t capacity);

#endif /* GPU_HOST_IDENTITY_H */
