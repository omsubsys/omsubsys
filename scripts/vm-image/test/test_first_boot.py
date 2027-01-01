#!/usr/bin/env python3
"""The guest's seed validation against the fixtures of src/vmcontract.

    python3 scripts/vm-image/test/test_first_boot.py

Runs anywhere; it boots nothing."""
import importlib.machinery, importlib.util, json, pathlib, sys, unittest

sys.dont_write_bytecode = True
root = pathlib.Path(__file__).resolve().parents[3]
fixtures = root / "src/vmcontract/fixtures/seed"
loader = importlib.machinery.SourceFileLoader("first_boot", str(root / "scripts/vm-image/guest/first-boot"))
first_boot = importlib.util.module_from_spec(importlib.util.spec_from_loader("first_boot", loader))
loader.exec_module(first_boot)


class Seed(unittest.TestCase):
    def valid(self):
        return json.loads((fixtures / "seed.json").read_text())

    def refused(self, data):
        with self.assertRaises(first_boot.Failure) as caught:
            first_boot.parse_seed(data)
        self.assertEqual(caught.exception.stage, "validate-seed")

    def changed(self, section, field, value):
        doc = self.valid()
        (doc[section] if section else doc)[field] = value
        self.refused(json.dumps(doc).encode())

    def test_valid_fixture(self):
        seed = first_boot.parse_seed((fixtures / "seed.json").read_bytes())
        self.assertEqual((seed["username"], seed["hostname"]), ("dev", "omarchy"))

    def test_invalid_fixtures(self):
        paths = sorted(fixtures.glob("invalid-*.json"))
        self.assertEqual(len(paths), 5)
        for path in paths:
            with self.subTest(path.name):
                self.refused(path.read_bytes())

    def test_unknown_and_repeated_fields(self):
        self.changed(None, "extra", 1)
        self.changed("guest", "password", "x")
        text = (fixtures / "seed.json").read_text()
        self.refused(text.replace('"schema_version": 1,', '"schema_version": 1, "schema_version": 1,').encode())

    def test_types(self):
        self.changed(None, "schema_version", True)
        self.changed(None, "schema_version", 1.0)
        self.changed("sshd", "enabled", 1)

    def test_names(self):
        for name in ("root", "Dev", "1dev", "a" * 32, "dev user", "dev\n"):
            with self.subTest(name):
                self.changed("guest", "username", name)
        for name in ("-a", "a-", "A", "a.b", "a" * 64, "a\n"):
            with self.subTest(name):
                self.changed("guest", "hostname", name)

    def test_keys(self):
        line = self.valid()["guest"]["authorized_ssh_public_key"]
        for bad in (" " + line, line + "\n", "command=\"x\" " + line, line.replace("ssh-ed25519", "ssh-rsa")):
            with self.subTest(bad):
                self.changed("guest", "authorized_ssh_public_key", bad)
        self.changed("guest_host_key", "public_key", line)
        # The identity point: a small-order key.
        self.assertTrue(first_boot.weak_or_noncanonical(b"\x01" + bytes(31)))

    def test_hash(self):
        good = self.valid()["sudo"]["password_hash"]
        for bad in ("hunter2", good.replace("$6$", "$5$"), good.replace("656000", "999"), good + "\n", good + ":x"):
            with self.subTest(bad):
                self.changed("sudo", "password_hash", bad)


if __name__ == "__main__":
    unittest.main()
