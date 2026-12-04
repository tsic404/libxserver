/*
 * ppm-check: assert one pixel of a binary PPM captured by the example
 * compositor.  Used by the UAT to prove both surfaces appear in the same
 * presented frame.
 */
#include <ctype.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int read_token(FILE *file, char *out, size_t size) {
    int c = 0;
    while ((c = fgetc(file)) != EOF && isspace(c)) {
    }
    if (c == '#') {
        while (c != EOF && c != '\n') {
            c = fgetc(file);
        }
        return read_token(file, out, size);
    }
    size_t length = 0;
    while (c != EOF && !isspace(c)) {
        if (length + 1 < size) {
            out[length++] = (char)c;
        }
        c = fgetc(file);
    }
    out[length] = '\0';
    return length > 0;
}

int main(int argc, char *argv[]) {
    if (argc != 6) {
        fprintf(stderr, "usage: ppm-check FILE X Y RRGGBB TOLERANCE\n");
        return 2;
    }
    const char *path = argv[1];
    int x = atoi(argv[2]);
    int y = atoi(argv[3]);
    unsigned int expected = 0;
    sscanf(argv[4], "%x", &expected);
    int tolerance = atoi(argv[5]);
    FILE *file = fopen(path, "rb");
    if (file == NULL) {
        perror(path);
        return 1;
    }
    char token[64];
    if (!read_token(file, token, sizeof(token)) || strcmp(token, "P6") != 0) {
        fprintf(stderr, "%s: not a binary PPM\n", path);
        return 1;
    }
    int width = 0;
    int height = 0;
    int max = 0;
    read_token(file, token, sizeof(token));
    width = atoi(token);
    read_token(file, token, sizeof(token));
    height = atoi(token);
    read_token(file, token, sizeof(token));
    max = atoi(token);
    if (width <= 0 || height <= 0 || max != 255 || x < 0 || y < 0 || x >= width ||
        y >= height) {
        fprintf(stderr, "%s: bad geometry %dx%d\n", path, width, height);
        return 1;
    }
    /* read_token() already consumed the whitespace after maxval, so the
     * stream is at the first pixel; offset is absolute from there. */
    long offset = (long)y * width * 3L + (long)x * 3L;
    if (fseek(file, offset, SEEK_CUR) != 0) {
        return 1;
    }
    uint8_t pixel[3];
    if (fread(pixel, 1, 3, file) != 3) {
        return 1;
    }
    fclose(file);
    int expected_r = (int)((expected >> 16) & 0xffu);
    int expected_g = (int)((expected >> 8) & 0xffu);
    int expected_b = (int)(expected & 0xffu);
    int dr = (int)pixel[0] - expected_r;
    int dg = (int)pixel[1] - expected_g;
    int db = (int)pixel[2] - expected_b;
    if (dr < 0) dr = -dr;
    if (dg < 0) dg = -dg;
    if (db < 0) db = -db;
    if (dr > tolerance || dg > tolerance || db > tolerance) {
        fprintf(stderr,
                "%s (%d,%d): got #%02x%02x%02x expected #%06x (tolerance %d)\n",
                path, x, y, pixel[0], pixel[1], pixel[2], expected, tolerance);
        return 1;
    }
    return 0;
}
