/*
 * Host-side modern-input helpers: ABI symbol resolution, keymap conversion
 * from the real host XKB keymap, and input record construction.
 */
#ifndef XSV_HOST_INPUT_H
#define XSV_HOST_INPUT_H

#include "host-input-quantize.h"
#include "libxserver.h"

#include <dlfcn.h>
#include <stdbool.h>
#include <stdint.h>
#include <string.h>
#include <xkbcommon/xkbcommon.h>

typedef xsv_status (*host_input_submit_fn)(xsv_instance *,
                                           const xsv_host_input_v2 *, uint64_t *);
typedef xsv_status (*host_input_set_keymap_fn)(xsv_instance *,
                                               const xsv_host_input_keymap_v2 *);

struct host_input_api {
    host_input_submit_fn submit;
    host_input_set_keymap_fn set_keymap;
    bool available;
};

static inline bool host_input_resolve(struct host_input_api *api) {
    memset(api, 0, sizeof(*api));
    dlerror();
    void *submit = dlsym(RTLD_DEFAULT, "xsv_submit_host_input_v2");
    void *set_keymap = dlsym(RTLD_DEFAULT, "xsv_set_host_keymap_v2");
    if (submit == NULL || set_keymap == NULL) {
        return false;
    }
    memcpy(&api->submit, &submit, sizeof(api->submit));
    memcpy(&api->set_keymap, &set_keymap, sizeof(api->set_keymap));
    api->available = true;
    return true;
}

static inline uint32_t host_input_modifier_bit(xkb_keysym_t sym) {
    switch (sym) {
    case XKB_KEY_Shift_L:
    case XKB_KEY_Shift_R:
        return UINT32_C(1) << 0;
    case XKB_KEY_Caps_Lock:
        return UINT32_C(1) << 1;
    case XKB_KEY_Control_L:
    case XKB_KEY_Control_R:
        return UINT32_C(1) << 2;
    case XKB_KEY_Alt_L:
    case XKB_KEY_Alt_R:
    case XKB_KEY_Meta_L:
    case XKB_KEY_Meta_R:
        return UINT32_C(1) << 3;
    case XKB_KEY_Super_L:
    case XKB_KEY_Super_R:
        return UINT32_C(1) << 6;
    case XKB_KEY_ISO_Level3_Shift:
    case XKB_KEY_Mode_switch:
        return UINT32_C(1) << 7;
    default:
        return 0;
    }
}

static inline uint32_t host_input_key_type(const xkb_keysym_t *syms,
                                           int count) {
    if (count <= 1) {
        return 0; /* ONE_LEVEL */
    }
    if (syms[0] >= 0xff80 && syms[0] <= 0xffbd) {
        return 3; /* KEYPAD */
    }
    xkb_keysym_t lower = xkb_keysym_to_lower(syms[0]);
    xkb_keysym_t upper = xkb_keysym_to_upper(syms[0]);
    if (syms[0] != syms[1] &&
        ((syms[0] == lower && syms[1] == upper) ||
         (syms[1] == lower && syms[0] == upper))) {
        return 2; /* ALPHABETIC */
    }
    return 1; /* TWO_LEVEL */
}

static inline bool host_input_group_name_ok(const char *name) {
    size_t length = name != NULL ? strlen(name) : 0;
    if (length == 0 || length > 31) {
        return false;
    }
    for (size_t index = 0; index < length; index++) {
        unsigned char ch = (unsigned char)name[index];
        if (ch < 0x20 || ch > 0x7e) {
            return false;
        }
    }
    return true;
}

/* Convert the host's committed xkb_keymap into the ABI v2 fixed-size table.
 * The ABI subset is at most four groups, printable ASCII names, two levels per
 * key and one symbol per level; anything else fails without advancing the
 * host revision rather than committing a lossy projection. */
static inline bool host_input_keymap_from_xkb(struct xkb_keymap *xkb,
                                              uint64_t revision,
                                              xsv_host_input_keymap_v2 *keymap) {
    if (xkb == NULL || keymap == NULL || revision == 0) {
        return false;
    }
    xkb_layout_index_t groups = xkb_keymap_num_layouts(xkb);
    if (groups == 0 || groups > 4) {
        return false;
    }
    memset(keymap, 0, sizeof(*keymap));
    keymap->size = (uint32_t)sizeof(*keymap);
    keymap->abi_version = 2;
    keymap->num_groups = (uint32_t)groups;
    keymap->revision = revision;
    for (xkb_layout_index_t group = 0; group < groups; group++) {
        const char *name = xkb_keymap_layout_get_name(xkb, group);
        if (!host_input_group_name_ok(name)) {
            return false;
        }
        memcpy(keymap->group_names[group], name, strlen(name));
    }
    for (uint32_t keycode = 8; keycode <= 255; keycode++) {
        xsv_host_input_key_v2 *key = &keymap->keys[keycode - 8];
        for (xkb_layout_index_t group = 0; group < groups; group++) {
            xkb_layout_index_t key_groups =
                xkb_keymap_num_layouts_for_key(xkb, keycode);
            if (group >= key_groups) {
                continue;
            }
            xkb_level_index_t levels =
                xkb_keymap_num_levels_for_key(xkb, keycode, group);
            if (levels > 2) {
                return false;
            }
            xkb_keysym_t syms[2] = {0, 0};
            int count = 0;
            for (xkb_level_index_t level = 0; level < levels; level++) {
                const xkb_keysym_t *found = NULL;
                int got = xkb_keymap_key_get_syms_by_level(
                    xkb, keycode, group, level, &found);
                if (got > 1) {
                    return false;
                }
                if (got == 1 && found != NULL) {
                    syms[level] = found[0];
                    count = (int)level + 1;
                }
            }
            if (count == 0) {
                continue;
            }
            xsv_host_input_key_group_v2 *out = &key->groups[group];
            out->type = host_input_key_type(syms, count);
            out->symbols[0] = syms[0];
            out->symbols[1] = out->type == 0 ? 0 : syms[1];
            uint32_t mods = host_input_modifier_bit(syms[0]);
            if (mods == 0 && count > 1) {
                mods = host_input_modifier_bit(syms[1]);
            }
            key->real_mods |= (uint8_t)mods;
        }
    }
    return true;
}

/* Deterministic two-group fixture used before the host keyboard appears and
 * by the host-input unit tests.  Group 0 is a/A with Shift at key 50; group 1
 * maps key 38 to a single-level q. */
static inline void host_input_build_fixture_keymap(xsv_host_input_keymap_v2 *keymap,
                                                   uint64_t revision) {
    memset(keymap, 0, sizeof(*keymap));
    keymap->size = (uint32_t)sizeof(*keymap);
    keymap->abi_version = 2;
    keymap->num_groups = 2;
    keymap->reserved = 0;
    keymap->revision = revision;
    memcpy(keymap->group_names[0], "English (US)", 12);
    memcpy(keymap->group_names[1], "Second", 6);

    xsv_host_input_key_v2 *key = &keymap->keys[38 - 8];
    key->groups[0].type = 2; /* ALPHABETIC */
    key->groups[0].symbols[0] = 0x61; /* a */
    key->groups[0].symbols[1] = 0x41; /* A */
    key->groups[1].type = 0; /* ONE_LEVEL */
    key->groups[1].symbols[0] = 0x71; /* q */

    xsv_host_input_key_v2 *shift = &keymap->keys[50 - 8];
    shift->real_mods = 1; /* Shift */
    shift->groups[0].type = 0;
    shift->groups[0].symbols[0] = 0xFFE1; /* Shift_L */
    shift->groups[1].type = 0;
    shift->groups[1].symbols[0] = 0xFFE1;
}

static inline void host_input_fill(xsv_host_input_v2 *input, uint32_t kind,
                                   uint32_t device_id, uint64_t time_ms,
                                   int32_t root_x, int32_t root_y,
                                   uint32_t detail, int64_t delta) {
    memset(input, 0, sizeof(*input));
    input->size = (uint32_t)sizeof(*input);
    input->abi_version = 2;
    input->kind = kind;
    input->device_id = device_id;
    input->time_ms = time_ms;
    input->root_x = root_x;
    input->root_y = root_y;
    input->detail = detail;
    input->reserved = 0;
    input->delta = delta;
}

_Static_assert(sizeof(xsv_host_input_v2) == 48, "host input size");
_Static_assert(sizeof(xsv_host_input_keymap_v2) == 20984, "host keymap size");

#endif /* XSV_HOST_INPUT_H */
