"""The Mac side of `scripts/try-blood --wayland HOST`.

The client cannot show native Wayland windows, so this checks the trial's
Wayland agent directly and read-only: it lists the windows, takes one frame of
the one you pick and saves it as a picture. No input is sent.

    try-wayland.py PICTURE.png -- COMMAND...   COMMAND runs the agent on the host
"""
import struct
import subprocess
import sys
import threading
import zlib

HEADER = struct.Struct("<4sHHIIQQ")
HELLO, WINDOW, DESTROY, FRAME, ERROR = 1, 2, 3, 4, 8
CAPTURE = 1
LIMIT = 32 * 1024 * 1024


def read_packet(stream):
    head = stream.read(HEADER.size)
    if not head:
        return None
    if len(head) != HEADER.size:
        raise ValueError("the agent's answer ends in the middle of a header")
    magic, version, kind, length, _, generation, window = HEADER.unpack(head)
    if magic != b"SEAM" or version != 1 or length > LIMIT:
        raise ValueError("the agent's answer is not protocol version 1")
    payload = stream.read(length)
    if len(payload) != length:
        raise ValueError("the agent's answer ends in the middle of a message")
    return kind, generation, window, payload


def png(width, height, rgba):
    def chunk(name, data):
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))

    row = width * 4
    lines = b"".join(b"\0" + rgba[y * row:(y + 1) * row] for y in range(height))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(lines, 6)) + chunk(b"IEND", b""))


def catalogue(command):
    done = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, timeout=30)
    if done.returncode != 0:
        raise ValueError("the agent could not list the windows")
    windows = []
    offset, data = 0, done.stdout
    while offset + HEADER.size <= len(data):
        _, _, kind, length, _, _, window = HEADER.unpack_from(data, offset)
        payload = data[offset + HEADER.size:offset + HEADER.size + length]
        offset += HEADER.size + length
        if kind == WINDOW:
            width, height = struct.unpack_from("<II", payload)
            windows.append((window, width, height, payload[8:].decode("utf-8", "replace")))
    return windows


def first_frame(command, window):
    agent = subprocess.Popen(command + ["--window", str(window)], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    deadline = threading.Timer(30, agent.kill)
    deadline.start()
    try:
        while True:
            packet = read_packet(agent.stdout)
            if packet is None:
                raise ValueError("the agent stopped before sending a frame")
            kind, generation, identity, payload = packet
            if kind == HELLO:
                agent.stdin.write(HEADER.pack(b"SEAM", 1, HELLO, 4, 0, generation, 0) + struct.pack("<I", CAPTURE))
                agent.stdin.flush()
            elif kind == FRAME:
                width, height = struct.unpack_from("<II", payload)
                if len(payload) != 8 + width * height * 4:
                    raise ValueError("the frame has the wrong size")
                return width, height, payload[8:]
            elif kind in (ERROR, DESTROY):
                raise ValueError("the agent ended the session: " + payload.decode("utf-8", "replace"))
    finally:
        deadline.cancel()
        agent.kill()
        agent.wait()


def main(argv):
    if len(argv) < 4 or argv[2] != "--":
        sys.exit("Usage: try-wayland.py PICTURE.png -- COMMAND...")
    picture, command = argv[1], argv[3:]
    windows = catalogue(command)
    print(f"wayland: {len(windows)} windows listed")
    if not windows:
        sys.exit("wayland: no windows to capture; open one on the host and try again")
    # Titles can hold anything: they go to the terminal only, never to the logs.
    for number, (_, width, height, title) in enumerate(windows, 1):
        shown = "".join(c if c.isprintable() else "?" for c in title)
        print(f"  {number}. {width}x{height}  {shown}", file=sys.stderr)
    print("Number of the window to capture [1]: ", end="", file=sys.stderr, flush=True)
    line = sys.stdin.readline()
    if not line:
        sys.exit("wayland: no answer, so no window was captured")
    choice = line.strip() or "1"
    if not choice.isdigit() or not 1 <= int(choice) <= len(windows):
        sys.exit("wayland: no such window")
    width, height, rgba = first_frame(command, windows[int(choice) - 1][0])
    with open(picture, "wb") as out:
        out.write(png(width, height, rgba))
    print(f"wayland: captured one {width}x{height} frame")


if __name__ == "__main__":
    try:
        main(sys.argv)
    except (ValueError, OSError, subprocess.TimeoutExpired) as error:
        sys.exit(f"wayland: {error}")
