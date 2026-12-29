#include "identity.h"

#include <dirent.h>
#include <dlfcn.h>
#include <elf.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

#ifndef ORIGIN_HOST_FIXTURE_REVISION
#define ORIGIN_HOST_FIXTURE_REVISION "unknown"
#endif

#ifndef NT_GNU_BUILD_ID
#define NT_GNU_BUILD_ID 3
#endif

#define LIBRARY_PATH "/usr/lib/libxserver.so"
#define HEADER_PATH "/usr/include/libxserver/libxserver.h"
#define PACMAN_LOCAL_DIR "/var/lib/pacman/local"

static const char *const loaded_symbols[HOST_IDENTITY_ENTRY_COUNT] = {
    "xsv_adopt_application_ref_v2",
    "xsv_client_ref_state_v2",
    "xsv_next_event_origin_v2"
};

typedef struct {
    uint32_t state[8];
    uint64_t bit_length;
    uint8_t block[64];
    size_t block_length;
} sha256_ctx;

static const uint32_t sha256_round[64] = {
    0x428a2f98u, 0x71374491u, 0xb5c0fbcfu, 0xe9b5dba5u, 0x3956c25bu, 0x59f111f1u,
    0x923f82a4u, 0xab1c5ed5u, 0xd807aa98u, 0x12835b01u, 0x243185beu, 0x550c7dc3u,
    0x72be5d74u, 0x80deb1feu, 0x9bdc06a7u, 0xc19bf174u, 0xe49b69c1u, 0xefbe4786u,
    0x0fc19dc6u, 0x240ca1ccu, 0x2de92c6fu, 0x4a7484aau, 0x5cb0a9dcu, 0x76f988dau,
    0x983e5152u, 0xa831c66du, 0xb00327c8u, 0xbf597fc7u, 0xc6e00bf3u, 0xd5a79147u,
    0x06ca6351u, 0x14292967u, 0x27b70a85u, 0x2e1b2138u, 0x4d2c6dfcu, 0x53380d13u,
    0x650a7354u, 0x766a0abbu, 0x81c2c92eu, 0x92722c85u, 0xa2bfe8a1u, 0xa81a664bu,
    0xc24b8b70u, 0xc76c51a3u, 0xd192e819u, 0xd6990624u, 0xf40e3585u, 0x106aa070u,
    0x19a4c116u, 0x1e376c08u, 0x2748774cu, 0x34b0bcb5u, 0x391c0cb3u, 0x4ed8aa4au,
    0x5b9cca4fu, 0x682e6ff3u, 0x748f82eeu, 0x78a5636fu, 0x84c87814u, 0x8cc70208u,
    0x90befffau, 0xa4506cebu, 0xbef9a3f7u, 0xc67178f2u
};

static uint32_t rotate_right(uint32_t value, unsigned count)
{
    return (value >> count) | (value << (32 - count));
}

static void sha256_transform(sha256_ctx *ctx, const uint8_t block[64])
{
    uint32_t words[64];
    for (size_t index = 0; index < 16; index++) {
        words[index] = ((uint32_t)block[index * 4] << 24) |
                       ((uint32_t)block[index * 4 + 1] << 16) |
                       ((uint32_t)block[index * 4 + 2] << 8) |
                       (uint32_t)block[index * 4 + 3];
    }
    for (size_t index = 16; index < 64; index++) {
        uint32_t s0 = rotate_right(words[index - 15], 7) ^
                      rotate_right(words[index - 15], 18) ^
                      (words[index - 15] >> 3);
        uint32_t s1 = rotate_right(words[index - 2], 17) ^
                      rotate_right(words[index - 2], 19) ^
                      (words[index - 2] >> 10);
        words[index] = words[index - 16] + s0 + words[index - 7] + s1;
    }
    uint32_t a = ctx->state[0];
    uint32_t b = ctx->state[1];
    uint32_t c = ctx->state[2];
    uint32_t d = ctx->state[3];
    uint32_t e = ctx->state[4];
    uint32_t f = ctx->state[5];
    uint32_t g = ctx->state[6];
    uint32_t h = ctx->state[7];
    for (size_t index = 0; index < 64; index++) {
        uint32_t s1 = rotate_right(e, 6) ^ rotate_right(e, 11) ^ rotate_right(e, 25);
        uint32_t choice = (e & f) ^ (~e & g);
        uint32_t temp1 = h + s1 + choice + sha256_round[index] + words[index];
        uint32_t s0 = rotate_right(a, 2) ^ rotate_right(a, 13) ^ rotate_right(a, 22);
        uint32_t majority = (a & b) ^ (a & c) ^ (b & c);
        uint32_t temp2 = s0 + majority;
        h = g;
        g = f;
        f = e;
        e = d + temp1;
        d = c;
        c = b;
        b = a;
        a = temp1 + temp2;
    }
    ctx->state[0] += a;
    ctx->state[1] += b;
    ctx->state[2] += c;
    ctx->state[3] += d;
    ctx->state[4] += e;
    ctx->state[5] += f;
    ctx->state[6] += g;
    ctx->state[7] += h;
}

static void sha256_init(sha256_ctx *ctx)
{
    ctx->state[0] = 0x6a09e667u;
    ctx->state[1] = 0xbb67ae85u;
    ctx->state[2] = 0x3c6ef372u;
    ctx->state[3] = 0xa54ff53au;
    ctx->state[4] = 0x510e527fu;
    ctx->state[5] = 0x9b05688cu;
    ctx->state[6] = 0x1f83d9abu;
    ctx->state[7] = 0x5be0cd19u;
    ctx->bit_length = 0;
    ctx->block_length = 0;
}

static void sha256_update(sha256_ctx *ctx, const uint8_t *data, size_t length)
{
    ctx->bit_length += (uint64_t)length * 8u;
    while (length > 0) {
        size_t room = sizeof(ctx->block) - ctx->block_length;
        size_t take = length < room ? length : room;
        memcpy(ctx->block + ctx->block_length, data, take);
        ctx->block_length += take;
        data += take;
        length -= take;
        if (ctx->block_length == sizeof(ctx->block)) {
            sha256_transform(ctx, ctx->block);
            ctx->block_length = 0;
        }
    }
}

static void sha256_final(sha256_ctx *ctx, uint8_t digest[32])
{
    ctx->block[ctx->block_length++] = 0x80;
    if (ctx->block_length > 56) {
        while (ctx->block_length < 64) {
            ctx->block[ctx->block_length++] = 0;
        }
        sha256_transform(ctx, ctx->block);
        ctx->block_length = 0;
    }
    while (ctx->block_length < 56) {
        ctx->block[ctx->block_length++] = 0;
    }
    for (int index = 7; index >= 0; index--) {
        ctx->block[ctx->block_length++] = (uint8_t)(ctx->bit_length >> (index * 8));
    }
    sha256_transform(ctx, ctx->block);
    for (size_t index = 0; index < 8; index++) {
        digest[index * 4] = (uint8_t)(ctx->state[index] >> 24);
        digest[index * 4 + 1] = (uint8_t)(ctx->state[index] >> 16);
        digest[index * 4 + 2] = (uint8_t)(ctx->state[index] >> 8);
        digest[index * 4 + 3] = (uint8_t)ctx->state[index];
    }
}

static int sha256_file(const char *path, uint64_t *size_out, char *hex, size_t hex_size)
{
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        return -1;
    }
    sha256_ctx ctx;
    sha256_init(&ctx);
    uint8_t buffer[4096];
    uint64_t total = 0;
    for (;;) {
        ssize_t got = read(fd, buffer, sizeof(buffer));
        if (got < 0) {
            if (errno == EINTR) {
                continue;
            }
            close(fd);
            return -1;
        }
        if (got == 0) {
            break;
        }
        sha256_update(&ctx, buffer, (size_t)got);
        total += (uint64_t)got;
    }
    close(fd);
    uint8_t digest[32];
    sha256_final(&ctx, digest);
    if (hex_size < 65) {
        return -1;
    }
    static const char digits[] = "0123456789abcdef";
    for (size_t index = 0; index < sizeof(digest); index++) {
        hex[index * 2] = digits[digest[index] >> 4];
        hex[index * 2 + 1] = digits[digest[index] & 0x0f];
    }
    hex[64] = '\0';
    if (size_out != NULL) {
        *size_out = total;
    }
    return 0;
}

static int pread_exact(int fd, void *buffer, size_t size, off_t offset)
{
    uint8_t *cursor = buffer;
    size_t done = 0;
    while (done < size) {
        ssize_t got = pread(fd, cursor + done, size - done, offset + (off_t)done);
        if (got < 0) {
            if (errno == EINTR) {
                continue;
            }
            return -1;
        }
        if (got == 0) {
            return -1;
        }
        done += (size_t)got;
    }
    return 0;
}

static int parse_build_id_note(const uint8_t *note, size_t size, char *hex, size_t hex_size)
{
    size_t offset = 0;
    while (offset + sizeof(Elf64_Nhdr) <= size) {
        Elf64_Nhdr header;
        memcpy(&header, note + offset, sizeof(header));
        size_t name_offset = offset + sizeof(header);
        size_t desc_offset = name_offset + ((header.n_namesz + 3u) & ~3u);
        if (desc_offset > size) {
            return -1;
        }
        if (header.n_type == NT_GNU_BUILD_ID && header.n_namesz == 4 &&
            memcmp(note + name_offset, "GNU", 4) == 0 &&
            desc_offset + header.n_descsz <= size && header.n_descsz > 0) {
            size_t needed = (size_t)header.n_descsz * 2 + 1;
            if (needed > hex_size || header.n_descsz > 64) {
                return -1;
            }
            static const char digits[] = "0123456789abcdef";
            for (size_t index = 0; index < header.n_descsz; index++) {
                uint8_t value = note[desc_offset + index];
                hex[index * 2] = digits[value >> 4];
                hex[index * 2 + 1] = digits[value & 0x0f];
            }
            hex[(size_t)header.n_descsz * 2] = '\0';
            return 0;
        }
        size_t next = desc_offset + ((header.n_descsz + 3u) & ~3u);
        if (next <= offset) {
            return -1;
        }
        offset = next;
    }
    return -1;
}

static int inspect_elf(const char *path, int *soname_present, char *soname,
                       size_t soname_size, char *build_id, size_t build_id_size)
{
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        return -1;
    }
    Elf64_Ehdr header;
    if (pread_exact(fd, &header, sizeof(header), 0) != 0 ||
        memcmp(header.e_ident, ELFMAG, SELFMAG) != 0 ||
        header.e_ident[EI_CLASS] != ELFCLASS64 ||
        header.e_ident[EI_DATA] != ELFDATA2LSB ||
        header.e_shentsize != sizeof(Elf64_Shdr) || header.e_shnum == 0 ||
        header.e_shstrndx >= header.e_shnum) {
        close(fd);
        return -1;
    }
    size_t section_bytes = (size_t)header.e_shnum * sizeof(Elf64_Shdr);
    Elf64_Shdr *sections = calloc(1, section_bytes);
    if (sections == NULL ||
        pread_exact(fd, sections, section_bytes, (off_t)header.e_shoff) != 0) {
        free(sections);
        close(fd);
        return -1;
    }
    Elf64_Shdr *name_section = &sections[header.e_shstrndx];
    if (name_section->sh_size == 0 || name_section->sh_size > 4 * 1024 * 1024) {
        free(sections);
        close(fd);
        return -1;
    }
    char *section_names = malloc(name_section->sh_size + 1);
    if (section_names == NULL ||
        pread_exact(fd, section_names, name_section->sh_size,
                    (off_t)name_section->sh_offset) != 0) {
        free(section_names);
        free(sections);
        close(fd);
        return -1;
    }
    section_names[name_section->sh_size] = '\0';

    int found_build_id = 0;
    for (uint16_t index = 0; index < header.e_shnum; index++) {
        Elf64_Shdr *section = &sections[index];
        if (section->sh_name >= name_section->sh_size) {
            continue;
        }
        const char *name = section_names + section->sh_name;
        if (strcmp(name, ".note.gnu.build-id") == 0 &&
            section->sh_size > 0 && section->sh_size <= 4096) {
            uint8_t *note = malloc(section->sh_size);
            if (note != NULL &&
                pread_exact(fd, note, section->sh_size, (off_t)section->sh_offset) == 0 &&
                parse_build_id_note(note, section->sh_size, build_id, build_id_size) == 0) {
                found_build_id = 1;
            }
            free(note);
        }
        if (section->sh_type == SHT_DYNAMIC && section->sh_size > 0 &&
            section->sh_link < header.e_shnum) {
            Elf64_Shdr *string_section = &sections[section->sh_link];
            if (section->sh_size > 4 * 1024 * 1024 ||
                string_section->sh_size > 16 * 1024 * 1024) {
                continue;
            }
            uint8_t *dynamic = malloc(section->sh_size);
            char *strings = malloc(string_section->sh_size + 1);
            if (dynamic != NULL && strings != NULL &&
                pread_exact(fd, dynamic, section->sh_size,
                            (off_t)section->sh_offset) == 0 &&
                pread_exact(fd, strings, string_section->sh_size,
                            (off_t)string_section->sh_offset) == 0) {
                strings[string_section->sh_size] = '\0';
                size_t count = section->sh_size / sizeof(Elf64_Dyn);
                for (size_t entry = 0; entry < count; entry++) {
                    Elf64_Dyn value;
                    memcpy(&value, dynamic + entry * sizeof(Elf64_Dyn), sizeof(value));
                    if (value.d_tag == DT_NULL) {
                        break;
                    }
                    if (value.d_tag == DT_SONAME) {
                        *soname_present = 1;
                        uint64_t offset = value.d_un.d_val;
                        if (offset < string_section->sh_size) {
                            snprintf(soname, soname_size, "%s", strings + offset);
                        }
                    }
                }
            }
            free(dynamic);
            free(strings);
        }
    }
    free(section_names);
    free(sections);
    close(fd);
    return found_build_id ? 0 : -1;
}

static void trim_line(char *line)
{
    size_t length = strlen(line);
    while (length > 0 && (line[length - 1] == '\n' || line[length - 1] == '\r')) {
        line[--length] = '\0';
    }
}

static int package_owns_path(const host_identity *identity, const char *path)
{
    if (identity == NULL || !identity->package_present ||
        identity->package_dir[0] == '\0' || path == NULL || path[0] == '\0') {
        return 0;
    }
    char canonical[PATH_MAX];
    const char *candidates[2] = {path, NULL};
    if (realpath(path, canonical) != NULL) {
        candidates[1] = canonical;
    }
    char files_path[768];
    if (snprintf(files_path, sizeof(files_path), "%s/files",
                 identity->package_dir) >= (int)sizeof(files_path)) {
        return 0;
    }
    FILE *file = fopen(files_path, "r");
    if (file == NULL) {
        return 0;
    }
    char *line = NULL;
    size_t capacity = 0;
    int found = 0;
    while (getline(&line, &capacity, file) >= 0) {
        trim_line(line);
        const char *token = line;
        while (*token == '/') {
            token++;
        }
        for (int index = 0; index < 2 && candidates[index] != NULL; index++) {
            const char *relative = candidates[index];
            while (*relative == '/') {
                relative++;
            }
            if (strcmp(token, relative) == 0) {
                found = 1;
            }
        }
    }
    free(line);
    fclose(file);
    return found;
}

static int resolve_loaded_entry(host_identity_entry *entry)
{
    void *symbol = dlsym(RTLD_DEFAULT, entry->symbol);
    if (symbol == NULL) {
        return -1;
    }
    Dl_info info;
    memset(&info, 0, sizeof(info));
    if (!dladdr(symbol, &info) || info.dli_fname == NULL ||
        info.dli_fname[0] == '\0') {
        return -1;
    }
    char resolved[PATH_MAX];
    if (realpath(info.dli_fname, resolved) == NULL) {
        return -1;
    }
    snprintf(entry->object_path, sizeof(entry->object_path), "%.255s", resolved);
    entry->resolved = 1;
    if (sha256_file(resolved, NULL, entry->object_sha256,
                    sizeof(entry->object_sha256)) != 0) {
        entry->resolved = 0;
        return -1;
    }
    int soname_present = 0;
    char soname[128] = "";
    if (inspect_elf(resolved, &soname_present, soname, sizeof(soname),
                    entry->object_build_id, sizeof(entry->object_build_id)) != 0) {
        entry->resolved = 0;
        return -1;
    }
    return 0;
}

static int identity_fields_ok(const host_identity *identity)
{
    if (identity == NULL) {
        return 0;
    }
    if (!identity->package_present || identity->package_name[0] == '\0' ||
        identity->package_version[0] == '\0' ||
        strcmp(identity->package_arch, "x86_64") != 0 ||
        !identity->package_library_owned || !identity->package_header_owned) {
        return 0;
    }
    if (identity->preset_library_path[0] == '\0' ||
        identity->library_path[0] == '\0' || !identity->loaded_matches_preset ||
        !identity->loaded_identical ||
        identity->loaded_entries != HOST_IDENTITY_ENTRY_COUNT) {
        return 0;
    }
    if (identity->library_size == 0 || strlen(identity->library_sha256) != 64 ||
        identity->header_size == 0 || strlen(identity->header_sha256) != 64 ||
        identity->library_build_id[0] == '\0' ||
        !identity->elf_inspection_ok || identity->dt_soname_present ||
        identity->error[0] != '\0') {
        return 0;
    }
    for (int index = 0; index < HOST_IDENTITY_ENTRY_COUNT; index++) {
        const host_identity_entry *entry = &identity->entries[index];
        if (entry->symbol[0] == '\0' || strcmp(entry->symbol,
            loaded_symbols[index]) != 0 || !entry->resolved ||
            entry->object_path[0] == '\0' ||
            strcmp(entry->object_path, identity->library_path) != 0 ||
            strcmp(entry->object_sha256, identity->library_sha256) != 0 ||
            strcmp(entry->object_build_id, identity->library_build_id) != 0) {
            return 0;
        }
    }
    return 1;
}

int host_identity_consistent(const host_identity *identity)
{
    return identity != NULL && identity->complete &&
           identity_fields_ok(identity);
}

static int parse_package_desc(const char *path, char *name, size_t name_size,
                              char *version, size_t version_size, char *arch,
                              size_t arch_size)
{
    FILE *file = fopen(path, "r");
    if (file == NULL) {
        return -1;
    }
    char *line = NULL;
    size_t capacity = 0;
    enum {
        FIELD_NONE = 0,
        FIELD_NAME,
        FIELD_VERSION,
        FIELD_ARCH
    } field = FIELD_NONE;
    int found_name = 0;
    while (getline(&line, &capacity, file) >= 0) {
        trim_line(line);
        if (strcmp(line, "%NAME%") == 0) {
            field = FIELD_NAME;
            continue;
        }
        if (strcmp(line, "%VERSION%") == 0) {
            field = FIELD_VERSION;
            continue;
        }
        if (strcmp(line, "%ARCH%") == 0) {
            field = FIELD_ARCH;
            continue;
        }
        if (line[0] == '%') {
            field = FIELD_NONE;
            continue;
        }
        if (line[0] == '\0') {
            continue;
        }
        if (field == FIELD_NAME) {
            snprintf(name, name_size, "%s", line);
            found_name = 1;
        } else if (field == FIELD_VERSION) {
            snprintf(version, version_size, "%s", line);
        } else if (field == FIELD_ARCH) {
            snprintf(arch, arch_size, "%s", line);
        }
        field = FIELD_NONE;
    }
    free(line);
    fclose(file);
    return found_name ? 0 : -1;
}

static void find_package(host_identity *identity)
{
    snprintf(identity->package_name, sizeof(identity->package_name), "xserver-abi");
    DIR *directory = opendir(PACMAN_LOCAL_DIR);
    if (directory == NULL) {
        return;
    }
    time_t best_mtime = 0;
    struct dirent *entry;
    while ((entry = readdir(directory)) != NULL) {
        if (strncmp(entry->d_name, "xserver-abi-", 12) != 0) {
            continue;
        }
        char desc_path[512];
        if (snprintf(desc_path, sizeof(desc_path), "%s/%s/desc", PACMAN_LOCAL_DIR,
                     entry->d_name) >= (int)sizeof(desc_path)) {
            continue;
        }
        struct stat metadata;
        if (stat(desc_path, &metadata) != 0) {
            continue;
        }
        char name[64] = "";
        char version[64] = "";
        char arch[32] = "";
        if (parse_package_desc(desc_path, name, sizeof(name), version, sizeof(version),
                               arch, sizeof(arch)) != 0 ||
            strcmp(name, "xserver-abi") != 0) {
            continue;
        }
        if (!identity->package_present || metadata.st_mtime > best_mtime) {
            best_mtime = metadata.st_mtime;
            identity->package_present = 1;
            snprintf(identity->package_name, sizeof(identity->package_name), "%s", name);
            snprintf(identity->package_version, sizeof(identity->package_version), "%s",
                     version);
            snprintf(identity->package_arch, sizeof(identity->package_arch), "%s", arch);
            snprintf(identity->package_dir, sizeof(identity->package_dir), "%s/%s",
                     PACMAN_LOCAL_DIR, entry->d_name);
        }
    }
    closedir(directory);
}

void host_identity_collect(host_identity *identity)
{
    memset(identity, 0, sizeof(*identity));
    snprintf(identity->fixture_revision, sizeof(identity->fixture_revision), "%s",
             ORIGIN_HOST_FIXTURE_REVISION);
    snprintf(identity->preset_library_path, sizeof(identity->preset_library_path),
             "%s", LIBRARY_PATH);
    snprintf(identity->header_path, sizeof(identity->header_path), "%s", HEADER_PATH);
    find_package(identity);
    char preset_real[PATH_MAX];
    if (realpath(LIBRARY_PATH, preset_real) != NULL) {
        snprintf(identity->preset_library_path,
                 sizeof(identity->preset_library_path), "%.255s", preset_real);
    }
    if (sha256_file(identity->header_path, &identity->header_size,
                    identity->header_sha256, sizeof(identity->header_sha256)) != 0) {
        snprintf(identity->error, sizeof(identity->error),
                 "header read failed: %.180s", strerror(errno));
    }
    for (int index = 0; index < HOST_IDENTITY_ENTRY_COUNT; index++) {
        host_identity_entry *entry = &identity->entries[index];
        snprintf(entry->symbol, sizeof(entry->symbol), "%s", loaded_symbols[index]);
        if (resolve_loaded_entry(entry) == 0) {
            identity->loaded_entries++;
        }
    }
    if (identity->loaded_entries > 0) {
        const host_identity_entry *first = &identity->entries[0];
        for (int index = 0; index < HOST_IDENTITY_ENTRY_COUNT; index++) {
            if (identity->entries[index].resolved) {
                first = &identity->entries[index];
                break;
            }
        }
        snprintf(identity->library_path, sizeof(identity->library_path),
                 "%.255s", first->object_path);
        sha256_file(first->object_path, &identity->library_size,
                    identity->library_sha256, sizeof(identity->library_sha256));
        snprintf(identity->library_build_id, sizeof(identity->library_build_id),
                 "%s", first->object_build_id);
        identity->loaded_identical = 1;
        for (int index = 0; index < HOST_IDENTITY_ENTRY_COUNT; index++) {
            const host_identity_entry *entry = &identity->entries[index];
            if (!entry->resolved ||
                strcmp(entry->object_path, identity->library_path) != 0 ||
                strcmp(entry->object_sha256, identity->library_sha256) != 0 ||
                strcmp(entry->object_build_id, identity->library_build_id) != 0) {
                identity->loaded_identical = 0;
            }
        }
        identity->loaded_matches_preset =
            strcmp(identity->preset_library_path, identity->library_path) == 0;
        identity->elf_inspection_ok =
            inspect_elf(identity->library_path, &identity->dt_soname_present,
                        identity->dt_soname, sizeof(identity->dt_soname),
                        identity->library_build_id,
                        sizeof(identity->library_build_id)) == 0;
        identity->package_library_owned =
            package_owns_path(identity, identity->library_path);
        identity->package_header_owned =
            package_owns_path(identity, identity->header_path);
    }
    if (identity->error[0] == '\0') {
        if (!identity->package_present) {
            snprintf(identity->error, sizeof(identity->error),
                     "xserver-abi package not found");
        } else if (identity->loaded_entries != HOST_IDENTITY_ENTRY_COUNT) {
            snprintf(identity->error, sizeof(identity->error),
                     "resolved %d of %d loaded entry symbols",
                     identity->loaded_entries, HOST_IDENTITY_ENTRY_COUNT);
        } else if (!identity->loaded_identical) {
            snprintf(identity->error, sizeof(identity->error),
                     "loaded symbols do not resolve to one object");
        } else if (!identity->loaded_matches_preset) {
            snprintf(identity->error, sizeof(identity->error),
                     "loaded object %.80s differs from preset %.80s",
                     identity->library_path, identity->preset_library_path);
        } else if (!identity->package_library_owned) {
            snprintf(identity->error, sizeof(identity->error),
                     "loaded object %.180s is not owned by the package",
                     identity->library_path);
        } else if (!identity->package_header_owned) {
            snprintf(identity->error, sizeof(identity->error),
                     "header %.180s is not owned by the package",
                     identity->header_path);
        } else if (!identity->elf_inspection_ok) {
            snprintf(identity->error, sizeof(identity->error),
                     "ELF inspection failed");
        } else if (identity->dt_soname_present) {
            snprintf(identity->error, sizeof(identity->error),
                     "unexpected DT_SONAME %.100s", identity->dt_soname);
        }
    }
    identity->complete = identity_fields_ok(identity);
}

void host_identity_json(const host_identity *identity, char *buffer, size_t capacity)
{
    int written = snprintf(
        buffer, capacity,
        "{\"kind\":\"deployment_identity\",\"fixture_revision\":\"%s\","
        "\"package_present\":%s,\"package_name\":\"%s\",\"package_version\":\"%s\","
        "\"package_arch\":\"%s\",\"package_dir\":\"%s\","
        "\"package_library_owned\":%s,\"package_header_owned\":%s,"
        "\"preset_library_path\":\"%s\",\"library_path\":\"%s\","
        "\"library_size\":%llu,\"library_sha256\":\"%s\","
        "\"library_build_id\":\"%s\",\"loaded_entries\":%d,"
        "\"loaded_identical\":%s,\"loaded_matches_preset\":%s,"
        "\"dt_soname_present\":%s,\"dt_soname\":\"%s\","
        "\"header_path\":\"%s\",\"header_size\":%llu,\"header_sha256\":\"%s\","
        "\"elf_inspection_ok\":%s,\"complete\":%s,\"error\":\"%s\","
        "\"entries\":[",
        identity->fixture_revision, identity->package_present ? "true" : "false",
        identity->package_name, identity->package_version, identity->package_arch,
        identity->package_dir, identity->package_library_owned ? "true" : "false",
        identity->package_header_owned ? "true" : "false",
        identity->preset_library_path, identity->library_path,
        (unsigned long long)identity->library_size, identity->library_sha256,
        identity->library_build_id, identity->loaded_entries,
        identity->loaded_identical ? "true" : "false",
        identity->loaded_matches_preset ? "true" : "false",
        identity->dt_soname_present ? "true" : "false", identity->dt_soname,
        identity->header_path, (unsigned long long)identity->header_size,
        identity->header_sha256, identity->elf_inspection_ok ? "true" : "false",
        identity->complete ? "true" : "false", identity->error);
    if (written < 0 || (size_t)written >= capacity) {
        return;
    }
    size_t used = (size_t)written;
    for (int index = 0; index < HOST_IDENTITY_ENTRY_COUNT; index++) {
        const host_identity_entry *entry = &identity->entries[index];
        written = snprintf(
            buffer + used, capacity - used,
            "%s{\"symbol\":\"%s\",\"resolved\":%s,\"matches_preset_path\":%s,"
            "\"object_path\":\"%s\",\"object_sha256\":\"%s\","
            "\"object_build_id\":\"%s\"}",
            index == 0 ? "" : ",", entry->symbol,
            entry->resolved ? "true" : "false",
            strcmp(entry->object_path, identity->preset_library_path) == 0
                ? "true"
                : "false",
            entry->object_path, entry->object_sha256, entry->object_build_id);
        if (written < 0 || (size_t)written >= capacity - used) {
            return;
        }
        used += (size_t)written;
    }
    snprintf(buffer + used, capacity - used, "]}");
}
