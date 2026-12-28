/*
 * Real GTK3 X11 text editor used by the standalone X07 host fixture.
 *
 * This is an ordinary X11 application: it opens an authenticated X11
 * connection, maps a top-level text view and relies on GTK's standard
 * Ctrl+A/Ctrl+C/Ctrl+V and middle-click paste behavior.  It only logs JSON
 * observations (start, mapped window identity/geometry, keyboard and text
 * changes) so the host can keep both-side application-visible results.
 */
#include <gdk/gdkx.h>
#include <glib-unix.h>
#include <gtk/gtk.h>

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static FILE *log_file;
static GtkWidget *text_view;
static const char *initial_text = "";
static int exit_after_ms = 120000;
static const char *title = "x07-editor";
static int window_x = 40;
static int window_y = 40;

static void write_json_string(FILE *file, const char *text)
{
    fputc('"', file);
    for (const unsigned char *p = (const unsigned char *)text; *p != '\0'; p++) {
        switch (*p) {
        case '"':
            fputs("\\\"", file);
            break;
        case '\\':
            fputs("\\\\", file);
            break;
        case '\n':
            fputs("\\n", file);
            break;
        case '\r':
            fputs("\\r", file);
            break;
        case '\t':
            fputs("\\t", file);
            break;
        default:
            if (*p < 0x20) {
                fprintf(file, "\\u%04x", *p);
            } else {
                fputc(*p, file);
            }
            break;
        }
    }
    fputc('"', file);
}

static void log_text(const char *event, const char *text)
{
    fprintf(log_file, "{\"event\":\"%s\",\"text\":", event);
    write_json_string(log_file, text);
    fprintf(log_file, "}\n");
    fflush(log_file);
}

static void log_simple(const char *event)
{
    fprintf(log_file, "{\"event\":\"%s\"}\n", event);
    fflush(log_file);
}

static char *get_text(void)
{
    GtkTextBuffer *buffer = gtk_text_view_get_buffer(GTK_TEXT_VIEW(text_view));
    GtkTextIter start;
    GtkTextIter end;
    gtk_text_buffer_get_bounds(buffer, &start, &end);
    return gtk_text_buffer_get_text(buffer, &start, &end, FALSE);
}

static void changed_cb(GtkTextBuffer *buffer, gpointer data)
{
    (void)buffer;
    (void)data;
    char *text = get_text();
    log_text("changed", text);
    g_free(text);
}

static gboolean map_cb(GtkWidget *widget, GdkEvent *event, gpointer data)
{
    (void)event;
    (void)data;
    GdkWindow *window = gtk_widget_get_window(widget);
    if (window != NULL && GDK_IS_X11_WINDOW(window)) {
        int origin_x = 0;
        int origin_y = 0;
        gdk_window_get_origin(window, &origin_x, &origin_y);
        int width = gdk_window_get_width(window);
        int height = gdk_window_get_height(window);
        fprintf(log_file,
                "{\"event\":\"mapped\",\"display\":\"%s\",\"xid\":%lu,"
                "\"x\":%d,\"y\":%d,\"width\":%d,\"height\":%d}\n",
                gdk_display_get_name(gdk_display_get_default()),
                (unsigned long)gdk_x11_window_get_xid(window), origin_x, origin_y,
                width, height);
        fflush(log_file);
    }
    return FALSE;
}

static gboolean focus_in_cb(GtkWidget *widget, GdkEvent *event, gpointer data)
{
    (void)widget;
    (void)event;
    (void)data;
    log_simple("focus-in");
    return FALSE;
}

static gboolean focus_out_cb(GtkWidget *widget, GdkEvent *event, gpointer data)
{
    (void)widget;
    (void)event;
    (void)data;
    log_simple("focus-out");
    return FALSE;
}

static gboolean key_cb(GtkWidget *widget, GdkEventKey *event, gpointer data)
{
    (void)widget;
    (void)data;
    const char *name = gdk_keyval_name(event->keyval);
    fprintf(log_file,
            "{\"event\":\"key\",\"state\":\"%s\",\"keyval\":%u,\"name\":\"%s\","
            "\"ctrl\":%s}\n",
            event->type == GDK_KEY_PRESS ? "press" : "release",
            (unsigned)event->keyval, name != NULL ? name : "",
            (event->state & GDK_CONTROL_MASK) != 0 ? "true" : "false");
    fflush(log_file);
    return FALSE;
}

static gboolean click_focus_cb(GtkWidget *widget, GdkEventButton *event, gpointer data)
{
    (void)event;
    (void)data;
    GtkWidget *toplevel = gtk_widget_get_toplevel(widget);
    if (toplevel != NULL && GTK_IS_WINDOW(toplevel)) {
        gtk_window_present(GTK_WINDOW(toplevel));
    }
    return FALSE;
}

static gboolean pointer_cb(GtkWidget *widget, GdkEventButton *event, gpointer data)
{
    (void)widget;
    (void)data;
    fprintf(log_file,
            "{\"event\":\"pointer\",\"state\":\"%s\",\"button\":%u,"
            "\"x\":%d,\"y\":%d,\"root_x\":%d,\"root_y\":%d}\n",
            event->type == GDK_BUTTON_PRESS ? "press" : "release",
            (unsigned)event->button, (int)event->x, (int)event->y,
            (int)event->x_root, (int)event->y_root);
    fflush(log_file);
    return FALSE;
}

static gboolean motion_cb(GtkWidget *widget, GdkEventMotion *event, gpointer data)
{
    (void)widget;
    (void)data;
    fprintf(log_file,
            "{\"event\":\"pointer_motion\",\"x\":%d,\"y\":%d,"
            "\"root_x\":%d,\"root_y\":%d}\n",
            (int)event->x, (int)event->y, (int)event->x_root,
            (int)event->y_root);
    fflush(log_file);
    return FALSE;
}

static gboolean quit_cb(gpointer data)
{
    (void)data;
    log_simple("quit");
    gtk_main_quit();
    return G_SOURCE_REMOVE;
}

static gboolean terminate_cb(gpointer data)
{
    (void)data;
    log_simple("terminate");
    gtk_main_quit();
    return G_SOURCE_REMOVE;
}

int main(int argc, char **argv)
{
    const char *log_path = NULL;
    for (int index = 1; index < argc; index++) {
        if (strcmp(argv[index], "--log") == 0 && index + 1 < argc) {
            log_path = argv[++index];
        } else if (strcmp(argv[index], "--initial") == 0 && index + 1 < argc) {
            initial_text = argv[++index];
        } else if (strcmp(argv[index], "--title") == 0 && index + 1 < argc) {
            title = argv[++index];
        } else if (strcmp(argv[index], "--exit-after-ms") == 0 && index + 1 < argc) {
            exit_after_ms = atoi(argv[++index]);
        } else if (strcmp(argv[index], "--x") == 0 && index + 1 < argc) {
            window_x = atoi(argv[++index]);
        } else if (strcmp(argv[index], "--y") == 0 && index + 1 < argc) {
            window_y = atoi(argv[++index]);
        }
    }
    if (log_path == NULL) {
        fprintf(stderr, "missing --log\n");
        return 2;
    }
    log_file = fopen(log_path, "w");
    if (log_file == NULL) {
        perror("fopen log");
        return 2;
    }
    fprintf(log_file, "{\"event\":\"start\",\"pid\":%d,\"title\":\"%s\"}\n",
            (int)getpid(), title);
    fflush(log_file);

    gdk_set_allowed_backends("x11");
    if (!gtk_init_check(&argc, &argv)) {
        fprintf(stderr, "gtk_init_check failed\n");
        return 3;
    }
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(window), title);
    gtk_window_set_default_size(GTK_WINDOW(window), 420, 120);
    gtk_window_move(GTK_WINDOW(window), window_x, window_y);

    text_view = gtk_text_view_new();
    gtk_text_view_set_wrap_mode(GTK_TEXT_VIEW(text_view), GTK_WRAP_WORD_CHAR);
    GtkTextBuffer *buffer = gtk_text_view_get_buffer(GTK_TEXT_VIEW(text_view));
    gtk_text_buffer_set_text(buffer, initial_text, -1);
    gtk_container_add(GTK_CONTAINER(window), text_view);

    g_signal_connect(window, "map-event", G_CALLBACK(map_cb), NULL);
    g_signal_connect(window, "button-press-event", G_CALLBACK(click_focus_cb), NULL);
    g_signal_connect(window, "button-press-event", G_CALLBACK(pointer_cb), NULL);
    g_signal_connect(window, "button-release-event", G_CALLBACK(pointer_cb), NULL);
    gtk_widget_add_events(window, GDK_POINTER_MOTION_MASK);
    g_signal_connect(window, "motion-notify-event", G_CALLBACK(motion_cb), NULL);
    g_signal_connect(window, "focus-in-event", G_CALLBACK(focus_in_cb), NULL);
    g_signal_connect(window, "focus-out-event", G_CALLBACK(focus_out_cb), NULL);
    g_signal_connect(window, "key-press-event", G_CALLBACK(key_cb), NULL);
    g_signal_connect(text_view, "key-press-event", G_CALLBACK(key_cb), NULL);
    g_signal_connect(window, "key-release-event", G_CALLBACK(key_cb), NULL);
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    g_signal_connect(buffer, "changed", G_CALLBACK(changed_cb), NULL);
    g_signal_connect(window, "delete-event", G_CALLBACK(terminate_cb), NULL);
    g_timeout_add(exit_after_ms, quit_cb, NULL);
    g_unix_signal_add(SIGTERM, terminate_cb, NULL);

    gtk_widget_show_all(window);
    gtk_window_present(GTK_WINDOW(window));
    gtk_widget_grab_focus(text_view);
    gtk_main();
    return 0;
}
