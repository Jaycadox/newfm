// Keep a virtual pointer on the isolated headless seat for input tests.
#include <string.h>
#include <stdio.h>
#include <time.h>
#include <linux/input-event-codes.h>
#include <wayland-client.h>
#include "pointer.h"
static struct zwlr_virtual_pointer_v1 *pointer;
static void registry_add(void *data, struct wl_registry *registry, uint32_t id, const char *interface, uint32_t version) {
    if (!strcmp(interface, zwlr_virtual_pointer_manager_v1_interface.name)) {
        struct zwlr_virtual_pointer_manager_v1 *manager = wl_registry_bind(registry, id, &zwlr_virtual_pointer_manager_v1_interface, 1);
        pointer = zwlr_virtual_pointer_manager_v1_create_virtual_pointer(manager, NULL);
    }
}
static void registry_remove(void *data, struct wl_registry *registry, uint32_t id) {}
int main(void) {
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) return 1;
    struct wl_registry *registry = wl_display_get_registry(display);
    const struct wl_registry_listener listener = { registry_add, registry_remove };
    wl_registry_add_listener(registry, &listener, NULL);
    wl_display_roundtrip(display);
    if (!pointer) return 2;
    int x, y, state;
    wl_display_roundtrip(display);
    while (scanf("%d%d%d", &x, &y, &state) == 3) {
        struct timespec ts;
        clock_gettime(CLOCK_MONOTONIC, &ts);
        uint32_t now = ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
        zwlr_virtual_pointer_v1_motion_absolute(pointer, now, x, y, 1360, 850);
        if (state >= 900) {
            // A touchpad movement of state - 1000 pixels.
            zwlr_virtual_pointer_v1_axis_source(pointer, WL_POINTER_AXIS_SOURCE_FINGER);
            zwlr_virtual_pointer_v1_axis(pointer, now, WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_int(state - 1000));
        } else if (state == 2 || state == 3 || state == 6 || state == 7) {
            zwlr_virtual_pointer_v1_axis_source(pointer, WL_POINTER_AXIS_SOURCE_FINGER);
            zwlr_virtual_pointer_v1_axis(pointer, now, state >= 6 ? WL_POINTER_AXIS_HORIZONTAL_SCROLL : WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_int(state % 2 ? -6 : 6));
        } else if (state == 10 || state == 11) {
            zwlr_virtual_pointer_v1_axis_source(pointer, WL_POINTER_AXIS_SOURCE_FINGER);
            zwlr_virtual_pointer_v1_axis_stop(pointer, now, state == 11 ? WL_POINTER_AXIS_HORIZONTAL_SCROLL : WL_POINTER_AXIS_VERTICAL_SCROLL);
        } else if (state == 8 || state == 9) {
            zwlr_virtual_pointer_v1_button(pointer, now, BTN_MIDDLE, state - 8);
        } else if (state == 4 || state == 5) {
            zwlr_virtual_pointer_v1_button(pointer, now, BTN_RIGHT, state - 4);
        } else if (state >= 0) zwlr_virtual_pointer_v1_button(pointer, now, BTN_LEFT, state);
        zwlr_virtual_pointer_v1_frame(pointer);
        wl_display_roundtrip(display);
    }
    return 0;
}
