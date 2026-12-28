"""Compare a disk image's window layout with settings.py.

Usage: check-layout.py MOUNTED_VOLUME (in the environment of scripts/dmg-venv)
"""
import pathlib
import runpy
import sys

from ds_store import DSStore
from mac_alias import Alias


def main(volume):
    settings = runpy.run_path(
        str(pathlib.Path(__file__).with_name("settings.py")),
        init_globals={"defines": {"app": "omsubsys.app"}},
    )
    records = {}
    with DSStore.open(f"{volume}/.DS_Store", "r") as store:
        for entry in store:
            records[entry.filename, entry.code.decode()] = entry.value

    wrong = []

    def compare(what, found, expected):
        if found != expected:
            wrong.append(f"{what} is {found!r}, not {expected!r}")

    (x, y), (width, height) = settings["window_rect"]
    window = records.get((".", "bwsp"), {})
    compare("the window", window.get("WindowBounds"), f"{{{{{x}, {y}}}, {{{width}, {height}}}}}")
    for key, setting in [
        ("ShowToolbar", "show_toolbar"),
        ("ShowSidebar", "show_sidebar"),
        ("ShowStatusBar", "show_status_bar"),
        ("ShowTabView", "show_tab_view"),
        ("ShowPathbar", "show_pathbar"),
    ]:
        compare(key, window.get(key), settings[setting])

    views = {"icon-view": b"icnv", "list-view": b"Nlsv", "column-view": b"clmv"}
    compare("the view", records.get((".", "icvl")), views[settings["default_view"]])
    icons = records.get((".", "icvp"), {})
    compare("the icon size", icons.get("iconSize"), settings["icon_size"])
    compare("the text size", icons.get("textSize"), settings["text_size"])
    compare("the arrangement", icons.get("arrangeBy"), settings["arrange_by"] or "none")
    picture = icons.get("backgroundImageAlias")
    compare(
        "the background",
        picture and Alias.from_bytes(picture).target.filename,
        ".background.tiff",
    )
    compare("the background type", icons.get("backgroundType"), 2)  # 2 is a picture
    for name, position in settings["icon_locations"].items():
        compare(f"the position of {name}", records.get((name, "Iloc")), position)

    for problem in wrong:
        print(f"Bad disk image: {problem}.", file=sys.stderr)
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
