/*
 * Independent pixman region oracle for XFIXES acceptance.
 *
 * Reads one operation per line from stdin and prints canonical YX-banded
 * rectangles.  The test oracle mirrors the pixman semantics C-73 names; it is
 * never linked into libxserver or the acceptance crate.
 *
 *   create ID X Y W H        union A B DEST
 *   copy A DEST              intersect A B DEST
 *   translate ID DX DY       subtract A B DEST
 *   fetch ID                 extents ID
 *
 * `fetch` prints `extents X Y W H`, one `rect X Y W H` per box, then `end`.
 * `extents` prints only the extents line, then `end`.
 */
#define _POSIX_C_SOURCE 200809L

#include <pixman.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define MAX_REGIONS 4096

static pixman_region32_t g_regions[MAX_REGIONS];
static int g_initialized[MAX_REGIONS];

static pixman_region32_t *region_of(int id)
{
    if (id < 0 || id >= MAX_REGIONS) {
        return NULL;
    }
    if (!g_initialized[id]) {
        pixman_region32_init(&g_regions[id]);
        g_initialized[id] = 1;
    }
    return &g_regions[id];
}

static void assign(int destination, const pixman_region32_t *source)
{
    pixman_region32_t *dest = region_of(destination);
    if (dest == NULL) {
        return;
    }
    pixman_region32_t copy;
    pixman_region32_init(&copy);
    pixman_region32_copy(&copy, source);
    pixman_region32_fini(dest);
    pixman_region32_init(dest);
    pixman_region32_copy(dest, &copy);
    pixman_region32_fini(&copy);
}

static void clip_to_domain(pixman_region32_t *region)
{
    pixman_region32_t domain;
    pixman_region32_init_rect(&domain, -32768, -32768, 65535, 65535);
    pixman_region32_intersect(region, region, &domain);
    pixman_region32_fini(&domain);
}

static void print_region(int id, int with_rectangles)
{
    pixman_region32_t *region = region_of(id);
    if (region == NULL) {
        printf("error\nend\n");
        return;
    }
    if (!pixman_region32_not_empty(region)) {
        printf("extents 0 0 0 0\n");
        printf("end\n");
        return;
    }
    pixman_box32_t *extents = pixman_region32_extents(region);
    printf("extents %d %d %d %d\n", extents->x1, extents->y1,
           extents->x2 - extents->x1, extents->y2 - extents->y1);
    if (!with_rectangles) {
        printf("end\n");
        return;
    }
    int count = 0;
    pixman_box32_t *boxes = pixman_region32_rectangles(region, &count);
    for (int index = 0; index < count; index++) {
        printf("rect %d %d %d %d\n", boxes[index].x1, boxes[index].y1,
               boxes[index].x2 - boxes[index].x1,
               boxes[index].y2 - boxes[index].y1);
    }
    printf("end\n");
}

int main(void)
{
    char command[32];
    while (scanf("%31s", command) == 1) {
        if (strcmp(command, "create") == 0) {
            int id, x, y, width, height;
            if (scanf("%d %d %d %d %d", &id, &x, &y, &width, &height) != 5) {
                return 2;
            }
            pixman_region32_t *region = region_of(id);
            if (region == NULL) {
                printf("error\nend\n");
                continue;
            }
            pixman_region32_fini(region);
            pixman_region32_init_rect(region, x, y, (unsigned)width, (unsigned)height);
            clip_to_domain(region);
            printf("ok\nend\n");
        } else if (strcmp(command, "union") == 0) {
            int a, b, dest;
            if (scanf("%d %d %d", &a, &b, &dest) != 3) {
                return 2;
            }
            pixman_region32_t result;
            pixman_region32_init(&result);
            pixman_region32_union(&result, region_of(a), region_of(b));
            assign(dest, &result);
            pixman_region32_fini(&result);
            printf("ok\nend\n");
        } else if (strcmp(command, "intersect") == 0) {
            int a, b, dest;
            if (scanf("%d %d %d", &a, &b, &dest) != 3) {
                return 2;
            }
            pixman_region32_t result;
            pixman_region32_init(&result);
            pixman_region32_intersect(&result, region_of(a), region_of(b));
            assign(dest, &result);
            pixman_region32_fini(&result);
            printf("ok\nend\n");
        } else if (strcmp(command, "subtract") == 0) {
            int a, b, dest;
            if (scanf("%d %d %d", &a, &b, &dest) != 3) {
                return 2;
            }
            pixman_region32_t result;
            pixman_region32_init(&result);
            pixman_region32_subtract(&result, region_of(a), region_of(b));
            assign(dest, &result);
            pixman_region32_fini(&result);
            printf("ok\nend\n");
        } else if (strcmp(command, "copy") == 0) {
            int a, dest;
            if (scanf("%d %d", &a, &dest) != 2) {
                return 2;
            }
            assign(dest, region_of(a));
            printf("ok\nend\n");
        } else if (strcmp(command, "translate") == 0) {
            int id, dx, dy;
            if (scanf("%d %d %d", &id, &dx, &dy) != 3) {
                return 2;
            }
            pixman_region32_t *region = region_of(id);
            pixman_region32_translate(region, dx, dy);
            clip_to_domain(region);
            printf("ok\nend\n");
        } else if (strcmp(command, "extentscopy") == 0) {
            int id, dest;
            if (scanf("%d %d", &id, &dest) != 2) {
                return 2;
            }
            pixman_region32_t *region = region_of(id);
            pixman_region32_t *target = region_of(dest);
            if (region == NULL || target == NULL) {
                printf("error\nend\n");
                continue;
            }
            pixman_box32_t *extents = pixman_region32_extents(region);
            pixman_region32_fini(target);
            pixman_region32_init_rect(target, extents->x1, extents->y1,
                                      (unsigned)(extents->x2 - extents->x1),
                                      (unsigned)(extents->y2 - extents->y1));
            clip_to_domain(target);
            printf("ok\nend\n");
        } else if (strcmp(command, "fetch") == 0) {
            int id;
            if (scanf("%d", &id) != 1) {
                return 2;
            }
            print_region(id, 1);
        } else if (strcmp(command, "extents") == 0) {
            int id;
            if (scanf("%d", &id) != 1) {
                return 2;
            }
            print_region(id, 0);
        } else {
            printf("error\nend\n");
        }
        fflush(stdout);
    }
    for (int id = 0; id < MAX_REGIONS; id++) {
        if (g_initialized[id]) {
            pixman_region32_fini(&g_regions[id]);
        }
    }
    return 0;
}
