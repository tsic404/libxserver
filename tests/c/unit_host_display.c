/*
 * Isolated unit tests for the example host logical-display policy (C-X06).
 *
 * No library, compositor or Wayland loop: every test supplies the committed
 * output snapshot and checks the pure decisions the host makes — profile
 * gating, whether a fullscreen window keeps its surviving output, which
 * output owns a surface rect, when a mapping change invalidates frames, and
 * whether a frame may still settle as PRESENTED.
 */
#include "host-display.h"

#include <stdio.h>
#include <string.h>

static int checks_failed;

#define CHECK(condition, ...)                                                  \
    do {                                                                       \
        if (!(condition)) {                                                    \
            fprintf(stderr, "FAIL %s:%d: ", __FILE__, __LINE__);               \
            fprintf(stderr, __VA_ARGS__);                                      \
            fprintf(stderr, "\n");                                             \
            checks_failed++;                                                   \
        }                                                                      \
    } while (0)

static int reported_failed;

static void report(const char *name) {
    printf("%s %s\n", checks_failed == reported_failed ? "PASS" : "FAIL",
           name);
    reported_failed = checks_failed;
}

static xsv_output_v2 make_output(uint32_t id, uint32_t flags, uint64_t gen,
                                 int x, int y, uint32_t width, uint32_t height) {
    xsv_output_v2 output;
    memset(&output, 0, sizeof(output));
    output.size = sizeof(output);
    output.abi_version = XSV_ABI_VERSION_V2;
    output.output_id = id;
    output.flags = flags;
    output.generation = gen;
    output.x = x;
    output.y = y;
    output.width = width;
    output.height = height;
    return output;
}

#define CONNECTED XSV_OUTPUT_CONNECTED
#define ACTIVE XSV_OUTPUT_ACTIVE
#define PRIMARY XSV_OUTPUT_PRIMARY

static void policy__profile_gating_requires_v2_and_randr_logical(void) {
    CHECK(host_display_policy_enabled(true, 0x83u),
          "v2 core+xwm+randr_logical was disabled");
    CHECK(host_display_policy_enabled(true, 0x80u),
          "v2 randr_logical alone was disabled");
    CHECK(!host_display_policy_enabled(true, 0x02u),
          "v2 xwm_icccm_ewmh alone enabled the logical display policy");
    CHECK(!host_display_policy_enabled(true, 0x03u),
          "v2 core+xwm without randr_logical enabled the logical display policy");
    CHECK(!host_display_policy_enabled(false, 0x82u),
          "ABI v1 with the bit set enabled the logical display policy");
    CHECK(!host_display_policy_enabled(true, 0u),
          "v2 with an empty profile mask enabled the logical display policy");
    report("policy__profile_gating_requires_v2_and_randr_logical");
}

static void policy__identity_survives_only_as_active_same_generation(void) {
    xsv_output_v2 outputs[2] = {
        make_output(40, CONNECTED | ACTIVE | PRIMARY, 4, 0, 0, 600, 600),
        make_output(41, CONNECTED | ACTIVE, 4, 600, 0, 424, 600),
    };
    CHECK(host_display_identity_active(outputs, 2, 40, 4),
          "active output 40 generation 4 was not active");
    CHECK(!host_display_identity_active(outputs, 2, 40, 2),
          "retired generation 2 of output 40 was still treated as active");
    CHECK(!host_display_identity_active(outputs, 2, 0, 4),
          "output ID 0 was treated as a live identity");
    outputs[1].flags = CONNECTED;
    CHECK(!host_display_identity_active(outputs, 2, 41, 4),
          "inactive output 41 was treated as active");
    report("policy__identity_survives_only_as_active_same_generation");
}

/* A primary-only change must not move a fullscreen window off the output
 * whose identity is still active. */
static void policy__fullscreen_keeps_preferred_identity_over_primary(void) {
    xsv_output_v2 outputs[2] = {
        make_output(40, CONNECTED | ACTIVE, 4, 0, 0, 600, 600),
        make_output(41, CONNECTED | ACTIVE | PRIMARY, 4, 600, 0, 424, 600),
    };
    struct host_display_choice choice;
    CHECK(host_display_select_output(outputs, 2, 40, 4, &choice),
          "selecting a surviving preferred output failed");
    CHECK(choice.output_id == 40 && choice.output_generation == 4,
          "preferred output 40 generation 4 was replaced by output %u gen %llu",
          choice.output_id, (unsigned long long)choice.output_generation);
    CHECK(choice.x == 0 && choice.y == 0 && choice.width == 600 &&
              choice.height == 600,
          "preferred output rect was %d,%d %ux%u", choice.x, choice.y,
          choice.width, choice.height);
    report("policy__fullscreen_keeps_preferred_identity_over_primary");
}

/* Once the original identity is removed or replaced, the host falls back to
 * the current primary and then to the first active output in layout order. */
static void policy__fullscreen_fallback_primary_then_layout(void) {
    /* Output 41 is primary but not first in layout order; output 42 is first
     * in layout order but not primary. */
    xsv_output_v2 removed[2] = {
        make_output(41, CONNECTED | ACTIVE | PRIMARY, 4, 600, 0, 424, 600),
        make_output(42, CONNECTED | ACTIVE, 4, 0, 0, 300, 300),
    };
    struct host_display_choice choice;
    CHECK(host_display_select_output(removed, 2, 40, 4, &choice),
          "selection after removing the preferred output failed");
    CHECK(choice.output_id == 41,
          "fallback picked output %u instead of primary 41", choice.output_id);
    CHECK(choice.x == 600 && choice.y == 0 && choice.width == 424 &&
              choice.height == 600,
          "primary rect was %d,%d %ux%u (want normalized 600,0 424x600)",
          choice.x, choice.y, choice.width, choice.height);

    removed[0].flags = CONNECTED | ACTIVE;
    CHECK(host_display_select_output(removed, 2, 40, 4, &choice),
          "selection without a primary failed");
    CHECK(choice.output_id == 42,
          "layout fallback picked output %u instead of layout-first 42",
          choice.output_id);
    CHECK(choice.x == 0 && choice.y == 0,
          "normalized layout-first rect was %d,%d", choice.x, choice.y);

    removed[0].generation = 5;
    CHECK(host_display_select_output(removed, 2, 41, 4, &choice) &&
              choice.output_id == 42,
          "replaced preferred generation was still retained");
    report("policy__fullscreen_fallback_primary_then_layout");
}

static void policy__selection_without_active_output_fails(void) {
    xsv_output_v2 inactive[1] = {
        make_output(41, CONNECTED, 4, 0, 0, 0, 0),
    };
    struct host_display_choice choice;
    CHECK(!host_display_select_output(inactive, 1, 40, 4, &choice),
          "selection succeeded without an active output");
    CHECK(!host_display_select_output(NULL, 0, 40, 4, &choice),
          "selection succeeded with an empty snapshot");
    report("policy__selection_without_active_output_fails");
}

static void policy__rect_attribution_picks_dominant_active_output(void) {
    xsv_output_v2 outputs[2] = {
        make_output(40, CONNECTED | ACTIVE | PRIMARY, 2, 0, 0, 600, 600),
        make_output(41, CONNECTED | ACTIVE, 2, 600, 0, 424, 600),
    };
    uint32_t id = 0;
    uint64_t generation = 0;
    CHECK(host_display_output_for_rect(outputs, 2, 0, 0, 600, 600, &id,
                                       &generation) &&
              id == 40 && generation == 2,
          "fullscreen rect on A mapped to output %u gen %llu", id,
          (unsigned long long)generation);
    CHECK(host_display_output_for_rect(outputs, 2, 640, 100, 200, 150, &id,
                                       &generation) &&
              id == 41 && generation == 2,
          "window rect on B mapped to output %u gen %llu", id,
          (unsigned long long)generation);
    CHECK(host_display_output_for_rect(outputs, 2, 560, 0, 100, 600, &id,
                                       &generation) &&
              id == 41,
          "rect overlapping B more was attributed to output %u", id);
    report("policy__rect_attribution_picks_dominant_active_output");
}

static void policy__mapping_changes_only_on_identity_or_geometry(void) {
    xsv_output_v2 before[2] = {
        make_output(40, CONNECTED | ACTIVE | PRIMARY, 4, 0, 0, 600, 600),
        make_output(41, CONNECTED | ACTIVE, 4, 600, 0, 424, 600),
    };
    xsv_output_v2 after[2];
    memcpy(after, before, sizeof(before));
    CHECK(!host_display_mapping_changed(before, 2, after, 2),
          "an identical snapshot changed the mapping");

    after[0].flags = CONNECTED | ACTIVE;
    after[1].flags = CONNECTED | ACTIVE | PRIMARY;
    CHECK(!host_display_mapping_changed(before, 2, after, 2),
          "a primary-only change invalidated the mapping");

    after[1].flags = CONNECTED | ACTIVE;
    after[1].generation = 5;
    CHECK(host_display_mapping_changed(before, 2, after, 2),
          "an output generation replacement did not invalidate the mapping");

    memcpy(after, before, sizeof(before));
    after[1].x = 601;
    CHECK(host_display_mapping_changed(before, 2, after, 2),
          "an output rect move did not invalidate the mapping");

    memcpy(after, before, sizeof(before));
    after[1].flags = CONNECTED;
    CHECK(host_display_mapping_changed(before, 2, after, 1),
          "removing an active output did not invalidate the mapping");

    CHECK(host_display_mapping_changed(before, 2, NULL, 0),
          "entering the no-active state did not invalidate the mapping");
    CHECK(!host_display_mapping_changed(NULL, 0, NULL, 0),
          "an empty inactive snapshot changed the mapping");
    report("policy__mapping_changes_only_on_identity_or_geometry");
}

static void policy__presentable_requires_current_epoch_and_live_identity(void) {
    xsv_output_v2 outputs[2] = {
        make_output(40, CONNECTED | ACTIVE, 4, 0, 0, 600, 600),
        make_output(41, CONNECTED | ACTIVE | PRIMARY, 4, 600, 0, 424, 600),
    };
    CHECK(host_display_frame_presentable(true, 7, outputs, 2, 7, 40, 4),
          "a current-epoch frame on a live output was not presentable");
    CHECK(!host_display_frame_presentable(true, 8, outputs, 2, 7, 40, 4),
          "a frame from an older mapping epoch was presentable");
    CHECK(!host_display_frame_presentable(true, 7, outputs, 2, 7, 40, 2),
          "a frame for a retired generation was presentable");
    CHECK(!host_display_frame_presentable(true, 7, outputs, 2, 7, 42, 4),
          "a frame for a missing output was presentable");
    CHECK(!host_display_frame_presentable(false, 7, outputs, 2, 7, 40, 4),
          "a frame was presentable while no output was active");
    report("policy__presentable_requires_current_epoch_and_live_identity");
}

int main(void) {
    policy__profile_gating_requires_v2_and_randr_logical();
    policy__identity_survives_only_as_active_same_generation();
    policy__fullscreen_keeps_preferred_identity_over_primary();
    policy__fullscreen_fallback_primary_then_layout();
    policy__selection_without_active_output_fails();
    policy__rect_attribution_picks_dominant_active_output();
    policy__mapping_changes_only_on_identity_or_geometry();
    policy__presentable_requires_current_epoch_and_live_identity();
    if (checks_failed != 0) {
        fprintf(stderr, "%d checks failed\n", checks_failed);
        return 1;
    }
    return 0;
}
