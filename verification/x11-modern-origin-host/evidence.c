/*
 * Evidence collection and validation for the standalone connection-origin
 * host fixture.
 *
 * The validator decides whether a run proves TC-V2-ORIGIN D (real input and
 * real graphics presentation) and U (two independent X11 applications, close
 * and restart on the original entry with the other application's attribution
 * unchanged).  It rejects runs that only show symbols, DISPLAY, synthetic
 * events, screenshots or wire probes.  Every accepted field must have come
 * from the real application, origin-bearing dequeue or presentation receipt.
 */
#include "evidence.h"

#include <linux/input.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <libxserver.h>

/* v2 status values on the candidate package. */
#define ORIGIN_V2_OK 0u
#define ORIGIN_V2_AGAIN 1u
#define ORIGIN_V2_LIMIT 2u
#define ORIGIN_V2_INVALID 3u
#define ORIGIN_V2_STALE 4u

void origin_evidence_init(origin_evidence *evidence)
{
    if (evidence == NULL) {
        return;
    }
    memset(evidence, 0, sizeof(*evidence));
    evidence->abi_version_v1 = 1u;
    evidence->abi_version_v2 = 2u;
    evidence->enabled_profiles = ORIGIN_HOST_ENABLED_PROFILES;
    evidence->identity.package_name[0] = '\0';
    evidence->identity.package_version[0] = '\0';
    evidence->identity.package_arch[0] = '\0';
    evidence->identity.library_path[0] = '\0';
    evidence->identity.library_sha256[0] = '\0';
    evidence->identity.header_path[0] = '\0';
    evidence->identity.header_sha256[0] = '\0';
    evidence->identity.library_build_id[0] = '\0';
}

static void copy_trim(char *dst, size_t capacity, const char *src)
{
    if (dst == NULL || capacity == 0) {
        return;
    }
    if (src == NULL) {
        dst[0] = '\0';
        return;
    }
    size_t length = strlen(src);
    if (length >= capacity) {
        length = capacity - 1;
    }
    memcpy(dst, src, length);
    dst[length] = '\0';
}

void origin_evidence_set_connection(origin_evidence *evidence,
                                    origin_connection *connection, const char *role,
                                    const char *startup_id, int pid, int fd,
                                    uint64_t instance_generation, uint64_t ref)
{
    if (evidence == NULL || connection == NULL) {
        return;
    }
    connection->valid = 1;
    copy_trim(connection->role, sizeof(connection->role), role);
    copy_trim(connection->startup_id, sizeof(connection->startup_id), startup_id);
    connection->startup_is_fixture_only = 1;
    connection->session_launch_id_claimed = 0;
    connection->getlaunch_required = 0;
    connection->pid = pid;
    if (fd >= 0) {
        int seen = 0;
        for (int index = 0; index < connection->fd_count; index++) {
            if (connection->fds[index] == fd) {
                seen = 1;
                break;
            }
        }
        if (!seen && connection->fd_count < 8) {
            connection->fds[connection->fd_count++] = fd;
        }
    }
    connection->authenticated = 1;
    connection->instance_generation = instance_generation;
    connection->connection_ref = ref;
    connection->ref_state_before_setup = (int)ORIGIN_V2_AGAIN;
    connection->ref_state_active = (int)ORIGIN_V2_OK;
}

void origin_evidence_set_app_operation(origin_evidence *evidence)
{
    if (evidence != NULL) {
        evidence->app_operation_records++;
    }
}

void origin_evidence_set_app_text(origin_evidence *evidence,
                                  origin_connection *connection, const char *text)
{
    if (evidence == NULL || connection == NULL) {
        return;
    }
    copy_trim(connection->text, sizeof(connection->text), text);
    connection->visible_text = connection->text[0] != '\0';
}

int origin_evidence_same_instance(const origin_evidence *evidence)
{
    if (evidence == NULL || !evidence->instance_present ||
        evidence->instance_generation == 0) {
        return 0;
    }
    if (!evidence->app_a.valid || !evidence->app_b.valid ||
        !evidence->app_a_restart.valid) {
        return 0;
    }
    return evidence->app_a.instance_generation == evidence->instance_generation &&
           evidence->app_b.instance_generation == evidence->instance_generation &&
           evidence->app_a_restart.instance_generation == evidence->instance_generation;
}

static int connection_origin_ok(const origin_connection *connection)
{
    if (connection == NULL || !connection->valid || !connection->authenticated ||
        connection->pid <= 0 || connection->fd_count <= 0 ||
        connection->connection_ref == 0 ||
        !connection->startup_is_fixture_only ||
        connection->session_launch_id_claimed || connection->getlaunch_required) {
        return 0;
    }
    if (connection->ref_state_before_setup != (int)ORIGIN_V2_AGAIN ||
        connection->ref_state_active != (int)ORIGIN_V2_OK) {
        return 0;
    }
    if (!connection->window_xid_valid || connection->window_xid == 0 ||
        !connection->window_generation_present ||
        connection->window_generation == 0) {
        return 0;
    }
    if (!connection->surface_upsert_origin_present ||
        connection->surface_upsert_owner_ref != connection->connection_ref ||
        connection->surface_upsert_request_ref != 0) {
        return 0;
    }
    if (!connection->frame_origin_present ||
        connection->frame_owner_ref != connection->connection_ref ||
        connection->frame_request_ref != 0 ||
        connection->frame_window_generation != connection->window_generation) {
        return 0;
    }
    if (!connection->frame_presented_ok || !connection->frame_presented_after_input ||
        connection->frame_token == 0 || connection->frame_pixel_digest == 0 ||
        connection->frame_width == 0 || connection->frame_height == 0 ||
        connection->frame_stride < connection->frame_width ||
        connection->frame_byte_len == 0) {
        return 0;
    }
    if (!connection->input_completed || !connection->text_match ||
        !connection->visible_text || connection->text[0] == '\0' ||
        connection->key_events <= 0 || connection->changed_events <= 0) {
        return 0;
    }
    if (connection->input_host_records <= 0 ||
        connection->input_evdev_events <= 0) {
        return 0;
    }
    if (!connection->frame_output_authority_present ||
        connection->frame_output_id[0] == '\0' ||
        connection->frame_output_generation == 0 ||
        connection->frame_output_commit_sequence == 0 ||
        connection->frame_output_flip_result != ORIGIN_HOST_FLIP_SUCCESS ||
        connection->frame_output_vblank_sequence == 0 ||
        connection->frame_output_monotonic_ns == 0 ||
        connection->frame_output_token != connection->frame_token ||
        connection->frame_output_pixel_digest != connection->frame_pixel_digest ||
        connection->frame_output_owner_ref != connection->connection_ref ||
        connection->frame_output_window_generation != connection->window_generation ||
        connection->frame_output_instance_generation != connection->instance_generation ||
        connection->frame_output_object_id == 0 ||
        connection->frame_output_object_generation == 0 ||
        connection->frame_output_frame_sequence == 0) {
        return 0;
    }
    return 1;
}

static const origin_connection *connection_for_role(const origin_evidence *evidence,
                                                    const char *role)
{
    if (role == NULL || role[0] == '\0') {
        return NULL;
    }
    if (strcmp(role, evidence->app_a.role) == 0) {
        return &evidence->app_a;
    }
    if (strcmp(role, evidence->app_b.role) == 0) {
        return &evidence->app_b;
    }
    if (strcmp(role, evidence->app_a_restart.role) == 0) {
        return &evidence->app_a_restart;
    }
    return NULL;
}

static int input_grant_covers(const origin_evidence *evidence, uint32_t device_id)
{
    for (int index = 0; index < evidence->input_grant_count; index++) {
        const origin_input_grant_record *grant = &evidence->input_grants[index];
        if (grant->device_id == device_id && grant->sequence != 0 &&
            strcmp(grant->provenance, "uinput") == 0 &&
            strcmp(grant->source, ORIGIN_HOST_INPUT_SOURCE) == 0 &&
            grant->device[0] != '\0' && grant->event_node[0] != '\0') {
            if ((device_id == 4 && grant->detail == 2u) ||
                (device_id == 5 && grant->detail == (1u | 8u | 16u))) {
                return 1;
            }
        }
    }
    return 0;
}

static int input_grants_ok(const origin_evidence *evidence)
{
    if (evidence->input_grant_count < 2 ||
        evidence->input_grant_count != evidence->input_granted_devices) {
        return 0;
    }
    int keyboard = 0;
    int pointer = 0;
    for (int index = 0; index < evidence->input_grant_count; index++) {
        const origin_input_grant_record *grant = &evidence->input_grants[index];
        if (grant->sequence == 0 ||
            strcmp(grant->provenance, "uinput") != 0 ||
            strcmp(grant->source, ORIGIN_HOST_INPUT_SOURCE) != 0 ||
            grant->device[0] == '\0' || grant->event_node[0] == '\0') {
            return 0;
        }
        if (grant->device_id == 4 && grant->detail == 2u) {
            if (strcmp(grant->device, evidence->input_keyboard_device) != 0) {
                return 0;
            }
            keyboard = 1;
        } else if (grant->device_id == 5 &&
                   grant->detail == (1u | 8u | 16u)) {
            if (strcmp(grant->device, evidence->input_pointer_device) != 0) {
                return 0;
            }
            pointer = 1;
        } else {
            return 0;
        }
    }
    return keyboard && pointer;
}

static int submit_key_name(const origin_input_submit_record *submit, char *out,
                           size_t capacity)
{
    static const struct {
        uint32_t code;
        const char *name;
    } key_names[] = {
        {KEY_A, "a"}, {KEY_B, "b"}, {KEY_C, "c"}, {KEY_D, "d"},
        {KEY_E, "e"}, {KEY_F, "f"}, {KEY_G, "g"}, {KEY_H, "h"},
        {KEY_I, "i"}, {KEY_J, "j"}, {KEY_K, "k"}, {KEY_L, "l"},
        {KEY_M, "m"}, {KEY_N, "n"}, {KEY_O, "o"}, {KEY_P, "p"},
        {KEY_Q, "q"}, {KEY_R, "r"}, {KEY_S, "s"}, {KEY_T, "t"},
        {KEY_U, "u"}, {KEY_V, "v"}, {KEY_W, "w"}, {KEY_X, "x"},
        {KEY_Y, "y"}, {KEY_Z, "z"}, {KEY_0, "0"}, {KEY_1, "1"},
        {KEY_2, "2"}, {KEY_3, "3"}, {KEY_4, "4"}, {KEY_5, "5"},
        {KEY_6, "6"}, {KEY_7, "7"}, {KEY_8, "8"}, {KEY_9, "9"},
        {KEY_SPACE, "space"},
    };
    if (submit->kind != XSV_HOST_INPUT_KIND_KEY_PRESS &&
        submit->kind != XSV_HOST_INPUT_KIND_KEY_RELEASE) {
        return 0;
    }
    if (submit->detail < 8) {
        return 0;
    }
    uint32_t code = submit->detail - 8u;
    for (size_t index = 0; index < sizeof(key_names) / sizeof(key_names[0]);
         index++) {
        if (key_names[index].code == code) {
            snprintf(out, capacity, "%s", key_names[index].name);
            return 1;
        }
    }
    return 0;
}

static int submit_evdev_link_ok(const origin_evidence *evidence,
                                const origin_input_submit_record *submit)
{
    if (submit->evdev_first == 0 || submit->evdev_last == 0 ||
        submit->evdev_first > submit->evdev_last) {
        return 0;
    }
    int first_found = 0;
    int last_found = 0;
    int matching = 0;
    for (int index = 0; index < evidence->input_evdev_count; index++) {
        const origin_input_evdev_record *sample =
            &evidence->input_evdev[index];
        if (sample->sequence == submit->evdev_first) {
            first_found = 1;
        }
        if (sample->sequence == submit->evdev_last) {
            last_found = 1;
        }
        if (sample->sequence < submit->evdev_first ||
            sample->sequence > submit->evdev_last) {
            continue;
        }
        if (sample->device_id != submit->device_id ||
            strcmp(sample->device,
                   submit->device_id == 4 ? evidence->input_keyboard_device
                                          : evidence->input_pointer_device) != 0) {
            return 0;
        }
        switch (submit->kind) {
        case XSV_HOST_INPUT_KIND_KEY_PRESS:
        case XSV_HOST_INPUT_KIND_KEY_RELEASE:
            if (sample->type == EV_KEY &&
                (uint32_t)sample->code + 8u == submit->detail &&
                ((sample->value != 0) ==
                 (submit->kind == XSV_HOST_INPUT_KIND_KEY_PRESS))) {
                matching = 1;
            }
            break;
        case XSV_HOST_INPUT_KIND_BUTTON_PRESS:
        case XSV_HOST_INPUT_KIND_BUTTON_RELEASE:
            if (sample->type == EV_KEY && sample->code == BTN_LEFT &&
                ((sample->value != 0) ==
                 (submit->kind == XSV_HOST_INPUT_KIND_BUTTON_PRESS))) {
                matching = 1;
            }
            break;
        case XSV_HOST_INPUT_KIND_MOTION:
            if (sample->type == EV_ABS) {
                matching = 1;
            }
            break;
        default:
            return 0;
        }
    }
    return first_found && last_found && matching;
}

static uint64_t match_submit_arrival(const origin_evidence *evidence,
                                     const origin_input_submit_record *submit,
                                     unsigned char *used_arrivals)
{
    if (!submit->has_target || submit->target_role[0] == '\0' ||
        submit->target_connection_ref == 0 || submit->target_pid <= 0) {
        return 0;
    }
    const origin_connection *target =
        connection_for_role(evidence, submit->target_role);
    if (target == NULL || target->connection_ref != submit->target_connection_ref ||
        target->pid != submit->target_pid) {
        return 0;
    }
    char key_name[32] = "";
    int is_key = submit_key_name(submit, key_name, sizeof(key_name));
    if (submit->kind == XSV_HOST_INPUT_KIND_KEY_PRESS ||
        submit->kind == XSV_HOST_INPUT_KIND_KEY_RELEASE) {
        if (!is_key) {
            return 0;
        }
        int press = submit->kind == XSV_HOST_INPUT_KIND_KEY_PRESS;
        for (int index = 0; index < evidence->input_arrival_count; index++) {
            const origin_input_arrival_record *arrival =
                &evidence->input_arrivals[index];
            if (!used_arrivals[index] && !arrival->pointer &&
                arrival->press == press &&
                strcmp(arrival->role, submit->target_role) == 0 &&
                arrival->pid == submit->target_pid &&
                arrival->connection_ref == submit->target_connection_ref &&
                strcmp(arrival->name, key_name) == 0) {
                used_arrivals[index] = 1;
                return arrival->sequence;
            }
        }
        return 0;
    }
    if (submit->kind == XSV_HOST_INPUT_KIND_BUTTON_PRESS ||
        submit->kind == XSV_HOST_INPUT_KIND_BUTTON_RELEASE) {
        int press = submit->kind == XSV_HOST_INPUT_KIND_BUTTON_PRESS;
        for (int index = 0; index < evidence->input_arrival_count; index++) {
            const origin_input_arrival_record *arrival =
                &evidence->input_arrivals[index];
            if (!used_arrivals[index] && arrival->pointer && !arrival->motion &&
                arrival->press == press && arrival->button == submit->detail &&
                arrival->root_x == submit->root_x &&
                arrival->root_y == submit->root_y &&
                strcmp(arrival->role, submit->target_role) == 0 &&
                arrival->pid == submit->target_pid &&
                arrival->connection_ref == submit->target_connection_ref) {
                used_arrivals[index] = 1;
                return arrival->sequence;
            }
        }
        return 0;
    }
    if (submit->kind == XSV_HOST_INPUT_KIND_MOTION) {
        for (int index = 0; index < evidence->input_arrival_count; index++) {
            const origin_input_arrival_record *arrival =
                &evidence->input_arrivals[index];
            if (!used_arrivals[index] && arrival->pointer && arrival->motion &&
                !arrival->press &&
                arrival->root_x == submit->root_x &&
                arrival->root_y == submit->root_y &&
                strcmp(arrival->role, submit->target_role) == 0 &&
                arrival->pid == submit->target_pid &&
                arrival->connection_ref == submit->target_connection_ref) {
                used_arrivals[index] = 1;
                return arrival->sequence;
            }
        }
        return 0;
    }
    return 0;
}

static int input_originals_ok(const origin_evidence *evidence)
{
    if (strcmp(evidence->input_provenance, "uinput") != 0 ||
        !input_grants_ok(evidence)) {
        return 0;
    }
    if (evidence->input_evdev_count <= 0 ||
        evidence->input_evdev_count != evidence->input_evdev_raw_events ||
        evidence->input_evdev_count > ORIGIN_HOST_INPUT_RECORD_LIMIT ||
        evidence->input_submit_count <= 0 ||
        evidence->input_submit_count > ORIGIN_HOST_INPUT_RECORD_LIMIT ||
        evidence->input_arrival_count <= 0 ||
        evidence->input_arrival_count > ORIGIN_HOST_INPUT_RECORD_LIMIT) {
        return 0;
    }
    for (int index = 0; index < evidence->input_evdev_count; index++) {
        const origin_input_evdev_record *sample =
            &evidence->input_evdev[index];
        if (sample->sequence == 0 ||
            (sample->device_id != 4 && sample->device_id != 5) ||
            sample->device[0] == '\0' || sample->event_node[0] == '\0') {
            return 0;
        }
    }
    for (int index = 0; index < evidence->input_arrival_count; index++) {
        const origin_input_arrival_record *arrival =
            &evidence->input_arrivals[index];
        const origin_connection *target =
            connection_for_role(evidence, arrival->role);
        if (arrival->sequence == 0 || target == NULL ||
            target->pid != arrival->pid ||
            target->connection_ref != arrival->connection_ref) {
            return 0;
        }
        for (int prior = 0; prior < index; prior++) {
            if (evidence->input_arrivals[prior].sequence ==
                arrival->sequence) {
                return 0;
            }
        }
    }
    unsigned char used_arrivals[ORIGIN_HOST_INPUT_RECORD_LIMIT];
    memset(used_arrivals, 0, sizeof(used_arrivals));
    int input_submits = 0;
    int grant_submits = 0;
    for (int index = 0; index < evidence->input_submit_count; index++) {
        const origin_input_submit_record *submit =
            &evidence->input_submits[index];
        if (submit->sequence == 0) {
            return 0;
        }
        if (submit->kind == XSV_HOST_INPUT_KIND_GRANT_DEVICE) {
            if (submit->device_id != 4 && submit->device_id != 5) {
                return 0;
            }
            grant_submits++;
            continue;
        }
        if (submit->device_id != 4 && submit->device_id != 5) {
            return 0;
        }
        if (!input_grant_covers(evidence, submit->device_id) ||
            !submit_evdev_link_ok(evidence, submit)) {
            return 0;
        }
        uint64_t matched =
            match_submit_arrival(evidence, submit, used_arrivals);
        if (matched == 0 || submit->arrival_sequence != matched) {
            return 0;
        }
        input_submits++;
    }
    int unique = 0;
    for (int index = 0; index < evidence->input_submit_count; index++) {
        const origin_input_submit_record *submit =
            &evidence->input_submits[index];
        if (submit->kind == XSV_HOST_INPUT_KIND_GRANT_DEVICE ||
            submit->arrival_sequence == 0) {
            continue;
        }
        int duplicate = 0;
        for (int prior = 0; prior < index; prior++) {
            if (evidence->input_submits[prior].arrival_sequence ==
                submit->arrival_sequence) {
                duplicate = 1;
                break;
            }
        }
        if (!duplicate) {
            unique++;
        }
    }
    if (unique != evidence->input_unique_chains ||
        input_submits != evidence->input_matched_chains ||
        evidence->input_unmatched_chains != 0) {
        return 0;
    }
    return input_submits > 0 && grant_submits >= 2;
}

int origin_evidence_correlate_input(origin_evidence *evidence)
{
    if (evidence == NULL) {
        return -1;
    }
    unsigned char used_arrivals[ORIGIN_HOST_INPUT_RECORD_LIMIT];
    memset(used_arrivals, 0, sizeof(used_arrivals));
    int matched = 0;
    int unmatched = 0;
    for (int index = 0; index < evidence->input_submit_count; index++) {
        origin_input_submit_record *submit = &evidence->input_submits[index];
        if (submit->kind == XSV_HOST_INPUT_KIND_GRANT_DEVICE) {
            submit->arrival_sequence = 0;
            continue;
        }
        uint64_t arrival =
            match_submit_arrival(evidence, submit, used_arrivals);
        submit->arrival_sequence = arrival;
        if (arrival != 0) {
            matched++;
        } else {
            unmatched++;
        }
    }
    int unique = 0;
    for (int index = 0; index < evidence->input_submit_count; index++) {
        const origin_input_submit_record *submit =
            &evidence->input_submits[index];
        if (submit->kind == XSV_HOST_INPUT_KIND_GRANT_DEVICE ||
            submit->arrival_sequence == 0) {
            continue;
        }
        int duplicate = 0;
        for (int prior = 0; prior < index; prior++) {
            if (evidence->input_submits[prior].arrival_sequence ==
                submit->arrival_sequence) {
                duplicate = 1;
                break;
            }
        }
        if (!duplicate) {
            unique++;
        }
    }
    evidence->input_matched_chains = matched;
    evidence->input_unique_chains = unique;
    evidence->input_unmatched_chains = unmatched;
    return unmatched;
}

static void append_text(char *buffer, size_t capacity, size_t *used, const char *text)
{
    if (buffer == NULL || capacity == 0 || text == NULL) {
        return;
    }
    size_t remaining = capacity - *used;
    if (remaining == 0) {
        return;
    }
    size_t length = strlen(text);
    if (length >= remaining) {
        length = remaining - 1;
    }
    memcpy(buffer + *used, text, length);
    *used += length;
    buffer[*used] = '\0';
}

static void append_int(char *buffer, size_t capacity, size_t *used, int value)
{
    char text[32];
    snprintf(text, sizeof(text), "%d", value);
    append_text(buffer, capacity, used, text);
}

static void append_uint(char *buffer, size_t capacity, size_t *used,
                        unsigned long long value)
{
    char text[32];
    snprintf(text, sizeof(text), "%llu", value);
    append_text(buffer, capacity, used, text);
}

static void append_str(char *buffer, size_t capacity, size_t *used, const char *text)
{
    if (text == NULL) {
        append_text(buffer, capacity, used, "");
        return;
    }
    size_t total = strlen(text) * 2 + 3;
    char *scratch = (char *)malloc(total + 1);
    if (scratch == NULL) {
        append_text(buffer, capacity, used, "");
        return;
    }
    size_t length = 0;
    scratch[length++] = '"';
    for (const unsigned char *p = (const unsigned char *)text; *p != '\0'; p++) {
        const char *escape = NULL;
        char hex[8] = "";
        if (*p == '"') {
            escape = "\\\"";
        } else if (*p == '\\') {
            escape = "\\\\";
        } else if (*p == '\n') {
            escape = "\\n";
        } else if (*p == '\r') {
            escape = "\\r";
        } else if (*p == '\t') {
            escape = "\\t";
        } else if (*p < 0x20) {
            snprintf(hex, sizeof(hex), "\\u%04x", *p);
            escape = hex;
        }
        if (escape != NULL) {
            size_t escape_length = strlen(escape);
            memcpy(scratch + length, escape, escape_length);
            length += escape_length;
        } else {
            scratch[length++] = (char)*p;
        }
    }
    scratch[length++] = '"';
    scratch[length] = '\0';
    append_text(buffer, capacity, used, scratch);
    free(scratch);
}

static void append_connection(char *buffer, size_t capacity, size_t *used,
                              const char *name, const origin_connection *connection)
{
    append_text(buffer, capacity, used, ",\"");
    append_text(buffer, capacity, used, name);
    append_text(buffer, capacity, used, "\":{\"role\":");
    append_str(buffer, capacity, used, connection->role);
    append_text(buffer, capacity, used, ",\"startup_id\":");
    append_str(buffer, capacity, used, connection->startup_id);
    append_text(buffer, capacity, used, ",\"fixture_only_startup\":");
    append_text(buffer, capacity, used,
                connection->startup_is_fixture_only ? "true" : "false");
    append_text(buffer, capacity, used, ",\"session_launch_id_claimed\":");
    append_text(buffer, capacity, used,
                connection->session_launch_id_claimed ? "true" : "false");
    append_text(buffer, capacity, used, ",\"getlaunch_required\":");
    append_text(buffer, capacity, used,
                connection->getlaunch_required ? "true" : "false");
    append_text(buffer, capacity, used, ",\"pid\":");
    append_int(buffer, capacity, used, connection->pid);
    append_text(buffer, capacity, used, ",\"fd_count\":");
    append_int(buffer, capacity, used, connection->fd_count);
    append_text(buffer, capacity, used, ",\"instance_generation\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->instance_generation);
    append_text(buffer, capacity, used, ",\"connection_ref\":");
    append_uint(buffer, capacity, used, (unsigned long long)connection->connection_ref);
    append_text(buffer, capacity, used, ",\"ref_state_before_setup\":");
    append_int(buffer, capacity, used, connection->ref_state_before_setup);
    append_text(buffer, capacity, used, ",\"ref_state_active\":");
    append_int(buffer, capacity, used, connection->ref_state_active);
    append_text(buffer, capacity, used, ",\"ref_state_after_close\":");
    append_int(buffer, capacity, used, connection->ref_state_after_close);
    append_text(buffer, capacity, used, ",\"window_xid\":");
    append_uint(buffer, capacity, used, (unsigned long long)connection->window_xid);
    append_text(buffer, capacity, used, ",\"window_generation\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->window_generation);
    append_text(buffer, capacity, used, ",\"surface_upsert_owner_ref\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->surface_upsert_owner_ref);
    append_text(buffer, capacity, used, ",\"surface_upsert_request_ref\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->surface_upsert_request_ref);
    append_text(buffer, capacity, used, ",\"frame_owner_ref\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_owner_ref);
    append_text(buffer, capacity, used, ",\"frame_request_ref\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_request_ref);
    append_text(buffer, capacity, used, ",\"frame_presented\":");
    append_text(buffer, capacity, used,
                connection->frame_presented_ok ? "true" : "false");
    append_text(buffer, capacity, used, ",\"frame_presented_after_input\":");
    append_text(buffer, capacity, used,
                connection->frame_presented_after_input ? "true" : "false");
    append_text(buffer, capacity, used, ",\"frame_token\":");
    append_uint(buffer, capacity, used, (unsigned long long)connection->frame_token);
    append_text(buffer, capacity, used, ",\"frame_pixel_digest\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_pixel_digest);
    append_text(buffer, capacity, used, ",\"frame_width\":");
    append_uint(buffer, capacity, used, (unsigned long long)connection->frame_width);
    append_text(buffer, capacity, used, ",\"frame_height\":");
    append_uint(buffer, capacity, used, (unsigned long long)connection->frame_height);
    append_text(buffer, capacity, used, ",\"frame_format\":");
    append_uint(buffer, capacity, used, (unsigned long long)connection->frame_format);
    append_text(buffer, capacity, used, ",\"frame_byte_len\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_byte_len);
    append_text(buffer, capacity, used, ",\"destroy_origin_present\":");
    append_text(buffer, capacity, used,
                connection->destroy_origin_present ? "true" : "false");
    append_text(buffer, capacity, used, ",\"destroy_owner_ref\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->destroy_owner_ref);
    append_text(buffer, capacity, used, ",\"destroy_request_ref\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->destroy_request_ref);
    append_text(buffer, capacity, used, ",\"text_match\":");
    append_text(buffer, capacity, used, connection->text_match ? "true" : "false");
    append_text(buffer, capacity, used, ",\"key_events\":");
    append_int(buffer, capacity, used, connection->key_events);
    append_text(buffer, capacity, used, ",\"changed_events\":");
    append_int(buffer, capacity, used, connection->changed_events);
    append_text(buffer, capacity, used, ",\"input_completed\":");
    append_text(buffer, capacity, used, connection->input_completed ? "true" : "false");
    append_text(buffer, capacity, used, ",\"input_host_records\":");
    append_int(buffer, capacity, used, connection->input_host_records);
    append_text(buffer, capacity, used, ",\"input_evdev_events\":");
    append_int(buffer, capacity, used, connection->input_evdev_events);
    append_text(buffer, capacity, used, ",\"frame_output_authority_present\":");
    append_text(buffer, capacity, used,
                connection->frame_output_authority_present ? "true" : "false");
    append_text(buffer, capacity, used, ",\"frame_output_id\":");
    append_str(buffer, capacity, used, connection->frame_output_id);
    append_text(buffer, capacity, used, ",\"frame_output_generation\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_output_generation);
    append_text(buffer, capacity, used, ",\"frame_output_commit_sequence\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_output_commit_sequence);
    append_text(buffer, capacity, used, ",\"frame_output_flip_result\":");
    append_int(buffer, capacity, used, connection->frame_output_flip_result);
    append_text(buffer, capacity, used, ",\"frame_output_vblank_sequence\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_output_vblank_sequence);
    append_text(buffer, capacity, used, ",\"frame_output_monotonic_ns\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_output_monotonic_ns);
    append_text(buffer, capacity, used, ",\"frame_output_token\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_output_token);
    append_text(buffer, capacity, used, ",\"frame_output_pixel_digest\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_output_pixel_digest);
    append_text(buffer, capacity, used, ",\"frame_output_owner_ref\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_output_owner_ref);
    append_text(buffer, capacity, used, ",\"frame_output_window_generation\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_output_window_generation);
    append_text(buffer, capacity, used, ",\"frame_output_instance_generation\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_output_instance_generation);
    append_text(buffer, capacity, used, ",\"frame_output_object_id\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_output_object_id);
    append_text(buffer, capacity, used, ",\"frame_output_object_generation\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_output_object_generation);
    append_text(buffer, capacity, used, ",\"frame_output_frame_sequence\":");
    append_uint(buffer, capacity, used,
                (unsigned long long)connection->frame_output_frame_sequence);
    append_text(buffer, capacity, used, ",\"text\":");
    append_str(buffer, capacity, used, connection->text);
    append_text(buffer, capacity, used, "}");
}

void origin_evidence_json(const origin_evidence *evidence, char *buffer, size_t capacity)
{
    char identity_buffer[8192];
    host_identity_json(&evidence->identity, identity_buffer, sizeof(identity_buffer));
    size_t used = 0;
    append_text(buffer, capacity, &used,
                "{\"kind\":\"origin_host_evidence\",\"deployment_identity\":");
    append_text(buffer, capacity, &used, identity_buffer);
    append_text(buffer, capacity, &used, ",\"endpoint\":{\"kind\":");
    append_str(buffer, capacity, &used, evidence->endpoint_kind);
    append_text(buffer, capacity, &used, ",\"socket\":");
    append_str(buffer, capacity, &used, evidence->endpoint_socket);
    append_text(buffer, capacity, &used, ",\"display\":");
    append_str(buffer, capacity, &used, evidence->endpoint_display);
    append_text(buffer, capacity, &used, ",\"cookie_id\":");
    append_str(buffer, capacity, &used, evidence->endpoint_cookie_id);
    append_text(buffer, capacity, &used, ",\"xauth\":");
    append_str(buffer, capacity, &used, evidence->endpoint_xauth);
    append_text(buffer, capacity, &used, "},\"instance\":{\"abi_version_v1\":");
    append_uint(buffer, capacity, &used, evidence->abi_version_v1);
    append_text(buffer, capacity, &used, ",\"abi_version_v2\":");
    append_uint(buffer, capacity, &used, evidence->abi_version_v2);
    append_text(buffer, capacity, &used, ",\"enabled_profiles\":");
    append_uint(buffer, capacity, &used, evidence->enabled_profiles);
    append_text(buffer, capacity, &used, ",\"instance_generation\":");
    append_uint(buffer, capacity, &used, evidence->instance_generation);
    append_text(buffer, capacity, &used, "}");
    append_connection(buffer, capacity, &used, "app_a", &evidence->app_a);
    append_connection(buffer, capacity, &used, "app_b", &evidence->app_b);
    append_connection(buffer, capacity, &used, "app_a_restart",
                      &evidence->app_a_restart);
    append_text(buffer, capacity, &used, ",\"restart\":{\"same_entry\":");
    append_text(buffer, capacity, &used,
                evidence->restart_same_entry ? "true" : "false");
    append_text(buffer, capacity, &used, ",\"old_ref_stale\":");
    append_text(buffer, capacity, &used,
                evidence->old_ref_stale_after_restart ? "true" : "false");
    append_text(buffer, capacity, &used, ",\"new_ref_differs_from_old\":");
    append_text(buffer, capacity, &used,
                evidence->new_ref_differs_from_old ? "true" : "false");
    append_text(buffer, capacity, &used, ",\"old_ref_rejected_for_new_window\":");
    append_text(buffer, capacity, &used,
                evidence->old_ref_rejected_for_new_window ? "true" : "false");
    append_text(buffer, capacity, &used, "},\"app_b_attribution_unchanged\":");
    append_text(buffer, capacity, &used,
                evidence->app_b_attribution_unchanged ? "true" : "false");
    append_text(buffer, capacity, &used, ",\"origin_dequeue_records\":");
    append_int(buffer, capacity, &used, evidence->origin_dequeue_records);
    append_text(buffer, capacity, &used, ",\"window_request_origin_records\":");
    append_int(buffer, capacity, &used, evidence->window_request_origin_records);
    append_text(buffer, capacity, &used, ",\"surface_upsert_origin_records\":");
    append_int(buffer, capacity, &used, evidence->surface_upsert_origin_records);
    append_text(buffer, capacity, &used, ",\"frame_origin_records\":");
    append_int(buffer, capacity, &used, evidence->frame_origin_records);
    append_text(buffer, capacity, &used, ",\"surface_destroy_origin_records\":");
    append_int(buffer, capacity, &used, evidence->surface_destroy_origin_records);
    append_text(buffer, capacity, &used, ",\"app_operation_records\":");
    append_int(buffer, capacity, &used, evidence->app_operation_records);
    append_text(buffer, capacity, &used, ",\"input\":{\"source\":");
    append_str(buffer, capacity, &used, evidence->input_source_kind);
    append_text(buffer, capacity, &used, ",\"device_present\":");
    append_text(buffer, capacity, &used,
                evidence->input_device_present ? "true" : "false");
    append_text(buffer, capacity, &used, ",\"keyboard_device\":");
    append_str(buffer, capacity, &used, evidence->input_keyboard_device);
    append_text(buffer, capacity, &used, ",\"pointer_device\":");
    append_str(buffer, capacity, &used, evidence->input_pointer_device);
    append_text(buffer, capacity, &used, ",\"evdev_raw_events\":");
    append_int(buffer, capacity, &used, evidence->input_evdev_raw_events);
    append_text(buffer, capacity, &used, ",\"evdev_key_events\":");
    append_int(buffer, capacity, &used, evidence->input_evdev_key_events);
    append_text(buffer, capacity, &used, ",\"evdev_pointer_events\":");
    append_int(buffer, capacity, &used, evidence->input_evdev_pointer_events);
    append_text(buffer, capacity, &used, ",\"host_input_records\":");
    append_int(buffer, capacity, &used, evidence->input_host_input_records);
    append_text(buffer, capacity, &used, ",\"granted_devices\":");
    append_int(buffer, capacity, &used, evidence->input_granted_devices);
    append_text(buffer, capacity, &used, ",\"injected_events\":");
    append_int(buffer, capacity, &used, evidence->input_injected_events);
    append_text(buffer, capacity, &used, ",\"provenance\":");
    append_str(buffer, capacity, &used, evidence->input_provenance);
    append_text(buffer, capacity, &used, ",\"grant_records\":");
    append_int(buffer, capacity, &used, evidence->input_grant_count);
    append_text(buffer, capacity, &used, ",\"evdev_records\":");
    append_int(buffer, capacity, &used, evidence->input_evdev_count);
    append_text(buffer, capacity, &used, ",\"submit_records\":");
    append_int(buffer, capacity, &used, evidence->input_submit_count);
    append_text(buffer, capacity, &used, ",\"arrival_records\":");
    append_int(buffer, capacity, &used, evidence->input_arrival_count);
    append_text(buffer, capacity, &used, ",\"matched_chains\":");
    append_int(buffer, capacity, &used, evidence->input_matched_chains);
    append_text(buffer, capacity, &used, ",\"unique_chains\":");
    append_int(buffer, capacity, &used, evidence->input_unique_chains);
    append_text(buffer, capacity, &used, ",\"unmatched_chains\":");
    append_int(buffer, capacity, &used, evidence->input_unmatched_chains);
    append_text(buffer, capacity, &used, "},\"output\":{\"path\":");
    append_str(buffer, capacity, &used, evidence->output_path_kind);
    append_text(buffer, capacity, &used, ",\"card\":");
    append_str(buffer, capacity, &used, evidence->output_card_path);
    append_text(buffer, capacity, &used, ",\"output_id\":");
    append_str(buffer, capacity, &used, evidence->output_id);
    append_text(buffer, capacity, &used, ",\"output_generation\":");
    append_uint(buffer, capacity, &used,
                (unsigned long long)evidence->output_generation);
    append_text(buffer, capacity, &used, ",\"authority_records\":");
    append_int(buffer, capacity, &used, evidence->output_authority_records);
    append_text(buffer, capacity, &used, ",\"presented_frames\":");
    append_int(buffer, capacity, &used, evidence->output_presented_frames);
    append_text(buffer, capacity, &used, ",\"lease_only_frames\":");
    append_int(buffer, capacity, &used, evidence->output_lease_only_frames);
    append_text(buffer, capacity, &used, ",\"out_fence_supported\":");
    append_text(buffer, capacity, &used,
                evidence->output_out_fence_supported ? "true" : "false");
    append_text(buffer, capacity, &used, ",\"out_fence_frames\":");
    append_int(buffer, capacity, &used, evidence->output_out_fence_frames);
    append_text(buffer, capacity, &used, ",\"out_fence_received\":");
    append_int(buffer, capacity, &used, evidence->output_out_fence_received);
    append_text(buffer, capacity, &used, ",\"out_fence_closed\":");
    append_int(buffer, capacity, &used, evidence->output_out_fence_closed);
    append_text(buffer, capacity, &used, ",\"fd_count_initial\":");
    append_int(buffer, capacity, &used, evidence->output_fd_count_initial);
    append_text(buffer, capacity, &used, ",\"fd_count_last\":");
    append_int(buffer, capacity, &used, evidence->output_fd_count_last);
    append_text(buffer, capacity, &used, ",\"fd_count_high\":");
    append_int(buffer, capacity, &used, evidence->output_fd_count_high);
    append_text(buffer, capacity, &used, ",\"fd_leaks\":");
    append_int(buffer, capacity, &used, evidence->output_fd_leaks);
    append_text(buffer, capacity, &used, "},\"wire_probe_only\":");
    append_text(buffer, capacity, &used, evidence->wire_probe_only ? "true" : "false");
    append_text(buffer, capacity, &used, ",\"synthetic_events\":");
    append_text(buffer, capacity, &used, evidence->synthetic_events ? "true" : "false");
    append_text(buffer, capacity, &used, ",\"screenshot_only\":");
    append_text(buffer, capacity, &used, evidence->screenshot_only ? "true" : "false");
    append_text(buffer, capacity, &used, ",\"display_only\":");
    append_text(buffer, capacity, &used, evidence->display_only ? "true" : "false");
    append_text(buffer, capacity, &used, "}");
}

int origin_evidence_confirmed(const origin_evidence *evidence)
{
    if (evidence == NULL) {
        return 0;
    }
    if (!evidence->deployment_identity_present ||
        !host_identity_consistent(&evidence->identity)) {
        return 0;
    }
    if (!evidence->endpoint_present ||
        strcmp(evidence->endpoint_kind, "x11_socket") != 0 ||
        evidence->endpoint_socket[0] == '\0' ||
        evidence->endpoint_display[0] == '\0' ||
        evidence->endpoint_cookie_id[0] == '\0' ||
        evidence->endpoint_xauth[0] == '\0') {
        return 0;
    }
    if (!evidence->instance_present || evidence->abi_version_v1 != 1u ||
        evidence->abi_version_v2 != 2u ||
        evidence->enabled_profiles != ORIGIN_HOST_ENABLED_PROFILES ||
        evidence->instance_generation == 0) {
        return 0;
    }
    if (evidence->wire_probe_only || evidence->synthetic_events ||
        evidence->screenshot_only || evidence->display_only ||
        evidence->app_operation_records <= 0) {
        return 0;
    }
    if (strcmp(evidence->input_source_kind, ORIGIN_HOST_INPUT_SOURCE) != 0 ||
        !evidence->input_device_present ||
        evidence->input_keyboard_device[0] == '\0' ||
        evidence->input_pointer_device[0] == '\0' ||
        evidence->input_evdev_raw_events <= 0 ||
        evidence->input_evdev_key_events <= 0 ||
        evidence->input_evdev_pointer_events <= 0 ||
        evidence->input_host_input_records <= 0 ||
        evidence->input_granted_devices < 2 ||
        evidence->input_injected_events != 0) {
        return 0;
    }
    if (!input_originals_ok(evidence) ||
        evidence->input_matched_chains <= 0 ||
        evidence->input_unique_chains != evidence->input_matched_chains ||
        evidence->input_unmatched_chains != 0) {
        return 0;
    }
    if (!evidence->output_path_present ||
        strcmp(evidence->output_path_kind, ORIGIN_HOST_OUTPUT_PATH) != 0 ||
        evidence->output_card_path[0] == '\0' ||
        evidence->output_id[0] == '\0' ||
        evidence->output_generation == 0 ||
        evidence->output_authority_records <= 0 ||
        evidence->output_presented_frames <= 0 ||
        evidence->output_lease_only_frames != 0) {
        return 0;
    }
    if (evidence->output_fd_leaks != 0 ||
        evidence->output_fd_count_initial <= 0 ||
        evidence->output_fd_count_last <= 0 ||
        evidence->output_fd_count_high < evidence->output_fd_count_last ||
        evidence->output_fd_count_high < evidence->output_fd_count_initial) {
        return 0;
    }
    if (evidence->output_out_fence_supported) {
        if (evidence->output_out_fence_frames < 3 ||
            evidence->output_out_fence_received <
                evidence->output_out_fence_frames ||
            evidence->output_out_fence_closed <
                evidence->output_out_fence_frames) {
            return 0;
        }
    } else if (evidence->output_out_fence_frames != 0 ||
               evidence->output_out_fence_received != 0 ||
               evidence->output_out_fence_closed != 0) {
        return 0;
    }
    if (!origin_evidence_same_instance(evidence)) {
        return 0;
    }
    if (!connection_origin_ok(&evidence->app_a) ||
        !connection_origin_ok(&evidence->app_b) ||
        !connection_origin_ok(&evidence->app_a_restart)) {
        return 0;
    }
    /* Two independent applications: distinct processes and distinct refs. */
    if (evidence->app_a.pid == evidence->app_b.pid ||
        evidence->app_a.pid == evidence->app_a_restart.pid ||
        evidence->app_b.pid == evidence->app_a_restart.pid) {
        return 0;
    }
    if (evidence->app_a.connection_ref == evidence->app_b.connection_ref ||
        evidence->app_a.connection_ref == evidence->app_a_restart.connection_ref ||
        evidence->app_b.connection_ref == evidence->app_a_restart.connection_ref) {
        return 0;
    }
    /* Different self-built text proves per-application input routing. */
    if (strcmp(evidence->app_a.text, evidence->app_b.text) == 0 ||
        strcmp(evidence->app_b.text, evidence->app_a_restart.text) == 0) {
        return 0;
    }
    /* A closed application: stale ref, historical destroy owned by its creator. */
    if (evidence->app_a.ref_state_after_close != (int)ORIGIN_V2_STALE) {
        return 0;
    }
    if (!evidence->app_a.destroy_origin_present ||
        evidence->app_a.destroy_owner_ref != evidence->app_a.connection_ref ||
        evidence->app_a.destroy_request_ref != 0 ||
        evidence->app_a.destroy_window_generation != evidence->app_a.window_generation) {
        return 0;
    }
    /* Restart through the original entry with a distinct window generation. */
    if (!evidence->restart_same_entry ||
        !evidence->old_ref_stale_after_restart ||
        !evidence->new_ref_differs_from_old ||
        !evidence->old_ref_rejected_for_new_window ||
        strcmp(evidence->app_a_restart.startup_id, evidence->app_a.startup_id) == 0) {
        return 0;
    }
    if (evidence->app_a_restart.window_generation ==
        evidence->app_a.window_generation) {
        return 0;
    }
    /* The B application keeps its identity and attribution across A's restart. */
    if (!evidence->app_b_attribution_unchanged ||
        evidence->app_b.window_xid != evidence->app_b_window_xid_before ||
        evidence->app_b.window_generation != evidence->app_b_window_generation_before ||
        evidence->app_b.connection_ref != evidence->app_b_ref_before ||
        evidence->app_b.frame_owner_ref != evidence->app_b_frame_owner_before ||
        strcmp(evidence->app_b.text, evidence->app_b_text_before) != 0) {
        return 0;
    }
    if (evidence->origin_dequeue_records <= 0 ||
        evidence->surface_upsert_origin_records < 3 ||
        evidence->frame_origin_records < 3) {
        return 0;
    }
    return 1;
}

static void self_test_set_full(origin_evidence *evidence)
{
    origin_evidence_init(evidence);
    evidence->deployment_identity_present = 1;
    static const char *loaded_symbols[HOST_IDENTITY_ENTRY_COUNT] = {
        "xsv_adopt_application_ref_v2",
        "xsv_client_ref_state_v2",
        "xsv_next_event_origin_v2",
    };
    host_identity *identity = &evidence->identity;
    identity->package_present = 1;
    copy_trim(identity->package_name, sizeof(identity->package_name),
              "xserver-abi");
    copy_trim(identity->package_version, sizeof(identity->package_version),
              "0.2.0-1");
    copy_trim(identity->package_arch, sizeof(identity->package_arch), "x86_64");
    copy_trim(identity->package_dir, sizeof(identity->package_dir),
              "/var/lib/pacman/local/xserver-abi-0.2.0-1");
    identity->package_library_owned = 1;
    identity->package_header_owned = 1;
    copy_trim(identity->preset_library_path,
              sizeof(identity->preset_library_path), "/usr/lib/libxserver.so");
    copy_trim(identity->library_path, sizeof(identity->library_path),
              "/usr/lib/libxserver.so");
    identity->library_size = 1024;
    copy_trim(identity->library_sha256, sizeof(identity->library_sha256),
              "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    copy_trim(identity->library_build_id, sizeof(identity->library_build_id),
              "aabbccdd");
    identity->dt_soname_present = 0;
    copy_trim(identity->header_path, sizeof(identity->header_path),
              "/usr/include/libxserver/libxserver.h");
    identity->header_size = 128;
    copy_trim(identity->header_sha256, sizeof(identity->header_sha256),
              "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
    copy_trim(identity->fixture_revision, sizeof(identity->fixture_revision),
              "fixture");
    identity->elf_inspection_ok = 1;
    identity->loaded_entries = HOST_IDENTITY_ENTRY_COUNT;
    identity->loaded_identical = 1;
    identity->loaded_matches_preset = 1;
    for (int index = 0; index < HOST_IDENTITY_ENTRY_COUNT; index++) {
        host_identity_entry *entry = &identity->entries[index];
        copy_trim(entry->symbol, sizeof(entry->symbol), loaded_symbols[index]);
        entry->resolved = 1;
        entry->matches_preset_path = 1;
        copy_trim(entry->object_path, sizeof(entry->object_path),
                  identity->library_path);
        copy_trim(entry->object_sha256, sizeof(entry->object_sha256),
                  identity->library_sha256);
        copy_trim(entry->object_build_id, sizeof(entry->object_build_id),
                  identity->library_build_id);
    }
    identity->complete = 1;
    evidence->endpoint_present = 1;
    copy_trim(evidence->endpoint_kind, sizeof(evidence->endpoint_kind), "x11_socket");
    copy_trim(evidence->endpoint_socket, sizeof(evidence->endpoint_socket),
              "/tmp/.X11-unix/X77");
    copy_trim(evidence->endpoint_display, sizeof(evidence->endpoint_display), ":77");
    copy_trim(evidence->endpoint_cookie_id, sizeof(evidence->endpoint_cookie_id), "abc");
    copy_trim(evidence->endpoint_xauth, sizeof(evidence->endpoint_xauth), "/tmp/x/xauth");
    evidence->instance_present = 1;
    evidence->instance_generation = 1;
    origin_evidence_set_connection(evidence, &evidence->app_a, "app-A", "origin-a1", 11, 7, 1, 101);
    origin_evidence_set_connection(evidence, &evidence->app_b, "app-B", "origin-b1", 12, 8, 1, 102);
    origin_evidence_set_connection(evidence, &evidence->app_a_restart, "app-A-restart",
                                   "origin-a2", 13, 9, 1, 103);
    evidence->app_a.window_xid = 0x10001;
    evidence->app_a.window_xid_valid = 1;
    evidence->app_a.window_generation = 11;
    evidence->app_a.window_generation_present = 1;
    evidence->app_a.surface_upsert_origin_present = 1;
    evidence->app_a.surface_upsert_owner_ref = 101;
    evidence->app_a.surface_upsert_request_ref = 0;
    evidence->app_a.frame_origin_present = 1;
    evidence->app_a.frame_owner_ref = 101;
    evidence->app_a.frame_request_ref = 0;
    evidence->app_a.frame_window_generation = 11;
    evidence->app_a.frame_presented_ok = 1;
    evidence->app_a.frame_presented_after_input = 1;
    evidence->app_a.frame_token = 201;
    evidence->app_a.frame_pixel_digest = 0xabcdef;
    evidence->app_a.frame_width = 420;
    evidence->app_a.frame_height = 120;
    evidence->app_a.frame_stride = 1680;
    evidence->app_a.frame_byte_len = 201600;
    evidence->app_a.ref_state_after_close = (int)ORIGIN_V2_STALE;
    evidence->app_a.destroy_origin_present = 1;
    evidence->app_a.destroy_owner_ref = 101;
    evidence->app_a.destroy_request_ref = 0;
    evidence->app_a.destroy_window_generation = 11;
    evidence->app_a.key_events = 5;
    evidence->app_a.changed_events = 5;
    evidence->app_a.input_completed = 1;
    evidence->app_a.input_host_records = 9;
    evidence->app_a.input_evdev_events = 18;
    evidence->app_a.frame_output_authority_present = 1;
    copy_trim(evidence->app_a.frame_output_id,
              sizeof(evidence->app_a.frame_output_id), "card0-Virtual-1");
    evidence->app_a.frame_output_generation = 1;
    evidence->app_a.frame_output_commit_sequence = 71;
    evidence->app_a.frame_output_flip_result = ORIGIN_HOST_FLIP_SUCCESS;
    evidence->app_a.frame_output_vblank_sequence = 81;
    evidence->app_a.frame_output_monotonic_ns = 1000001;
    evidence->app_a.frame_output_token = 201;
    evidence->app_a.frame_output_pixel_digest = 0xabcdef;
    evidence->app_a.frame_output_owner_ref = 101;
    evidence->app_a.frame_output_window_generation = 11;
    evidence->app_a.frame_output_instance_generation = 1;
    evidence->app_a.frame_output_object_id = 0x10001;
    evidence->app_a.frame_output_object_generation = 11;
    evidence->app_a.frame_output_frame_sequence = 1;
    evidence->app_a.text_match = 1;
    origin_evidence_set_app_text(evidence, &evidence->app_a, "alpha one");

    evidence->app_b.window_xid = 0x10002;
    evidence->app_b.window_xid_valid = 1;
    evidence->app_b.window_generation = 12;
    evidence->app_b.window_generation_present = 1;
    evidence->app_b.surface_upsert_origin_present = 1;
    evidence->app_b.surface_upsert_owner_ref = 102;
    evidence->app_b.surface_upsert_request_ref = 0;
    evidence->app_b.frame_origin_present = 1;
    evidence->app_b.frame_owner_ref = 102;
    evidence->app_b.frame_request_ref = 0;
    evidence->app_b.frame_window_generation = 12;
    evidence->app_b.frame_presented_ok = 1;
    evidence->app_b.frame_presented_after_input = 1;
    evidence->app_b.frame_token = 202;
    evidence->app_b.frame_pixel_digest = 0xbcdef0;
    evidence->app_b.frame_width = 420;
    evidence->app_b.frame_height = 120;
    evidence->app_b.frame_stride = 1680;
    evidence->app_b.frame_byte_len = 201600;
    evidence->app_b.key_events = 6;
    evidence->app_b.changed_events = 6;
    evidence->app_b.input_completed = 1;
    evidence->app_b.input_host_records = 11;
    evidence->app_b.input_evdev_events = 22;
    evidence->app_b.frame_output_authority_present = 1;
    copy_trim(evidence->app_b.frame_output_id,
              sizeof(evidence->app_b.frame_output_id), "card0-Virtual-1");
    evidence->app_b.frame_output_generation = 1;
    evidence->app_b.frame_output_commit_sequence = 72;
    evidence->app_b.frame_output_flip_result = ORIGIN_HOST_FLIP_SUCCESS;
    evidence->app_b.frame_output_vblank_sequence = 82;
    evidence->app_b.frame_output_monotonic_ns = 1000002;
    evidence->app_b.frame_output_token = 202;
    evidence->app_b.frame_output_pixel_digest = 0xbcdef0;
    evidence->app_b.frame_output_owner_ref = 102;
    evidence->app_b.frame_output_window_generation = 12;
    evidence->app_b.frame_output_instance_generation = 1;
    evidence->app_b.frame_output_object_id = 0x10002;
    evidence->app_b.frame_output_object_generation = 12;
    evidence->app_b.frame_output_frame_sequence = 2;
    evidence->app_b.text_match = 1;
    origin_evidence_set_app_text(evidence, &evidence->app_b, "bravo two");

    evidence->app_a_restart.window_xid = 0x10003;
    evidence->app_a_restart.window_xid_valid = 1;
    evidence->app_a_restart.window_generation = 13;
    evidence->app_a_restart.window_generation_present = 1;
    evidence->app_a_restart.surface_upsert_origin_present = 1;
    evidence->app_a_restart.surface_upsert_owner_ref = 103;
    evidence->app_a_restart.surface_upsert_request_ref = 0;
    evidence->app_a_restart.frame_origin_present = 1;
    evidence->app_a_restart.frame_owner_ref = 103;
    evidence->app_a_restart.frame_request_ref = 0;
    evidence->app_a_restart.frame_window_generation = 13;
    evidence->app_a_restart.frame_presented_ok = 1;
    evidence->app_a_restart.frame_presented_after_input = 1;
    evidence->app_a_restart.frame_token = 203;
    evidence->app_a_restart.frame_pixel_digest = 0xcdef01;
    evidence->app_a_restart.frame_width = 420;
    evidence->app_a_restart.frame_height = 120;
    evidence->app_a_restart.frame_stride = 1680;
    evidence->app_a_restart.frame_byte_len = 201600;
    evidence->app_a_restart.key_events = 7;
    evidence->app_a_restart.changed_events = 7;
    evidence->app_a_restart.input_completed = 1;
    evidence->app_a_restart.input_host_records = 13;
    evidence->app_a_restart.input_evdev_events = 26;
    evidence->app_a_restart.frame_output_authority_present = 1;
    copy_trim(evidence->app_a_restart.frame_output_id,
              sizeof(evidence->app_a_restart.frame_output_id), "card0-Virtual-1");
    evidence->app_a_restart.frame_output_generation = 1;
    evidence->app_a_restart.frame_output_commit_sequence = 73;
    evidence->app_a_restart.frame_output_flip_result = ORIGIN_HOST_FLIP_SUCCESS;
    evidence->app_a_restart.frame_output_vblank_sequence = 83;
    evidence->app_a_restart.frame_output_monotonic_ns = 1000003;
    evidence->app_a_restart.frame_output_token = 203;
    evidence->app_a_restart.frame_output_pixel_digest = 0xcdef01;
    evidence->app_a_restart.frame_output_owner_ref = 103;
    evidence->app_a_restart.frame_output_window_generation = 13;
    evidence->app_a_restart.frame_output_instance_generation = 1;
    evidence->app_a_restart.frame_output_object_id = 0x10003;
    evidence->app_a_restart.frame_output_object_generation = 13;
    evidence->app_a_restart.frame_output_frame_sequence = 3;
    evidence->app_a_restart.text_match = 1;
    origin_evidence_set_app_text(evidence, &evidence->app_a_restart, "charlie three");

    evidence->app_b_window_xid_before = 0x10002;
    evidence->app_b_window_generation_before = 12;
    evidence->app_b_ref_before = 102;
    evidence->app_b_frame_owner_before = 102;
    copy_trim(evidence->app_b_text_before, sizeof(evidence->app_b_text_before),
              "bravo two");
    evidence->app_b_attribution_unchanged = 1;
    evidence->restart_same_entry = 1;
    evidence->old_ref_stale_after_restart = 1;
    evidence->new_ref_differs_from_old = 1;
    evidence->old_ref_rejected_for_new_window = 1;
    evidence->origin_dequeue_records = 9;
    evidence->window_request_origin_records = 0;
    evidence->surface_upsert_origin_records = 3;
    evidence->frame_origin_records = 4;
    evidence->surface_destroy_origin_records = 1;
    copy_trim(evidence->input_source_kind, sizeof(evidence->input_source_kind),
              ORIGIN_HOST_INPUT_SOURCE);
    evidence->input_device_present = 1;
    copy_trim(evidence->input_keyboard_device,
              sizeof(evidence->input_keyboard_device), "luwe-origin-keyboard-1");
    copy_trim(evidence->input_pointer_device,
              sizeof(evidence->input_pointer_device), "luwe-origin-pointer-1");
    evidence->input_evdev_raw_events = 42;
    evidence->input_evdev_key_events = 30;
    evidence->input_evdev_pointer_events = 12;
    evidence->input_host_input_records = 42;
    evidence->input_granted_devices = 2;
    evidence->input_injected_events = 0;
    copy_trim(evidence->input_provenance, sizeof(evidence->input_provenance),
              "uinput");
    evidence->input_grant_count = 2;
    copy_trim(evidence->input_grants[0].device,
              sizeof(evidence->input_grants[0].device),
              evidence->input_keyboard_device);
    copy_trim(evidence->input_grants[0].event_node,
              sizeof(evidence->input_grants[0].event_node),
              "/dev/input/event10");
    evidence->input_grants[0].sequence = 1;
    evidence->input_grants[0].device_id = 4;
    evidence->input_grants[0].detail = 2;
    copy_trim(evidence->input_grants[0].source,
              sizeof(evidence->input_grants[0].source),
              ORIGIN_HOST_INPUT_SOURCE);
    copy_trim(evidence->input_grants[0].provenance,
              sizeof(evidence->input_grants[0].provenance), "uinput");
    copy_trim(evidence->input_grants[1].device,
              sizeof(evidence->input_grants[1].device),
              evidence->input_pointer_device);
    copy_trim(evidence->input_grants[1].event_node,
              sizeof(evidence->input_grants[1].event_node),
              "/dev/input/event11");
    evidence->input_grants[1].sequence = 2;
    evidence->input_grants[1].device_id = 5;
    evidence->input_grants[1].detail = 1u | 8u | 16u;
    copy_trim(evidence->input_grants[1].source,
              sizeof(evidence->input_grants[1].source),
              ORIGIN_HOST_INPUT_SOURCE);
    copy_trim(evidence->input_grants[1].provenance,
              sizeof(evidence->input_grants[1].provenance), "uinput");
    const origin_connection *roles[3] = {
        &evidence->app_a, &evidence->app_b, &evidence->app_a_restart};
    evidence->input_evdev_count = 9;
    evidence->input_submit_count = 11;
    evidence->input_arrival_count = 9;
    evidence->input_submits[0].sequence = 1;
    evidence->input_submits[0].kind = XSV_HOST_INPUT_KIND_GRANT_DEVICE;
    evidence->input_submits[0].device_id = 4;
    evidence->input_submits[0].detail = 2;
    evidence->input_submits[1].sequence = 2;
    evidence->input_submits[1].kind = XSV_HOST_INPUT_KIND_GRANT_DEVICE;
    evidence->input_submits[1].device_id = 5;
    evidence->input_submits[1].detail = 1u | 8u | 16u;
    for (int role_index = 0; role_index < 3; role_index++) {
        uint64_t base = (uint64_t)role_index * 3u;
        origin_input_evdev_record *key = &evidence->input_evdev[base];
        origin_input_evdev_record *motion =
            &evidence->input_evdev[base + 1u];
        origin_input_evdev_record *button =
            &evidence->input_evdev[base + 2u];
        key->sequence = base + 1u;
        key->pointer = 0;
        key->device_id = 4;
        copy_trim(key->device, sizeof(key->device),
                  evidence->input_keyboard_device);
        copy_trim(key->event_node, sizeof(key->event_node),
                  "/dev/input/event10");
        key->type = EV_KEY;
        key->code = KEY_A;
        key->value = 1;
        motion->sequence = base + 2u;
        motion->pointer = 1;
        motion->device_id = 5;
        copy_trim(motion->device, sizeof(motion->device),
                  evidence->input_pointer_device);
        copy_trim(motion->event_node, sizeof(motion->event_node),
                  "/dev/input/event11");
        motion->type = EV_ABS;
        motion->code = ABS_X;
        motion->value = 100;
        button->sequence = base + 3u;
        button->pointer = 1;
        button->device_id = 5;
        copy_trim(button->device, sizeof(button->device),
                  evidence->input_pointer_device);
        copy_trim(button->event_node, sizeof(button->event_node),
                  "/dev/input/event11");
        button->type = EV_KEY;
        button->code = BTN_LEFT;
        button->value = 1;
        origin_input_submit_record *key_submit =
            &evidence->input_submits[2 + role_index * 3];
        key_submit->sequence = 3u + (uint64_t)role_index * 3u;
        key_submit->evdev_first = base + 1u;
        key_submit->evdev_last = base + 1u;
        key_submit->kind = XSV_HOST_INPUT_KIND_KEY_PRESS;
        key_submit->device_id = 4;
        key_submit->root_x = 100;
        key_submit->root_y = 100;
        key_submit->detail = KEY_A + 8u;
        key_submit->time_ms = 1000u + (uint64_t)role_index;
        key_submit->has_target = 1;
        copy_trim(key_submit->target_role, sizeof(key_submit->target_role),
                  roles[role_index]->role);
        key_submit->target_pid = roles[role_index]->pid;
        key_submit->target_connection_ref =
            roles[role_index]->connection_ref;
        origin_input_submit_record *motion_submit =
            &evidence->input_submits[3 + role_index * 3];
        motion_submit->sequence = 4u + (uint64_t)role_index * 3u;
        motion_submit->evdev_first = base + 2u;
        motion_submit->evdev_last = base + 2u;
        motion_submit->kind = XSV_HOST_INPUT_KIND_MOTION;
        motion_submit->device_id = 5;
        motion_submit->root_x = 100;
        motion_submit->root_y = 100;
        motion_submit->time_ms = 1500u + (uint64_t)role_index;
        motion_submit->has_target = 1;
        copy_trim(motion_submit->target_role,
                  sizeof(motion_submit->target_role),
                  roles[role_index]->role);
        motion_submit->target_pid = roles[role_index]->pid;
        motion_submit->target_connection_ref =
            roles[role_index]->connection_ref;
        origin_input_submit_record *button_submit =
            &evidence->input_submits[4 + role_index * 3];
        button_submit->sequence = 5u + (uint64_t)role_index * 3u;
        button_submit->evdev_first = base + 3u;
        button_submit->evdev_last = base + 3u;
        button_submit->kind = XSV_HOST_INPUT_KIND_BUTTON_PRESS;
        button_submit->device_id = 5;
        button_submit->root_x = 100;
        button_submit->root_y = 100;
        button_submit->detail = 1;
        button_submit->time_ms = 2000u + (uint64_t)role_index;
        button_submit->has_target = 1;
        copy_trim(button_submit->target_role,
                  sizeof(button_submit->target_role),
                  roles[role_index]->role);
        button_submit->target_pid = roles[role_index]->pid;
        button_submit->target_connection_ref =
            roles[role_index]->connection_ref;
        origin_input_arrival_record *key_arrival =
            &evidence->input_arrivals[role_index * 3];
        key_arrival->sequence = 1u + (uint64_t)role_index * 3u;
        copy_trim(key_arrival->role, sizeof(key_arrival->role),
                  roles[role_index]->role);
        key_arrival->pid = roles[role_index]->pid;
        key_arrival->connection_ref = roles[role_index]->connection_ref;
        key_arrival->pointer = 0;
        key_arrival->press = 1;
        key_arrival->keyval = 'a';
        copy_trim(key_arrival->name, sizeof(key_arrival->name), "a");
        origin_input_arrival_record *motion_arrival =
            &evidence->input_arrivals[role_index * 3 + 1];
        motion_arrival->sequence = 2u + (uint64_t)role_index * 3u;
        copy_trim(motion_arrival->role, sizeof(motion_arrival->role),
                  roles[role_index]->role);
        motion_arrival->pid = roles[role_index]->pid;
        motion_arrival->connection_ref =
            roles[role_index]->connection_ref;
        motion_arrival->pointer = 1;
        motion_arrival->motion = 1;
        motion_arrival->press = 0;
        motion_arrival->root_x = 100;
        motion_arrival->root_y = 100;
        copy_trim(motion_arrival->name, sizeof(motion_arrival->name),
                  "motion");
        origin_input_arrival_record *button_arrival =
            &evidence->input_arrivals[role_index * 3 + 2];
        button_arrival->sequence = 3u + (uint64_t)role_index * 3u;
        copy_trim(button_arrival->role, sizeof(button_arrival->role),
                  roles[role_index]->role);
        button_arrival->pid = roles[role_index]->pid;
        button_arrival->connection_ref = roles[role_index]->connection_ref;
        button_arrival->pointer = 1;
        button_arrival->motion = 0;
        button_arrival->press = 1;
        button_arrival->button = 1;
        button_arrival->root_x = 100;
        button_arrival->root_y = 100;
        copy_trim(button_arrival->name, sizeof(button_arrival->name),
                  "button");
        key_submit->arrival_sequence = key_arrival->sequence;
        motion_submit->arrival_sequence = motion_arrival->sequence;
        button_submit->arrival_sequence = button_arrival->sequence;
    }
    evidence->input_evdev_raw_events = 9;
    evidence->input_evdev_key_events = 3;
    evidence->input_evdev_pointer_events = 6;
    evidence->input_host_input_records = 11;
    evidence->input_matched_chains = 9;
    evidence->input_unique_chains = 9;
    evidence->input_unmatched_chains = 0;
    evidence->app_a.input_host_records = 3;
    evidence->app_a.input_evdev_events = 3;
    evidence->app_b.input_host_records = 3;
    evidence->app_b.input_evdev_events = 3;
    evidence->app_a_restart.input_host_records = 3;
    evidence->app_a_restart.input_evdev_events = 3;
    evidence->output_path_present = 1;
    copy_trim(evidence->output_path_kind, sizeof(evidence->output_path_kind),
              ORIGIN_HOST_OUTPUT_PATH);
    copy_trim(evidence->output_card_path, sizeof(evidence->output_card_path),
              "/dev/dri/card0");
    copy_trim(evidence->output_id, sizeof(evidence->output_id), "card0-Virtual-1");
    evidence->output_generation = 1;
    evidence->output_authority_records = 4;
    evidence->output_presented_frames = 4;
    evidence->output_lease_only_frames = 0;
    evidence->output_out_fence_supported = 1;
    evidence->output_out_fence_frames = 4;
    evidence->output_out_fence_received = 4;
    evidence->output_out_fence_closed = 4;
    evidence->output_fd_count_initial = 7;
    evidence->output_fd_count_last = 7;
    evidence->output_fd_count_high = 7;
    evidence->output_fd_leaks = 0;
    origin_evidence_set_app_operation(evidence);
}

#define SELF_TEST_NEGATIVE(out, failures, name, mutate)        \
    do {                                                       \
        self_test_set_full(&evidence);                         \
        mutate;                                                \
        if (origin_evidence_confirmed(&evidence)) {            \
            fprintf(out, "NEGATIVE %s: accepted FAIL\n", name); \
            failures++;                                        \
        } else {                                               \
            fprintf(out, "NEGATIVE %s: rejected PASS\n", name); \
        }                                                      \
    } while (0)

int origin_evidence_self_test_negatives(FILE *out)
{
    origin_evidence evidence;
    int failures = 0;
    self_test_set_full(&evidence);
    if (!origin_evidence_confirmed(&evidence)) {
        fprintf(out, "NEGATIVE positive_control: rejected FAIL\n");
        failures++;
    } else {
        fprintf(out, "NEGATIVE positive_control: accepted PASS\n");
    }
    SELF_TEST_NEGATIVE(out, failures, "missing_deployment_identity",
                       evidence.deployment_identity_present = 0);
    SELF_TEST_NEGATIVE(out, failures, "seatloom_endpoint",
                       copy_trim(evidence.endpoint_kind, sizeof(evidence.endpoint_kind),
                                 "seatloom"));
    SELF_TEST_NEGATIVE(out, failures, "display_only", evidence.display_only = 1);
    SELF_TEST_NEGATIVE(out, failures, "wire_probe_only", evidence.wire_probe_only = 1);
    SELF_TEST_NEGATIVE(out, failures, "synthetic_events", evidence.synthetic_events = 1);
    SELF_TEST_NEGATIVE(out, failures, "screenshot_only", evidence.screenshot_only = 1);
    SELF_TEST_NEGATIVE(out, failures, "different_instances",
                       evidence.app_b.instance_generation = 2);
    SELF_TEST_NEGATIVE(out, failures, "missing_setup_state",
                       evidence.app_a.ref_state_before_setup = (int)ORIGIN_V2_OK);
    SELF_TEST_NEGATIVE(out, failures, "missing_active_ref",
                       evidence.app_a.ref_state_active = (int)ORIGIN_V2_AGAIN);
    SELF_TEST_NEGATIVE(out, failures, "same_connection_ref",
                       evidence.app_a.connection_ref = evidence.app_b.connection_ref);
    SELF_TEST_NEGATIVE(out, failures, "same_process",
                       evidence.app_a.pid = evidence.app_b.pid);
    SELF_TEST_NEGATIVE(out, failures, "startup_claims_launch_id",
                       evidence.app_a.session_launch_id_claimed = 1);
    SELF_TEST_NEGATIVE(out, failures, "startup_requires_getlaunch",
                       evidence.app_a.getlaunch_required = 1);
    SELF_TEST_NEGATIVE(out, failures, "missing_surface_origin",
                       evidence.app_a.surface_upsert_origin_present = 0);
    SELF_TEST_NEGATIVE(out, failures, "wrong_surface_owner",
                       evidence.app_a.surface_upsert_owner_ref = 102);
    SELF_TEST_NEGATIVE(out, failures, "surface_request_not_zero",
                       evidence.app_a.surface_upsert_request_ref = 101);
    SELF_TEST_NEGATIVE(out, failures, "wrong_frame_owner",
                       evidence.app_a.frame_owner_ref = 102);
    SELF_TEST_NEGATIVE(out, failures, "frame_request_not_zero",
                       evidence.app_a.frame_request_ref = 101);
    SELF_TEST_NEGATIVE(out, failures, "frame_generation_mismatch",
                       evidence.app_a.frame_window_generation = 99);
    SELF_TEST_NEGATIVE(out, failures, "missing_presentation",
                       evidence.app_a.frame_presented_ok = 0);
    SELF_TEST_NEGATIVE(out, failures, "presentation_before_input",
                       evidence.app_a.frame_presented_after_input = 0);
    SELF_TEST_NEGATIVE(out, failures, "input_not_completed",
                       evidence.app_a.input_completed = 0);
    SELF_TEST_NEGATIVE(out, failures, "text_not_arrived",
                       evidence.app_a.text_match = 0);
    SELF_TEST_NEGATIVE(out, failures, "same_text_between_apps",
                       copy_trim(evidence.app_b.text, sizeof(evidence.app_b.text),
                                 "alpha one"));
    SELF_TEST_NEGATIVE(out, failures, "old_ref_still_active",
                       evidence.app_a.ref_state_after_close = (int)ORIGIN_V2_OK);
    SELF_TEST_NEGATIVE(out, failures, "missing_destroy_origin",
                       evidence.app_a.destroy_origin_present = 0);
    SELF_TEST_NEGATIVE(out, failures, "destroy_wrong_owner",
                       evidence.app_a.destroy_owner_ref = 102);
    SELF_TEST_NEGATIVE(out, failures, "missing_restart",
                       evidence.restart_same_entry = 0);
    SELF_TEST_NEGATIVE(out, failures, "old_ref_not_stale",
                       evidence.old_ref_stale_after_restart = 0);
    SELF_TEST_NEGATIVE(out, failures, "new_ref_equals_old",
                       evidence.new_ref_differs_from_old = 0);
    SELF_TEST_NEGATIVE(out, failures, "old_ref_reports_new_window",
                       evidence.old_ref_rejected_for_new_window = 0);
    SELF_TEST_NEGATIVE(out, failures, "reused_window_generation",
                       evidence.app_a_restart.window_generation =
                           evidence.app_a.window_generation);
    SELF_TEST_NEGATIVE(out, failures, "restart_forges_startup_identity",
                       copy_trim(evidence.app_a_restart.startup_id,
                                 sizeof(evidence.app_a_restart.startup_id),
                                 evidence.app_a.startup_id));
    SELF_TEST_NEGATIVE(out, failures, "b_attribution_changed",
                       evidence.app_b_attribution_unchanged = 0);
    SELF_TEST_NEGATIVE(out, failures, "b_frame_owner_changed",
                       evidence.app_b.frame_owner_ref = evidence.app_a.connection_ref);
    SELF_TEST_NEGATIVE(out, failures, "b_window_generation_changed",
                       evidence.app_b.window_generation = 99);
    SELF_TEST_NEGATIVE(out, failures, "b_text_changed",
                       copy_trim(evidence.app_b.text, sizeof(evidence.app_b.text),
                                 "changed"));
    SELF_TEST_NEGATIVE(out, failures, "missing_origin_records",
                       evidence.frame_origin_records = 1);
    SELF_TEST_NEGATIVE(out, failures, "synthetic_input_injected",
                       evidence.input_injected_events = 1);
    SELF_TEST_NEGATIVE(out, failures, "input_source_not_evdev",
                       copy_trim(evidence.input_source_kind,
                                 sizeof(evidence.input_source_kind),
                                 "xsv_inject_input"));
    SELF_TEST_NEGATIVE(out, failures, "input_device_missing",
                       evidence.input_device_present = 0);
    SELF_TEST_NEGATIVE(out, failures, "input_no_evdev_events",
                       evidence.input_evdev_raw_events = 0);
    SELF_TEST_NEGATIVE(out, failures, "input_no_key_events",
                       evidence.input_evdev_key_events = 0);
    SELF_TEST_NEGATIVE(out, failures, "input_no_pointer_events",
                       evidence.input_evdev_pointer_events = 0);
    SELF_TEST_NEGATIVE(out, failures, "input_no_host_records",
                       evidence.input_host_input_records = 0);
    SELF_TEST_NEGATIVE(out, failures, "input_no_granted_devices",
                       evidence.input_granted_devices = 1);
    SELF_TEST_NEGATIVE(out, failures, "connection_synthetic_input",
                       evidence.app_a.input_host_records = 0);
    SELF_TEST_NEGATIVE(out, failures, "connection_no_evdev_events",
                       evidence.app_a.input_evdev_events = 0);
    SELF_TEST_NEGATIVE(out, failures, "presentation_lease_only",
                       evidence.app_a.frame_output_authority_present = 0);
    SELF_TEST_NEGATIVE(out, failures, "presentation_lease_only_counted",
                       evidence.output_lease_only_frames = 1);
    SELF_TEST_NEGATIVE(out, failures, "output_path_missing",
                       evidence.output_path_present = 0);
    SELF_TEST_NEGATIVE(out, failures, "output_path_not_kms",
                       copy_trim(evidence.output_path_kind,
                                 sizeof(evidence.output_path_kind),
                                 "xsv_buffer_done_v2"));
    SELF_TEST_NEGATIVE(out, failures, "output_no_authority_records",
                       evidence.output_authority_records = 0);
    SELF_TEST_NEGATIVE(out, failures, "output_no_presented_frames",
                       evidence.output_presented_frames = 0);
    SELF_TEST_NEGATIVE(out, failures, "output_generation_zero",
                       evidence.output_generation = 0);
    SELF_TEST_NEGATIVE(out, failures, "output_flip_failed",
                       evidence.app_a.frame_output_flip_result = 0);
    SELF_TEST_NEGATIVE(out, failures, "output_commit_missing",
                       evidence.app_a.frame_output_commit_sequence = 0);
    SELF_TEST_NEGATIVE(out, failures, "output_vblank_missing",
                       evidence.app_a.frame_output_vblank_sequence = 0);
    SELF_TEST_NEGATIVE(out, failures, "output_time_missing",
                       evidence.app_a.frame_output_monotonic_ns = 0);
    SELF_TEST_NEGATIVE(out, failures, "output_token_mismatch",
                       evidence.app_a.frame_output_token = 999);
    SELF_TEST_NEGATIVE(out, failures, "output_digest_mismatch",
                       evidence.app_a.frame_output_pixel_digest = 999);
    SELF_TEST_NEGATIVE(out, failures, "output_owner_mismatch",
                       evidence.app_a.frame_output_owner_ref = 102);
    SELF_TEST_NEGATIVE(out, failures, "output_window_generation_mismatch",
                       evidence.app_a.frame_output_window_generation = 99);
    SELF_TEST_NEGATIVE(out, failures, "output_instance_generation_mismatch",
                       evidence.app_a.frame_output_instance_generation = 2);
    SELF_TEST_NEGATIVE(out, failures, "input_counts_without_originals",
                       evidence.input_provenance[0] = '\0';
                       evidence.input_evdev_count = 0;
                       evidence.input_submit_count = 0;
                       evidence.input_arrival_count = 0;
                       evidence.input_grant_count = 0);
    SELF_TEST_NEGATIVE(out, failures, "input_missing_grant_original",
                       evidence.input_grant_count = 1);
    SELF_TEST_NEGATIVE(out, failures, "input_missing_evdev_original",
                       evidence.input_evdev_count = 4;
                       evidence.input_evdev_raw_events = 4);
    SELF_TEST_NEGATIVE(out, failures, "input_missing_submit_original",
                       evidence.input_submit_count = 2;
                       evidence.input_host_input_records = 2);
    SELF_TEST_NEGATIVE(out, failures, "input_missing_arrival",
                       evidence.input_arrival_count = 1);
    SELF_TEST_NEGATIVE(out, failures, "input_mismatched_arrival",
                       copy_trim(evidence.input_arrivals[0].name,
                                 sizeof(evidence.input_arrivals[0].name), "z"));
    SELF_TEST_NEGATIVE(out, failures, "input_motion_semantic_mismatch",
                       evidence.input_arrivals[1].motion = 0;
                       evidence.input_arrivals[1].press = 1;
                       copy_trim(evidence.input_arrivals[1].name,
                                 sizeof(evidence.input_arrivals[1].name),
                                 "button"));
    SELF_TEST_NEGATIVE(out, failures, "input_duplicate_arrival_consumption",
                       origin_input_submit_record *duplicate =
                           &evidence.input_submits[evidence.input_submit_count];
                       memset(duplicate, 0, sizeof(*duplicate));
                       duplicate->sequence = 12;
                       duplicate->evdev_first = 2;
                       duplicate->evdev_last = 2;
                       duplicate->kind = XSV_HOST_INPUT_KIND_MOTION;
                       duplicate->device_id = 5;
                       duplicate->root_x = 100;
                       duplicate->root_y = 100;
                       duplicate->has_target = 1;
                       copy_trim(duplicate->target_role,
                                 sizeof(duplicate->target_role),
                                 evidence.app_a.role);
                       duplicate->target_pid = evidence.app_a.pid;
                       duplicate->target_connection_ref =
                           evidence.app_a.connection_ref;
                       duplicate->arrival_sequence = 2;
                       evidence.input_submit_count++;
                       evidence.input_host_input_records++;
                       evidence.input_matched_chains++;
                       evidence.input_unique_chains++);
    SELF_TEST_NEGATIVE(out, failures, "input_duplicate_arrival_sequence",
                       evidence.input_submits[3].arrival_sequence = 1);
    SELF_TEST_NEGATIVE(out, failures, "input_mismatched_evdev_link",
                       evidence.input_submits[2].evdev_first = 2;
                       evidence.input_submits[2].evdev_last = 2);
    SELF_TEST_NEGATIVE(out, failures, "input_missing_grant_coverage",
                       copy_trim(evidence.input_grants[0].device,
                                 sizeof(evidence.input_grants[0].device),
                                 "luwe-origin-wrong"));
    SELF_TEST_NEGATIVE(out, failures, "input_uinput_provenance_missing",
                       copy_trim(evidence.input_provenance,
                                 sizeof(evidence.input_provenance),
                                 "xsv_inject_input"));
    SELF_TEST_NEGATIVE(out, failures, "input_target_ref_mismatch",
                       evidence.input_submits[2].target_connection_ref = 102);
    SELF_TEST_NEGATIVE(out, failures, "input_direct_inject_only",
                       evidence.input_injected_events = 3;
                       evidence.input_host_input_records = 0;
                       evidence.input_evdev_raw_events = 0;
                       evidence.input_provenance[0] = '\0');
    SELF_TEST_NEGATIVE(out, failures, "output_out_fence_missing",
                       evidence.output_out_fence_frames = 2;
                       evidence.output_out_fence_received = 2;
                       evidence.output_out_fence_closed = 1);
    SELF_TEST_NEGATIVE(out, failures, "output_out_fence_unsupported_with_counts",
                       evidence.output_out_fence_supported = 0);
    SELF_TEST_NEGATIVE(out, failures, "output_fd_growth",
                       evidence.output_fd_count_last = 9;
                       evidence.output_fd_count_high = 9;
                       evidence.output_fd_leaks = 1);
    SELF_TEST_NEGATIVE(out, failures, "output_fd_leak_flagged",
                       evidence.output_fd_leaks = 1);
    SELF_TEST_NEGATIVE(out, failures, "identity_loaded_path_mismatch",
                       copy_trim(evidence.identity.library_path,
                                 sizeof(evidence.identity.library_path),
                                 "/opt/other/libxserver.so"));
    SELF_TEST_NEGATIVE(out, failures, "identity_loaded_sha_mismatch",
                       copy_trim(evidence.identity.entries[0].object_sha256,
                                 sizeof(evidence.identity.entries[0].object_sha256),
                                 "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"));
    SELF_TEST_NEGATIVE(out, failures, "identity_loaded_build_id_mismatch",
                       copy_trim(evidence.identity.library_build_id,
                                 sizeof(evidence.identity.library_build_id),
                                 "ddeeff00"));
    SELF_TEST_NEGATIVE(out, failures, "identity_missing_loaded_entry",
                       evidence.identity.entries[2].resolved = 0);
    SELF_TEST_NEGATIVE(out, failures, "identity_package_not_owned",
                       evidence.identity.package_library_owned = 0);
    SELF_TEST_NEGATIVE(out, failures, "identity_preset_mismatch",
                       evidence.identity.loaded_matches_preset = 0);
    SELF_TEST_NEGATIVE(out, failures, "identity_complete_flag_only",
                       evidence.identity.complete = 1;
                       copy_trim(evidence.identity.library_sha256,
                                 sizeof(evidence.identity.library_sha256),
                                 "not-a-sha"));
    return failures;
}
