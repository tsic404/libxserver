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

/* xsv_event_frame.format.  ABI major 1 has exactly one CPU frame format; the
 * fourth byte is padding. */
enum {
    XSV_FORMAT_BGRX8888 = 1
};

/*
 * ABI major 2 software frame formats (C-X04-FRAME).  The host decodes alpha
 * only from FRAME.format.  Memory order is B, G, R, then X or A per pixel,
 * independent of the host byte order.
 */
enum {
    XSV_FORMAT_V2_BGRX8888 = 1,
    XSV_FORMAT_V2_ARGB8888 = 2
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

/*
 * ABI major 2 (profile admission).  `xsv_abi_version()` keeps returning
 * 1; `xsv_abi_version_v2()` reports 2.  An ABI major 2 instance has its own
 * event stream, its own adopt call and its own window decisions; mixing the
 * v1 and v2 calls on one instance returns XSV_V2_INVALID and consumes
 * nothing.
 */
#define XSV_ABI_VERSION_V2 2u

typedef enum xsv_status_v2 {
    XSV_V2_OK = 0,
    XSV_V2_AGAIN = 1,
    XSV_V2_LIMIT = 2,
    XSV_V2_INVALID = 3,
    XSV_V2_STALE = 4,
    XSV_V2_NOT_FOUND = 5
} xsv_status_v2;

/* xsv_adopt_client_v2 role values. */
enum {
    XSV_CLIENT_APPLICATION = 1,
    XSV_CLIENT_XWM = 2
};

/* xsv_event_v2 tags. */
enum {
    XSV_EVENT_V2_WINDOW_REQUEST = 1,
    XSV_EVENT_V2_WINDOW_CLOSE_REQUEST = 2,
    XSV_EVENT_V2_DISPLAY_CONFIG_REQUEST = 3,
    XSV_EVENT_V2_TOPOLOGY_CHANGED = 4,
    XSV_EVENT_V2_SURFACE_UPSERT = 5,
    XSV_EVENT_V2_SURFACE_HIDE = 6,
    XSV_EVENT_V2_SURFACE_DESTROY = 7,
    XSV_EVENT_V2_BUFFER = 8,
    /* Software frame of one top-level surface subtree. */
    XSV_EVENT_V2_FRAME = 9
};

/* xsv_window_request_v2.request_kind values. */
enum {
    XSV_REQUEST_MAP = 1,
    XSV_REQUEST_CONFIGURE = 2,
    XSV_REQUEST_EWMH_STATE = 3,
    XSV_REQUEST_ACTIVATE = 4
};

/* xsv_window_result_v2.decision values. */
enum {
    XSV_DECISION_REJECT = 0,
    XSV_DECISION_ACCEPT = 1
};

/* Window state bits shared by request, decision and committed state. */
#define XSV_STATE_FULLSCREEN (1u << 0)
#define XSV_STATE_MAXIMIZED_VERT (1u << 1)
#define XSV_STATE_MAXIMIZED_HORZ (1u << 2)
#define XSV_STATE_HIDDEN (1u << 3)
#define XSV_STATE_DEMANDS_ATTENTION (1u << 4)

/* xsv_surface_upsert_v2.flags: override-redirect presentation hint. */
#define XSV_SURFACE_OVERRIDE_REDIRECT (1u << 0)

typedef struct xsv_format_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint32_t fourcc;      /* DRM FourCC, host native byte order */
    uint32_t plane_count; /* 1-4 */
    uint64_t modifier;
    uint32_t color_model;
    uint32_t color_range;
    uint32_t sync_modes;
    uint32_t reserved;    /* must be zero */
} xsv_format_v2;

/*
 * ABI major 2 creation record.  `size` is sizeof(xsv_config_v2); the first
 * 112 bytes (`through formats`) are the legacy prefix, so a flag-zero caller
 * may pass size >= 112 and have any trailing bytes ignored.  `cookie` and
 * `formats` are borrowed only for the call and deep-copied on success.  A
 * zero `root_width_mm`/`root_height_mm` means floor(pixels / 4); a zero
 * `max_request_units`, `max_output_bytes` or `max_queued_input` selects the
 * documented default.  Configuration, flag, name, profile or handler
 * admission failures return XSV_V2_INVALID without an instance.  When the
 * host selects X-Resource, insufficient Atom-table capacity for the required
 * type Atoms returns XSV_V2_LIMIT without an instance or partial Atom table.
 */
typedef struct xsv_config_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint32_t flags;       /* xsv_create_v2: bit 0 selects the extension-discovery tail; pairing: 0 */
    uint32_t root_width;  /* 1..=65535 pixels */
    uint32_t root_height;
    uint32_t root_width_mm;  /* 0..=65535 millimetres, 0 means pixels/4 */
    uint32_t root_height_mm;
    uint32_t max_clients;       /* 1..=65535, applications plus XWM */
    uint32_t max_windows;
    uint32_t max_pixmaps;
    uint32_t max_bytes;
    uint32_t max_pending_events;
    uint32_t max_fds;
    uint32_t max_xwm_resources;
    uint32_t max_request_units; /* 0 or 4096..=65535 */
    uint32_t max_output_bytes;  /* 0 or 1..=67108864 */
    uint32_t max_queued_input;  /* 0 or 1..=65536 */
    uint32_t cookie_len;        /* 1..=4096 */
    uint32_t format_count;
    uint32_t reserved;          /* must be zero */
    uint64_t enabled_profiles;  /* Profile admission bits */
    uint64_t max_buffer_bytes;
    const uint8_t *cookie;
    const xsv_format_v2 *formats;
    uint32_t xresource_name_len;   /* flag bit 0: must be 10; ignored when flags is 0 */
    const uint8_t *xresource_name; /* flag bit 0: exact "X-Resource", no NUL; ignored when flags is 0 */
} xsv_config_v2;

typedef struct xsv_window_request_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint32_t request_kind;
    uint32_t requested_state;
    uint32_t state_mask;
    uint32_t reserved;
    uint64_t instance_generation;
    uint64_t request_id;
    uint64_t window_generation;
    uint64_t expected_state_version;
    uint32_t xid;
    int32_t x;
    int32_t y;
    uint32_t width;
    uint32_t height;
} xsv_window_request_v2;

typedef struct xsv_window_close_request_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint32_t protocol;    /* 1: _NET_CLOSE_WINDOW */
    uint32_t reserved;
    uint64_t instance_generation;
    uint64_t request_id;
    uint64_t window_generation;
    uint32_t xid;
    uint32_t reserved2;
    uint64_t monotonic_ns;
} xsv_window_close_request_v2;

typedef struct xsv_surface_upsert_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint32_t flags;
    int32_t x;
    int32_t y;
    uint32_t width;
    uint32_t height;
    uint32_t stacking;
    uint32_t xid;
    uint32_t reserved;
    uint64_t window_generation;
    uint64_t transient_instance_generation;
    uint32_t transient_xid;
    uint32_t transient_reserved;
    uint64_t transient_window_generation;
} xsv_surface_upsert_v2;

/* One surface-local damage rectangle (C-X04-FRAME). */
typedef struct xsv_damage_rect_v2 {
    uint32_t x;
    uint32_t y;
    uint32_t width;
    uint32_t height;
} xsv_damage_rect_v2;

/*
 * Inline payload of an `XSV_EVENT_V2_FRAME` event.  The field order, types and
 * units are fixed by C-X04-FRAME.  `pixels` and `damage` point outside the
 * record: `pixels` stays valid until the token is returned, `damage` only
 * until the next ABI call on the same instance, so copy it before then if it
 * is needed later.
 */
typedef struct xsv_frame_descriptor_v2 {
    uint32_t size;        /* sizeof(xsv_frame_descriptor_v2) */
    uint32_t abi_version; /* 2 */
    uint32_t format;      /* XSV_FORMAT_V2_* */
    uint32_t width;       /* surface pixels */
    uint32_t height;
    uint32_t stride_bytes; /* width * 4 */
    uint32_t damage_count;
    uint32_t reserved;    /* written zero */
    uint64_t byte_len;    /* readable bytes through `pixels` */
    uint64_t token;       /* nonzero, unique among the instance's v2 leases */
    const uint8_t *pixels;
    const xsv_damage_rect_v2 *damage;
} xsv_frame_descriptor_v2;

/*
 * Inline payload of an `XSV_EVENT_V2_BUFFER` event.  Only a GPU profile can
 * produce it; software frames never carry descriptors.
 */
typedef struct xsv_buffer_descriptor_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint32_t fourcc;
    uint32_t width;
    uint32_t height;
    uint32_t plane_count;
    uint32_t flags;
    uint32_t fd_count;
    uint64_t modifier;
    uint64_t buffer_id;
    uint64_t buffer_generation;
    uint64_t acquire_sync_value;
    uint32_t plane_fd_index[4];
    uint32_t offset_bytes[4];
    uint32_t stride_bytes[4];
    uint32_t acquire_sync_fd_index;
    uint32_t reserved;
    /* C-X03-ABI appended fields, in declaration order. */
    uint32_t damage_count;
    uint32_t color_model;
    uint32_t color_range;
    uint32_t sync_mode;
    uint64_t token;
    uint64_t render_device_id;
    uint64_t device_generation;
    uint64_t present_id;
    uint32_t present_serial;
    uint32_t reserved2;
    const xsv_damage_rect_v2 *damage;
} xsv_buffer_descriptor_v2;

/*
 * Logical display records (C-X06-ABI / C-X06-OUTPUT).  `xsv_output_v2`
 * is the shared output record; `xsv_topology_v2` is the host submission and
 * the tag 4 `TOPOLOGY_CHANGED` payload; `xsv_display_config_request_v2` is
 * the tag 3 payload (the existing prefix plus the candidate root fields).
 */
typedef struct xsv_output_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint32_t output_id;
    uint32_t flags; /* XSV_OUTPUT_* bits */
    uint64_t generation;
    int32_t x; /* host layout pixels, may be negative */
    int32_t y;
    uint32_t width;  /* logical pixels */
    uint32_t height;
    uint32_t pixel_width;  /* native pixels */
    uint32_t pixel_height;
    uint32_t refresh_millihz;
    uint32_t scale_num;
    uint32_t scale_den;
    uint32_t rotation;  /* clockwise degrees: 0, 90, 180 or 270 */
    uint32_t reserved;
} xsv_output_v2;

enum {
    XSV_OUTPUT_CONNECTED = 0x01,
    XSV_OUTPUT_ACTIVE = 0x02,
    XSV_OUTPUT_PRIMARY = 0x04
};

typedef struct xsv_topology_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint32_t output_count;
    uint32_t reserved; /* must be zero */
    uint64_t topology_generation;
    uint32_t root_width;
    uint32_t root_height;
    uint32_t root_width_mm;
    uint32_t root_height_mm;
    const xsv_output_v2 *outputs;
} xsv_topology_v2;

typedef struct xsv_display_config_request_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint32_t request_kind; /* XSV_DISPLAY_CONFIG_* */
    uint32_t output_count;
    uint64_t request_id;
    uint64_t expected_topology_generation;
    uint64_t deadline_monotonic_ns;
    const xsv_output_v2 *outputs;
    uint32_t root_width;
    uint32_t root_height;
    uint32_t root_width_mm;
    uint32_t root_height_mm;
} xsv_display_config_request_v2;

enum {
    XSV_DISPLAY_CONFIG_SET_CRTC = 1,
    XSV_DISPLAY_CONFIG_SET_SCREEN_SIZE = 2,
    XSV_DISPLAY_CONFIG_SET_OUTPUT_PRIMARY = 3
};

typedef struct xsv_display_config_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint32_t decision;    /* XSV_DECISION_REJECT / XSV_DECISION_ACCEPT */
    uint32_t output_count;
    uint64_t request_id;
    uint64_t expected_topology_generation;
    uint64_t new_topology_generation;
    const xsv_output_v2 *outputs;
} xsv_display_config_v2;

typedef union xsv_event_payload_v2 {
    xsv_window_request_v2 window_request;
    xsv_window_close_request_v2 window_close_request;
    xsv_surface_upsert_v2 surface_upsert;
    xsv_frame_descriptor_v2 frame;
    xsv_buffer_descriptor_v2 buffer;
    xsv_display_config_request_v2 display_config_request;
    xsv_topology_v2 topology;
    uint64_t reserved[23];
} xsv_event_payload_v2;

typedef struct xsv_event_v2 {
    uint32_t size;        /* caller capacity; preserved on success */
    uint32_t abi_version; /* 2 */
    uint32_t tag;         /* XSV_EVENT_V2_* */
    uint32_t flags;
    uint64_t instance_generation;
    uint64_t sequence;
    uint64_t request_id;
    uint64_t object_id;
    uint64_t object_generation;
    uint64_t frame_sequence;
    uint32_t xid;
    uint32_t status;
    uint32_t payload_size;
    uint32_t fd_count;    /* 0-5 */
    uint64_t monotonic_ns;
    int32_t fds[5];
    uint32_t reserved;
    xsv_event_payload_v2 payload;
} xsv_event_v2;

/* Opaque connection reference issued by xsv_adopt_application_ref_v2; valid
 * only for the issuing instance and generation (C-V2-CLIENT-REF). */
typedef struct xsv_client_ref_v2 {
    uint32_t size;        /* >= sizeof(xsv_client_ref_v2) */
    uint32_t abi_version; /* 2 */
    uint64_t instance_generation;
    uint64_t connection_ref; /* nonzero opaque reference */
} xsv_client_ref_v2;

/* Connection attribution for one delivered v2 event, fixed when the event was
 * determined (C-V2-EVENT-ORIGIN). */
typedef struct xsv_event_origin_v2 {
    uint32_t size;        /* >= sizeof(xsv_event_origin_v2) */
    uint32_t abi_version; /* 2 */
    uint64_t window_generation;
    uint64_t window_owner_ref;
    uint64_t request_client_ref;
} xsv_event_origin_v2;

typedef struct xsv_window_result_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint32_t decision;    /* XSV_DECISION_* */
    uint32_t state_mask;
    uint64_t instance_generation;
    uint64_t request_id;
    uint64_t window_generation;
    uint32_t xid;
    int32_t x;
    int32_t y;
    uint32_t width;
    uint32_t height;
    uint32_t state;
    uint32_t focus;
    uint32_t reserved;
} xsv_window_result_v2;

/* ABI major 2 entry points. */
uint32_t xsv_abi_version_v2(void);
/* The only creation entry that accepts flags bit 0 (X-Resource selection):
 * validation failures return XSV_V2_INVALID; insufficient Atom capacity for
 * the selected type Atoms returns XSV_V2_LIMIT, with no instance delivered. */
xsv_status_v2 xsv_create_v2(const xsv_config_v2 *config, xsv_instance **out_instance);
/* X03 GPU profile creation (C-X03-ADMIT).  `gpu->render_node_fd` is borrowed
 * for the call and never consumed; the instance validates the authorized
 * render node and keeps its own CLOEXEC duplicate. */
typedef struct xsv_gpu_config_v2 {
    uint32_t size;             /* >= sizeof(xsv_gpu_config_v2) */
    uint32_t abi_version;      /* 2 */
    int32_t render_node_fd;    /* authorized DRM render-node descriptor */
    uint32_t reserved;         /* must be zero */
    uint64_t device_generation; /* nonzero host authorization generation */
} xsv_gpu_config_v2;

xsv_status_v2 xsv_create_gpu_v2(
    const xsv_config_v2 *config,
    const xsv_gpu_config_v2 *gpu,
    xsv_instance **out_instance);
xsv_status_v2 xsv_adopt_client_v2(xsv_instance *instance, int fd, uint32_t role);
xsv_status_v2 xsv_adopt_application_ref_v2(
    xsv_instance *instance,
    int fd,
    xsv_client_ref_v2 *out);
xsv_status_v2 xsv_client_ref_state_v2(
    xsv_instance *instance,
    const xsv_client_ref_v2 *ref);
xsv_status_v2 xsv_next_event_v2(xsv_instance *instance, xsv_event_v2 *event);
xsv_status_v2 xsv_next_event_origin_v2(
    xsv_instance *instance,
    xsv_event_v2 *event,
    xsv_event_origin_v2 *origin);
xsv_status_v2 xsv_resolve_window_v2(
    xsv_instance *instance,
    const xsv_window_result_v2 *result);
/* Logical-display host topology submission and pending RandR decision (C-X06-ABI/WRITE). */
xsv_status_v2 xsv_submit_topology_v2(
    xsv_instance *instance,
    uint64_t expected_topology_generation,
    const xsv_topology_v2 *topology);
xsv_status_v2 xsv_resolve_display_config_v2(
    xsv_instance *instance,
    const xsv_display_config_v2 *result);

/* ABI major 2 outcomes recorded by the host when a delivered FRAME or BUFFER
 * lease is returned (C-X04-FRAME).  They settle reader ownership only. */
enum {
    XSV_BUFFER_PRESENTED = 1,
    XSV_BUFFER_DROPPED = 2
};

/* Return one delivered v2 lease (software frame or GPU buffer).  FRAME tokens require
 * release_sync_fd == -1; a known token with an unusable fd argument returns
 * XSV_V2_INVALID and keeps the lease and the caller's fd. */
xsv_status_v2 xsv_buffer_done_v2(
    xsv_instance *instance,
    uint64_t token,
    uint32_t outcome,
    int release_sync_fd);

/* On-demand full-damage CPU FRAME for a delivered BUFFER token
 * (C-X03-FALLBACK).  The original BUFFER token is not settled. */
xsv_status_v2 xsv_buffer_fallback_v2(
    xsv_instance *instance,
    uint64_t token,
    uint64_t *frame_sequence_out);

/*
 * Optional ABI v2 extension `input_pairing_v2` (C-XINPUT-PAIR):
 * per-press tracking and paired release/cancel.  A host resolves all three
 * symbols and reports the capability only after xsv_create_input_pairing_v2
 * returns XSV_V2_OK.  The two press operations return xsv_status, never
 * xsv_status_v2, and reject null arguments before dereferencing any pointer.
 */
#define XSV_PRESS_FINISH_PAIRED 1u
#define XSV_PRESS_FINISH_CANCEL 2u

#define XSV_PRESS_OUTCOME_RELEASED 1u
#define XSV_PRESS_OUTCOME_CANCELLED 2u

#define XSV_PRESS_REASON_HOST_CANCEL 1u
#define XSV_PRESS_REASON_GRAB_BLOCKED 2u
#define XSV_PRESS_REASON_UNPROVEN 3u
#define XSV_PRESS_REASON_OUTPUT_LIMIT 4u

typedef struct xsv_press_finish_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint64_t press_id;    /* nonzero credential */
    uint64_t time_ms;     /* host monotonic milliseconds */
    uint32_t mode;        /* XSV_PRESS_FINISH_* */
    uint32_t reserved;    /* must be zero */
} xsv_press_finish_v2;

typedef struct xsv_press_result_v2 {
    uint32_t size;
    uint32_t abi_version; /* 2 */
    uint32_t outcome;     /* XSV_PRESS_OUTCOME_* */
    uint32_t reason;      /* XSV_PRESS_REASON_* or zero */
    uint32_t release_count;
    uint32_t reserved;    /* written zero */
} xsv_press_result_v2;

/* `input_pairing_v2` entry points; creation requires `flags == 0` and does
 * not accept the optional X-Resource tail. */
xsv_status_v2 xsv_create_input_pairing_v2(
    const xsv_config_v2 *config,
    xsv_instance **out_instance);
xsv_status xsv_inject_tracked_press_v2(
    xsv_instance *instance,
    const xsv_input *input,
    uint64_t *press_id);
xsv_status xsv_finish_tracked_press_v2(
    xsv_instance *instance,
    const xsv_press_finish_v2 *finish,
    xsv_press_result_v2 *result);

/*
 * Host input records and keymap (C-X05-ABI, C-X05-XKB).  Available when
 * the v2 instance selects xi2_modern; press_id may be null for ordinary
 * injection or non-null to request a tracked credential.
 */
#define XSV_HOST_INPUT_KIND_MOTION 1u
#define XSV_HOST_INPUT_KIND_BUTTON_PRESS 2u
#define XSV_HOST_INPUT_KIND_BUTTON_RELEASE 3u
#define XSV_HOST_INPUT_KIND_KEY_PRESS 4u
#define XSV_HOST_INPUT_KIND_KEY_RELEASE 5u
#define XSV_HOST_INPUT_KIND_SCROLL 6u
#define XSV_HOST_INPUT_KIND_TOUCH_BEGIN 7u
#define XSV_HOST_INPUT_KIND_TOUCH_UPDATE 8u
#define XSV_HOST_INPUT_KIND_TOUCH_END 9u
#define XSV_HOST_INPUT_KIND_GRANT_DEVICE 10u
#define XSV_HOST_INPUT_KIND_REVOKE_DEVICE 11u
#define XSV_HOST_INPUT_KIND_SET_GROUP 12u

typedef struct xsv_host_input_v2 {
    uint32_t size;        /* >= 48 */
    uint32_t abi_version; /* 2 */
    uint32_t kind;
    uint32_t device_id;
    uint64_t time_ms;
    int32_t root_x;
    int32_t root_y;
    uint32_t detail;
    uint32_t reserved; /* must be zero */
    int64_t delta;
} xsv_host_input_v2;

typedef struct xsv_host_input_key_group_v2 {
    uint32_t type;
    uint32_t symbols[4];
} xsv_host_input_key_group_v2;

typedef struct xsv_host_input_key_v2 {
    uint8_t real_mods;
    uint8_t reserved[3];
    xsv_host_input_key_group_v2 groups[4];
} xsv_host_input_key_v2;

typedef struct xsv_host_input_keymap_v2 {
    uint32_t size;        /* >= 20984 */
    uint32_t abi_version; /* 2 */
    uint32_t num_groups;  /* 1..4 */
    uint32_t reserved;    /* must be zero */
    uint64_t revision;    /* strictly increasing, nonzero */
    uint8_t group_names[4][32];
    xsv_host_input_key_v2 keys[248];
} xsv_host_input_keymap_v2;

xsv_status xsv_submit_host_input_v2(
    xsv_instance *instance,
    const xsv_host_input_v2 *input,
    uint64_t *press_id);
xsv_status xsv_set_host_keymap_v2(
    xsv_instance *instance,
    const xsv_host_input_keymap_v2 *keymap);

#ifdef __cplusplus
}
#endif

#endif /* LIBXSERVER_H */

