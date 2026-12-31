// The disposable app for tests/linux-viewer/run.sh. It does what a line written
// to /tmp/fixture.cmd says, and notes the keys it hears in /tmp/fixture.log.
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/keysym.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <sys/select.h>
#include <sys/stat.h>
#include <unistd.h>

static Display *d;
static Window root, first, second, menu, submenu, tooltip, listed[2];

static void publish(void) {
    int count = 0;
    Window clients[2];
    for (int i = 0; i < 2; i++)
        if (listed[i]) clients[count++] = listed[i];
    XChangeProperty(d, root, XInternAtom(d, "_NET_CLIENT_LIST", False), XA_WINDOW, 32,
                    PropModeReplace, (unsigned char *)clients, count);
}

static Window ordinary(const char *title, int x, int w, int h, unsigned long colour) {
    Window win = XCreateSimpleWindow(d, root, x, 0, w, h, 0, 0, colour);
    XStoreName(d, win, title);
    Atom delete_window = XInternAtom(d, "WM_DELETE_WINDOW", False);
    XSetWMProtocols(d, win, &delete_window, 1);
    XClassHint class = { "oms68-fixture", "oms68-fixture" };
    XSetClassHint(d, win, &class);
    XSelectInput(d, win, KeyPressMask | ButtonPressMask);
    return win;
}

static Window popup(Window parent, const char *type, int x, int y, int w, int h) {
    XSetWindowAttributes set = { .override_redirect = True, .background_pixel = 0x808080 };
    Window win = XCreateWindow(d, root, x, y, w, h, 0, CopyFromParent, InputOutput,
                               CopyFromParent, CWOverrideRedirect | CWBackPixel, &set);
    XSetTransientForHint(d, win, parent);
    XClassHint class = { "oms68-fixture", "oms68-fixture" };
    XSetClassHint(d, win, &class);
    Atom kind = XInternAtom(d, type, False);
    XChangeProperty(d, win, XInternAtom(d, "_NET_WM_WINDOW_TYPE", False), XA_ATOM, 32,
                    PropModeReplace, (unsigned char *)&kind, 1);
    XMapRaised(d, win);
    return win;
}

static void gone(Window *win) {
    if (*win) XDestroyWindow(d, *win);
    *win = 0;
}

static void menus_off(void) {
    gone(&submenu);
    gone(&menu);
    gone(&tooltip);
}

static void run(const char *line) {
    static int shade;
    if (!strcmp(line, "second")) {
        second = ordinary("oms68 second", 400, 160, 120, 0x0000ff);
        XSetTransientForHint(d, second, first);
        listed[1] = second;
        publish();
        XMapWindow(d, second);
    } else if (!strcmp(line, "title")) {
        XStoreName(d, second, "oms68 renamed");
    } else if (!strcmp(line, "hide")) {
        XUnmapWindow(d, second);
    } else if (!strcmp(line, "show")) {
        XMapWindow(d, second);
    } else if (!strcmp(line, "menu")) {
        XSetInputFocus(d, first, RevertToParent, CurrentTime);
        menu = popup(first, "_NET_WM_WINDOW_TYPE_POPUP_MENU", 30, 40, 100, 80);
    } else if (!strcmp(line, "submenu")) {
        submenu = popup(menu, "_NET_WM_WINDOW_TYPE_DROPDOWN_MENU", 130, 50, 60, 40);
    } else if (!strcmp(line, "tooltip")) {
        tooltip = popup(first, "_NET_WM_WINDOW_TYPE_TOOLTIP", 10, 90, 50, 20);
    } else if (!strcmp(line, "menus-off")) {
        menus_off();
    } else if (!strcmp(line, "paint")) {
        // Both windows: a viewer opened again may have either.
        unsigned long colour = ++shade & 1 ? 0x00ff00 : 0xff0000;
        XSetWindowBackground(d, first, colour);
        XClearWindow(d, first);
        if (second) {
            XSetWindowBackground(d, second, colour);
            XClearWindow(d, second);
        }
    } else if (!strcmp(line, "quit")) {
        _exit(0);
    }
    XFlush(d);
}

int main(void) {
    d = XOpenDisplay(NULL);
    if (!d) return 1;
    root = DefaultRootWindow(d);
    first = ordinary("oms68 first", 0, 200, 150, 0xff0000);
    listed[0] = first;
    publish();
    XMapWindow(d, first);
    XSetInputFocus(d, first, RevertToParent, CurrentTime);
    XFlush(d);
    unlink("/tmp/fixture.cmd");
    umask(0);
    if (mkfifo("/tmp/fixture.cmd", 0666)) return 1;
    int commands = open("/tmp/fixture.cmd", O_RDWR);
    FILE *log = fopen("/tmp/fixture.log", "w");
    char buffer[512];
    size_t held = 0;
    for (;;) {
        while (XPending(d)) {
            XEvent event;
            XNextEvent(d, &event);
            if (event.type == KeyPress) {
                KeySym sym = XLookupKeysym(&event.xkey, 0);
                fprintf(log, "key %lx\n", sym);
                fflush(log);
                if (sym == XK_Escape) menus_off();
                XFlush(d);
            }
        }
        fd_set set;
        FD_ZERO(&set);
        FD_SET(commands, &set);
        FD_SET(ConnectionNumber(d), &set);
        int top = commands > ConnectionNumber(d) ? commands : ConnectionNumber(d);
        if (select(top + 1, &set, NULL, NULL, NULL) < 0) return 1;
        if (!FD_ISSET(commands, &set)) continue;
        ssize_t got = read(commands, buffer + held, sizeof buffer - held - 1);
        if (got <= 0) continue;
        held += got;
        buffer[held] = 0;
        char *start = buffer, *end;
        while ((end = strchr(start, '\n'))) {
            *end = 0;
            run(start);
            start = end + 1;
        }
        held -= start - buffer;
        memmove(buffer, start, held);
    }
}
