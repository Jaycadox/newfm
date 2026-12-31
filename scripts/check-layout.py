"""Check every shared edge on the 1x headless output, including intersections."""
import sys
from PIL import Image

for name in sys.argv[1:]:
    image = Image.open(name).convert("RGB")
    width, height = image.size
    line = (52, 55, 56)
    for y in (34, 64, height - 29):
        for x in range(width):
            if image.getpixel((x, y)) != line:
                raise AssertionError(f"{name}: horizontal divider breaks at ({x}, {y})")
        for near in (y - 1, y + 1):
            pixels = sum(image.getpixel((x, near)) == line for x in range(width))
            if pixels > width // 15:
                raise AssertionError(f"{name}: double divider at y={near}")
    # Sidebar and pane boundaries have exactly one owner each.
    vertical = [x for x in range(width) if all(image.getpixel((x, y)) == line for y in range(height))]
    expected = [195, 196 + round((width - 196) / 2)] if name != "inspect.png" else [195, 196 + round((width - 196 - int(width * .30)) / 2), width - int(width * .30)]
    if name == "single.png":
        expected = [195]
    if vertical != expected:
        raise AssertionError(f"{name}: vertical lines at {vertical}, expected {expected}")
    print(f"{name}: {width} × {height}, all shared edges aligned")
