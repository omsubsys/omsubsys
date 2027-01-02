"""linwindow.Desktop.Native against Xvfb and openbox. Run through run.sh: every
test starts its own X server, and drives the probe program (probe.blood) over
its standard input, the keyboard and mouse with xdotool."""

import os, queue, re, signal, struct, subprocess, sys, threading, time, unittest
import Xlib.ext
from Xlib import X, Xatom, display as xdisplay
from Xlib.protocol import event as xevent, request as xrequest

# python-xlib's support for these breaks a process's second connection.
Xlib.ext.__extensions__[:] = [e for e in Xlib.ext.__extensions__ if e[0] not in ("XFIXES", "RANDR")]

PROBE = "/t/probe"
SCREEN = (4096, 2400)


def run(*argv, **kw):
    return subprocess.run(argv, check=True, capture_output=True, **kw).stdout


class Probe:
    def __init__(self):
        self.p = subprocess.Popen([PROBE], stdin=subprocess.PIPE, stderr=subprocess.PIPE, bufsize=0)
        self.lines = queue.Queue()
        self.events = []
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.p.stderr:
            self.lines.put(line.decode("utf-8", "replace").rstrip("\n"))
        self.lines.put(None)

    def _next(self, timeout):
        return self.lines.get(timeout=timeout)

    def command(self, text, timeout=20):
        """Runs one command; returns what it printed. Events are kept apart."""
        self.p.stdin.write((text + "\n").encode())
        said = []
        while True:
            line = self._next(timeout)
            if line is None:
                raise AssertionError("the probe ended during " + text)
            if line == "done":
                return said
            (self.events if line.startswith("event ") else said).append(line)

    def settle(self, seconds=0.3):
        time.sleep(seconds)
        while True:
            try:
                line = self.lines.get_nowait()
            except queue.Empty:
                return
            if line and line.startswith("event "):
                self.events.append(line)

    def take(self, kind=None, seconds=0.3):
        """The events since the last take, of one kind if given."""
        self.settle(seconds)
        events, self.events = self.events, []
        events = [e[len("event Event."):] for e in events]
        return [e for e in events if kind is None or re.match(kind + r"\b", e)]

    def expect(self, pattern, timeout=5):
        """Waits for an event matching the pattern, and drops those before it."""
        until = time.monotonic() + timeout
        while True:
            for i, e in enumerate(self.events):
                if re.search(pattern, e):
                    del self.events[: i + 1]
                    return e
            if time.monotonic() > until:
                raise AssertionError("no event like %r in %r" % (pattern, self.events))
            self.settle(0.05)

    def open(self, width, height, title="probe"):
        said = self.command("open %d %d %s" % (width, height, title))
        assert said and said[-1].startswith("opened "), said
        return int(said[-1].split()[1])

    def popup(self, parent, x, y, width, height, kind="menu"):
        said = self.command("popup %d %d %d %d %d %s" % (parent, x, y, width, height, kind))
        assert said and said[-1].startswith("opened "), said
        return int(said[-1].split()[1])

    def value(self, text, timeout=20):
        return self.command(text, timeout)[-1].split(" ", 1)[1]

    def close(self):
        if self.p.poll() is None:
            self.p.kill()
        self.p.wait()


class Case(unittest.TestCase):
    server_options = []
    window_manager = True
    server_killed = False

    def kill_server(self):
        self.server_killed = True
        self.server.kill()

    def setUp(self):
        r, w = os.pipe()
        log = open("/tmp/xvfb.log", "wb")
        self.addCleanup(log.close)
        self.server = subprocess.Popen(
            ["Xvfb", "-noreset", "-displayfd", str(w), "-screen", "0", "%dx%dx24" % SCREEN, *self.server_options],
            pass_fds=[w], stderr=log, stdout=subprocess.DEVNULL)
        os.close(w)
        self.wm = None
        self.probes = []
        # Registered at once: a server that fails during set-up is reported too.
        self.addCleanup(self.stop)
        # The number and its newline are written separately, and Xvfb gives up
        # if the pipe closes in between.
        number = b""
        while not number.endswith(b"\n"):
            more = os.read(r, 32)
            if not more:
                break
            number += more
        number = number.decode().strip()
        os.close(r)
        os.environ["DISPLAY"] = ":" + number
        self.x = xdisplay.Display()
        self.root = self.x.screen().root
        if self.window_manager:
            self.wm = subprocess.Popen(["openbox"], stderr=subprocess.DEVNULL, stdout=subprocess.DEVNULL)
            self.until(lambda: self.prop(self.root, "_NET_SUPPORTING_WM_CHECK"), "openbox")

    def stop(self):
        for p in self.probes:
            p.close()
        # Ended politely, so that the server removes its socket and lock.
        for p in (self.wm, self.server):
            if p:
                p.terminate()
                try:
                    p.wait(10)
                except subprocess.TimeoutExpired:
                    p.kill()
                    p.wait()
        # A server that ended by itself says why.
        if self.server.returncode not in (0, -signal.SIGTERM) and not self.server_killed:
            with open("/tmp/xvfb.log", errors="replace") as f:
                print("\nXvfb ended with %d:\n%s" % (self.server.returncode, f.read()[-3000:]))
        try:
            self.x.display.socket.close()
        except Exception:
            pass

    def probe(self):
        p = Probe()
        self.probes.append(p)
        return p

    def until(self, check, what, timeout=10):
        end = time.monotonic() + timeout
        while True:
            found = check()
            if found:
                return found
            if time.monotonic() > end:
                raise AssertionError("waited for " + what)
            time.sleep(0.02)

    # What the server says about windows.

    def atom(self, name):
        return self.x.intern_atom(name)

    def prop(self, window, name):
        found = window.get_full_property(self.atom(name), X.AnyPropertyType, sizehint=1 << 20)
        return None if found is None else found.value

    def walk(self, window):
        for child in window.query_tree().children:
            yield child
            yield from self.walk(child)

    def windows_of(self, pid):
        found = []
        for w in self.walk(self.root):
            try:
                value = self.prop(w, "_NET_WM_PID")
                if value is not None and value[0] == pid:
                    found.append(w)
                elif value is None and w.get_attributes().override_redirect and w.get_wm_transient_for():
                    found.append(w)
            except Exception:
                pass
        return sorted(found, key=lambda w: w.id)

    def window(self, p, index=0):
        self.x.sync()
        return self.windows_of(p.p.pid)[index]

    def origin(self, window):
        at = self.root.translate_coords(window, 0, 0)
        return at.x, at.y

    def size(self, window):
        g = window.get_geometry()
        return g.width, g.height

    def viewable(self, window):
        return window.get_attributes().map_state == X.IsViewable

    def pixels(self, window):
        width, height = self.size(window)
        image = window.get_image(0, 0, width, height, X.ZPixmap, 0xFFFFFFFF)
        return width, height, bytes(image.data)

    def active(self):
        value = self.prop(self.root, "_NET_ACTIVE_WINDOW")
        return value[0] if value is not None else 0

    def shown(self, p, width=400, height=300, title="probe", drawn=True):
        """A window of the probe's, on screen and focused."""
        id = p.open(width, height, title)
        if drawn:
            p.command("draw %d %d %d" % (id, width, height))
        p.command("raise %d" % id)
        p.expect(r"Focus \{ window: WindowId \{ raw: %d \}, focused: true" % id)
        window = self.window(p, -1)
        self.until(lambda: self.viewable(window), "the window")
        time.sleep(0.2)
        p.take()
        return id, window


def pattern(width, height, seed=0):
    """What `draw` draws, as the server stores it."""
    out = bytearray(width * height * 4)
    blues = bytes((x & 0xFF) ^ seed for x in range(width))
    for y in range(height):
        row = out[y * width * 4:(y + 1) * width * 4] = bytearray(width * 4)
        row[0::4] = blues
        row[1::4] = bytes([y & 0xFF]) * width
        row[2::4] = bytes(((x >> 8) & 15) | (((y >> 8) & 15) << 4) for x in range(width))
        out[y * width * 4:(y + 1) * width * 4] = row
    return bytes(out)


def aspect_fit(fw, fh, vw, vh):
    """omcore.aspect_fit: x, y, width, height."""
    def div(n, d):
        return n // d + (1 if n % d >= d - n % d else 0)
    w, h = vw, vh
    if fw * vh <= vw * fh:
        w = min(max(div(vh * fw, fh), 1), vw)
    else:
        h = min(max(div(vw * fh, fw), 1), vh)
    return (vw - w) // 2, (vh - h) // 2, w, h


def same_rgb(a, b):
    """Equal but for the byte a depth-24 server does not keep."""
    return len(a) == len(b) and all(a[c::4] == b[c::4] for c in range(3))


class Windows(Case):
    def test_window_is_described_to_the_desktop(self):
        p = self.probe()
        p.command("identify omsubsys.example")
        id = p.open(400, 300, "Héllo_窓_—")
        window = self.window(p)
        self.assertFalse(self.viewable(window), "not shown before `show`")
        self.assertEqual(window.get_wm_class(), ("omsubsys.example", "omsubsys.example"))
        self.assertEqual(self.prop(window, "_NET_WM_PID")[0], p.p.pid)
        self.assertEqual(self.prop(window, "_NET_WM_NAME").decode(), "Héllo 窓 —")
        protocols = [self.x.get_atom_name(a) for a in window.get_wm_protocols()]
        self.assertEqual(sorted(protocols), ["WM_DELETE_WINDOW", "_NET_WM_PING"])
        self.assertEqual(self.size(window), (400, 300))
        self.assertEqual(p.value("size %d" % id), "400 300")
        p.command("title %d Other_ünicode" % id)
        self.x.sync()
        self.assertEqual(self.prop(window, "_NET_WM_NAME").decode(), "Other ünicode")

    def test_icon_is_straight_argb_and_bounded(self):
        p = self.probe()
        id = p.open(200, 100)
        window = self.window(p)
        p.command("icon %d 32 16" % id)
        self.x.sync()
        value = list(self.prop(window, "_NET_WM_ICON"))
        self.assertEqual(value[:2], [32, 16])
        self.assertEqual(value[2:], [0xFF000000 | v[0] for v in struct.iter_unpack("<I", pattern(32, 16))])
        p.command("icon %d 1024 512" % id)
        self.x.sync()
        value = list(self.prop(window, "_NET_WM_ICON"))
        self.assertEqual(value[:2], [256, 128])
        self.assertEqual(len(value), 2 + 256 * 128)

    def test_show_does_not_take_the_keyboard_and_raise_does(self):
        p = self.probe()
        first, window = self.shown(p)
        second = p.open(300, 200, "second")
        p.command("show %d" % second)
        other = self.window(p, -1)
        self.until(lambda: self.viewable(other), "the second window")
        time.sleep(0.3)
        self.assertEqual(self.active(), window.id)
        self.assertEqual(p.take("Focus"), [])
        p.command("raise %d probe-1_TIME%d" % (second, 0x7000000))
        self.until(lambda: self.active() == other.id, "activation")
        focus = p.take("Focus")
        self.assertEqual(len(focus), 2, focus)
        self.assertIn("raw: %d }, focused: true" % second, focus[1])
        self.assertEqual(self.prop(other, "_NET_STARTUP_ID").decode(), "probe-1_TIME%d" % 0x7000000)

    def test_a_plain_start_focuses_its_first_window(self):
        p = self.probe()
        id = p.open(300, 200)
        p.command("show %d" % id)
        window = self.window(p)
        self.until(lambda: self.active() == window.id, "the first window to be focused")
        p.expect(r"Focus \{ window: WindowId \{ raw: %d \}, focused: true" % id)

    def another_client(self):
        """A window of a different program, which dates its input as programs do."""
        window = self.root.create_window(700, 500, 200, 150, 0, X.CopyFromParent,
                                         event_mask=X.ButtonPressMask)
        window.map()
        self.x.sync()
        self.until(lambda: self.viewable(window), "the other program")
        time.sleep(0.2)
        return window

    def click(self, window):
        x, y = self.origin(window)
        run("xdotool", "mousemove", str(x + 20), str(y + 20))
        run("xdotool", "click", "1")

    def next_window(self, p):
        id = p.open(200, 100, "dialog")
        p.command("show %d" % id)
        window = self.window(p, -1)
        self.until(lambda: self.viewable(window), "the new window")
        time.sleep(0.3)
        return id, window

    def test_a_plain_start_asks_for_the_keyboard_too(self):
        # Open App passes no launch token, and the window may be as large as
        # the screen, which GNOME does not focus by itself.
        p = self.probe()
        self.root.change_attributes(event_mask=X.SubstructureNotifyMask)
        self.x.sync()
        id = p.open(300, 200)
        p.command("show %d" % id)
        mine = self.window(p)
        self.until(lambda: self.viewable(mine), "the window")
        time.sleep(0.3)
        asked = []
        while self.x.pending_events():
            e = self.x.next_event()
            if e.type == X.ClientMessage and e.client_type == self.atom("_NET_ACTIVE_WINDOW"):
                asked.append((e.window.id, e.data[1][0], e.data[1][1] != 0))
        self.assertIn((mine.id, 1, True), asked)

    def test_a_window_opened_after_input_takes_the_keyboard(self):
        for input_ in ("click", "key"):
            with self.subTest(input_):
                p = self.probe()
                first, window = self.shown(p)
                if input_ == "click":
                    self.click(window)
                    p.expect("ButtonUp")
                else:
                    run("xdotool", "key", "a")
                    p.expect("KeyUp")
                self.assertNotEqual(list(self.prop(window, "_NET_WM_USER_TIME")), [0])
                id, dialog = self.next_window(p)
                self.assertEqual(self.active(), dialog.id)
                self.assertEqual(list(self.prop(dialog, "_NET_WM_USER_TIME")),
                                 list(self.prop(window, "_NET_WM_USER_TIME")))
                p.command("close %d" % id)
                p.command("close %d" % first)

    def test_a_window_opened_after_input_asks_for_the_keyboard(self):
        # GNOME gives none to a window as large as the maximised one it opens
        # over, and draws it on top, so that typing goes where it cannot be seen.
        p = self.probe()
        first, window = self.shown(p)
        self.click(window)
        p.expect("ButtonUp")
        used = self.prop(window, "_NET_WM_USER_TIME")[0]
        self.root.change_attributes(event_mask=X.SubstructureNotifyMask)
        self.x.sync()
        while self.x.pending_events():
            self.x.next_event()
        id, dialog = self.next_window(p)
        asked = []
        while self.x.pending_events():
            e = self.x.next_event()
            if e.type == X.ClientMessage and e.client_type == self.atom("_NET_ACTIVE_WINDOW"):
                asked.append((e.window.id, list(e.data[1])[:2]))
        self.assertIn((dialog.id, [1, used]), asked)

    def test_a_window_opened_after_the_user_left_does_not(self):
        p = self.probe()
        first, window = self.shown(p)
        self.click(window)
        p.expect("ButtonUp")
        other = self.another_client()
        time.sleep(0.3)
        self.click(other)
        while True:
            event = self.x.next_event()
            if event.type == X.ButtonPress:
                break
        other.change_property(self.atom("_NET_WM_USER_TIME"), Xatom.CARDINAL, 32, [event.time])
        other.set_input_focus(X.RevertToParent, event.time)
        self.x.sync()
        self.until(lambda: self.active() == other.id, "the user to be in the other program")
        id, dialog = self.next_window(p)
        self.assertEqual(self.active(), other.id)
        self.assertEqual(p.take("Focus .*focused: true"), [])
        self.assertEqual(list(self.prop(dialog, "_NET_WM_USER_TIME")), [0])

    def test_a_window_that_replaces_a_closed_one_takes_the_keyboard(self):
        # A sign-in window that gives way to the program's main window.
        p = self.probe()
        first, window = self.shown(p)
        self.another_client()
        p.command("raise %d" % first)
        self.until(lambda: self.active() == window.id, "the user back here")
        self.click(window)
        p.expect("ButtonUp")
        clicked = self.prop(window, "_NET_WM_USER_TIME")[0]
        p.command("close %d" % first)
        id, dialog = self.next_window(p)
        self.assertEqual(self.active(), dialog.id)
        # GNOME refuses the focus to a window dated before it moved the focus
        # on from the one that closed, so the click's time is too old.
        self.assertGreater(self.prop(dialog, "_NET_WM_USER_TIME")[0], clicked)

    def test_first_window_completes_the_launch(self):
        other = self.probe()
        first, window = self.shown(other)
        time_ = 0x7000000
        os.environ["DESKTOP_STARTUP_ID"] = token = "omsubsys-9-app_TIME%d" % time_
        try:
            p = self.probe()
        finally:
            del os.environ["DESKTOP_STARTUP_ID"]
        self.root.change_attributes(event_mask=X.PropertyChangeMask)
        self.x.sync()
        id = p.open(300, 200)
        p.command("show %d" % id)
        mine = self.window(p)
        self.until(lambda: self.active() == mine.id, "the launched window to be focused")
        self.assertEqual(self.prop(mine, "_NET_STARTUP_ID").decode(), token)
        self.assertEqual(self.launch_messages(), b'remove: ID="%s"' % token.encode())
        # Only the first window completes the launch.
        second = p.open(200, 100)
        p.command("show %d" % second)
        time.sleep(0.3)
        self.assertEqual(self.launch_messages(), b"")

    def test_first_window_asks_for_the_keyboard_with_the_launch_time(self):
        # GNOME leaves the launcher focused, and on top, when the app's window
        # is as large as the screen, unless the window asks.
        os.environ["DESKTOP_STARTUP_ID"] = "omsubsys-9-app_TIME%d" % 0x7000000
        try:
            p = self.probe()
        finally:
            del os.environ["DESKTOP_STARTUP_ID"]
        self.root.change_attributes(event_mask=X.SubstructureNotifyMask)
        self.x.sync()
        id = p.open(300, 200)
        p.command("show %d" % id)
        mine = self.window(p)
        self.until(lambda: self.viewable(mine), "the window")
        time.sleep(0.3)
        asked = []
        while self.x.pending_events():
            e = self.x.next_event()
            if e.type == X.ClientMessage and e.client_type == self.atom("_NET_ACTIVE_WINDOW"):
                asked.append((e.window.id, list(e.data[1])[:2]))
        self.assertIn((mine.id, [1, 0x7000000]), asked)

    def launch_messages(self):
        time.sleep(0.3)
        text = b""
        while self.x.pending_events():
            e = self.x.next_event()
            if e.type == X.ClientMessage and self.x.get_atom_name(e.client_type).startswith("_NET_STARTUP_INFO"):
                text += bytes(e.data[1])
        return text.split(b"\0")[0]

    def test_raise_says_a_launch_arrived(self):
        p = self.probe()
        id = p.open(300, 200)
        self.root.change_attributes(event_mask=X.PropertyChangeMask)
        self.x.sync()
        p.command('raise %d gnome-shell/app/1-2_TIME99999' % id)
        self.assertEqual(self.launch_messages(), b'remove: ID="gnome-shell/app/1-2_TIME99999"')

    def test_resize_minimize_restore_and_hide(self):
        p = self.probe()
        id, window = self.shown(p)
        p.command("resize %d 640 480" % id)
        p.expect(r"Resized .*width: 640, height: 480")
        self.assertEqual(p.value("size %d" % id), "640 480")
        run("xdotool", "windowsize", str(window.id), "500", "350")
        p.expect(r"Resized .*width: 500, height: 350")
        run("xdotool", "windowminimize", str(window.id))
        p.expect(r"Minimized .*minimized: true")
        p.command("raise %d" % id)
        p.expect(r"Minimized .*minimized: false")
        self.until(lambda: self.viewable(window), "restore")
        p.take()
        p.command("hide %d" % id)
        self.until(lambda: not self.viewable(window), "hide")
        self.assertEqual(p.take("Minimized"), [])
        self.assertNotIn(window.id, list(self.prop(self.root, "_NET_CLIENT_LIST") or []))
        p.command("show %d" % id)
        self.until(lambda: self.viewable(window), "show again")

    def test_maximize(self):
        p = self.probe()
        id, window = self.shown(p)
        atom = self.atom("_NET_WM_STATE_MAXIMIZED_VERT"), self.atom("_NET_WM_STATE_MAXIMIZED_HORZ")
        e = xevent.ClientMessage(window=window, client_type=self.atom("_NET_WM_STATE"), data=(32, [1, *atom, 2, 0]))
        self.root.send_event(e, event_mask=X.SubstructureRedirectMask | X.SubstructureNotifyMask)
        self.x.sync()
        got = p.expect(r"Resized .*width: (\d\d\d\d)")
        width, height = map(int, re.search(r"width: (\d+), height: (\d+)", got).groups())
        self.assertGreater(width, 3000)
        self.until(lambda: self.size(window) == (width, height), "size")

    def test_close_and_ping(self):
        p = self.probe()
        id, window = self.shown(p)
        other, second = self.shown(p)
        # What a close button asks of the window manager.
        close = xevent.ClientMessage(window=second, client_type=self.atom("_NET_CLOSE_WINDOW"), data=(32, [0, 2, 0, 0, 0]))
        self.root.send_event(close, event_mask=X.SubstructureRedirectMask | X.SubstructureNotifyMask)
        self.x.sync()
        p.expect(r"CloseRequested \{ window: WindowId \{ raw: %d \}" % other)
        self.assertTrue(self.viewable(second), "stays until `close`")
        p.command("close %d" % other)
        self.x.sync()
        self.assertEqual([w.id for w in self.windows_of(p.p.pid)], [window.id])
        self.assertTrue(self.viewable(window))
        self.assertEqual(p.value("size %d" % other), "0 0")
        p.command("title %d ignored" % other)
        p.command("draw %d 10 10" % other)

        self.root.change_attributes(event_mask=X.SubstructureNotifyMask)
        ping = self.atom("_NET_WM_PING")
        e = xevent.ClientMessage(window=window, client_type=self.atom("WM_PROTOCOLS"),
                                 data=(32, [ping, 1234, window.id, 0, 0]))
        window.send_event(e, event_mask=0)
        self.x.sync()

        def pong():
            while self.x.pending_events():
                got = self.x.next_event()
                if got.type == X.ClientMessage and got.window == self.root and list(got.data[1])[:3] == [ping, 1234, window.id]:
                    return True
        self.until(pong, "the ping's answer")

    def test_popups_are_placed_and_kept_on_screen(self):
        p = self.probe()
        id, window = self.shown(p)
        run("xdotool", "windowmove", str(window.id), "300", "200")
        time.sleep(0.3)
        p.take()
        menu = p.popup(id, 40, 50, 120, 80)
        p.command("draw %d 120 80" % menu)
        p.command("show %d" % menu)
        popup = self.window(p, -1)
        self.until(lambda: self.viewable(popup), "the popup")
        ox, oy = self.origin(window)
        self.assertEqual(self.origin(popup), (ox + 40, oy + 50))
        self.assertTrue(popup.get_attributes().override_redirect)
        self.assertEqual(list(self.prop(popup, "_NET_WM_WINDOW_TYPE")), [self.atom("_NET_WM_WINDOW_TYPE_POPUP_MENU")])
        self.assertEqual(popup.get_wm_transient_for().id, window.id)
        self.assertTrue(same_rgb(self.pixels(popup)[2], pattern(120, 80)))
        self.assertEqual(self.active(), window.id, "a popup never takes focus")
        self.assertEqual(p.take("Focus"), [])
        # It follows its parent.
        run("xdotool", "windowmove", str(window.id), "600", "400")
        self.until(lambda: self.origin(popup) == (self.origin(window)[0] + 40, self.origin(window)[1] + 50), "follow")
        p.command("place %d %d 100000 100000 120 80" % (menu, id))
        self.x.sync()
        self.assertEqual(self.origin(popup), (SCREEN[0] - 120, SCREEN[1] - 80))
        p.command("place %d %d -100000 -100000 200 90" % (menu, id))
        self.x.sync()
        self.assertEqual(self.origin(popup), (0, 0))
        self.assertEqual(self.size(popup), (200, 90))
        self.assertEqual(p.value("size %d" % menu), "200 90")
        tip = p.popup(id, 0, 0, 50, 20, "tooltip")
        p.command("show %d" % tip)
        tooltip = self.window(p, -1)
        self.assertEqual(list(self.prop(tooltip, "_NET_WM_WINDOW_TYPE")), [self.atom("_NET_WM_WINDOW_TYPE_TOOLTIP")])
        for w in (tip, menu):
            p.command("close %d" % w)
        self.x.sync()
        self.assertEqual(len(self.windows_of(p.p.pid)), 1)


class Pictures(Case):
    def draw_at(self, p, id, window, size, picture):
        p.command("resize %d %d %d" % (id, *size))
        self.until(lambda: self.size(window) == size, "size %r" % (size,))
        p.command("draw %d %d %d" % (id, *picture))
        self.x.sync()

    def check(self, window, size, picture):
        width, height, got = self.pixels(window)
        self.assertEqual((width, height), size)
        sw, sh = picture
        if size == picture:
            self.assertTrue(same_rgb(got, pattern(*picture)), "exact copy at %r" % (size,))
            return
        ox, oy, w, h = aspect_fit(sw, sh, width, height)
        black = bytes(3)
        for y in range(height):
            for x in range(0, width):
                inside = ox <= x < ox + w and oy <= y < oy + h
                if inside and (x % 7 and x not in (ox, ox + w - 1) or y % 5 and y not in (oy, oy + h - 1)):
                    continue
                if not inside and x % 3 and x not in (ox - 1, ox + w):
                    continue
                pixel = got[(y * width + x) * 4:(y * width + x) * 4 + 3]
                if not inside:
                    self.assertEqual(pixel, black, "bar at %d,%d of %r" % (x, y, size))
                    continue
                # Blue is the source column and green the source row.
                sx = min(max((x - ox + 0.5) * sw / w - 0.5, 0), sw - 1)
                sy = min(max((y - oy + 0.5) * sh / h - 0.5, 0), sh - 1)
                self.assertLessEqual(abs(pixel[0] - sx), 2, "column at %d,%d of %r" % (x, y, size))
                self.assertLessEqual(abs(pixel[1] - sy), 2, "row at %d,%d of %r" % (x, y, size))

    def test_pictures_are_centred_and_pixel_correct(self):
        p = self.probe()
        picture = (240, 160)
        id, window = self.shown(p, *picture)
        for size in [(240, 160), (400, 160), (241, 160), (240, 301), (480, 320), (700, 400), (120, 80), (100, 130), (50, 33), (240, 160)]:
            with self.subTest(size=size):
                self.draw_at(p, id, window, size, picture)
                self.check(window, size, picture)

    def test_window_resize_refits_the_kept_picture(self):
        p = self.probe()
        id, window = self.shown(p, 240, 160)
        run("xdotool", "windowsize", str(window.id), "500", "160")
        p.expect(r"Resized .*width: 500, height: 160")
        time.sleep(0.2)
        self.check(window, (500, 160), (240, 160))

    def test_large_pictures(self):
        p = self.probe()
        id, window = self.shown(p, 640, 480)
        for size in [(1920, 1080), (3840, 2160), (641, 479)]:
            with self.subTest(size=size):
                self.draw_at(p, id, window, size, size)
                self.check(window, size, size)

    def test_uncovered_parts_are_repainted(self):
        p = self.probe()
        id, window = self.shown(p)
        x, y = self.origin(window)
        cover = self.root.create_window(x + 50, y + 50, 200, 100, 0, X.CopyFromParent,
                                        override_redirect=True, background_pixel=0xFF00FF)
        cover.map()
        self.x.sync()
        time.sleep(0.2)
        cover.destroy()
        self.x.sync()
        self.until(lambda: same_rgb(self.pixels(window)[2], pattern(400, 300)), "the repaint")

    def test_shared_memory_is_released(self):
        def segments():
            with open("/proc/sysvipc/shm") as f:
                return len(f.readlines()) - 1
        p = self.probe()
        id, window = self.shown(p)
        self.assertEqual(segments(), int(self.uses_shm))
        p.command("resize %d 1600 1200" % id)
        p.expect("Resized .*width: 1600")
        self.until(lambda: self.pixels(window)[0] == 1600, "size")
        self.assertEqual(segments(), int(self.uses_shm))
        p.command("close %d" % id)
        time.sleep(0.2)
        self.assertEqual(segments(), 0)
        self.shown(p)
        p.p.kill()
        p.p.wait()
        self.until(lambda: segments() == 0, "segments to go with the process")

    uses_shm = True


class PicturesWithoutSharedMemory(Pictures):
    server_options = ["-extension", "MIT-SHM"]
    uses_shm = False


class Keyboard(Case):
    def keys(self, p, *argv, down="KeyDown"):
        run("xdotool", *argv)
        found = []
        for e in p.take(None, 0.3):
            m = re.match(r"(KeyDown|KeyUp) .*code: (\d+), keysym: (\d+), modifiers: Modifiers \{ (.*?) \} \}(?:, text: (.*), repeat: (\w+))? \}$", e, re.S)
            if m:
                on = {k for k, v in re.findall(r"(\w+): (\w+)", m[4]) if v == "true"}
                found.append((m[1], int(m[2]), int(m[3]), on, m[5], m[6] == "true"))
        return found

    def downs(self, p, *argv):
        return [k for k in self.keys(p, *argv) if k[0] == "KeyDown"]

    def focused(self, *layout):
        run("setxkbmap", *layout)
        p = self.probe()
        self.shown(p)
        return p

    def test_text_modifiers_and_named_keys(self):
        p = self.focused("us")
        a = self.keys(p, "key", "a")
        self.assertEqual(a, [("KeyDown", 38, ord("a"), set(), "a", False), ("KeyUp", 38, ord("a"), set(), None, False)])
        down, b, up_shift, up_b = self.keys(p, "keydown", "shift", "keydown", "b", "keyup", "shift", "keyup", "b")
        self.assertEqual(down[2:5], (0xFFE1, {"shift"}, ""))
        self.assertEqual(b[1:5], (56, ord("B"), {"shift"}, "B"))
        self.assertEqual(up_shift[3], set())
        # The release names the same physical key as the press, whatever changed.
        self.assertEqual(up_b[1:3], (56, ord("B")))
        control = self.downs(p, "key", "ctrl+c")
        self.assertEqual(control[1][2:5], (ord("c"), {"control"}, ""))
        alt = self.downs(p, "key", "alt+x")
        self.assertEqual(alt[1][2:5], (ord("x"), {"alt"}, ""))
        meta = self.downs(p, "key", "super+x")
        self.assertEqual(meta[1][2:5], (ord("x"), {"meta"}, ""))
        for name, keysym in [("Return", 0xFF0D), ("BackSpace", 0xFF08), ("Left", 0xFF51), ("71", 0xFFC2), ("Tab", 0xFF09)]:
            self.assertEqual(self.downs(p, "key", name)[0][2:5], (keysym, set(), ""))
        self.assertEqual(self.downs(p, "key", "space")[0][4], " ")

    def test_locks(self):
        p = self.focused("us")
        on = self.keys(p, "key", "Caps_Lock")
        self.assertEqual([k[3] for k in on], [{"caps_lock"}, {"caps_lock"}])
        self.assertEqual(self.downs(p, "key", "a")[0][2:5], (ord("A"), {"caps_lock"}, "A"))
        self.assertEqual(self.downs(p, "key", "1")[0][4], "1")
        off = self.keys(p, "key", "Caps_Lock")
        self.assertEqual([k[3] for k in off], [{"caps_lock"}, set()])
        self.assertEqual(self.downs(p, "key", "a")[0][4], "a")
        self.assertEqual(self.keys(p, "key", "Num_Lock")[1][3], {"num_lock"})
        # Keycode 87 is keypad 1.
        self.assertEqual(self.downs(p, "key", "87")[0][2:5], (0xFFB1, {"num_lock"}, "1"))
        self.keys(p, "key", "Num_Lock")
        self.assertEqual(self.downs(p, "key", "87")[0][2:5], (0xFF9C, set(), ""))

    def test_altgr_dead_keys_and_groups(self):
        p = self.focused("de")
        down = self.downs(p, "keydown", "ISO_Level3_Shift", "key", "q", "keyup", "ISO_Level3_Shift")
        self.assertEqual(down[0][2:5], (0xFE03, {"alt_gr"}, ""))
        self.assertEqual(down[1][1:5], (24, ord("@"), {"alt_gr"}, "@"))
        # Keycode 21 is the dead acute, keycode 49 the dead circumflex.
        self.assertEqual(self.downs(p, "key", "21")[0][2:5], (0xFE51, set(), ""))
        self.assertEqual(self.downs(p, "key", "49")[0][2:5], (0xFE52, set(), ""))

    def test_layout_groups_and_mapping_changes(self):
        p = self.focused("us")
        self.assertEqual(self.downs(p, "key", "38")[0][2:5], (ord("a"), set(), "a"))
        # The layout changes under the running window. xdotool finds each keysym
        # in the new map and locks its group to type it.
        run("setxkbmap", "-layout", "us,ru,gr")
        time.sleep(0.5)
        self.assertEqual(self.downs(p, "key", "38")[0][1:5], (38, ord("a"), set(), "a"))
        ru = self.downs(p, "key", "Cyrillic_a")[-1]
        self.assertEqual(ru[1:5], (41, 0x6C1, set(), "а"))
        self.assertEqual(self.downs(p, "key", "shift+Cyrillic_a")[-1][4], "А")
        control = self.downs(p, "key", "ctrl+Cyrillic_a")[-1]
        self.assertEqual(control[1:5], (41, 0x6C1, {"control"}, ""))
        greek = self.downs(p, "key", "Greek_alpha")[-1]
        self.assertEqual(greek[1:5], (38, 0x7E1, set(), "α"))
        self.assertEqual(self.downs(p, "key", "38")[0][4], "a")
        # A keysym the layout lacks: xdotool maps a spare key to it, then back.
        typed = self.downs(p, "type", "--delay", "200", "☃€")
        self.assertEqual([k[4] for k in typed if k[4]], ["☃", "€"])

    def test_held_key_repeats_with_one_release(self):
        run("xset", "r", "rate", "200", "20")
        p = self.focused("us")
        found = self.keys(p, "keydown", "a", "sleep", "0.8", "keyup", "a")
        downs = [k for k in found if k[0] == "KeyDown"]
        self.assertGreater(len(downs), 4)
        self.assertEqual([k[5] for k in downs], [False] + [True] * (len(downs) - 1))
        self.assertEqual({k[4] for k in downs}, {"a"})
        self.assertEqual([k[0] for k in found if k[0] == "KeyUp"], ["KeyUp"])
        self.assertEqual(found[-1][0], "KeyUp")


class Pointer(Case):
    def test_buttons_wheel_motion_and_drags_past_the_edge(self):
        p = self.probe()
        id, window = self.shown(p)
        run("xdotool", "windowmove", str(window.id), "300", "200")
        time.sleep(0.3)
        p.take()
        ox, oy = self.origin(window)

        def mouse(*argv):
            run("xdotool", *map(str, argv))
            return p.take(None, 0.3)

        moved = mouse("mousemove", ox + 10, oy + 20)
        self.assertIn("at: Point { x: 10, y: 20 }", moved[-1])
        for number, name in [(1, "Left"), (2, "Middle"), (3, "Right"), (8, "Back"), (9, "Forward"), (10, r"Other \{ 0: 10 \}")]:
            got = [e for e in mouse("click", number) if e.startswith("Button")]
            self.assertEqual(len(got), 2, got)
            self.assertRegex(got[0], r"ButtonDown .*button: Button\.%s, at: Point \{ x: 10, y: 20" % name)
            self.assertRegex(got[1], r"ButtonUp .*button: Button\.%s," % name)
        for number, dx, dy in [(4, 0, 120), (5, 0, -120), (6, -120, 0), (7, 120, 0)]:
            got = [e for e in mouse("click", number) if not e.startswith("Motion")]
            self.assertEqual(len(got), 1, got)
            self.assertRegex(got[0], r"Wheel .*dx: %d, dy: %d, at: Point \{ x: 10, y: 20" % (dx, dy))
        held = mouse("keydown", "shift", "click", 1, "click", 4, "keyup", "shift")
        self.assertIn("shift: true", [e for e in held if e.startswith("ButtonDown")][0])
        self.assertIn("shift: true", [e for e in held if e.startswith("Wheel")][0])
        dragged = (mouse("mousedown", 1) + mouse("mousemove", ox - 30, oy - 40) +
                   mouse("mousemove", ox + 900, oy + 700) + mouse("mouseup", 1))
        motion = [e for e in dragged if e.startswith("Motion")]
        self.assertTrue(any("x: -30, y: -40" in e for e in motion), motion)
        up = [e for e in dragged if e.startswith("ButtonUp")]
        self.assertEqual(len(up), 1)
        self.assertIn("x: 900, y: 700", up[0])

    def test_events_over_a_popup_are_the_popups(self):
        p = self.probe()
        id, window = self.shown(p)
        menu = p.popup(id, 20, 20, 100, 100)
        p.command("show %d" % menu)
        ox, oy = self.origin(window)
        time.sleep(0.2)
        p.take()
        run("xdotool", "mousemove", str(ox + 30), str(oy + 40), "click", "1")
        got = p.take("ButtonDown")
        self.assertIn("raw: %d }" % menu, got[0])
        self.assertIn("x: 10, y: 20", got[0])
        self.assertEqual(self.active(), window.id)


class Scale(Case):
    def scale_events(self, p):
        return [int(re.search(r"percent: (\d+)", e)[1]) for e in p.take("ScaleChanged", 0.5)]

    def test_xft_dpi(self):
        run("xrdb", "-merge", input=b"Xft.dpi: 192\n")
        p = self.probe()
        id = p.open(100, 100)
        self.assertEqual(p.value("scale %d" % id), "200", "right as soon as `open` returns")
        p.take()
        run("xrdb", "-merge", input=b"Xft.dpi: 144\n")
        self.assertEqual(self.scale_events(p), [150])
        self.assertEqual(p.value("scale %d" % id), "150")
        run("xrdb", "-remove")
        self.assertEqual(self.scale_events(p), [100])

    def settings(self, owner, dpi):
        name = b"Xft/DPI"
        data = struct.pack("<B3xII", 0, 1, 2)
        # A string setting first, to be stepped over.
        data += struct.pack("<BxH", 1, 3) + b"a/b\0" + struct.pack("<II", 0, 5) + b"theme\0\0\0"
        data += struct.pack("<BxH", 0, len(name)) + name + b"\0" + struct.pack("<II", 0, dpi * 1024)
        owner.change_property(self.atom("_XSETTINGS_SETTINGS"), self.atom("_XSETTINGS_SETTINGS"), 8, data)
        self.x.sync()

    def test_xsettings_comes_first_and_is_watched(self):
        run("xrdb", "-merge", input=b"Xft.dpi: 96\n")
        owner = self.root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)
        owner.set_selection_owner(self.atom("_XSETTINGS_S0"), X.CurrentTime)
        self.settings(owner, 192)
        p = self.probe()
        id = p.open(100, 100)
        self.assertEqual(p.value("scale %d" % id), "200")
        p.take()
        self.settings(owner, 120)
        self.assertEqual(self.scale_events(p), [125])
        owner.destroy()
        self.x.sync()
        self.assertEqual(self.scale_events(p), [100])

    def test_unscaled_by_default(self):
        p = self.probe()
        self.assertEqual(p.value("scale %d" % p.open(100, 100)), "100")


OWNER = r'''
import sys, time
from Xlib import X, display
from Xlib.protocol import event
d = display.Display()
w = d.screen().root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)
selection = d.intern_atom("CLIPBOARD")
w.set_selection_owner(selection, X.CurrentTime)
print("owning", flush=True)
mode = sys.argv[1]
while True:
    e = d.next_event()
    if e.type != X.SelectionRequest or mode == "silent":
        continue
    # "stall" starts an INCR transfer and never sends a piece.
    e.requestor.change_property(e.property, d.intern_atom("INCR"), 32, [100])
    e.requestor.send_event(event.SelectionNotify(time=e.time, requestor=e.requestor,
        selection=e.selection, target=e.target, property=e.property))
    d.flush()
'''


# An owner whose first transfer the viewer gives up on, and which still has a
# piece of it to send. The piece goes out while the next transfer is being
# answered, after the new value is written and before the viewer is told of it:
# the worst place for it, every time.
LATE_OWNER = r'''
import sys
from Xlib import X, display, error
from Xlib.protocol import event
d = display.Display()
w = d.screen().root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)
w.set_selection_owner(d.intern_atom("CLIPBOARD"), X.CurrentTime)
INCR, INTEGER = d.intern_atom("INCR"), d.intern_atom("INTEGER")
print("owning", flush=True)
mode = sys.argv[1]
gone = error.CatchError(error.BadWindow)
first, sent = None, 0

def notify(e):
    e.requestor.send_event(event.SelectionNotify(time=e.time, requestor=e.requestor,
        selection=e.selection, target=e.target, property=e.property))
    d.flush()

def piece(typ, form, data):
    first.requestor.change_property(first.property, typ, form, data, onerror=gone)
    d.flush()

while True:
    e = d.next_event()
    if e.type == X.SelectionRequest and first is None:
        first = e
        if mode == "silent":
            continue
        e.requestor.change_attributes(event_mask=X.PropertyChangeMask)
        e.requestor.change_property(e.property, INCR, 32, [100])
        notify(e)
    elif e.type == X.SelectionRequest:
        e.requestor.change_property(e.property, e.target, 8, b"fresh")
        piece(first.target, 8, b"stale")
        d.sync()
        # The late piece must not be an error: it would end an owner like xclip.
        if gone.get_error():
            e.requestor.change_property(e.property, e.target, 8, b"BadWindow")
        notify(e)
    elif (e.type == X.PropertyNotify and first is not None and e.state == X.PropertyDelete
            and e.window.id == first.requestor.id and e.atom == first.property):
        # Each deletion asks for a piece, until one that ends the transfer.
        if mode == "too_much" and sent <= 1 << 20:
            piece(first.target, 8, b"x" * 200000)
            sent += 200000
        elif mode == "wrong_type" and not sent:
            piece(INTEGER, 8, b"x")
            sent = 1
        elif mode == "wrong_format" and not sent:
            piece(first.target, 16, [0])
            sent = 1
'''


class Clipboard(Case):
    def read(self, p):
        said = p.value("getclip /tmp/got", timeout=20)
        if said == "none":
            return None
        with open("/tmp/got", "rb") as f:
            return f.read()

    def write(self, p, data):
        with open("/tmp/give", "wb") as f:
            f.write(data)
        return p.value("setclip /tmp/give") == "true"

    def copy(self, data, *argv):
        subprocess.run(["xclip", "-selection", "clipboard", "-i", *argv], input=data, check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def paste(self, *argv):
        return run("xclip", "-selection", "clipboard", "-o", *argv, timeout=15)

    def test_text_both_ways(self):
        p = self.probe()
        p.open(100, 100)
        self.assertIsNone(self.read(p))
        for text in [b"hello", "π ☃ 窓\nline".encode(), b"a\0b", b""]:
            with self.subTest(text=text):
                if text:
                    self.copy(text)
                    self.assertEqual(self.read(p), text)
                self.assertTrue(self.write(p, text))
                self.assertEqual(self.paste("-t", "UTF8_STRING") if text else b"", text)
        self.write(p, b"own")
        self.assertEqual(self.read(p), b"own")
        self.write(p, "café ☃".encode())
        self.assertEqual(self.paste("-t", "STRING"), b"caf\xe9 ?")
        targets = self.paste("-t", "TARGETS").split()
        self.assertIn(b"UTF8_STRING", targets)

    def test_large_text_goes_by_incr(self):
        p = self.probe()
        p.open(100, 100)
        text = bytes(range(32, 127)) * 11000
        text = text[:1 << 20]
        self.copy(text)
        self.assertEqual(self.read(p), text)
        self.assertTrue(self.write(p, text))
        self.assertEqual(self.paste(), text)
        # Twice at once, and the window still works afterwards.
        self.assertEqual(self.paste(), text)

    def test_too_much_or_not_text_is_refused(self):
        p = self.probe()
        p.open(100, 100)
        self.copy(b"x" * ((1 << 20) + 1))
        self.assertIsNone(self.read(p))
        self.assertFalse(self.write(p, b"x" * ((1 << 20) + 1)))
        self.copy(b"x" * (6 << 20))
        self.assertIsNone(self.read(p))
        self.copy(b"\xff\xfe\x80", "-t", "UTF8_STRING")
        self.assertIsNone(self.read(p))
        self.copy(b"\x89PNG", "-t", "image/png")
        self.assertIsNone(self.read(p))

    def test_a_bad_owner_cannot_hang_the_viewer(self):
        p = self.probe()
        p.open(100, 100)
        for mode in ["silent", "stall"]:
            owner = subprocess.Popen([sys.executable, "-c", OWNER, mode], stdout=subprocess.PIPE)
            self.assertEqual(owner.stdout.readline(), b"owning\n")
            began = time.monotonic()
            self.assertIsNone(self.read(p))
            self.assertLess(time.monotonic() - began, 3, mode)
            owner.kill()
            owner.wait()
        self.copy(b"fine again")
        self.assertEqual(self.read(p), b"fine again")

    def test_an_abandoned_transfer_cannot_answer_the_next(self):
        p = self.probe()
        p.open(100, 100)
        for mode in ["too_much", "wrong_type", "wrong_format", "stall", "silent"]:
            with self.subTest(mode=mode):
                owner = subprocess.Popen([sys.executable, "-c", LATE_OWNER, mode], stdout=subprocess.PIPE)
                try:
                    self.assertEqual(owner.stdout.readline(), b"owning\n")
                    # Another form is tried at once after a wrong type.
                    if mode != "wrong_type":
                        self.assertIsNone(self.read(p))
                    self.assertEqual(self.read(p), b"fresh")
                finally:
                    owner.kill()
                    owner.wait()
                    owner.stdout.close()

    def windows(self):
        # The root's children only: a walk fails if an old xclip leaves during it.
        return len(self.root.query_tree().children)

    def test_giving_up_does_not_end_the_owner(self):
        p = self.probe()
        p.open(100, 100)
        owner = subprocess.Popen(["xclip", "-quiet", "-selection", "clipboard", "-i"],
                                 stdin=subprocess.PIPE, stderr=subprocess.DEVNULL)
        try:
            owner.stdin.write(b"x" * (6 << 20))
            owner.stdin.close()
            self.until(lambda: self.x.get_selection_owner(self.atom("CLIPBOARD")) != X.NONE, "xclip")
            self.assertIsNone(self.read(p))
            time.sleep(0.5)
            self.assertIsNone(owner.poll())
        finally:
            owner.kill()
            owner.wait()

    def test_transfer_windows_do_not_pile_up(self):
        # Without the window manager, which is still adding windows of its own.
        self.wm.terminate()
        self.wm.wait(10)
        p = self.probe()
        self.copy(b"x" * (1 << 20))
        self.assertIsNotNone(self.read(p))
        before = self.windows()
        for _ in range(20):
            self.assertIsNotNone(self.read(p))
        self.assertEqual(self.windows(), before)
        self.copy(b"\x89PNG", "-t", "image/png")
        # xclip can return before it owns the clipboard, and has a window.
        self.until(lambda: self.read(p) is None, "the new owner")
        before = self.windows()
        for _ in range(20):
            self.assertIsNone(self.read(p))
        # Two forms are tried each time, and 16 windows at most are kept.
        self.assertLessEqual(self.windows(), before + 16)

    # Other programs reading from the viewer.

    def requestor(self):
        return self.root.create_window(0, 0, 1, 1, 0, X.CopyFromParent)

    def ask(self, w, target="UTF8_STRING"):
        """Asks for the clipboard on w's property; the property of the answer."""
        w.convert_selection(self.atom("CLIPBOARD"), self.atom(target), self.atom("T"), X.CurrentTime)
        self.x.flush()

        def answered():
            while self.x.pending_events():
                e = self.x.next_event()
                if e.type == X.SelectionNotify and e.requestor.id == w.id:
                    return [e.property]

        return self.until(answered, "an answer")[0]

    def destroy(self, w):
        # Not w.destroy(), which gives the next window the same id.
        xrequest.DestroyWindow(display=self.x.display, window=w.id)
        self.x.sync()

    def held(self, w):
        found = w.get_full_property(self.atom("T"), X.AnyPropertyType, sizehint=1 << 20)
        return None if found is None else (found.property_type, found.value)

    def delete(self, w):
        w.delete_property(self.atom("T"))
        self.x.sync()

    def part(self, w):
        """Deletes the property, which asks for the next part, and takes it."""
        self.delete(w)
        return bytes(self.until(lambda: self.held(w), "a part")[1])

    def rest(self, w):
        parts = []
        while True:
            parts.append(self.part(w))
            if not parts[-1]:
                self.delete(w)
                return b"".join(parts)

    def start_large(self, w):
        self.assertNotEqual(self.ask(w), X.NONE)
        self.assertEqual(self.held(w)[0], self.atom("INCR"))

    def nothing_more(self, w):
        """The property, deleted as any reader does, must stay empty."""
        self.delete(w)
        time.sleep(0.3)
        self.assertIsNone(self.held(w) and (len(self.held(w)[1]), bytes(self.held(w)[1][:8])))

    OLD = b"old " * (1 << 18)

    def offering(self):
        p = self.probe()
        p.open(100, 100)
        self.assertTrue(self.write(p, self.OLD))
        return p

    def test_a_short_value_ends_an_abandoned_send(self):
        p = self.offering()
        for parts in [0, 1]:
            with self.subTest(parts=parts):
                self.assertTrue(self.write(p, self.OLD))
                w = self.requestor()
                self.start_large(w)
                for _ in range(parts):
                    self.part(w)
                self.assertTrue(self.write(p, b"new"))
                self.assertNotEqual(self.ask(w), X.NONE)
                self.assertEqual(bytes(self.held(w)[1]), b"new")
                self.nothing_more(w)

    def test_a_refused_request_ends_an_abandoned_send(self):
        self.offering()
        w = self.requestor()
        self.start_large(w)
        self.assertEqual(self.ask(w, "image/png"), X.NONE)
        self.nothing_more(w)

    def test_a_second_large_request_replaces_an_abandoned_send(self):
        p = self.offering()
        w = self.requestor()
        self.start_large(w)
        self.part(w)
        new = b"new " * 50000
        self.assertTrue(self.write(p, new))
        self.start_large(w)
        self.assertEqual(self.rest(w), new)
        self.nothing_more(w)

    def test_one_requestor_giving_up_does_not_disturb_another(self):
        p = self.offering()
        one, two = self.requestor(), self.requestor()
        self.start_large(one)
        self.start_large(two)
        first = self.part(two)
        self.part(one)
        self.assertTrue(self.write(p, b"new"))
        self.assertNotEqual(self.ask(one), X.NONE)
        self.assertEqual(bytes(self.held(one)[1]), b"new")
        self.nothing_more(one)
        # What was being sent to the other is still the text it asked for.
        self.assertEqual(first + self.rest(two), self.OLD)

    def test_a_destroyed_requestor_is_forgotten(self):
        p = self.offering()
        # More than can be sent to at once.
        for _ in range(20):
            w = self.requestor()
            self.start_large(w)
            self.destroy(w)
        # One that has gone before the viewer answers it.
        w = self.requestor()
        w.convert_selection(self.atom("CLIPBOARD"), self.atom("UTF8_STRING"), self.atom("T"), X.CurrentTime)
        self.destroy(w)
        w = self.requestor()
        self.start_large(w)
        self.assertEqual(self.rest(w), self.OLD)
        # The viewer still answers.
        self.assertTrue(self.write(p, b"after"))
        self.assertEqual(self.paste(), b"after")

    def test_changes_are_counted_once(self):
        p = self.probe()
        p.open(100, 100)
        first = int(p.value("change"))
        p.take()
        self.copy(b"theirs")
        p.expect("ClipboardChanged")
        second = int(p.value("change"))
        self.assertEqual(second, first + 1)
        self.assertTrue(self.write(p, b"ours"))
        self.assertEqual(int(p.value("change")), second + 1)
        self.assertEqual(p.take("ClipboardChanged", 0.5), [], "our own write is not another program's")
        self.assertEqual(int(p.value("change")), second + 1)
        self.copy(b"theirs again")
        p.expect("ClipboardChanged")
        self.assertEqual(int(p.value("change")), second + 2)


def cpu_seconds(pid):
    with open("/proc/%d/stat" % pid) as f:
        fields = f.read().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")


class Waiting(Case):
    def test_idle_uses_almost_no_cpu(self):
        p = self.probe()
        self.shown(p, 1920, 1080)
        time.sleep(1)
        before, cpu = int(p.value("waits")), cpu_seconds(p.p.pid)
        time.sleep(5)
        used = cpu_seconds(p.p.pid) - cpu
        waits = int(p.value("waits")) - before
        print("\n    idle for 5 s: %.3f s of CPU, %d calls of wait(20)" % (used, waits))
        self.assertLess(used, 0.1)
        # Each call sleeps its 20 ms.
        self.assertLess(waits, 260)

    def test_server_going_away_is_reported(self):
        p = self.probe()
        self.shown(p)
        self.kill_server()
        p.expect(r"DisplayLost \{ why: the connection to the display was lost")
        self.assertEqual(p.p.wait(5), 0, "the probe ends by itself")

    def test_server_going_away_during_drawing(self):
        p = self.probe()
        id, window = self.shown(p)
        p.p.stdin.write(b"bench %d 3840 2160 2000\n" % id)
        time.sleep(0.5)
        self.kill_server()
        p.expect("DisplayLost", 20)
        self.assertEqual(p.p.wait(10), 0, "no SIGPIPE")

    def test_no_display(self):
        os.environ["DISPLAY"] = ":4321"
        p = self.probe()
        p.expect(r"DisplayLost \{ why: cannot connect to the X display")

    def test_wrong_cookie_and_right(self):
        number = os.environ["DISPLAY"][1:]
        self.server.kill()
        self.server.wait()
        cookie = "0123456789abcdef0123456789abcdef"
        run("xauth", "-f", "/tmp/auth", "add", ":" + number, ".", cookie)
        self.server = subprocess.Popen(["Xvfb", ":" + number, "-auth", "/tmp/auth"], stderr=subprocess.DEVNULL)
        self.until(lambda: os.path.exists("/tmp/.X11-unix/X" + number), "Xvfb")
        time.sleep(0.5)
        p = self.probe()
        p.expect("DisplayLost")
        os.environ["XAUTHORITY"] = "/tmp/auth"
        try:
            p = self.probe()
            p.open(100, 100)
        finally:
            del os.environ["XAUTHORITY"]

class Timing(Case):
    """Not assertions of speed, only figures: draws that fit and draws that are
    scaled. Each includes a round trip, so the server has read the pixels."""

    def test_draw_times(self):
        p = self.probe()
        id, window = self.shown(p)
        for window_size, picture in [((1920, 1080), (1920, 1080)), ((3840, 2160), (3840, 2160)),
                                     ((3840, 2160), (1920, 1080)), ((3839, 2159), (1920, 1080)),
                                     ((2880, 1620), (1920, 1080)), ((1920, 1080), (1280, 720))]:
            p.command("resize %d %d %d" % (id, *window_size))
            self.until(lambda: self.size(window) == window_size, "size")
            took = p.value("bench %d %d %d 20" % (id, *picture), timeout=120)
            print("\n    %s: picture %dx%d in window %dx%d: %s" % (type(self).__name__, *picture, *window_size, took))


class TimingWithoutSharedMemory(Timing):
    server_options = ["-extension", "MIT-SHM"]


if __name__ == "__main__":
    unittest.main(verbosity=2)
