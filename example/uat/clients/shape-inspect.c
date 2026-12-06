/*
 * SHAPE inspector for the native xeyes UAT.
 *
 * A second X11 connection: finds the shaped top-level window under the root
 * and reports its bounding shape as JSON, so the UAT can prove the region is
 * nonempty with cut-outs inside its extents (C-38–C-42).
 */
#include <X11/Xlib.h>
#include <X11/extensions/shape.h>
#include <stdio.h>
#include <stdlib.h>

int main(int argc, char **argv) {
    if (argc != 2) {
        fprintf(stderr, "usage: %s WINDOW-ID\n", argv[0]);
        return 2;
    }
    Display *display = XOpenDisplay(NULL);
    if (display == NULL) {
        fprintf(stderr, "cannot open display\n");
        return 1;
    }
    Window shaped = (Window)strtoul(argv[1], NULL, 0);
    if (shaped == 0) {
        fprintf(stderr, "invalid window id\n");
        return 2;
    }

    int bounding_shaped = 0;
    int x = 0;
    int y = 0;
    unsigned int width = 0;
    unsigned int height = 0;
    int clip_shaped = 0;
    int clip_x = 0;
    int clip_y = 0;
    unsigned int clip_width = 0;
    unsigned int clip_height = 0;
    XShapeQueryExtents(display, shaped, &bounding_shaped, &x, &y, &width, &height,
                       &clip_shaped, &clip_x, &clip_y, &clip_width, &clip_height);
    int rectangle_count = 0;
    int ordering = 0;
    XRectangle *rectangles =
        XShapeGetRectangles(display, shaped, ShapeBounding, &rectangle_count, &ordering);
    long covered = 0;
    for (int index = 0; index < rectangle_count; index++) {
        covered += (long)rectangles[index].width * rectangles[index].height;
    }
    if (rectangles != NULL) {
        XFree(rectangles);
    }
    printf("{\"event\":\"shape\",\"window\":%lu,\"bounding_shaped\":%d,"
           "\"x\":%d,\"y\":%d,\"width\":%u,\"height\":%u,"
           "\"clip_shaped\":%d,\"rectangles\":%d,\"covered\":%ld,"
           "\"extents\":%ld}\n",
           (unsigned long)shaped, bounding_shaped, x, y, width, height, clip_shaped,
           rectangle_count, covered, (long)width * (long)height);
    XCloseDisplay(display);
    return 0;
}
