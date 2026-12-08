/*
 * Host-side XSettings service (C-166).
 *
 * GTK and Qt resolve the `_XSETTINGS_S0` selection owner before they read any
 * setting.  The nested host therefore owns that selection itself: the same
 * host that provides the display provides one live settings window with a
 * readable `_XSETTINGS_SETTINGS` property.  The settings list is empty, which
 * the XSETTINGS format represents by a header with no records.
 *
 * This module is one more authenticated X11 client of the instance the
 * compositor embeds; it uses only core requests (InternAtom, CreateWindow,
 * ChangeProperty, SetSelectionOwner, GetSelectionOwner, GetProperty).  Closing
 * the client ends that ownership through the ordinary disconnect path (C-163),
 * which is what `host_xsettings_close` exposes.
 */
#ifndef XSV_HOST_XSETTINGS_H
#define XSV_HOST_XSETTINGS_H

#include <stddef.h>
#include <stdint.h>

#include "host-x11.h"

struct host_xsettings;

/* Speak X11 on `fd`, an already connected stream of the instance's own
 * listener (the caller adopted the peer end with xsv_adopt_client).  Takes
 * ownership of `fd` in every case: it creates the settings window, writes the
 * empty settings property and becomes the `_XSETTINGS_S0` owner.
 *
 * Returns NULL when the handshake or any request fails; no partial ownership
 * is left behind because the client connection is closed.
 */
struct host_xsettings *host_xsettings_open(int fd, const uint8_t *cookie,
                                           size_t cookie_len,
                                           host_x11_pump_fn pump,
                                           void *pump_context);

/* Close the owner's connection.  The server clears the selection through its
 * normal disconnect cleanup (C-163); the window is destroyed with it. */
void host_xsettings_close(struct host_xsettings *settings);

/* The live owner window, for host tracing; 0 when unavailable. */
uint32_t host_xsettings_window(const struct host_xsettings *settings);

#endif /* XSV_HOST_XSETTINGS_H */
