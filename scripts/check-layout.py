"""Check the shared tab strip and file pane edges on the 1x headless output, including intersections."""
import sys
from PIL import Image

for name in sys.argv[1:]:
    image = Image.open(name).convert("RGB")
    width, height = image.size
    line = (52, 55, 56)
    assert sum(image.getpixel((x, height - 29)) == line for x in range(196, width)) < width // 2, "file footer returned"
    for y in (34, 64):
        # Only the tab strip spans the full window. Places scrolls to the bottom.
        start = 0 if y == 34 else 195
        if start:
            assert image.getpixel((12, y)) != line, f"{name}: redundant sidebar divider at {y}"
        for x in range(start, width):
            if image.getpixel((x, y)) != line:
                raise AssertionError(f"{name}: horizontal divider breaks at ({x}, {y})")
        for near in (y - 1, y + 1):
            pixels = sum(image.getpixel((x, near)) == line for x in range(start, width))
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

# A zero-byte MP4 must retain its filled glyph / play tile. The valid test
# clip should replace the placeholder with a green frame in both views.
screen = Image.open("screen.png").convert("RGB")
for region, color in [
    ((207, 488, 236, 512), (193, 148, 248)),
    ((1045, 260, 1090, 300), (197, 175, 233)),
    ((207, 516, 236, 540), (34, 221, 153)),
    ((1200, 260, 1300, 300), (34, 221, 153)),
]:
    pixels = screen.crop(region).get_flattened_data() if hasattr(screen, "get_flattened_data") else screen.crop(region).getdata()
    assert sum(max(abs(x-y) for x,y in zip(pixel,color)) < 8 for pixel in pixels) > 15, region

for y in (142, 172, 202):
    sidebar = Image.open(f"sidebar-{y}.png").convert("RGB")
    for row in (142, 172, 202):
        assert (sidebar.getpixel((170, row-90)) == (41,45,46)) == (row == y)
