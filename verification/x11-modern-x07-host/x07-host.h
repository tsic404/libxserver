/*
 * Shared records and constants for the standalone X07 host fixture.
 *
 * The fixture links only the installed libxserver.so and public header and
 * never reads the build tree.  It provides one real authenticated X11 entry on
 * an ABI v2 instance created with core_modern | present_software (mask 0x9),
 * then drives two real X applications through PRIMARY/CLIPBOARD local
 * copy/paste (SCN-X07).
 */
#ifndef X07_HOST_H
#define X07_HOST_H

#include <stddef.h>
#include <stdint.h>
#include <stdio.h>

#include "identity.h"

#define X07_HOST_COOKIE_BYTES 32
#define X07_HOST_TEXT_BYTES 256
#define X07_HOST_NAME_BYTES 128
#define X07_HOST_PATH_BYTES 256

/* The frozen desktop-bridge wire profile (bits 0 and 3). */
#define X07_HOST_ENABLED_PROFILES 0x9ULL

/* One authenticated application connection to the single X instance. */
typedef struct {
    int valid;
    char role[X07_HOST_NAME_BYTES];
    int pid;
    int fd_count;
    int fds[8];
    int authenticated;
    uint64_t instance_generation;
    uint64_t window_xid;
    int window_xid_valid;
    int window_x;
    int window_y;
    int window_width;
    int window_height;
    int visible_text;
    char text[X07_HOST_TEXT_BYTES];
} app_connection;

/*
 * The single-level evidence state.  The validator below is the single gate
 * that decides whether the evidence proves SCN-X07; every field must come from
 * the real application logs, not from wire probes or synthesized records.
 */
typedef struct {
    int deployment_identity_present;
    host_identity identity;

    int endpoint_present;
    char endpoint_kind[X07_HOST_NAME_BYTES];
    char endpoint_socket[X07_HOST_PATH_BYTES];
    char endpoint_display[32];
    char endpoint_cookie_id[128];
    char endpoint_xauth[X07_HOST_PATH_BYTES];

    int instance_present;
    uint32_t abi_version_v1;
    uint32_t abi_version_v2;
    uint64_t enabled_profiles;
    uint64_t instance_generation;

    app_connection source;
    app_connection target;
    app_connection replacement;

    /* CLIPBOARD copy/paste. */
    int clipboard_copy_present;
    char clipboard_copy_source[X07_HOST_NAME_BYTES];
    char clipboard_copy_text[X07_HOST_TEXT_BYTES];
    int clipboard_paste_present;
    char clipboard_paste_target[X07_HOST_NAME_BYTES];
    int clipboard_paste_match;

    /* PRIMARY copy/paste. */
    int primary_copy_present;
    char primary_copy_source[X07_HOST_NAME_BYTES];
    char primary_copy_text[X07_HOST_TEXT_BYTES];
    int primary_paste_present;
    char primary_paste_target[X07_HOST_NAME_BYTES];
    int primary_paste_match;

    /* Close the source and copy different text from a new source. */
    int source_switch_present;
    int source_closed;
    char old_source_text[X07_HOST_TEXT_BYTES];
    char new_source_text[X07_HOST_TEXT_BYTES];
    char target_text_after_switch[X07_HOST_TEXT_BYTES];
    int switch_target_only_new;

    /* Application-operation evidence. */
    int app_operation_records;

    /* App-only: wire probes cannot replace application operations. */
    int wire_probe_only;
} x07_evidence;

void x07_evidence_init(x07_evidence *evidence);
void x07_evidence_set_connection(x07_evidence *evidence, app_connection *connection,
                                 const char *role, int pid, int fd,
                                 uint64_t instance_generation, uint64_t xid);
int x07_evidence_confirmed(const x07_evidence *evidence);
int x07_evidence_self_test_negatives(FILE *out);
void x07_evidence_json(const x07_evidence *evidence, char *buffer, size_t capacity);

/* Human-readable and machine-readable output shared by the fixture. */
void host_emit_evidence(FILE *record, const char *line);
void host_fail(const char *format, ...);

#endif /* X07_HOST_H */
