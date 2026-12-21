/* sendkeys - send key chords to the X11 window owned by a PID, through XTEST.
 *
 * Why: probe.sh needs to exercise the app's own tab-close path (Ctrl+W /
 * Ctrl+K Ctrl+W on Linux, derived from the mac "cmd-w" bindings) without a
 * human at the keyboard. xdotool is not installed here, XTEST is available.
 *
 * build:  cc -O2 -o sendkeys sendkeys.c -lX11 -lXtst
 * usage:  sendkeys <pid> <chord> [<chord> ...]
 *         chord: [ctrl+][shift+][alt+][super+]key   e.g. ctrl+w  ctrl+k
 */
#define _DEFAULT_SOURCE
#include <X11/Xatom.h>
#include <X11/Xlib.h>
#include <X11/extensions/XTest.h>
#include <X11/keysym.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static Window find_by_pid(Display *dpy, Window root, long pid) {
    Window found = None;
    Window root_return, parent;
    Window *children = NULL;
    unsigned int count = 0;
    if (!XQueryTree(dpy, root, &root_return, &parent, &children, &count)) {
        return None;
    }
    for (unsigned int i = 0; i < count && found == None; i++) {
        Atom type = None;
        int format = 0;
        unsigned long items = 0, after = 0;
        unsigned char *data = NULL;
        if (XGetWindowProperty(dpy, children[i], XInternAtom(dpy, "_NET_WM_PID", False),
                               0, 1, False, XA_CARDINAL, &type, &format, &items, &after,
                               &data) == Success &&
            data != NULL) {
            if (items == 1 && (long)*(unsigned long *)data == pid) {
                found = children[i];
            }
            XFree(data);
        }
        if (found == None) {
            found = find_by_pid(dpy, children[i], pid);
        }
    }
    if (children) {
        XFree(children);
    }
    return found;
}

static KeySym keysym_of(const char *name) {
    if (strcasecmp(name, "tab") == 0) return XK_Tab;
    if (strcasecmp(name, "enter") == 0) return XK_Return;
    if (strcasecmp(name, "escape") == 0 || strcasecmp(name, "esc") == 0) return XK_Escape;
    if (strcasecmp(name, "space") == 0) return XK_space;
    if (strcasecmp(name, "backspace") == 0) return XK_BackSpace;
    return XStringToKeysym(name);
}

static KeyCode modifier_of(Display *dpy, const char *name) {
    KeySym sym;
    if (strcasecmp(name, "ctrl") == 0 || strcasecmp(name, "control") == 0) sym = XK_Control_L;
    else if (strcasecmp(name, "shift") == 0) sym = XK_Shift_L;
    else if (strcasecmp(name, "alt") == 0) sym = XK_Alt_L;
    else if (strcasecmp(name, "super") == 0 || strcasecmp(name, "cmd") == 0 ||
             strcasecmp(name, "win") == 0) sym = XK_Super_L;
    else return 0;
    return XKeysymToKeycode(dpy, sym);
}

static int send_chord(Display *dpy, const char *chord) {
    char buffer[128];
    snprintf(buffer, sizeof buffer, "%s", chord);
    char *parts[8];
    int count = 0;
    for (char *token = strtok(buffer, "+"); token && count < 8; token = strtok(NULL, "+")) {
        parts[count++] = token;
    }
    if (count == 0) {
        return 1;
    }
    KeyCode mods[4];
    int modifiers = 0;
    for (int i = 0; i < count - 1; i++) {
        KeyCode code = modifier_of(dpy, parts[i]);
        if (code == 0) {
            fprintf(stderr, "sendkeys: unknown modifier %s\n", parts[i]);
            return 1;
        }
        mods[modifiers++] = code;
    }
    KeySym target = keysym_of(parts[count - 1]);
    if (target == NoSymbol) {
        fprintf(stderr, "sendkeys: no key in %s\n", chord);
        return 1;
    }
    KeyCode key = XKeysymToKeycode(dpy, target);
    if (key == 0) {
        fprintf(stderr, "sendkeys: no keycode for %s\n", chord);
        return 1;
    }
    for (int i = 0; i < modifiers; i++) XTestFakeKeyEvent(dpy, mods[i], True, CurrentTime);
    XTestFakeKeyEvent(dpy, key, True, CurrentTime);
    XFlush(dpy);
    usleep(30000);
    XTestFakeKeyEvent(dpy, key, False, CurrentTime);
    for (int i = modifiers - 1; i >= 0; i--) XTestFakeKeyEvent(dpy, mods[i], False, CurrentTime);
    XFlush(dpy);
    usleep(120000);
    return 0;
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <pid> <chord> [<chord> ...]\n", argv[0]);
        return 2;
    }
    long pid = strtol(argv[1], NULL, 10);
    Display *dpy = XOpenDisplay(NULL);
    if (!dpy) {
        fprintf(stderr, "sendkeys: cannot open display\n");
        return 1;
    }
    Window window = find_by_pid(dpy, DefaultRootWindow(dpy), pid);
    if (window == None) {
        fprintf(stderr, "sendkeys: no window for pid %ld\n", pid);
        XCloseDisplay(dpy);
        return 1;
    }
    XRaiseWindow(dpy, window);
    XSetInputFocus(dpy, window, RevertToPointerRoot, CurrentTime);
    XFlush(dpy);
    usleep(150000);
    int status = 0;
    for (int i = 2; i < argc; i++) {
        if (send_chord(dpy, argv[i]) != 0) status = 1;
    }
    XCloseDisplay(dpy);
    return status;
}
