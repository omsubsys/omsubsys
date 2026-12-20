#!/usr/bin/env python3
"""Disposable Linux X11 input fixture for crates/omsubsys-input Windows tests.

Run on a disposable Xvfb display (never the user's desktop):

    DISPLAY=:9 python3 linux_input_fixture.py --port 45123
    OMSUBSYS_INPUT_FIXTURE_ADDR=127.0.0.1:45123 cargo test -p omsubsys-input --test windows_fixture

The fixture creates a plain 320x200 X11 window at (0, 0) (intended for a
no-window-manager disposable Xvfb display), focuses it and listens on loopback
TCP. Requirements: Python 3, Xvfb, and the XTEST library (`libxtst6` on
Debian/Ubuntu, providing `libXtst.so.6`). Each command line is one
bridge-style input event:

    MOTION x y
    KEY keysym 1|0
    BUTTON button 1|0
    RELEASEALL
    RESET
    SYNC
    TEXT
    OBSERVED

`OBSERVED` returns values parsed from the real X11 events received by the
fixture window plus live XQueryKeymap/XQueryPointer state. The fixture is test
plumbing and does not establish remote-desktop acceptance.
"""

import argparse
import ctypes
import ctypes.util
import socket
import sys
import time

KEY_PRESS = 2
KEY_RELEASE = 3
BUTTON_PRESS = 4
BUTTON_RELEASE = 5
MOTION_NOTIFY = 6
POINTER_MOTION_MASK = 1 << 6
KEY_PRESS_MASK = 1 << 0
KEY_RELEASE_MASK = 1 << 1
BUTTON_PRESS_MASK = 1 << 2
BUTTON_RELEASE_MASK = 1 << 3
REVERT_TO_PARENT = 2
BUTTON1_MASK = 1 << 8


def load_library(name, fallback):
    path = ctypes.util.find_library(name) or fallback
    return ctypes.CDLL(path)


class KeyEventPrefix(ctypes.Structure):
    _fields_ = [
        ("type", ctypes.c_int),
        ("serial", ctypes.c_ulong),
        ("send_event", ctypes.c_int),
        ("display", ctypes.c_void_p),
        ("window", ctypes.c_ulong),
        ("root", ctypes.c_ulong),
        ("subwindow", ctypes.c_ulong),
        ("time", ctypes.c_ulong),
        ("x", ctypes.c_int),
        ("y", ctypes.c_int),
        ("x_root", ctypes.c_int),
        ("y_root", ctypes.c_int),
        ("state", ctypes.c_uint),
        ("detail", ctypes.c_uint),
    ]


class Fixture:
    def __init__(self):
        self.x11 = load_library("X11", "libX11.so.6")
        self.xtst = load_library("Xtst", "libXtst.so.6")
        self._bind()
        self.display = self.x11.XOpenDisplay(None)
        if not self.display:
            raise RuntimeError("XOpenDisplay failed; set DISPLAY to a disposable Xvfb")
        self.screen = self.x11.XDefaultScreen(ctypes.c_void_p(self.display))
        root = self.x11.XRootWindow(ctypes.c_void_p(self.display), self.screen)
        self.window = self.x11.XCreateSimpleWindow(
            ctypes.c_void_p(self.display),
            ctypes.c_ulong(root),
            0,
            0,
            320,
            200,
            0,
            0,
            0x202020,
        )
        name = b"omsubsys input fixture"
        self.x11.XStoreName(
            ctypes.c_void_p(self.display), ctypes.c_ulong(self.window), name
        )
        self.x11.XSelectInput(
            ctypes.c_void_p(self.display),
            ctypes.c_ulong(self.window),
            KEY_PRESS_MASK
            | KEY_RELEASE_MASK
            | BUTTON_PRESS_MASK
            | BUTTON_RELEASE_MASK
            | POINTER_MOTION_MASK,
        )
        self.x11.XMapWindow(
            ctypes.c_void_p(self.display), ctypes.c_ulong(self.window)
        )
        self.x11.XSetInputFocus(
            ctypes.c_void_p(self.display),
            ctypes.c_ulong(self.window),
            REVERT_TO_PARENT,
            0,
        )
        self.x11.XAutoRepeatOff(ctypes.c_void_p(self.display))
        self.x11.XSync(ctypes.c_void_p(self.display), 0)
        self.event_buffer = ctypes.create_string_buffer(256)
        self.tracked_keys = {}
        self.tracked_buttons = set()
        self.reset_observations()

    def _bind(self):
        x = self.x11
        x.XOpenDisplay.argtypes = [ctypes.c_char_p]
        x.XOpenDisplay.restype = ctypes.c_void_p
        x.XDefaultScreen.argtypes = [ctypes.c_void_p]
        x.XDefaultScreen.restype = ctypes.c_int
        x.XRootWindow.argtypes = [ctypes.c_void_p, ctypes.c_int]
        x.XRootWindow.restype = ctypes.c_ulong
        x.XCreateSimpleWindow.argtypes = [
            ctypes.c_void_p,
            ctypes.c_ulong,
            ctypes.c_int,
            ctypes.c_int,
            ctypes.c_uint,
            ctypes.c_uint,
            ctypes.c_uint,
            ctypes.c_ulong,
            ctypes.c_ulong,
        ]
        x.XCreateSimpleWindow.restype = ctypes.c_ulong
        x.XStoreName.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p]
        x.XSelectInput.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_long]
        x.XMapWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
        x.XSetInputFocus.argtypes = [
            ctypes.c_void_p,
            ctypes.c_ulong,
            ctypes.c_int,
            ctypes.c_ulong,
        ]
        x.XAutoRepeatOff.argtypes = [ctypes.c_void_p]
        x.XAutoRepeatOn.argtypes = [ctypes.c_void_p]
        x.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
        x.XFlush.argtypes = [ctypes.c_void_p]
        x.XPending.argtypes = [ctypes.c_void_p]
        x.XPending.restype = ctypes.c_int
        x.XNextEvent.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
        x.XKeysymToKeycode.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
        x.XKeysymToKeycode.restype = ctypes.c_uint
        x.XLookupString.argtypes = [
            ctypes.c_void_p,
            ctypes.c_char_p,
            ctypes.c_int,
            ctypes.POINTER(ctypes.c_ulong),
            ctypes.c_void_p,
        ]
        x.XLookupString.restype = ctypes.c_int
        x.XQueryKeymap.argtypes = [ctypes.c_void_p, ctypes.c_char_p]
        x.XQueryKeymap.restype = ctypes.c_int
        x.XQueryPointer.argtypes = [
            ctypes.c_void_p,
            ctypes.c_ulong,
            ctypes.POINTER(ctypes.c_ulong),
            ctypes.POINTER(ctypes.c_ulong),
            ctypes.POINTER(ctypes.c_int),
            ctypes.POINTER(ctypes.c_int),
            ctypes.POINTER(ctypes.c_int),
            ctypes.POINTER(ctypes.c_int),
            ctypes.POINTER(ctypes.c_uint),
        ]
        x.XQueryPointer.restype = ctypes.c_int
        t = self.xtst
        t.XTestFakeKeyEvent.argtypes = [
            ctypes.c_void_p,
            ctypes.c_uint,
            ctypes.c_int,
            ctypes.c_ulong,
        ]
        t.XTestFakeButtonEvent.argtypes = [
            ctypes.c_void_p,
            ctypes.c_uint,
            ctypes.c_int,
            ctypes.c_ulong,
        ]
        t.XTestFakeMotionEvent.argtypes = [
            ctypes.c_void_p,
            ctypes.c_int,
            ctypes.c_int,
            ctypes.c_int,
            ctypes.c_ulong,
        ]

    def close(self):
        if self.display:
            self.x11.XAutoRepeatOn(ctypes.c_void_p(self.display))
            self.x11.XSync(ctypes.c_void_p(self.display), 0)
            self.x11.XCloseDisplay(ctypes.c_void_p(self.display))
            self.display = None

    def reset_observations(self):
        self.typed_text = ""
        self.key_press_log = []
        self.key_release_log = []
        self.keys_pressed = 0
        self.keys_released = 0
        self.buttons_pressed = 0
        self.buttons_released = 0
        self.wheel_up = 0
        self.wheel_down = 0
        self.last_button_press = 0
        self.last_button_release = 0
        self.drag_x = -1
        self.drag_y = -1

    def pump(self, timeout=0.025):
        dpy = ctypes.c_void_p(self.display)
        self.x11.XSync(dpy, 0)
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            if self.x11.XPending(dpy) == 0:
                time.sleep(0.002)
                continue
            self.x11.XNextEvent(dpy, ctypes.byref(self.event_buffer))
            prefix = KeyEventPrefix.from_buffer(self.event_buffer)
            if prefix.type in (KEY_PRESS, KEY_RELEASE):
                keysym = ctypes.c_ulong(0)
                text = ctypes.create_string_buffer(64)
                length = self.x11.XLookupString(
                    ctypes.byref(self.event_buffer), text, 64, ctypes.byref(keysym), None
                )
                if prefix.type == KEY_PRESS:
                    self.keys_pressed += 1
                    self.key_press_log.append(int(keysym.value))
                    if length > 0:
                        self.typed_text += bytes(text.raw[:length]).decode(
                            "utf-8", errors="replace"
                        )
                else:
                    self.keys_released += 1
                    self.key_release_log.append(int(keysym.value))
            elif prefix.type == BUTTON_PRESS:
                button = int(prefix.detail)
                self.buttons_pressed += 1
                self.last_button_press = button
                if button == 4:
                    self.wheel_up += 1
                elif button == 5:
                    self.wheel_down += 1
            elif prefix.type == BUTTON_RELEASE:
                button = int(prefix.detail)
                self.buttons_released += 1
                self.last_button_release = button
            elif prefix.type == MOTION_NOTIFY:
                if int(prefix.state) & BUTTON1_MASK:
                    self.drag_x = int(prefix.x)
                    self.drag_y = int(prefix.y)

    def keycode_for(self, keysym):
        keycode = self.x11.XKeysymToKeycode(
            ctypes.c_void_p(self.display), ctypes.c_ulong(keysym)
        )
        if keycode == 0:
            raise RuntimeError(f"keysym {keysym} has no keycode")
        return keycode

    def release_all(self):
        dpy = ctypes.c_void_p(self.display)
        for keysym in list(self.tracked_keys.keys()):
            keycode = self.tracked_keys[keysym]
            self.xtst.XTestFakeKeyEvent(dpy, keycode, 0, 0)
        for button in list(self.tracked_buttons):
            self.xtst.XTestFakeButtonEvent(dpy, button, 0, 0)
        self.tracked_keys.clear()
        self.tracked_buttons.clear()
        self.x11.XSync(dpy, 0)

    def handle(self, line):
        parts = line.strip().split()
        if not parts:
            return "OK"
        command = parts[0].upper()
        dpy = ctypes.c_void_p(self.display)
        if command == "MOTION":
            x, y = int(parts[1]), int(parts[2])
            self.xtst.XTestFakeMotionEvent(dpy, self.screen, x, y, 0)
            self.pump()
            return "OK"
        if command == "KEY":
            keysym, pressed = int(parts[1]), int(parts[2]) != 0
            keycode = self.keycode_for(keysym)
            self.xtst.XTestFakeKeyEvent(dpy, keycode, 1 if pressed else 0, 0)
            if pressed:
                self.tracked_keys[keysym] = keycode
            else:
                self.tracked_keys.pop(keysym, None)
            self.pump()
            return "OK"
        if command == "BUTTON":
            button, pressed = int(parts[1]), int(parts[2]) != 0
            if not 1 <= button <= 5:
                return "ERR unsupported button"
            self.xtst.XTestFakeButtonEvent(dpy, button, 1 if pressed else 0, 0)
            if pressed:
                self.tracked_buttons.add(button)
            else:
                self.tracked_buttons.discard(button)
            self.pump()
            return "OK"
        if command == "RELEASEALL":
            self.release_all()
            self.pump()
            return "OK"
        if command == "RESET":
            self.release_all()
            self.pump()
            self.reset_observations()
            return "OK"
        if command == "SYNC":
            self.pump(0.05)
            return "OK"
        if command == "TEXT":
            self.pump(0.02)
            return "OK hex=" + self.typed_text.encode("utf-8").hex()
        if command == "OBSERVED":
            self.pump(0.03)
            keymap = ctypes.create_string_buffer(32)
            self.x11.XQueryKeymap(dpy, keymap)
            x11_keys_down = sum(bin(byte).count("1") for byte in keymap.raw)
            root = ctypes.c_ulong(0)
            child = ctypes.c_ulong(0)
            root_x = ctypes.c_int(0)
            root_y = ctypes.c_int(0)
            win_x = ctypes.c_int(0)
            win_y = ctypes.c_int(0)
            mask = ctypes.c_uint(0)
            self.x11.XQueryPointer(
                dpy,
                ctypes.c_ulong(self.window),
                ctypes.byref(root),
                ctypes.byref(child),
                ctypes.byref(root_x),
                ctypes.byref(root_y),
                ctypes.byref(win_x),
                ctypes.byref(win_y),
                ctypes.byref(mask),
            )
            x11_buttons_down = bin(int(mask.value) & 0x1F00).count("1")
            fields = {
                "text": self.typed_text.encode("utf-8").hex(),
                "key_press_log": ",".join(str(v) for v in self.key_press_log),
                "key_release_log": ",".join(str(v) for v in self.key_release_log),
                "keys_pressed": self.keys_pressed,
                "keys_released": self.keys_released,
                "buttons_pressed": self.buttons_pressed,
                "buttons_released": self.buttons_released,
                "wheel_up": self.wheel_up,
                "wheel_down": self.wheel_down,
                "last_button_press": self.last_button_press,
                "last_button_release": self.last_button_release,
                "pointer_x": int(win_x.value),
                "pointer_y": int(win_y.value),
                "drag_x": self.drag_x,
                "drag_y": self.drag_y,
                "held_keys": len(self.tracked_keys),
                "held_buttons": len(self.tracked_buttons),
                "x11_keys_down": x11_keys_down,
                "x11_buttons_down": x11_buttons_down,
            }
            return "OK " + " ".join(f"{key}={value}" for key, value in fields.items())
        return f"ERR unknown command {command}"


def serve_client(fixture, connection):
    connection.settimeout(30)
    stream = connection.makefile("rwb", buffering=0)
    while True:
        line = stream.readline()
        if not line:
            break
        reply = fixture.handle(line.decode("utf-8", errors="replace"))
        stream.write((reply + "\n").encode("utf-8"))
    stream.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=0)
    args = parser.parse_args()
    fixture = Fixture()
    server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("127.0.0.1", args.port))
    server.listen(4)
    port = server.getsockname()[1]
    print(f"LISTENING {port}", flush=True)
    try:
        while True:
            connection, _ = server.accept()
            try:
                serve_client(fixture, connection)
            except Exception as error:  # keep serving diagnostics on stderr
                print(f"fixture client error: {error}", file=sys.stderr, flush=True)
            finally:
                connection.close()
    except KeyboardInterrupt:
        pass
    finally:
        server.close()
        fixture.close()


if __name__ == "__main__":
    main()
