/*
 * Isolated unit tests for the example host chrome-placement policy (C-167).
 *
 * No Wayland session or compositor: the pure policy computes the close and
 * left-resize natural and final 24x24 hit rectangles from the C-16 UPSERT
 * window rectangle and the active output rectangle.
 */
#include "host-chrome.h"

#include <stdio.h>

static int checks_failed;
static int reported_failed;

#define CHECK(condition, ...)                                                 \
    do {                                                                      \
        if (!(condition)) {                                                   \
            fprintf(stderr, "FAIL %s:%d: ", __FILE__, __LINE__);              \
            fprintf(stderr, __VA_ARGS__);                                     \
            fprintf(stderr, "\n");                                           \
            checks_failed++;                                                  \
        }                                                                     \
    } while (0)

static void report(const char *name)
{
    printf("%s %s\n", checks_failed == reported_failed ? "PASS" : "FAIL", name);
    reported_failed = checks_failed;
}

static struct host_chrome_rect rect(int x, int y, int width, int height)
{
    struct host_chrome_rect result = {x, y, width, height};
    return result;
}

static bool same_rect(struct host_chrome_rect actual, struct host_chrome_rect expected)
{
    return actual.x == expected.x && actual.y == expected.y &&
           actual.width == expected.width && actual.height == expected.height;
}

static void chrome__natural_control_rectangles_stay_beside_interior(void)
{
    struct host_chrome_rect output = rect(0, 0, 1024, 600);
    struct host_chrome_rect window = rect(100, 100, 200, 150);
    struct host_chrome_placement placement = host_chrome_layout(window, output);
    CHECK(placement.visible, "a fully visible window had no chrome");
    CHECK(same_rect(placement.close_natural, rect(100 + 200 - 24, 100 - 24, 24, 24)),
          "close natural was %d,%d %dx%d", placement.close_natural.x,
          placement.close_natural.y, placement.close_natural.width,
          placement.close_natural.height);
    CHECK(same_rect(placement.left_resize_natural,
                    rect(100 - 24, 100 + 150 - 24, 24, 24)),
          "left-resize natural was %d,%d %dx%d",
          placement.left_resize_natural.x, placement.left_resize_natural.y,
          placement.left_resize_natural.width, placement.left_resize_natural.height);
    CHECK(same_rect(placement.close, placement.close_natural),
          "an on-output close natural rectangle moved");
    CHECK(same_rect(placement.left_resize, placement.left_resize_natural),
          "an on-output left-resize natural rectangle moved");
    report("chrome__natural_control_rectangles_stay_beside_interior");
}

static void chrome__origin_window_keeps_close_and_left_resize_reachable(void)
{
    struct host_chrome_rect output = rect(0, 0, 1024, 600);
    struct host_chrome_rect window = rect(0, 0, 200, 150);
    struct host_chrome_placement placement = host_chrome_layout(window, output);
    CHECK(placement.visible, "a (0,0) mapped window had no chrome");
    CHECK(same_rect(placement.close_natural, rect(176, -24, 24, 24)),
          "close natural for (0,0) was %d,%d %dx%d",
          placement.close_natural.x, placement.close_natural.y,
          placement.close_natural.width, placement.close_natural.height);
    CHECK(same_rect(placement.left_resize_natural, rect(-24, 126, 24, 24)),
          "left-resize natural for (0,0) was %d,%d %dx%d",
          placement.left_resize_natural.x, placement.left_resize_natural.y,
          placement.left_resize_natural.width, placement.left_resize_natural.height);
    CHECK(same_rect(placement.close, rect(176, 0, 24, 24)),
          "close final for (0,0) was %d,%d %dx%d", placement.close.x,
          placement.close.y, placement.close.width, placement.close.height);
    CHECK(same_rect(placement.left_resize, rect(0, 126, 24, 24)),
          "left-resize final for (0,0) was %d,%d %dx%d",
          placement.left_resize.x, placement.left_resize.y,
          placement.left_resize.width, placement.left_resize.height);
    CHECK(host_chrome_rect_within(placement.close, output),
          "close final escaped the output");
    CHECK(host_chrome_rect_within(placement.left_resize, output),
          "left-resize final escaped the output");
    report("chrome__origin_window_keeps_close_and_left_resize_reachable");
}

static void chrome__controls_translate_inside_visible_window_at_each_output_edge(void)
{
    struct host_chrome_rect output = rect(0, 0, 1024, 600);
    struct host_chrome_rect right_edge = rect(900, 100, 200, 200);
    struct host_chrome_placement right_place = host_chrome_layout(right_edge, output);
    CHECK(same_rect(right_place.close, rect(1000, 100, 24, 24)),
          "right-edge close final was %d,%d %dx%d", right_place.close.x,
          right_place.close.y, right_place.close.width, right_place.close.height);
    CHECK(same_rect(right_place.left_resize, rect(876, 276, 24, 24)),
          "right-edge left-resize moved from an on-output natural rect");

    struct host_chrome_rect bottom_edge = rect(100, 450, 200, 200);
    struct host_chrome_placement bottom_place = host_chrome_layout(bottom_edge, output);
    CHECK(same_rect(bottom_place.close, rect(276, 426, 24, 24)),
          "bottom-edge close moved from an on-output natural rect");
    CHECK(same_rect(bottom_place.left_resize, rect(100, 576, 24, 24)),
          "bottom-edge left-resize final was %d,%d %dx%d",
          bottom_place.left_resize.x, bottom_place.left_resize.y,
          bottom_place.left_resize.width, bottom_place.left_resize.height);

    struct host_chrome_rect left_edge = rect(0, 100, 200, 200);
    struct host_chrome_placement left_place = host_chrome_layout(left_edge, output);
    CHECK(same_rect(left_place.close, rect(176, 76, 24, 24)),
          "left-edge close moved from an on-output natural rect");
    CHECK(same_rect(left_place.left_resize, rect(0, 276, 24, 24)),
          "left-edge left-resize final was %d,%d %dx%d", left_place.left_resize.x,
          left_place.left_resize.y, left_place.left_resize.width,
          left_place.left_resize.height);

    struct host_chrome_rect top_edge = rect(100, 0, 200, 200);
    struct host_chrome_placement top_place = host_chrome_layout(top_edge, output);
    CHECK(same_rect(top_place.close, rect(276, 0, 24, 24)),
          "top-edge close final was %d,%d %dx%d", top_place.close.x,
          top_place.close.y, top_place.close.width, top_place.close.height);
    CHECK(same_rect(top_place.left_resize, rect(76, 176, 24, 24)),
          "top-edge left-resize moved from an on-output natural rect");

    struct host_chrome_rect corner = rect(900, 450, 200, 200);
    struct host_chrome_placement corner_place = host_chrome_layout(corner, output);
    CHECK(same_rect(corner_place.close, rect(1000, 450, 24, 24)),
          "corner close final was %d,%d %dx%d", corner_place.close.x,
          corner_place.close.y, corner_place.close.width, corner_place.close.height);
    CHECK(same_rect(corner_place.left_resize, rect(900, 576, 24, 24)),
          "corner left-resize final was %d,%d %dx%d",
          corner_place.left_resize.x, corner_place.left_resize.y,
          corner_place.left_resize.width, corner_place.left_resize.height);

    report("chrome__controls_translate_inside_visible_window_at_each_output_edge");
}

static void chrome__partially_visible_narrow_window_keeps_controls_on_output(void)
{
    struct host_chrome_rect output = rect(0, 0, 1024, 600);
    struct host_chrome_rect narrow = rect(-180, 100, 200, 200);
    struct host_chrome_placement placement = host_chrome_layout(narrow, output);
    CHECK(placement.visible, "a window with a 20 px visible strip had no chrome");
    CHECK(host_chrome_rect_within(placement.close, output),
          "close final escaped the output: %d,%d %dx%d", placement.close.x,
          placement.close.y, placement.close.width, placement.close.height);
    CHECK(host_chrome_rect_within(placement.left_resize, output),
          "left-resize final escaped the output: %d,%d %dx%d",
          placement.left_resize.x, placement.left_resize.y,
          placement.left_resize.width, placement.left_resize.height);
    CHECK(placement.close.width == 24 && placement.close.height == 24 &&
              placement.left_resize.width == 24 && placement.left_resize.height == 24,
          "a translated control lost its fixed 24x24 size");
    report("chrome__partially_visible_narrow_window_keeps_controls_on_output");
}

static void chrome__window_with_no_visible_area_has_no_controls(void)
{
    struct host_chrome_rect output = rect(0, 0, 1024, 600);
    struct host_chrome_rect offscreen = rect(-100, -100, 50, 50);
    struct host_chrome_placement placement = host_chrome_layout(offscreen, output);
    CHECK(!placement.visible, "an offscreen window claimed on-output chrome");
    report("chrome__window_with_no_visible_area_has_no_controls");
}

static void chrome__output_smaller_than_a_control_has_no_controls(void)
{
    struct host_chrome_rect output = rect(0, 0, 20, 20);
    struct host_chrome_rect window = rect(0, 0, 10, 10);
    struct host_chrome_placement placement = host_chrome_layout(window, output);
    CHECK(!placement.visible, "an output smaller than 24x24 claimed controls");
    report("chrome__output_smaller_than_a_control_has_no_controls");
}

static void chrome__every_visible_position_keeps_controls_wholly_on_output(void)
{
    struct host_chrome_rect output = rect(0, 0, 1024, 600);
    int seen_visible = 0;
    for (int y = -300; y <= 700; y += 50) {
        for (int x = -300; x <= 1300; x += 50) {
            struct host_chrome_rect window = rect(x, y, 200, 150);
            struct host_chrome_placement placement = host_chrome_layout(window, output);
            if (!placement.visible) {
                continue;
            }
            seen_visible++;
            CHECK(host_chrome_rect_within(placement.close, output),
                  "window %d,%d close escaped output: %d,%d %dx%d", x, y,
                  placement.close.x, placement.close.y, placement.close.width,
                  placement.close.height);
            CHECK(host_chrome_rect_within(placement.left_resize, output),
                  "window %d,%d left-resize escaped output: %d,%d %dx%d", x, y,
                  placement.left_resize.x, placement.left_resize.y,
                  placement.left_resize.width, placement.left_resize.height);
            CHECK(placement.close.width == 24 && placement.close.height == 24 &&
                      placement.left_resize.width == 24 &&
                      placement.left_resize.height == 24,
                  "window %d,%d control was not a fixed 24x24 rectangle", x, y);
        }
    }
    CHECK(seen_visible > 0, "the sweep never observed a visible window");
    report("chrome__every_visible_position_keeps_controls_wholly_on_output");
}

int main(void)
{
    chrome__natural_control_rectangles_stay_beside_interior();
    chrome__origin_window_keeps_close_and_left_resize_reachable();
    chrome__controls_translate_inside_visible_window_at_each_output_edge();
    chrome__partially_visible_narrow_window_keeps_controls_on_output();
    chrome__window_with_no_visible_area_has_no_controls();
    chrome__output_smaller_than_a_control_has_no_controls();
    chrome__every_visible_position_keeps_controls_wholly_on_output();
    if (checks_failed != 0) {
        fprintf(stderr, "%d checks failed\n", checks_failed);
        return 1;
    }
    return 0;
}
