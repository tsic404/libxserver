/*
 * Host control FIFO path ownership (C-X06-COMMIT / host operations).
 *
 * The operator supplies the path, so an existing regular file, directory,
 * symlink or another instance's FIFO is a conflict: startup must refuse it
 * instead of unlinking whatever happens to be there.  Cleanup may remove only
 * the node this instance created, identified by device and inode.
 */
#ifndef XSV_HOST_CONTROL_H
#define XSV_HOST_CONTROL_H

#include <errno.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdio.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <unistd.h>

struct host_control_fifo {
    bool owned;
    dev_t device;
    ino_t inode;
};

/* Reject a path that would be truncated to a different filename. */
static inline bool host_control_path_copy(const char *source, char *destination,
                                          size_t capacity)
{
    if (source == NULL || source[0] == '\0' || destination == NULL ||
        capacity == 0) {
        return false;
    }
    int written = snprintf(destination, capacity, "%s", source);
    return written > 0 && (size_t)written < capacity;
}

/* Refuse any existing path; only a fresh FIFO becomes owned by this host. */
static inline bool host_control_fifo_create(const char *path,
                                            struct host_control_fifo *state)
{
    if (state == NULL) {
        return false;
    }
    state->owned = false;
    state->device = 0;
    state->inode = 0;
    if (path == NULL || path[0] == '\0') {
        return true;
    }
    struct stat existing;
    if (lstat(path, &existing) == 0) {
        return false;
    }
    if (errno != ENOENT) {
        return false;
    }
    if (mkfifo(path, 0600) != 0) {
        return false;
    }
    struct stat created;
    if (lstat(path, &created) != 0) {
        (void)unlink(path);
        return false;
    }
    state->owned = true;
    state->device = created.st_dev;
    state->inode = created.st_ino;
    return true;
}

static inline void host_control_fifo_cleanup(const char *path,
                                             struct host_control_fifo *state)
{
    if (state == NULL || !state->owned) {
        return;
    }
    state->owned = false;
    if (path == NULL || path[0] == '\0') {
        return;
    }
    struct stat current;
    if (lstat(path, &current) == 0 && S_ISFIFO(current.st_mode) &&
        current.st_dev == state->device && current.st_ino == state->inode) {
        (void)unlink(path);
    }
}

#endif /* XSV_HOST_CONTROL_H */
