/*
 * Evidence collection and validation for the standalone X07 host fixture.
 *
 * The fixture runs SCN-X07 from its own authenticated X11 entry: two real
 * application connections must live on the single ABI v2 instance created
 * with core_modern | present_software (mask 0x9).  This module is the gate
 * that decides whether the evidence proves that: bitmask, quota and event
 * level checks remain in the library-side T/D layer, the fixture only proves
 * the user-visible local copy/paste at application level.
 */
#include "evidence.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define X07_V2_OK 0u

void x07_evidence_init(x07_evidence *evidence)
{
    if (evidence == NULL) {
        return;
    }
    memset(evidence, 0, sizeof(*evidence));
    evidence->abi_version_v1 = 1u;
    evidence->abi_version_v2 = 2u;
    evidence->enabled_profiles = X07_HOST_ENABLED_PROFILES;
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

void x07_evidence_set_connection(x07_evidence *evidence, app_connection *connection,
                                 const char *role, int pid, int fd,
                                 uint64_t instance_generation, uint64_t xid)
{
    if (evidence == NULL || connection == NULL) {
        return;
    }
    connection->valid = 1;
    copy_trim(connection->role, sizeof(connection->role), role);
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
    if (xid != 0) {
        connection->window_xid_valid = 1;
        connection->window_xid = xid;
    }
}

void x07_evidence_set_app_operation(x07_evidence *evidence)
{
    if (evidence != NULL) {
        evidence->app_operation_records++;
    }
}

void x07_evidence_set_app_text(x07_evidence *evidence, app_connection *connection,
                               const char *text)
{
    if (evidence == NULL || connection == NULL) {
        return;
    }
    copy_trim(connection->text, sizeof(connection->text), text);
    connection->visible_text = connection->text[0] != '\0';
}

int x07_evidence_same_instance(const x07_evidence *evidence)
{
    if (evidence == NULL || !evidence->instance_present ||
        evidence->instance_generation == 0) {
        return 0;
    }
    if (!evidence->source.valid || !evidence->target.valid ||
        !evidence->replacement.valid) {
        return 0;
    }
    return evidence->source.instance_generation == evidence->instance_generation &&
           evidence->target.instance_generation == evidence->instance_generation &&
           evidence->replacement.instance_generation == evidence->instance_generation;
}

static void identity_json(const host_identity *identity, char *buffer, size_t capacity)
{
    host_identity_json(identity, buffer, capacity);
}

/* Appends text to the buffer, replacing any leftover capacity with a
 * terminating NUL so the result is always a valid C string. */
static void append_text(char *buffer, size_t capacity, size_t *used, const char *text)
{
    if (buffer == NULL || capacity == 0) {
        return;
    }
    size_t remaining = capacity - *used;
    if (remaining == 0) {
        return;
    }
    if (text == NULL) {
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

static void append_uint(char *buffer, size_t capacity, size_t *used, unsigned long long value)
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
    size_t used_quotes = 0;
    size_t total = strlen(text) * 2 + 3;
    char *scratch = (char *)malloc(total + 1);
    if (scratch == NULL) {
        append_text(buffer, capacity, used, "");
        return;
    }
    used_quotes = 0;
    scratch[used_quotes++] = '"';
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
            size_t length = strlen(escape);
            memcpy(scratch + used_quotes, escape, length);
            used_quotes += length;
        } else {
            scratch[used_quotes++] = (char)*p;
        }
    }
    scratch[used_quotes++] = '"';
    scratch[used_quotes] = '\0';
    append_text(buffer, capacity, used, scratch);
    free(scratch);
}

void x07_evidence_json(const x07_evidence *evidence, char *buffer, size_t capacity)
{
    char identity_buffer[4096];
    identity_json(&evidence->identity, identity_buffer, sizeof(identity_buffer));
    size_t used = 0;
    append_text(buffer, capacity, &used,
                "{\"kind\":\"x07_host_evidence\",\"deployment_identity\":");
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
    append_text(buffer, capacity, &used,
                "},\"instance\":{\"abi_version_v1\":");
    append_uint(buffer, capacity, &used, evidence->abi_version_v1);
    append_text(buffer, capacity, &used, ",\"abi_version_v2\":");
    append_uint(buffer, capacity, &used, evidence->abi_version_v2);
    append_text(buffer, capacity, &used, ",\"enabled_profiles\":");
    append_uint(buffer, capacity, &used, evidence->enabled_profiles);
    append_text(buffer, capacity, &used, ",\"instance_generation\":");
    append_uint(buffer, capacity, &used, evidence->instance_generation);
    append_text(buffer, capacity, &used, "}");

    const app_connection *connections[3] = {&evidence->source, &evidence->target,
                                            &evidence->replacement};
    const char *roles[3] = {"source", "target", "replacement"};
    for (int index = 0; index < 3; index++) {
        const app_connection *connection = connections[index];
        append_text(buffer, capacity, &used, ",\"");
        append_text(buffer, capacity, &used, roles[index]);
        append_text(buffer, capacity, &used,
                    "\":{\"role\":");
        append_str(buffer, capacity, &used, connection->role);
        append_text(buffer, capacity, &used, ",\"pid\":");
        append_int(buffer, capacity, &used, connection->pid);
        append_text(buffer, capacity, &used, ",\"fd_count\":");
        append_int(buffer, capacity, &used, connection->fd_count);
        append_text(buffer, capacity, &used, ",\"instance_generation\":");
        append_uint(buffer, capacity, &used, connection->instance_generation);
        append_text(buffer, capacity, &used, ",\"window_xid\":");
        append_uint(buffer, capacity, &used, connection->window_xid);
        append_text(buffer, capacity, &used, ",\"window_xid_valid\":");
        append_text(buffer, capacity, &used,
                    connection->window_xid_valid ? "true" : "false");
        append_text(buffer, capacity, &used, ",\"window\":[");
        append_int(buffer, capacity, &used, connection->window_x);
        append_text(buffer, capacity, &used, ",");
        append_int(buffer, capacity, &used, connection->window_y);
        append_text(buffer, capacity, &used, ",");
        append_int(buffer, capacity, &used, connection->window_width);
        append_text(buffer, capacity, &used, ",");
        append_int(buffer, capacity, &used, connection->window_height);
        append_text(buffer, capacity, &used, "],\"visible_text\":");
        append_text(buffer, capacity, &used,
                    connection->visible_text ? "true" : "false");
        append_text(buffer, capacity, &used, ",\"text\":");
        append_str(buffer, capacity, &used, connection->text);
        append_text(buffer, capacity, &used, "}");
    }

    append_text(buffer, capacity, &used,
                ",\"clipboard_copy\":{\"source\":");
    append_str(buffer, capacity, &used, evidence->clipboard_copy_source);
    append_text(buffer, capacity, &used, ",\"text\":");
    append_str(buffer, capacity, &used, evidence->clipboard_copy_text);
    append_text(buffer, capacity, &used,
                "},\"clipboard_paste\":{\"target\":");
    append_str(buffer, capacity, &used, evidence->clipboard_paste_target);
    append_text(buffer, capacity, &used, ",\"match\":");
    append_text(buffer, capacity, &used,
                evidence->clipboard_paste_match ? "true" : "false");
    append_text(buffer, capacity, &used,
                "},\"primary_copy\":{\"source\":");
    append_str(buffer, capacity, &used, evidence->primary_copy_source);
    append_text(buffer, capacity, &used, ",\"text\":");
    append_str(buffer, capacity, &used, evidence->primary_copy_text);
    append_text(buffer, capacity, &used,
                "},\"primary_paste\":{\"target\":");
    append_str(buffer, capacity, &used, evidence->primary_paste_target);
    append_text(buffer, capacity, &used, ",\"match\":");
    append_text(buffer, capacity, &used,
                evidence->primary_paste_match ? "true" : "false");
    append_text(buffer, capacity, &used,
                "},\"source_switch\":{\"source_closed\":");
    append_text(buffer, capacity, &used,
                evidence->source_closed ? "true" : "false");
    append_text(buffer, capacity, &used, ",\"old_source_text\":");
    append_str(buffer, capacity, &used, evidence->old_source_text);
    append_text(buffer, capacity, &used, ",\"new_source_text\":");
    append_str(buffer, capacity, &used, evidence->new_source_text);
    append_text(buffer, capacity, &used, ",\"target_text_after_switch\":");
    append_str(buffer, capacity, &used, evidence->target_text_after_switch);
    append_text(buffer, capacity, &used, ",\"target_only_new\":");
    append_text(buffer, capacity, &used,
                evidence->switch_target_only_new ? "true" : "false");
    append_text(buffer, capacity, &used,
                "},\"app_operation_records\":");
    append_int(buffer, capacity, &used, evidence->app_operation_records);
    append_text(buffer, capacity, &used, ",\"wire_probe_only\":");
    append_text(buffer, capacity, &used,
                evidence->wire_probe_only ? "true" : "false");
    append_text(buffer, capacity, &used, "}");
}

int x07_evidence_confirmed(const x07_evidence *evidence)
{
    if (evidence == NULL) {
        return 0;
    }
    if (!evidence->deployment_identity_present || !evidence->identity.complete) {
        return 0;
    }
    if (!evidence->endpoint_present) {
        return 0;
    }
    if (strcmp(evidence->endpoint_kind, "x11_socket") != 0 ||
        evidence->endpoint_socket[0] == '\0' ||
        evidence->endpoint_display[0] == '\0' ||
        evidence->endpoint_cookie_id[0] == '\0') {
        return 0;
    }
    if (!evidence->instance_present) {
        return 0;
    }
    if (evidence->abi_version_v1 != 1u || evidence->abi_version_v2 != 2u ||
        evidence->enabled_profiles != X07_HOST_ENABLED_PROFILES ||
        evidence->instance_generation == 0) {
        return 0;
    }
    if (evidence->wire_probe_only || evidence->app_operation_records <= 0) {
        return 0;
    }
    if (!evidence->source.valid || !evidence->target.valid ||
        !evidence->replacement.valid) {
        return 0;
    }
    if (!evidence->source.authenticated || !evidence->target.authenticated ||
        !evidence->replacement.authenticated || evidence->source.pid <= 0 ||
        evidence->target.pid <= 0 || evidence->replacement.pid <= 0) {
        return 0;
    }
    if (evidence->source.fd_count <= 0 || evidence->target.fd_count <= 0 ||
        evidence->replacement.fd_count <= 0) {
        return 0;
    }
    if (!evidence->source.window_xid_valid || !evidence->target.window_xid_valid ||
        !evidence->replacement.window_xid_valid || evidence->source.window_xid == 0 ||
        evidence->target.window_xid == 0 || evidence->replacement.window_xid == 0) {
        return 0;
    }
    if (!x07_evidence_same_instance(evidence)) {
        return 0;
    }
    if (!evidence->clipboard_copy_present || evidence->clipboard_copy_text[0] == '\0' ||
        strcmp(evidence->clipboard_copy_source, "source-A") != 0) {
        return 0;
    }
    if (!evidence->clipboard_paste_present ||
        strcmp(evidence->clipboard_paste_target, "target-B") != 0 ||
        !evidence->clipboard_paste_match) {
        return 0;
    }
    if (!evidence->primary_copy_present || evidence->primary_copy_text[0] == '\0' ||
        strcmp(evidence->primary_copy_source, "source-A") != 0) {
        return 0;
    }
    if (!evidence->primary_paste_present ||
        strcmp(evidence->primary_paste_target, "target-B") != 0 ||
        !evidence->primary_paste_match) {
        return 0;
    }
    if (!evidence->source_switch_present || !evidence->source_closed ||
        evidence->old_source_text[0] == '\0' || evidence->new_source_text[0] == '\0') {
        return 0;
    }
    if (strcmp(evidence->old_source_text, evidence->new_source_text) == 0) {
        return 0;
    }
    if (strcmp(evidence->target_text_after_switch, evidence->new_source_text) != 0) {
        return 0;
    }
    if (strstr(evidence->target_text_after_switch, evidence->old_source_text) != NULL) {
        return 0;
    }
    if (!evidence->switch_target_only_new) {
        return 0;
    }
    if (!evidence->source.visible_text || !evidence->target.visible_text ||
        !evidence->replacement.visible_text) {
        return 0;
    }
    return 1;
}

static void self_test_set_full(x07_evidence *evidence)
{
    x07_evidence_init(evidence);
    evidence->deployment_identity_present = 1;
    evidence->identity.complete = 1;
    evidence->endpoint_present = 1;
    copy_trim(evidence->endpoint_kind, sizeof(evidence->endpoint_kind), "x11_socket");
    copy_trim(evidence->endpoint_socket, sizeof(evidence->endpoint_socket),
              "/tmp/.X11-unix/X77");
    copy_trim(evidence->endpoint_display, sizeof(evidence->endpoint_display), ":77");
    copy_trim(evidence->endpoint_cookie_id, sizeof(evidence->endpoint_cookie_id), "abc");
    copy_trim(evidence->endpoint_xauth, sizeof(evidence->endpoint_xauth), "/tmp/x/xauth");
    evidence->instance_present = 1;
    evidence->instance_generation = 1;
    x07_evidence_set_connection(evidence, &evidence->source, "source-A", 11, 7, 1, 0x10001);
    x07_evidence_set_connection(evidence, &evidence->target, "target-B", 12, 8, 1, 0x10002);
    x07_evidence_set_connection(evidence, &evidence->replacement, "source-C", 13, 9, 1, 0x10003);
    x07_evidence_set_app_operation(evidence);
    x07_evidence_set_app_text(evidence, &evidence->source, "alpha one");
    x07_evidence_set_app_text(evidence, &evidence->target, "omega new");
    x07_evidence_set_app_text(evidence, &evidence->replacement, "omega new");
    evidence->clipboard_copy_present = 1;
    copy_trim(evidence->clipboard_copy_source, sizeof(evidence->clipboard_copy_source),
              "source-A");
    copy_trim(evidence->clipboard_copy_text, sizeof(evidence->clipboard_copy_text),
              "alpha one");
    evidence->clipboard_paste_present = 1;
    copy_trim(evidence->clipboard_paste_target, sizeof(evidence->clipboard_paste_target),
              "target-B");
    evidence->clipboard_paste_match = 1;
    evidence->primary_copy_present = 1;
    copy_trim(evidence->primary_copy_source, sizeof(evidence->primary_copy_source),
              "source-A");
    copy_trim(evidence->primary_copy_text, sizeof(evidence->primary_copy_text),
              "primary two");
    evidence->primary_paste_present = 1;
    copy_trim(evidence->primary_paste_target, sizeof(evidence->primary_paste_target),
              "target-B");
    evidence->primary_paste_match = 1;
    evidence->source_switch_present = 1;
    evidence->source_closed = 1;
    copy_trim(evidence->old_source_text, sizeof(evidence->old_source_text), "alpha one");
    copy_trim(evidence->new_source_text, sizeof(evidence->new_source_text), "omega new");
    copy_trim(evidence->target_text_after_switch,
              sizeof(evidence->target_text_after_switch), "omega new");
    evidence->switch_target_only_new = 1;
}

int x07_evidence_self_test_negatives(FILE *out)
{
    x07_evidence evidence;
    int failures = 0;
    self_test_set_full(&evidence);
    if (!x07_evidence_confirmed(&evidence)) {
        fprintf(out, "NEGATIVE positive_control: rejected FAIL\n");
        failures++;
    } else {
        fprintf(out, "NEGATIVE positive_control: accepted PASS\n");
    }
    self_test_set_full(&evidence);
    copy_trim(evidence.endpoint_kind, sizeof(evidence.endpoint_kind), "seatloom");
    if (x07_evidence_confirmed(&evidence)) {
        fprintf(out, "NEGATIVE seatloom_endpoint: accepted FAIL\n");
        failures++;
    } else {
        fprintf(out, "NEGATIVE seatloom_endpoint: rejected PASS\n");
    }
    self_test_set_full(&evidence);
    evidence.wire_probe_only = 1;
    if (x07_evidence_confirmed(&evidence)) {
        fprintf(out, "NEGATIVE wire_probe_only: accepted FAIL\n");
        failures++;
    } else {
        fprintf(out, "NEGATIVE wire_probe_only: rejected PASS\n");
    }
    self_test_set_full(&evidence);
    evidence.target.instance_generation = 2;
    if (x07_evidence_confirmed(&evidence)) {
        fprintf(out, "NEGATIVE different_instances: accepted FAIL\n");
        failures++;
    } else {
        fprintf(out, "NEGATIVE different_instances: rejected PASS\n");
    }
    self_test_set_full(&evidence);
    evidence.clipboard_paste_present = 0;
    if (x07_evidence_confirmed(&evidence)) {
        fprintf(out, "NEGATIVE missing_clipboard_paste: accepted FAIL\n");
        failures++;
    } else {
        fprintf(out, "NEGATIVE missing_clipboard_paste: rejected PASS\n");
    }
    self_test_set_full(&evidence);
    evidence.deployment_identity_present = 0;
    if (x07_evidence_confirmed(&evidence)) {
        fprintf(out, "NEGATIVE missing_deployment_identity: accepted FAIL\n");
        failures++;
    } else {
        fprintf(out, "NEGATIVE missing_deployment_identity: rejected PASS\n");
    }
    self_test_set_full(&evidence);
    evidence.app_operation_records = 0;
    if (x07_evidence_confirmed(&evidence)) {
        fprintf(out, "NEGATIVE missing_app_operations: accepted FAIL\n");
        failures++;
    } else {
        fprintf(out, "NEGATIVE missing_app_operations: rejected PASS\n");
    }
    self_test_set_full(&evidence);
    evidence.source_closed = 0;
    if (x07_evidence_confirmed(&evidence)) {
        fprintf(out, "NEGATIVE unclosed_source: accepted FAIL\n");
        failures++;
    } else {
        fprintf(out, "NEGATIVE unclosed_source: rejected PASS\n");
    }
    self_test_set_full(&evidence);
    copy_trim(evidence.target_text_after_switch,
              sizeof(evidence.target_text_after_switch), "alpha one");
    if (x07_evidence_confirmed(&evidence)) {
        fprintf(out, "NEGATIVE stale_switch_content: accepted FAIL\n");
        failures++;
    } else {
        fprintf(out, "NEGATIVE stale_switch_content: rejected PASS\n");
    }
    return failures;
}
