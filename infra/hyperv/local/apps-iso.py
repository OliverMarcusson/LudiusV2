"""Build read-only install media without connecting Windows guests to the internet."""
from pathlib import Path
import pycdlib

root = Path(__file__).resolve().parents[1] / "build" / "local"
media = pycdlib.PyCdlib()
media.new(interchange_level=3, joliet=3, vol_ident="LUDIUS_APPS")
names = {root: ""}
for index, path in enumerate([root / "office", *sorted((root / "office").rglob("*"))]):
    joliet = "/" + path.relative_to(root).as_posix()
    name = f"{names[path.parent]}/ITEM{index}"
    if path.is_dir():
        names[path] = name
        media.add_directory(name, joliet_path=joliet)
    elif path.name != "download.xml":
        media.add_file(str(path), name + ".BIN;1", joliet_path=joliet)
media.write(str(root / "apps.iso"))
media.close()
