/*
 * GTK3 X11 probe for the XKB, RANDR and MIT-SHM UATs.
 *
 * A real GTK3 client on its native X11 backend.  It maps a toplevel that
 * paints a solid background plus a contrasting rectangle, reports every
 * key press/release it receives, and exits on a timer or on SIGTERM.  The UAT
 * host captures the presented frame, injects keys through its seat, and reads
 * the JSON-lines log this probe writes.
 */
#include <gdk/gdkx.h>
#include <glib-unix.h>
#include <gtk/gtk.h>
#include <getopt.h>
#include <signal.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static FILE *log_file;
static int exit_after_ms = 8000;
static const char *window_title = "xsv-gtk-probe";

static void log_json(const char *format, ...) {
    va_list args;
    va_start(args, format);
    fputs("{\"t_ms\":", log_file);
    fprintf(log_file, "%ld", (long)g_get_monotonic_time() / 1000);
    fputc(',', log_file);
    vfprintf(log_file, format, args);
    fputs("}\n", log_file);
    fflush(log_file);
    va_end(args);
}

static gboolean draw_cb(GtkWidget *widget, cairo_t *cr, gpointer data) {
    (void)widget;
    (void)data;
    /* Background and rectangle values are the frozen probe content of the
     * design record; the UAT compares these pixels across profiles. */
    cairo_set_source_rgb(cr, 0.1, 0.5, 0.8);
    cairo_paint(cr);
    cairo_set_source_rgb(cr, 0.9, 0.2, 0.1);
    cairo_rectangle(cr, 20, 20, 120, 80);
    cairo_fill(cr);
    log_json("\"event\":\"draw\"");
    return FALSE;
}

static gboolean key_event_cb(GtkWidget *widget, GdkEventKey *event, gpointer data) {
    (void)widget;
    (void)data;
    const char *name = gdk_keyval_name(event->keyval);
    log_json("\"event\":\"key\",\"state\":\"%s\",\"keycode\":%u,"
             "\"keyval\":%u,\"name\":\"%s\",\"shift\":%s",
             event->type == GDK_KEY_PRESS ? "press" : "release",
             event->hardware_keycode, (unsigned)event->keyval,
             name != NULL ? name : "",
             (event->state & GDK_SHIFT_MASK) != 0 ? "true" : "false");
    return FALSE;
}

static gboolean map_event_cb(GtkWidget *widget, GdkEvent *event, gpointer data) {
    (void)widget;
    (void)event;
    (void)data;
    log_json("\"event\":\"mapped\",\"display\":\"%s\"",
             gdk_display_get_name(gdk_display_get_default()));
    return FALSE;
}

static gboolean destroy_event_cb(GtkWidget *widget, GdkEvent *event, gpointer data) {
    (void)widget;
    (void)event;
    (void)data;
    log_json("\"event\":\"destroy\"");
    gtk_main_quit();
    return FALSE;
}

static GtkWidget *probe_window;

static gboolean refocus_cb(gpointer data) {
    (void)data;
    /* The seat must already be active when a client takes X focus; the UAT
     * host sends SIGUSR1 after activating it over this window. */
    log_json("\"event\":\"refocus\"");
    gtk_window_present(GTK_WINDOW(probe_window));
    return G_SOURCE_CONTINUE;
}

static gboolean quit_cb(gpointer data) {
    (void)data;
    gtk_main_quit();
    return FALSE;
}

static gboolean terminate_cb(gpointer data) {
    (void)data;
    gtk_main_quit();
    return G_SOURCE_REMOVE;
}

int main(int argc, char **argv) {
    static const struct option options[] = {
        {"log", required_argument, NULL, 'l'},
        {"exit-after-ms", required_argument, NULL, 'e'},
        {"title", required_argument, NULL, 't'},
        {"help", no_argument, NULL, '?'},
        {NULL, 0, NULL, 0},
    };
    const char *log_path = NULL;
    int option = 0;
    while ((option = getopt_long(argc, argv, "", options, NULL)) != -1) {
        switch (option) {
        case 'l': log_path = optarg; break;
        case 'e': exit_after_ms = atoi(optarg); break;
        case 't': window_title = optarg; break;
        default: return 2;
        }
    }
    if (log_path == NULL) {
        fprintf(stderr, "usage: %s --log PATH [--exit-after-ms N]\n", argv[0]);
        return 2;
    }
    log_file = fopen(log_path, "w");
    if (log_file == NULL) {
        perror(log_path);
        return 1;
    }
    /* The UAT session also exports WAYLAND_DISPLAY for the compositor; the
     * probe must stay on the toolkit's X11 backend. */
    gdk_set_allowed_backends("x11");
    if (!gtk_init_check(&argc, &argv)) {
        log_json("\"event\":\"init_failed\"");
        return 1;
    }
    log_json("\"event\":\"init\",\"vendor\":\"%s\"", ServerVendor(GDK_DISPLAY_XDISPLAY(
                                                         gdk_display_get_default())));
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window), window_title);
    gtk_window_set_default_size(GTK_WINDOW(window), 320, 240);
    gtk_window_set_decorated(GTK_WINDOW(window), FALSE);
    GtkWidget *area = gtk_drawing_area_new();
    gtk_container_add(GTK_CONTAINER(window), area);
    g_signal_connect(area, "draw", G_CALLBACK(draw_cb), NULL);
    g_signal_connect(window, "key-press-event", G_CALLBACK(key_event_cb), NULL);
    g_signal_connect(window, "key-release-event", G_CALLBACK(key_event_cb), NULL);
    g_signal_connect(window, "map-event", G_CALLBACK(map_event_cb), NULL);
    g_signal_connect(window, "destroy", G_CALLBACK(destroy_event_cb), NULL);
    gtk_widget_show_all(window);
    probe_window = window;
    g_unix_signal_add(SIGUSR1, refocus_cb, NULL);
    g_unix_signal_add(SIGTERM, terminate_cb, NULL);
    g_unix_signal_add(SIGINT, terminate_cb, NULL);
    g_timeout_add(exit_after_ms, quit_cb, NULL);
    gtk_main();
    log_json("\"event\":\"exit\"");
    return 0;
}
