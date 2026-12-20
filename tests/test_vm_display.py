"""Regression coverage for matching the headless VM monitor to the Mac display."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location(
    "vm_apps", Path(__file__).resolve().parents[1] / "crates/omsubsys-core/src/remote/vm_apps.py"
)
vm_apps = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vm_apps)


class VmDisplayTests(unittest.TestCase):
    def test_scales_active_vm_monitor_and_checks_readback(self):
        before = [{"name": "Virtual-1", "focused": True, "width": 1920,
                   "height": 1080, "scale": 1}]
        after = [{**before[0], "scale": 0.75}]
        with patch.object(vm_apps, "desktop_environment"), patch.object(
            vm_apps.subprocess, "check_output", side_effect=[
                json.dumps(before).encode(), b"ok\n", json.dumps(after).encode()
            ]
        ) as command:
            vm_apps.match_host_display("2560x1440")
        self.assertEqual(
            command.call_args_list[1].args[0],
            ["hyprctl", "eval", 'hl.monitor({ output = "Virtual-1", '
             'mode = "1920x1080", position = "auto", scale = 0.75 })'],
        )

    def test_prefers_focused_monitor_and_falls_back_to_first(self):
        first = {"name": "First", "width": 1440, "height": 900, "scale": 1}
        second = {**first, "name": "Second"}
        for focused, expected in [(True, "Second"), (False, "First")]:
            monitors = json.dumps([first, {**second, "focused": focused}]).encode()
            with self.subTest(focused=focused), patch.object(
                vm_apps, "desktop_environment"
            ), patch.object(
                vm_apps.subprocess, "check_output", side_effect=[monitors, b"ok", monitors]
            ) as command:
                vm_apps.match_host_display("1440x900")
                self.assertIn(f'output = "{expected}"', command.call_args_list[1].args[0][2])

    def test_empty_monitor_list_stops_before_changing_display(self):
        with patch.object(vm_apps, "desktop_environment"), patch.object(
            vm_apps.subprocess, "check_output", return_value=b"[]"
        ) as command:
            with self.assertRaisesRegex(RuntimeError, "no active display"):
                vm_apps.match_host_display("1440x900")
            command.assert_called_once()

    def test_rejects_a_monitor_that_did_not_resize(self):
        monitor = [{"name": "Virtual-1", "focused": True, "width": 1920,
                    "height": 1080, "scale": 1}]
        with patch.object(vm_apps, "desktop_environment"), patch.object(
            vm_apps.subprocess, "check_output", side_effect=[
                json.dumps(monitor).encode(), b"ok\n", json.dumps(monitor).encode()
            ]
        ):
            with self.assertRaisesRegex(RuntimeError, "could not match"):
                vm_apps.match_host_display("2560x1440")

    def test_chrome_uses_one_pixel_per_mac_point_despite_guest_hidpi(self):
        # Omarchy's desktop can use 2x GTK scaling even with monitor scale 1.
        # The bridge forwards X11 pixels as Mac points, so Chrome must use 1x.
        with tempfile.TemporaryDirectory() as directory, patch.object(
            vm_apps, "desktop_environment"
        ), patch.object(
            vm_apps, "chrome_window", side_effect=[False, True, True]
        ), patch.object(vm_apps.subprocess, "run") as launch, patch.dict(
            vm_apps.os.environ, {"GDK_SCALE": "2"}
        ):
            vm_apps.chrome_entry("open", "google-chrome.desktop", [], Path(directory))
        self.assertIn("--force-device-scale-factor=1", launch.call_args.args[0])

    def test_rejects_invalid_or_excessive_dimensions(self):
        with patch.object(vm_apps, "desktop_environment") as environment:
            for size in ("0x900", "99999x900", "1440x900;echo bad", "1440x900\n"):
                with self.assertRaises(ValueError):
                    vm_apps.match_host_display(size)
            environment.assert_not_called()


if __name__ == "__main__":
    unittest.main()
