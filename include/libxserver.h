/*
 * libxserver v0 host ABI (C-26, C-27).
 *
 * The compositor owns the display, seat authority, and listening socket.  It
 * adopts connected local X11 clients into one instance and drives the event
 * loop from a single owner thread: poll the borrowed descriptor, call
 * xsv_dispatch with a work budget, then drain xsv_next_event.  No call blocks
 * on peer I/O, presentation, or callbacks.
 *
 * Every call returns xsv_status.  Records that start with `size` and
 * `abi_version` carry the caller's byte capacity and the value reported by
 * xsv_abi_version; on success only the fields of the selected event are
 * written.
 */
#ifndef LIBXSERVER_H
#define LIBXSERVER_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define XSV_ABI_VERSION 1u

/*
 * xsv_config record versions (C-26, C-32).  Version 1 is the v0 record and
 * selects core-only.  Version 2 appends enabled_extensions and requires the
 * full record; xsv_abi_version still reports XSV_ABI_VERSION.
 */
#define XSV_CONFIG_VERSION 1u
#define XSV_CONFIG_VERSION_EXTENSIONS 2u

/* xsv_config version 2 enabled_extensions bits (C-32, C-84). */
#define XSV_EXTENSION_XC_MISC (1u << 0)
#define XSV_EXTENSION_SHAPE (1u << 1)
#define XSV_EXTENSION_RENDER (1u << 2)
/* XFIXES and DAMAGE are selected as a pair (C-84). */
#define XSV_EXTENSION_XFIXES_DAMAGE (1u << 3)
/*
 * Present 1.0 software copies plus Generic Event Extension (C-100).  It
 * requires XSV_EXTENSION_XFIXES_DAMAGE to be selected too; this bit does not
 * select the dependency implicitly.
 */
#define XSV_EXTENSION_PRESENT (1u << 4)
/* XKEYBOARD 1.0 read subset, independent of the other bits (C-85). */
#define XSV_EXTENSION_XKB (1u << 5)
/* RANDR 1.6 static read subset, independent of the other bits (C-114). */
#define XSV_EXTENSION_RANDR (1u << 6)
/* MIT-SHM 1.2 SysV subset, independent of the other bits (C-128). */
#define XSV_EXTENSION_SHM (1u << 7)
/*
 * XInput 2.0 for the nested seat, independent of the other bits (C-174).  It
 * shares the Generic Event Extension with Present but selects no Present
 * feature.
 */
#define XSV_EXTENSION_XI2 (1u << 8)
/*
 * XTEST 2.1 input tooling for the nested seat, independent of the other
 * (C-181).  Selecting it together with XSV_EXTENSION_XKB also admits the
 * fixed-group XKB lock request the tooling needs (C-186).
 */
#define XSV_EXTENSION_XTEST (1u << 9)

typedef struct xsv_instance xsv_instance;

/* Status values.  OK is zero; every other result is a distinct failure. */
typedef enum xsv_status {
    XSV_OK = 0,
    /* No queued event or work available right now. */
    XSV_AGAIN = 1,
    /* A configured bound prevented the call; nothing was consumed. */
    XSV_LIMIT = 2,
    /* A record prefix, tag, or state precondition was invalid. */
    XSV_INVALID = 3,
    /* The record cannot be accepted in the current state. */
    XSV_BUSY = 4,
    /* First valid return of a delivered lease after retirement. */
    XSV_STALE = 5,
    /* Unknown or already-returned lease token. */
    XSV_NOT_FOUND = 6,
    /* The instance failed and was torn down with leases preserved. */
    XSV_FATAL = 7
} xsv_status;

/* xsv_event.tag values. */
enum {
    XSV_EVENT_HIDE = 1,
    XSV_EVENT_DESTROY = 2,
    XSV_EVENT_UPSERT = 3,
    XSV_EVENT_FRAME = 4
};

/* xsv_frame_done outcomes. */
enum {
    XSV_PRESENTED = 1,
    XSV_DROPPED = 2
};

/* xsv_event_frame.format. */
enum {
    XSV_FORMAT_BGRX8888 = 1
};

/* xsv_input.kind values. */
enum {
    XSV_INPUT_MOTION = 1,
    XSV_INPUT_BUTTON_PRESS = 2,
    XSV_INPUT_BUTTON_RELEASE = 3,
    XSV_INPUT_KEY_PRESS = 4,
    XSV_INPUT_KEY_RELEASE = 5,
    XSV_INPUT_ACTIVATE = 6,
    XSV_INPUT_DEACTIVATE = 7
};

typedef struct xsv_config {
    uint32_t size;              /* capacity of this record, in bytes */
    uint32_t abi_version;       /* XSV_ABI_VERSION */
    uint32_t root_width;
    uint32_t root_height;
    uint32_t max_clients;       /* adopted clients, at least 1 */
    uint32_t max_request_units; /* four-byte request cap, at least 4096 */
    uint32_t max_pixmap_bytes;  /* window and pixmap pixel storage */
    uint32_t max_surfaces;      /* root-child surface identities */
    uint32_t frame_credit;      /* undelivered frames per surface */
    uint32_t max_leases;        /* delivered frame leases, stale ones included */
    uint32_t max_queued_input;  /* seat FIFO records */
    uint32_t max_output_bytes;  /* per-client queued wire output */
    const uint8_t *cookie;      /* MIT-MAGIC-COOKIE-1 data, copied */
    uint32_t cookie_len;
    uint32_t reserved;          /* must be zero */
    /*
     * Version 2 only (C-32): selected standard extension bits.  A version 1
     * caller ends the record at `reserved` and sets size =
     * XSV_CONFIG_V1_BYTES; trailing bytes it passes are ignored.  Version 2
     * sets abi_version = XSV_CONFIG_VERSION_EXTENSIONS and size through this
     * field.
     */
    uint32_t enabled_extensions;
} xsv_config;

#define XSV_CONFIG_V1_BYTES (offsetof(xsv_config, reserved) + sizeof(uint32_t))
#define XSV_CONFIG_V2_BYTES \
    (offsetof(xsv_config, enabled_extensions) + sizeof(uint32_t))

typedef struct xsv_rect {
    int32_t x;
    int32_t y;
    uint32_t width;
    uint32_t height;
} xsv_rect;

/*
 * Header shared by every host event.  HIDE and DESTROY need only these bytes;
 * UPSERT and FRAME need the payload through the last active field.
 */
typedef struct xsv_event_header {
    uint32_t size;        /* caller capacity; preserved on success */
    uint32_t abi_version; /* XSV_ABI_VERSION; preserved on success */
    uint32_t tag;         /* XSV_EVENT_* */
    uint32_t reserved;    /* written zero */
    uint64_t surface;     /* opaque surface identity */
} xsv_event_header;

typedef struct xsv_event_upsert {
    int32_t x;                     /* root-space geometry */
    int32_t y;
    uint32_t width;
    uint32_t height;
    uint32_t stacking;             /* 0 is bottom of the sibling order */
    uint32_t is_override_redirect; /* presentation hint only */
    uint64_t transient_surface;    /* 0 when none */
} xsv_event_upsert;

/*
 * One immutable CPU frame.  Memory order is B, G, R, X per pixel.  The host
 * reads but never writes or frees `pixels`; it returns the token through
 * xsv_frame_done after every reader has finished.
 */
typedef struct xsv_event_frame {
    uint64_t token;
    const uint8_t *pixels;
    uint32_t length;      /* bytes readable through `pixels` */
    uint32_t width;       /* surface size in pixels */
    uint32_t height;
    uint32_t stride;      /* bytes per row, width * 4 */
    uint32_t format;      /* XSV_FORMAT_BGRX8888 */
    uint32_t damage_count; /* at most 4 surface-local rectangles */
    xsv_rect damage[4];
} xsv_event_frame;

typedef struct xsv_event {
    xsv_event_header header;
    union {
        xsv_event_upsert upsert;
        xsv_event_frame frame;
        uint64_t reserved[13];
    } data;
} xsv_event;

/* Minimum bytes a successful xsv_next_event writes for each tag. */
#define XSV_EVENT_HIDE_BYTES (sizeof(xsv_event_header))
#define XSV_EVENT_DESTROY_BYTES (sizeof(xsv_event_header))
#define XSV_EVENT_UPSERT_BYTES (offsetof(xsv_event, data) + sizeof(xsv_event_upsert))
#define XSV_EVENT_FRAME_BYTES (offsetof(xsv_event, data) + sizeof(xsv_event_frame))

typedef struct xsv_input {
    uint32_t size;        /* whole 40-byte record for this version */
    uint32_t abi_version; /* XSV_ABI_VERSION */
    uint32_t kind;        /* XSV_INPUT_* */
    uint32_t flags;       /* must be zero */
    int32_t x;            /* root-space pointer position */
    int32_t y;
    uint32_t keycode;     /* X keycode for key transitions */
    uint32_t button;      /* X button number for button transitions */
    uint64_t time;        /* host timestamp, milliseconds */
} xsv_input;

/* Instance lifecycle (C-14, C-19, C-26). */
uint32_t xsv_abi_version(void);
xsv_status xsv_create(const xsv_config *config, xsv_instance **out_instance);
xsv_status xsv_stop(xsv_instance *instance);
xsv_status xsv_destroy(xsv_instance *instance);

/* Client adoption and the borrowed level-triggered loop descriptor. */
xsv_status xsv_adopt_client(xsv_instance *instance, int fd);
int xsv_poll_fd(const xsv_instance *instance);
xsv_status xsv_dispatch(xsv_instance *instance, uint32_t budget);
xsv_status xsv_next_event(xsv_instance *instance, xsv_event *event);

/* Seat input and frame completion (C-20-C-23, C-17, C-18). */
xsv_status xsv_inject_input(xsv_instance *instance, const xsv_input *input);
xsv_status xsv_frame_done(xsv_instance *instance, uint64_t token, uint32_t outcome);

#ifdef __cplusplus
}
#endif

#endif /* LIBXSERVER_H */
