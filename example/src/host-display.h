/*
 * Pure logical-display policy for the example host (C-X06-COMMIT).
 *
 * The library owns the committed topology; the host only decides where a
 * fullscreen window goes, which output a frame belongs to, and whether an old
 * frame may still count as presented.  Keeping those decisions pure lets the
 * repository's C unit lane check the edge cases without a compositor.
 */
#ifndef XSV_HOST_DISPLAY_H
#define XSV_HOST_DISPLAY_H

#include "libxserver.h"

#include <stdbool.h>
#include <stdint.h>

/* C-X06-ABI: bit 7 selects the logical display, independent of XWM. */
#define HOST_DISPLAY_RANDR_LOGICAL_PROFILE (UINT64_C(1) << 7)

struct host_display_choice {
    uint32_t output_id;
    uint64_t output_generation;
    int x;
    int y;
    uint32_t width;
    uint32_t height;
};

static inline bool host_display_policy_enabled(bool abi_v2, uint64_t profiles)
{
    return abi_v2 && (profiles & HOST_DISPLAY_RANDR_LOGICAL_PROFILE) != 0;
}

static inline bool host_display_is_active(const xsv_output_v2 *output)
{
    return output != NULL && (output->flags & XSV_OUTPUT_ACTIVE) != 0;
}

/* An explicit submission may replace an output's generation; the old
 * identity is retired and must not be treated as surviving. */
static inline bool host_display_identity_active(const xsv_output_v2 *outputs,
                                                uint32_t count,
                                                uint32_t output_id,
                                                uint64_t generation)
{
    if (outputs == NULL || output_id == 0) {
        return false;
    }
    for (uint32_t index = 0; index < count; index++) {
        const xsv_output_v2 *output = &outputs[index];
        if (output->output_id == output_id &&
            output->generation == generation &&
            host_display_is_active(output)) {
            return true;
        }
    }
    return false;
}

/* Normalized layout origin: active rects are relative to this point. */
static inline bool host_display_active_origin(const xsv_output_v2 *outputs,
                                              uint32_t count,
                                              int *min_x, int *min_y)
{
    if (outputs == NULL || min_x == NULL || min_y == NULL) {
        return false;
    }
    bool have = false;
    int origin_x = 0;
    int origin_y = 0;
    for (uint32_t index = 0; index < count; index++) {
        const xsv_output_v2 *output = &outputs[index];
        if (!host_display_is_active(output)) {
            continue;
        }
        if (!have || output->x < origin_x) {
            origin_x = output->x;
        }
        if (!have || output->y < origin_y) {
            origin_y = output->y;
        }
        have = true;
    }
    if (!have) {
        return false;
    }
    *min_x = origin_x;
    *min_y = origin_y;
    return true;
}

/* Layout order is normalized (y, x, output_id) ascending. */
static inline bool host_display_layout_before(const xsv_output_v2 *left,
                                              const xsv_output_v2 *right)
{
    if (left->y != right->y) {
        return left->y < right->y;
    }
    if (left->x != right->x) {
        return left->x < right->x;
    }
    return left->output_id < right->output_id;
}

static inline void host_display_choice_fill(struct host_display_choice *choice,
                                            const xsv_output_v2 *output,
                                            int origin_x, int origin_y)
{
    choice->output_id = output->output_id;
    choice->output_generation = output->generation;
    choice->x = output->x - origin_x;
    choice->y = output->y - origin_y;
    choice->width = output->width;
    choice->height = output->height;
}

/*
 * A fullscreen window keeps its original output identity while that exact
 * identity (id and generation) is still active.  Only after it is removed or
 * replaced does the host fall back to the current primary, then the first
 * active output in layout order.
 */
static inline bool host_display_select_output(
    const xsv_output_v2 *outputs, uint32_t count, uint32_t preferred_id,
    uint64_t preferred_generation, struct host_display_choice *choice)
{
    int origin_x = 0;
    int origin_y = 0;
    if (choice == NULL ||
        !host_display_active_origin(outputs, count, &origin_x, &origin_y)) {
        return false;
    }
    const xsv_output_v2 *chosen = NULL;
    if (preferred_id != 0) {
        for (uint32_t index = 0; index < count; index++) {
            const xsv_output_v2 *output = &outputs[index];
            if (output->output_id == preferred_id &&
                output->generation == preferred_generation &&
                host_display_is_active(output)) {
                chosen = output;
                break;
            }
        }
    }
    if (chosen == NULL) {
        for (uint32_t index = 0; index < count; index++) {
            const xsv_output_v2 *output = &outputs[index];
            if (host_display_is_active(output) &&
                (output->flags & XSV_OUTPUT_PRIMARY) != 0) {
                chosen = output;
                break;
            }
        }
    }
    if (chosen == NULL) {
        for (uint32_t index = 0; index < count; index++) {
            const xsv_output_v2 *output = &outputs[index];
            if (host_display_is_active(output) &&
                (chosen == NULL || host_display_layout_before(output, chosen))) {
                chosen = output;
            }
        }
    }
    if (chosen == NULL) {
        return false;
    }
    host_display_choice_fill(choice, chosen, origin_x, origin_y);
    return true;
}

/* Attribute a surface rect (root coordinates) to the active output it
 * overlaps most; layout order breaks ties and covers disjoint windows. */
static inline bool host_display_output_for_rect(
    const xsv_output_v2 *outputs, uint32_t count, int x, int y, uint32_t width,
    uint32_t height, uint32_t *output_id, uint64_t *generation)
{
    int origin_x = 0;
    int origin_y = 0;
    if (outputs == NULL || output_id == NULL || generation == NULL ||
        !host_display_active_origin(outputs, count, &origin_x, &origin_y)) {
        return false;
    }
    const xsv_output_v2 *chosen = NULL;
    uint64_t best_area = 0;
    for (uint32_t index = 0; index < count; index++) {
        const xsv_output_v2 *output = &outputs[index];
        if (!host_display_is_active(output)) {
            continue;
        }
        int right = output->x - origin_x + (int)output->width;
        int bottom = output->y - origin_y + (int)output->height;
        int left = x > output->x - origin_x ? x : output->x - origin_x;
        int top = y > output->y - origin_y ? y : output->y - origin_y;
        int overlap_right = x + (int)width < right ? x + (int)width : right;
        int overlap_bottom = y + (int)height < bottom ? y + (int)height : bottom;
        uint64_t area = 0;
        if (overlap_right > left && overlap_bottom > top) {
            area = (uint64_t)(overlap_right - left) *
                   (uint64_t)(overlap_bottom - top);
        }
        if (chosen == NULL || area > best_area ||
            (area == best_area && host_display_layout_before(output, chosen))) {
            chosen = output;
            best_area = area;
        }
    }
    if (chosen == NULL) {
        return false;
    }
    *output_id = chosen->output_id;
    *generation = chosen->generation;
    return true;
}

/*
 * Only a changed active mapping invalidates work in flight.  A primary-only
 * change or millimetre update leaves every output identity and rect intact;
 * adding, removing or reshaping an active output does not.
 */
static inline bool host_display_mapping_changed(const xsv_output_v2 *before,
                                                uint32_t before_count,
                                                const xsv_output_v2 *after,
                                                uint32_t after_count)
{
    uint32_t before_active = 0;
    uint32_t after_active = 0;
    if (before != NULL) {
        for (uint32_t index = 0; index < before_count; index++) {
            if (host_display_is_active(&before[index])) {
                before_active++;
            }
        }
    }
    if (after != NULL) {
        for (uint32_t index = 0; index < after_count; index++) {
            if (host_display_is_active(&after[index])) {
                after_active++;
            }
        }
    }
    if (before_active != after_active) {
        return true;
    }
    uint32_t before_index = 0;
    uint32_t after_index = 0;
    while (before_active > 0) {
        while (before_index < before_count &&
               !host_display_is_active(&before[before_index])) {
            before_index++;
        }
        while (after_index < after_count &&
               !host_display_is_active(&after[after_index])) {
            after_index++;
        }
        if (before_index >= before_count || after_index >= after_count) {
            return true;
        }
        const xsv_output_v2 *left = &before[before_index];
        const xsv_output_v2 *right = &after[after_index];
        if (left->output_id != right->output_id ||
            left->generation != right->generation || left->x != right->x ||
            left->y != right->y || left->width != right->width ||
            left->height != right->height) {
            return true;
        }
        before_index++;
        after_index++;
        before_active--;
    }
    return false;
}

/*
 * A frame may report PRESENTED only while its mapping epoch is current and
 * the output identity it was attached to is still active.  Old queue entries
 * and late flips then settle as DROPPED instead of crediting the new layout.
 */
static inline bool host_display_frame_presentable(
    bool display_active, uint64_t current_mapping_epoch,
    const xsv_output_v2 *outputs, uint32_t count, uint64_t frame_mapping_epoch,
    uint32_t output_id, uint64_t output_generation)
{
    if (!display_active || frame_mapping_epoch != current_mapping_epoch) {
        return false;
    }
    return host_display_identity_active(outputs, count, output_id,
                                        output_generation);
}

#endif /* XSV_HOST_DISPLAY_H */
