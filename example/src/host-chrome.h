/*
 * Pure host-chrome placement policy for the example host (C-167).
 *
 * The close and left-resize hit rectangles have fixed 24x24 offsets from the
 * managed window's C-16 UPSERT rectangle.  Those natural rectangles can fall
 * outside the active output near an edge; the final ones must remain wholly
 * inside the output and still name the same window.
 */
#ifndef XSV_HOST_CHROME_H
#define XSV_HOST_CHROME_H

#include <stdbool.h>

#define HOST_CHROME_CONTROL_SIZE 24

struct host_chrome_rect {
    int x;
    int y;
    int width;
    int height;
};

struct host_chrome_placement {
    bool visible;
    struct host_chrome_rect close_natural;
    struct host_chrome_rect close;
    struct host_chrome_rect left_resize_natural;
    struct host_chrome_rect left_resize;
};

static inline struct host_chrome_rect host_chrome_intersection(
    struct host_chrome_rect left, struct host_chrome_rect right)
{
    struct host_chrome_rect result = {0, 0, 0, 0};
    int x0 = left.x > right.x ? left.x : right.x;
    int y0 = left.y > right.y ? left.y : right.y;
    int x1 = left.x + left.width < right.x + right.width
                 ? left.x + left.width
                 : right.x + right.width;
    int y1 = left.y + left.height < right.y + right.height
                 ? left.y + left.height
                 : right.y + right.height;
    if (x1 > x0 && y1 > y0) {
        result.x = x0;
        result.y = y0;
        result.width = x1 - x0;
        result.height = y1 - y0;
    }
    return result;
}

static inline bool host_chrome_rect_within(struct host_chrome_rect rect,
                                           struct host_chrome_rect bounds)
{
    return rect.width > 0 && rect.height > 0 && rect.x >= bounds.x &&
           rect.y >= bounds.y && rect.x + rect.width <= bounds.x + bounds.width &&
           rect.y + rect.height <= bounds.y + bounds.height;
}

static inline struct host_chrome_rect host_chrome_close_natural(
    struct host_chrome_rect window)
{
    struct host_chrome_rect rect = {
        window.x + window.width - HOST_CHROME_CONTROL_SIZE,
        window.y - HOST_CHROME_CONTROL_SIZE,
        HOST_CHROME_CONTROL_SIZE,
        HOST_CHROME_CONTROL_SIZE,
    };
    return rect;
}

static inline struct host_chrome_rect host_chrome_left_resize_natural(
    struct host_chrome_rect window)
{
    struct host_chrome_rect rect = {
        window.x - HOST_CHROME_CONTROL_SIZE,
        window.y + window.height - HOST_CHROME_CONTROL_SIZE,
        HOST_CHROME_CONTROL_SIZE,
        HOST_CHROME_CONTROL_SIZE,
    };
    return rect;
}

static inline struct host_chrome_rect host_chrome_place_control(
    struct host_chrome_rect natural, struct host_chrome_rect window,
    struct host_chrome_rect output)
{
    if (host_chrome_rect_within(natural, output)) {
        return natural;
    }
    struct host_chrome_rect visible = host_chrome_intersection(window, output);
    struct host_chrome_rect target = output;
    if (visible.width >= natural.width && visible.height >= natural.height) {
        target = visible;
    }
    struct host_chrome_rect result = natural;
    if (result.x < target.x) {
        result.x = target.x;
    }
    if (result.x + result.width > target.x + target.width) {
        result.x = target.x + target.width - result.width;
    }
    if (result.y < target.y) {
        result.y = target.y;
    }
    if (result.y + result.height > target.y + target.height) {
        result.y = target.y + target.height - result.height;
    }
    return result;
}

static inline struct host_chrome_placement host_chrome_layout(
    struct host_chrome_rect window, struct host_chrome_rect output)
{
    struct host_chrome_placement placement;
    struct host_chrome_rect visible = host_chrome_intersection(window, output);
    placement.visible = visible.width > 0 && visible.height > 0;
    placement.close_natural = host_chrome_close_natural(window);
    placement.close = placement.close_natural;
    placement.left_resize_natural = host_chrome_left_resize_natural(window);
    placement.left_resize = placement.left_resize_natural;
    if (!placement.visible || output.width < HOST_CHROME_CONTROL_SIZE ||
        output.height < HOST_CHROME_CONTROL_SIZE) {
        placement.visible = false;
        return placement;
    }
    placement.close = host_chrome_place_control(placement.close_natural, window,
                                                output);
    placement.left_resize = host_chrome_place_control(
        placement.left_resize_natural, window, output);
    return placement;
}

#endif /* XSV_HOST_CHROME_H */
