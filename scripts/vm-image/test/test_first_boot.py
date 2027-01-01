#!/usr/bin/env python3
"""The guest's first boot: seed validation against the fixtures of
src/vmcontract, and recovery from power loss with the system commands faked.

    python3 scripts/vm-image/test/test_first_boot.py

Runs anywhere; it boots nothing."""
import importlib.machinery, importlib.util, json, os, pathlib, shutil, sys, tempfile, unittest
from unittest import mock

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


class PowerLoss(BaseException):
    pass


class Guest:
    """A guest disk and seed media in a scratch directory. Every change counts
    as one operation; power fails before operation `fail_at`, and nothing after
    that takes effect."""

    def __init__(self, test):
        self.root = pathlib.Path(tempfile.mkdtemp())
        test.addCleanup(shutil.rmtree, self.root)
        self.media, self.state, self.homes = (self.root / n for n in ("media", "state/first-boot", "home"))
        for d in (self.media, self.homes, self.root / "ssh", self.root / "provisioning"):
            d.mkdir(parents=True)
        self.users, self.groups, self.started = set(), set(), []
        (self.root / "shadow").write_text("root:!:1::::::\n")
        self.operations, self.fail_at, self.dead = 0, None, False
        self.fail_command, self.failures, self.log = None, None, []
        self.fail_restart = False
        paths = {"MOUNT": self.media, "SIGNAL_DIR": self.state, "COMPLETE": self.state / "complete.json",
                 "ERROR": self.state / "error.json", "IN_PROGRESS": self.state / "in-progress.json",
                 "HOMES": self.homes, "SHADOW": self.root / "shadow", "HOST_KEY": self.root / "ssh/host_key",
                 "PROVISIONING": self.root / "provisioning", "SSHD_CONFIG": self.root / "ssh/conf",
                 "SUDOERS": self.root / "ssh/sudoers", "SUDOERS_STAGED": self.root / "ssh/sudoers.staged"}
        self.patches = [mock.patch.object(first_boot, k, str(v)) for k, v in paths.items()]
        self.patches.append(mock.patch.object(first_boot, "ACCOUNT_LOCKS", (str(self.root / "passwd.lock"),)))
        fakes = {"run": self.run, "exists": self.exists, "people": lambda: bool(self.users),
                 "find_seed": lambda wait: "seed" if self.attached else None,
                 "filesystem_type": lambda device: self.kind, "mount": self.mount, "umount": lambda: None,
                 "subprocess_run": lambda argv: self.step()}
        self.patches.append(mock.patch.object(first_boot.time, "sleep", lambda seconds: None))
        save = first_boot.save_marker
        fakes["save_marker"] = lambda marker: (self.log.append("marker " + marker["stage"]), save(marker))
        self.patches += [mock.patch.object(first_boot, k, v) for k, v in fakes.items()]
        for name in ("unlink", "rename", "chmod", "makedirs"):
            self.patches.append(mock.patch.object(first_boot.os, name, self.counted(getattr(os, name))))
        self.patches.append(mock.patch.object(first_boot.os, "sync", lambda: self.log.append("sync")))
        self.patches.append(mock.patch("builtins.print"))
        self.attached, self.kind = True, "vfat"
        self.seed((fixtures / "seed.json").read_text())

    def seed(self, text):
        (self.media / "seed.json").write_text(text)
        (self.media / "ssh_host_ed25519_key").write_text(
            json.loads((fixtures / "seed.json").read_text())["guest_host_key"]["public_key"])

    def step(self):
        if not self.dead:
            self.operations += 1
            self.dead = self.operations == self.fail_at
        if self.dead:
            raise PowerLoss

    def counted(self, real):
        def call(*args, **kw):
            self.step()
            return real(*args, **kw)
        return call

    def mount(self, device, options):
        return True

    def exists(self, database, name):
        return name in (self.users if database == "passwd" else self.groups)

    def run(self, stage, code, *argv, **kw):
        self.step()
        command = os.path.basename(argv[0])
        self.log.append(" ".join([command, *argv[1:2]]))
        if command == self.fail_command and self.failures != 0:
            if self.failures:
                self.failures -= 1
            raise first_boot.Failure(stage, code, command + " failed")
        if command == "ssh-keygen":
            return pathlib.Path(argv[-1]).read_text()
        if command == "userdel":
            self.users.discard(argv[-1])
        elif command == "groupdel":
            self.groups.discard(argv[-1])
        elif command == "provision-account":
            self.account(argv[1], kw)
        elif command == "sshd":
            return ("pubkeyauthentication yes\npasswordauthentication no\nkbdinteractiveauthentication no\n"
                    "permitrootlogin no\nhostkey /etc/ssh/ssh_host_ed25519_key\n")
        elif command == "systemctl" and argv[1] == "restart":
            if self.fail_restart:
                raise first_boot.Failure(stage, code, "sshd did not start")
            # The condition on sshd.service.
            assert (self.state / "complete.json").exists(), "sshd started before completion"
            self.started.append(True)
        return ""

    def account(self, user, kw):
        """useradd and what follows it, each stage interruptible."""
        assert kw["umask"] == 0o022
        assert user not in self.users and user not in self.groups, "useradd would fail"
        home = self.homes / user
        assert not home.exists(), "useradd would not fill an existing home"
        self.groups.add(user)
        self.step()
        self.users.add(user)
        self.step()
        (home / ".ssh").mkdir(parents=True)
        self.step()
        shutil.copy(self.root / "provisioning/authorized_keys", home / ".ssh/authorized_keys")
        self.step()
        (self.root / "shadow").write_text("root:!:1::::::\n%s:%s:1::::::\n" % (user, kw["input"].strip()))

    def boot(self, fail_at=None):
        """One boot's first-boot run: its exit status, or None if power failed."""
        self.operations, self.fail_at, self.dead = 0, fail_at, False
        for patch in self.patches:
            patch.start()
        try:
            return first_boot.main()
        except PowerLoss:
            return None
        finally:
            for patch in reversed(self.patches):
                patch.stop()

    def signals(self):
        return {p.name: json.loads(p.read_text()) for p in self.state.glob("*.json")}


class Interrupted(unittest.TestCase):
    def assert_complete(self, guest):
        signals = guest.signals()
        self.assertEqual(list(signals), ["complete.json"])
        self.assertEqual(signals["complete.json"]["provisioning_id"], ID)
        self.assertEqual(list(guest.media.iterdir()), [])
        self.assertEqual(guest.users, {"dev"})
        self.assertTrue((guest.root / "ssh/host_key").exists())
        self.assertFalse((guest.root / "ssh/host_key.seed").exists())

    def test_uninterrupted(self):
        guest = Guest(self)
        self.assertEqual(guest.boot(), 0)
        self.assert_complete(guest)
        self.assertEqual(guest.started, [True])

    def test_power_loss_before_every_operation(self):
        whole = Guest(self)
        whole.boot()
        self.assertGreater(whole.operations, 20)
        for n in range(1, whole.operations + 1):
            with self.subTest(n):
                guest = Guest(self)
                self.assertIsNone(guest.boot(fail_at=n))
                self.assertIn(guest.boot(), (0,))
                self.assert_complete(guest)

    def test_power_loss_twice(self):
        for first in range(1, 40, 3):
            with self.subTest(first):
                guest = Guest(self)
                guest.boot(fail_at=first)
                guest.boot(fail_at=7)
                guest.boot()
                self.assert_complete(guest)

    def part_way(self):
        guest = Guest(self)
        whole = Guest(self)
        whole.boot()
        guest.boot(fail_at=whole.operations // 2)
        self.assertTrue((guest.state / "in-progress.json").exists())
        return guest

    def test_another_seed_is_refused_and_the_first_still_resumes(self):
        guest = self.part_way()
        other = "9a1b2c3d-4e5f-4a6b-8c7d-0123456789ab"
        for text in ((fixtures / "seed.json").read_text().replace(ID, other),
                     (fixtures / "seed.json").read_text().replace('"omarchy"', '"other"')):
            guest.seed(text)
            self.assertEqual(guest.boot(), 1)
            signals = guest.signals()
            self.assertEqual(signals["error.json"]["code"], "other-seed-in-progress")
            self.assertEqual(signals["error.json"]["provisioning_id"], first_boot.json.loads(text)["provisioning_id"])
            self.assertNotIn("complete.json", signals)
            self.assertEqual(list(guest.media.iterdir()), [])
            self.assertEqual(guest.started, [])
        guest.seed((fixtures / "seed.json").read_text())
        self.assertEqual(guest.boot(), 0)
        self.assert_complete(guest)

    def test_media_gone_after_an_interruption(self):
        guest = self.part_way()
        guest.attached = False
        self.assertEqual(guest.boot(), 1)
        self.assertEqual(guest.signals()["error.json"]["code"], "seed-missing")
        guest.attached = True
        self.assertEqual(guest.boot(), 0)
        self.assert_complete(guest)

    def test_media_that_is_not_fat(self):
        guest = Guest(self)
        guest.kind = "iso9660"
        self.assertEqual(guest.boot(), 1)
        self.assertEqual(guest.signals()["error.json"]["code"], "seed-media-unsupported")
        self.assertEqual(guest.users, set())

    def test_a_failed_step_is_final(self):
        for command, stage in (("ssh-keygen", "import-host-key"), ("provision-account", "create-account"),
                               ("visudo", "sudo-credential")):
            with self.subTest(command):
                guest = Guest(self)
                guest.fail_command = command
                self.assertEqual(guest.boot(), 1)
                self.assertEqual(list(guest.signals()), ["error.json"])
                self.assertEqual(guest.signals()["error.json"]["stage"], stage)
                self.assertEqual(list(guest.media.iterdir()), [])
                guest.fail_command = None
                guest.seed((fixtures / "seed.json").read_text())
                self.assertEqual(guest.boot(), 1)
                self.assertEqual(list(guest.signals()), ["error.json"])
                self.assertEqual(guest.started, [])

    def test_sync_before_the_steps_are_marked_done(self):
        guest = Guest(self)
        guest.boot()
        between = guest.log[guest.log.index("systemctl enable"):guest.log.index("marker finish")]
        self.assertIn("sync", between)

    def test_a_seed_json_that_does_not_read_is_kept(self):
        good = (fixtures / "seed.json").read_text()
        for name, text in (("unparsable", good[:40]), ("empty", ""), ("unreadable", None)):
            with self.subTest(name):
                guest = self.part_way()
                manifest = guest.media / "seed.json"
                manifest.unlink()
                if text is None:
                    manifest.mkdir()
                else:
                    manifest.write_text(text)
                self.assertEqual(guest.boot(), 1)
                self.assertEqual(guest.signals()["error.json"]["provisioning_id"], ID)
                self.assertTrue(manifest.exists())
                self.assertTrue((guest.media / "ssh_host_ed25519_key").exists())
                manifest.rmdir() if text is None else manifest.unlink()
                manifest.write_text(good)
                self.assertEqual(guest.boot(), 0)
                self.assert_complete(guest)

    def test_a_host_key_that_does_not_read_on_resume_is_kept(self):
        for name in ("unreadable", "missing"):
            with self.subTest(name):
                guest = self.part_way()
                key = guest.media / "ssh_host_ed25519_key"
                good = key.read_text()
                if name == "missing":
                    key.unlink()
                else:
                    key.chmod(0)
                self.assertEqual(guest.boot(), 1)
                self.assertEqual(guest.signals()["error.json"]["code"], "seed-unreadable")
                self.assertTrue((guest.media / "seed.json").exists())
                if name == "unreadable":
                    key.chmod(0o600)
                key.write_text(good)
                self.assertEqual(guest.boot(), 0)
                self.assert_complete(guest)

    def test_a_command_that_fails_once_or_twice_is_retried(self):
        for command in ("ufw", "systemctl"):
            with self.subTest(command):
                guest = Guest(self)
                guest.fail_command, guest.failures = command, 2
                self.assertEqual(guest.boot(), 0)
                self.assert_complete(guest)

    def test_a_command_that_keeps_failing_leaves_the_disk_resumable(self):
        for command, code, seed_left in (("ufw", "firewall-failed", True),
                                         ("systemctl", "sshd-start-failed", True),
                                         ("restart", "sshd-start-failed", False)):
            with self.subTest(command):
                guest = Guest(self)
                if command == "restart":
                    # Only once every other step is done.
                    guest.fail_restart = True
                else:
                    guest.fail_command = command
                self.assertEqual(guest.boot(), 1)
                signals = guest.signals()
                self.assertEqual(signals["error.json"]["code"], code)
                self.assertEqual(sorted(signals), ["error.json", "in-progress.json"])
                self.assertEqual(bool(list(guest.media.iterdir())), seed_left)
                self.assertEqual(guest.users, {"dev"})
                self.assertEqual(guest.started, [])
                guest.fail_command, guest.fail_restart = None, False
                self.assertEqual(guest.boot(), 0)
                self.assert_complete(guest)

    def test_account_locks_cover_subordinate_ids(self):
        self.assertTrue({"/etc/subuid.lock", "/etc/subgid.lock"} <= set(first_boot.ACCOUNT_LOCKS))

    def test_a_username_in_the_image_is_not_taken_over(self):
        guest = Guest(self)
        guest.groups.add("dev")
        self.assertEqual(guest.boot(), 1)
        self.assertEqual(guest.signals()["error.json"]["code"], "username-taken")
        self.assertEqual(guest.groups, {"dev"})


ID = json.loads((fixtures / "seed.json").read_text())["provisioning_id"]


if __name__ == "__main__":
    unittest.main()
