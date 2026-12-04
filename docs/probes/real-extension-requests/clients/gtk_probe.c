#include <gtk/gtk.h>
#include <cairo.h>

static gboolean draw_cb(GtkWidget *w, cairo_t *cr, gpointer data) {
    (void)data;
    cairo_set_source_rgb(cr, 0.1, 0.5, 0.8);
    cairo_paint(cr);
    cairo_set_source_rgb(cr, 0.9, 0.2, 0.1);
    cairo_rectangle(cr, 20, 20, 120, 80);
    cairo_fill(cr);
    return FALSE;
}

static gboolean quit_cb(gpointer data) {
    (void)data;
    gtk_main_quit();
    return FALSE;
}

int main(int argc, char **argv) {
    gtk_init(&argc, &argv);
    GtkWidget *win = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(win), "probe-gtk");
    gtk_window_set_default_size(GTK_WINDOW(win), 320, 240);
    GtkWidget *da = gtk_drawing_area_new();
    gtk_container_add(GTK_CONTAINER(win), da);
    g_signal_connect(da, "draw", G_CALLBACK(draw_cb), NULL);
    g_signal_connect(win, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    gtk_widget_show_all(win);
    g_timeout_add(1500, quit_cb, NULL);
    gtk_main();
    return 0;
}
