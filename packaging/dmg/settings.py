# How the disk image looks. dmgbuild (scripts/make-dmg) runs this file and
# writes the Finder layout itself, without Finder. `app` is passed with -D.
# Distances are in points; icon locations are icon centres, from the top left of
# the window. make-art.py draws the background to match.
import os.path

from mac_alias import Alias

# The background is recorded as an alias, which notes where the volume was
# mounted while building: "/Volumes/omsubsys 1" if another omsubsys image was
# already open. Record the usual path, so a local build matches CI's.
_alias_for_file = Alias.for_file


def _alias_at_usual_path(path):
    alias = _alias_for_file(path)
    alias.volume.posix_path = "/Volumes/omsubsys"
    alias.target.folder_name = "omsubsys"
    return alias


Alias.for_file = _alias_at_usual_path

name = os.path.basename(defines["app"])

format = "UDZO"
filesystem = "HFS+"
files = [defines["app"]]
symlinks = {"Applications": "/Applications"}
icon = "packaging/omsubsys.icns"  # the volume's icon
background = "packaging/dmg/background.png"  # with background@2x.png

window_rect = ((200, 200), (640, 432))  # includes the title bar
default_view = "icon-view"
show_toolbar = show_sidebar = show_status_bar = False
show_tab_view = show_pathbar = False
arrange_by = None
icon_size = 128
text_size = 13
icon_locations = {name: (170, 188), "Applications": (470, 188)}
