"""Detach the disk images whose files are inside DIRECTORY, and no others.

Usage: detach-images.py DIRECTORY

scripts/make-dmg builds in a new temporary directory, so an image in there is
its own, whatever the volume is called.
"""
import os
import plistlib
import re
import subprocess
import sys


def main(directory):
    inside = os.path.realpath(directory) + os.sep
    info = plistlib.loads(subprocess.check_output(["/usr/bin/hdiutil", "info", "-plist"]))
    failed = 0
    for image in info["images"]:
        if not os.path.realpath(image["image-path"]).startswith(inside):
            continue
        # Detaching the whole disk takes its volumes with it.
        disks = [
            entity["dev-entry"]
            for entity in image["system-entities"]
            if re.fullmatch(r"/dev/disk\d+", entity["dev-entry"])
        ]
        if disks and subprocess.call(["/usr/bin/hdiutil", "detach", "-quiet", "-force", disks[0]]):
            print(f"Could not detach {disks[0]}.", file=sys.stderr)
            failed = 1
    return failed


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
