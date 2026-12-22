"""Adapt stock Omarchy Chrome launchers to the X11 bridge."""
import configparser
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

SYSTEMD_RUN = ["systemd-run", "--user", "--quiet", "--collect"]
CHROME = Path("/opt/google/chrome/chrome")
CHROME_LAUNCHER = "/usr/bin/google-chrome-stable"
DESKTOP_COMMAND_TIMEOUT = 5


def desktop_command(app_id, data_dirs):
    if Path(app_id).name != app_id:
        return ""
    for directory in data_dirs:
        entry = directory / "applications" / app_id
        if entry.is_file():
            parser = configparser.ConfigParser(interpolation=None, strict=False)
            try:
                parser.read(entry, encoding="utf-8")
                return parser.get("Desktop Entry", "Exec", fallback="")
            except (configparser.Error, UnicodeError):
                return ""
    return ""


def chrome_args(app_id, data_dirs):
    command = desktop_command(app_id, data_dirs)
    if app_id == "google-chrome.desktop" and re.fullmatch(
        r"(?:/usr/bin/)?google-chrome-stable(?: %[uUfF])?", command
    ):
        return []
    web_app = re.fullmatch(
        r'(?:/usr/bin/)?omarchy-launch-webapp (https?://[^\s"\'\\%]+)', command
    )
    default_browser = re.fullmatch(
        r"(?:/usr/bin/)?omarchy-launch-browser(?: %[uUfF])?", command
    )
    if not (web_app or default_browser):
        return None
    browser = subprocess.run(
        ["omarchy-cmd-default-browser"], capture_output=True, text=True,
        check=False, timeout=DESKTOP_COMMAND_TIMEOUT,
    )
    if browser.stdout.strip() != "google-chrome.desktop":
        return None
    if web_app:
        return ["--app=" + web_app[1]]
    return []


def desktop_environment():
    output = subprocess.check_output(
        SYSTEMD_RUN + ["--pipe", "--wait", "/usr/bin/env", "-0"],
        stdin=subprocess.DEVNULL, timeout=DESKTOP_COMMAND_TIMEOUT,
    )
    for field in output.split(b"\0"):
        key, _, value = field.partition(b"=")
        if key in (
            b"DISPLAY", b"XAUTHORITY", b"HYPRLAND_INSTANCE_SIGNATURE",
            b"XDG_RUNTIME_DIR", b"DBUS_SESSION_BUS_ADDRESS",
        ):
            os.environb[key] = value


def chrome_window(window_class):
    output = subprocess.check_output(["hyprctl", "-j", "clients"], stdin=subprocess.DEVNULL, timeout=DESKTOP_COMMAND_TIMEOUT)
    return any(
        window["xwayland"] and window["class"] == window_class for window in json.loads(output)
    )


def active_monitor():
    monitors = json.loads(subprocess.check_output(
        ["hyprctl", "-j", "monitors"], stdin=subprocess.DEVNULL, timeout=DESKTOP_COMMAND_TIMEOUT,
    ))
    monitor = next((m for m in monitors if m.get("focused")), None)
    if monitor is None:
        monitor = next(iter(monitors), None)
    if monitor is None:
        raise RuntimeError("The VM has no active display")
    return monitor


def match_host_display(size):
    if not re.fullmatch(r"[0-9]{3,4}x[0-9]{3,4}", size):
        raise ValueError("Invalid host display size")
    width, height = map(int, size.split("x"))
    if not (640 <= width <= 8192 and 480 <= height <= 8192):
        raise ValueError("Invalid host display size")
    desktop_environment()
    monitor = active_monitor()
    # Scale the current mode because the virtual GPU may not offer the Mac's
    # resolution. On Lua-based Hyprland, "keyword monitor" exits 0 even on error.
    scale = round(min(monitor["width"] / width, monitor["height"] / height), 4)
    if not 0.5 <= scale <= 4:
        raise RuntimeError("The VM display cannot match the host screen")
    rule = (
        "hl.monitor({ output = " + json.dumps(monitor["name"]) +
        ", mode = " + json.dumps(f'{monitor["width"]}x{monitor["height"]}') +
        f", position = \"auto\", scale = {scale} }})"
    )
    response = subprocess.check_output(
        ["hyprctl", "eval", rule], stdin=subprocess.DEVNULL, timeout=DESKTOP_COMMAND_TIMEOUT,
    )
    if response.strip() != b"ok":
        raise RuntimeError("The VM rejected the host display size")
    updated = active_monitor()
    if (abs(updated["width"] / updated["scale"] - width) > 2 or
            abs(updated["height"] / updated["scale"] - height) > 2):
        raise RuntimeError("The VM could not match the host display size")


def chrome_entry(action, app_id, args, data_home):
    # One profile and X11 class per launcher prevent Chrome from forwarding the
    # launch to a Wayland instance. The bridge verifies both class and executable.
    key = hashlib.sha256(app_id.encode()).hexdigest()[:24]
    window_class = "launchpad-" + key
    root = data_home / "omarchy-launchpad" / "vm-chrome" / key
    applications = root / "applications"
    applications.mkdir(parents=True, exist_ok=True)
    entry = applications / f"{window_class}.desktop"
    desktop_environment()
    if action == "open":
        with (root / "launch.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            if not entry.exists():
                # The bridge uses Exec to verify the window's process. If the
                # window closes before attachment, Exec must not open another.
                with tempfile.NamedTemporaryFile(
                    mode="w", dir=applications, delete=False
                ) as staged:
                    staged.write(
                        f"[Desktop Entry]\nType=Application\nName=Chrome\n"
                        f"Exec={CHROME} --version\nStartupWMClass={window_class}\n"
                    )
                os.replace(staged.name, entry)
            if not chrome_window(window_class):
                subprocess.run(
                    SYSTEMD_RUN + [
                        CHROME_LAUNCHER,
                        "--ozone-platform=x11",
                        # Guest HiDPI defaults can double Chrome's UI at monitor scale 1.
                        "--force-device-scale-factor=1",
                        "--user-data-dir=" + str(root / "profile"),
                        "--class=" + window_class,
                        "--no-first-run",
                        *args,
                    ],
                    stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL,
                    check=True,
                    timeout=DESKTOP_COMMAND_TIMEOUT,
                )
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline and not chrome_window(window_class):
                    time.sleep(0.25)
                if not chrome_window(window_class):
                    sys.exit("Chrome did not open an X11 window in the VM.")
    os.environ["XDG_DATA_HOME"] = str(root)
    return entry.name


def main():
    agent, action, *args = sys.argv[1:]
    if action == "open" and args and args[0].startswith("--host-display="):
        size = args.pop(0).split("=", 1)[1]
        try:
            match_host_display(size)
        except (ValueError, RuntimeError, OSError, subprocess.SubprocessError) as error:
            # An unsupported monitor mode must not prevent the app from opening.
            print(f"Could not match the VM display to the Mac: {error}", file=sys.stderr)
    data_home = Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")
    system_dirs = os.environ.get("XDG_DATA_DIRS") or "/usr/local/share:/usr/share"
    data_dirs = [data_home, *map(Path, system_dirs.split(":"))]
    if CHROME.is_file():
        try:
            chrome = chrome_args(args[-1], data_dirs)
        except (OSError, subprocess.SubprocessError):
            # A missing or unresponsive browser probe leaves the normal
            # desktop entry in charge of launching the default browser.
            chrome = None
        if chrome is not None:
            try:
                args[-1] = chrome_entry(action, args[-1], chrome, data_home)
            except (OSError, subprocess.SubprocessError) as error:
                sys.exit(f"Could not open Chrome in the VM: {error}")
    os.execv(agent, [agent, "--desktop", action, *args])


if __name__ == "__main__":
    main()
