/*
 * Isolated unit tests for host control FIFO ownership.
 *
 * The operator names the control path, so an existing file, directory,
 * symlink or another instance's FIFO must be refused untouched, and only a
 * FIFO this instance created is removed at cleanup.
 */
#define _POSIX_C_SOURCE 200809L

#include "host-control.h"

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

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

static char scratch_dir[128];

static void scratch_path(char *buffer, size_t capacity, const char *name) {
    snprintf(buffer, capacity, "%s/%s", scratch_dir, name);
}

static bool is_fifo(const char *path) {
    struct stat status;
    return lstat(path, &status) == 0 && S_ISFIFO(status.st_mode);
}

static void path_copy__accepts_fitting_path_and_rejects_truncation(void) {
    char output[8];
    CHECK(host_control_path_copy("/tmp/ab", output, sizeof(output)) &&
              strcmp(output, "/tmp/ab") == 0,
          "a fitting path was not copied verbatim");
    CHECK(!host_control_path_copy("/tmp/abcdef", output, sizeof(output)),
          "a path that would be truncated was accepted");
    CHECK(!host_control_path_copy("", output, sizeof(output)),
          "an empty path was accepted");
    CHECK(!host_control_path_copy(NULL, output, sizeof(output)),
          "a NULL path was accepted");
    report("path_copy__accepts_fitting_path_and_rejects_truncation");
}

/* The failure Radian reported: startup unlinked an existing regular file. */
static void fifo_create__refuses_existing_regular_file(void) {
    char path[256];
    scratch_path(path, sizeof(path), "existing-file");
    FILE *file = fopen(path, "w");
    CHECK(file != NULL, "cannot create the scratch file");
    if (file != NULL) {
        fputs("keep-me", file);
        fclose(file);
    }
    struct stat before;
    CHECK(lstat(path, &before) == 0 && S_ISREG(before.st_mode),
          "scratch path is not a regular file");
    struct host_control_fifo state;
    CHECK(!host_control_fifo_create(path, &state),
          "creating over an existing regular file reported success");
    CHECK(!state.owned, "an existing regular file became owned");
    struct stat after;
    CHECK(lstat(path, &after) == 0 && S_ISREG(after.st_mode) &&
              after.st_ino == before.st_ino,
          "the existing regular file was removed or replaced");
    char content[16] = "";
    if (S_ISREG(after.st_mode)) {
        file = fopen(path, "r");
        if (file != NULL) {
            CHECK(fgets(content, sizeof(content), file) != NULL &&
                      strcmp(content, "keep-me") == 0,
                  "the existing regular file content changed to '%s'",
                  content);
            fclose(file);
        }
    }
    host_control_fifo_cleanup(path, &state);
    CHECK(lstat(path, &after) == 0,
          "cleanup removed a file the instance never owned");
    unlink(path);
    report("fifo_create__refuses_existing_regular_file");
}

static void fifo_create__refuses_another_instances_fifo(void) {
    char path[256];
    scratch_path(path, sizeof(path), "other-fifo");
    struct host_control_fifo first;
    CHECK(host_control_fifo_create(path, &first) && first.owned &&
              is_fifo(path),
          "the first instance did not create a owned FIFO");
    struct stat created;
    CHECK(lstat(path, &created) == 0, "created FIFO disappeared");
    struct host_control_fifo second;
    CHECK(!host_control_fifo_create(path, &second),
          "a second instance reused an existing FIFO path");
    CHECK(!second.owned, "the existing FIFO became owned by the second host");
    struct stat still;
    CHECK(lstat(path, &still) == 0 && still.st_ino == created.st_ino &&
              S_ISFIFO(still.st_mode),
          "the first instance's FIFO was removed or replaced");
    host_control_fifo_cleanup(path, &second);
    CHECK(lstat(path, &still) == 0,
          "the second instance's cleanup removed another instance's FIFO");
    host_control_fifo_cleanup(path, &first);
    CHECK(lstat(path, &still) != 0 && errno == ENOENT,
          "the owning instance did not remove its FIFO");
    report("fifo_create__refuses_another_instances_fifo");
}

static void fifo_create__cleanup_only_removes_its_own_node(void) {
    char path[256];
    scratch_path(path, sizeof(path), "replaced-fifo");
    struct host_control_fifo state;
    CHECK(host_control_fifo_create(path, &state) && state.owned,
          "cannot create the owned FIFO");
    CHECK(unlink(path) == 0, "cannot remove the FIFO for replacement");
    FILE *file = fopen(path, "w");
    CHECK(file != NULL, "cannot create the replacement regular file");
    if (file != NULL) {
        fputs("replacement", file);
        fclose(file);
    }
    host_control_fifo_cleanup(path, &state);
    struct stat status;
    CHECK(lstat(path, &status) == 0 && S_ISREG(status.st_mode),
          "cleanup unlinked a replacement that was not the owned FIFO");
    unlink(path);

    CHECK(host_control_fifo_create(path, &state) && state.owned,
          "cannot create a fresh owned FIFO");
    host_control_fifo_cleanup(path, &state);
    CHECK(!state.owned && lstat(path, &status) != 0 && errno == ENOENT,
          "cleanup did not remove the owned FIFO");
    report("fifo_create__cleanup_only_removes_its_own_node");
}

static void fifo_create__refuses_directory_and_symlink(void) {
    char directory[256];
    scratch_path(directory, sizeof(directory), "existing-dir");
    CHECK(mkdir(directory, 0700) == 0, "cannot create the scratch directory");
    struct host_control_fifo state;
    CHECK(!host_control_fifo_create(directory, &state) && !state.owned,
          "a directory was accepted as the control FIFO path");
    CHECK(lstat(directory, &(struct stat){0}) == 0,
          "the existing directory was removed");
    rmdir(directory);

    char target[256];
    scratch_path(target, sizeof(target), "symlink-target");
    FILE *file = fopen(target, "w");
    if (file != NULL) {
        fclose(file);
    }
    char link[256];
    scratch_path(link, sizeof(link), "existing-link");
    CHECK(symlink(target, link) == 0, "cannot create the scratch symlink");
    CHECK(!host_control_fifo_create(link, &state) && !state.owned,
          "a symlink was accepted as the control FIFO path");
    struct stat status;
    CHECK(lstat(link, &status) == 0 && S_ISLNK(status.st_mode),
          "the existing symlink was removed or replaced");
    unlink(link);
    unlink(target);
    report("fifo_create__refuses_directory_and_symlink");
}

int main(void) {
    char template[] = "/tmp/xsv-host-control-XXXXXX";
    if (mkdtemp(template) == NULL) {
        perror("mkdtemp");
        return 1;
    }
    snprintf(scratch_dir, sizeof(scratch_dir), "%s", template);

    path_copy__accepts_fitting_path_and_rejects_truncation();
    fifo_create__refuses_existing_regular_file();
    fifo_create__refuses_another_instances_fifo();
    fifo_create__cleanup_only_removes_its_own_node();
    fifo_create__refuses_directory_and_symlink();

    rmdir(scratch_dir);
    if (checks_failed != 0) {
        fprintf(stderr, "%d checks failed\n", checks_failed);
        return 1;
    }
    return 0;
}
