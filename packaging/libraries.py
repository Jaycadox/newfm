"""Collect the ELF dependencies of the staged executables and plugins on Noble."""
from pathlib import Path
import re
import shutil
import subprocess
import sys

root = Path(sys.argv[1])
lib = root / "usr/lib"
# Keep the media stack out of the compositor and GPU driver's search path.
# In particular, loading a different libwayland-client can stall window creation.
ui = lib / "ui"
ui.mkdir()
sources = set()
# The dynamic loader and glibc must match the host. GPU drivers use host GL/Vulkan.
host = re.compile(r"lib(c|m|mvec|dl|pthread|rt|resolv|util|anl|nss_\w+)\.so\.\d+|lib(GL\w*|EGL|vulkan)\.so\.\d+")
for binary in list((root / "usr").rglob("*")):
    if not binary.is_file() or binary.is_symlink():
        continue
    with binary.open("rb") as f:
        if f.read(4) != b"\x7fELF":
            continue
    out = subprocess.check_output(["ldd", binary], text=True)
    for line in out.splitlines():
        if "not found" in line:
            sys.exit(f"{binary}: {line}")
        if " => /" not in line:
            continue
        soname, path, *_ = line.replace(" => ", " ").split()
        if host.fullmatch(soname):
            continue
        if binary.name == "newfm":
            (ui / soname).symlink_to("../" + soname)
        sources.add(path)
        if not (lib / soname).exists():
            shutil.copy2(path, lib / soname)
    # DT_RPATH is inherited by indirect dependencies, including dlopen(libmpv).
    # Keep LD_LIBRARY_PATH untouched for external apps and shells.
    if binary.parent == root / "usr/bin":
        subprocess.run(["patchelf", "--force-rpath", "--set-rpath",
                        "$ORIGIN/../lib/ui" if binary.name == "newfm" else "$ORIGIN/../lib",
                        binary], check=True)

# Load playback and PDF libraries by soname only in their respective consumers.
for name in ("libmpv.so.2", "libpoppler-glib.so.8", "libarchive.so.13"):
    plugin = (lib / name).rename(ui / name)
    subprocess.run(["patchelf", "--force-rpath", "--set-rpath", "$ORIGIN/..", plugin], check=True)

# Retain package notices without copying whole documentation trees.
files = {str(Path(path).resolve()) for path in sources}
for manifest in Path("/var/lib/dpkg/info").glob("*.list"):
    if files.isdisjoint(manifest.read_text(errors="replace").splitlines()):
        continue
    package = manifest.stem.split(":")[0]
    notice = Path("/usr/share/doc") / package / "copyright"
    if notice.is_file():
        shutil.copyfile(notice, root / "usr/share/licenses" / package)
