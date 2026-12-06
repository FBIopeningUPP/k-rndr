"""Raytraced boards and presentation graphics for the PCB Editor."""
from dataclasses import dataclass, replace
from pathlib import Path
import json
import math
import os
import re
import shutil
import subprocess
import sys
from tempfile import NamedTemporaryFile
from typing import Callable
from xml.etree import ElementTree

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont, ImageOps
from wx.svg import SVGimage


Progress = Callable[[str], None]
LIGHT_VALUES = {
    "Softbox": ("0.53", "0.24", "0.31", "0.20"),
    "Cinematic": ("0.43,0.49,0.64", "0.12", "0.37,0.26,0.17", "0.22"),
    "Neon Rim": ("0.48,0.59,0.92", "0.31,0.13,0.31", "0.55,0.25,0.54", "0.24"),
}
DEFAULT_LAYERS = {
    "F.Cu": (230, 95, 95), "B.Cu": (91, 153, 237),
    "F.Mask": (147, 100, 219), "B.Mask": (50, 172, 161),
    "F.Silkscreen": (222, 225, 230), "B.Silkscreen": (173, 190, 209),
}
INNER_COLORS = ((87, 196, 139), (229, 124, 141), (106, 171, 215), (224, 171, 91))


@dataclass(frozen=True)
class Theme:
    name: str
    background: tuple
    grid: tuple
    accent: tuple
    layers: dict


@dataclass(frozen=True)
class Part:
    path: Path
    x: float
    y: float
    z: float
    rotation: float
    assembled_z: float = 0.0


@dataclass(frozen=True)
class RenderOptions:
    mode: str
    backdrop: str
    lighting: str
    rotation: tuple
    side: str
    perspective: bool
    width: int
    height: int
    title: str = ""
    subtitle: str = ""
    labels: bool = True
    spacing: float = 1.0
    stackup_colors: bool = True
    quality: str = "high"


def read_json(path):
    try:
        value = json.loads(path.read_text(encoding="utf-8-sig"))
        return value if isinstance(value, dict) else {}
    except (OSError, ValueError):
        return {}


def rgb(value, fallback):
    if isinstance(value, str):
        match = re.match(r"rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)", value)
        if match:
            return tuple(min(255, int(channel)) for channel in match.groups())
    return fallback


def load_theme(config, color_dir):
    settings = read_json(config / "pcbnew.json")
    name = settings.get("appearance", {}).get("color_theme", "")
    if name.startswith("_builtin") or not name:
        return Theme("KiCad", (31, 33, 38), (87, 90, 101), (110, 188, 241), {})
    path = Path(name)
    if not path.is_absolute():
        path = color_dir / path
    if path.suffix.lower() != ".json":
        path = path.with_suffix(".json")
    colors = read_json(path)
    board = colors.get("board", {})
    copper = board.get("copper", {})
    layers = {}
    for key, value in copper.items():
        standard = {"f": "F", "b": "B"}.get(key, key.capitalize()) + ".Cu"
        layers[standard] = rgb(value, (167, 177, 196))
    for layer, key in (("F.Mask", "f_mask"), ("B.Mask", "b_mask"),
                       ("F.Silkscreen", "f_silks"), ("B.Silkscreen", "b_silks")):
        layers[layer] = rgb(board.get(key), DEFAULT_LAYERS[layer])
    return Theme(colors.get("meta", {}).get("name", "KiCad"),
                 rgb(board.get("background"), (31, 33, 38)),
                 rgb(board.get("grid"), (87, 90, 101)),
                 layers.get("F.Cu", (110, 188, 241)), layers)


def mix(first, second, fraction):
    return tuple(round(a + (b - a) * fraction) for a, b in zip(first, second))


def find_cli():
    if sys.platform == "win32":
        candidates = [Path(p) / "KiCad" / "10.0" / "bin" / "kicad-cli.exe"
                      for p in (os.environ.get("ProgramFiles", ""), os.environ.get("ProgramW6432", ""))
                      if p]
        names = ("kicad-cli.exe", "kicad-cli")
    else:
        candidates = [Path("/Applications/KiCad/KiCad.app/Contents/MacOS/kicad-cli"),
                      Path("/usr/bin/kicad-cli")]
        names = ("kicad-cli",)
    for candidate in candidates:
        if candidate.is_file():
            return str(candidate)
    for name in names:
        if executable := shutil.which(name):
            return executable
    raise RuntimeError("K-RNDR could not find kicad-cli. Install KiCad 10 or add its bin folder to PATH.")


def run_cli(executable, arguments, board, original_directory, timeout=900):
    command = [executable, *arguments, "--define-var", f"KIPRJMOD={original_directory}", str(board)]
    environment = os.environ.copy()
    # An AppImage may provide its own libraries. The native CLI uses system libraries.
    if environment.get("APPIMAGE") and str(executable).startswith("/usr/bin/"):
        for key in ("LD_LIBRARY_PATH", "LD_PRELOAD", "PYTHONHOME", "PYTHONPATH"):
            environment.pop(key, None)
    try:
        result = subprocess.run(command, cwd=original_directory, env=environment,
                                capture_output=True, text=True, errors="replace", timeout=timeout,
                                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
    except subprocess.TimeoutExpired as error:
        raise RuntimeError("KiCad timed out. Try a smaller canvas or the Fast export setting.") from error
    if result.returncode:
        output = (result.stderr or result.stdout).strip()
        raise RuntimeError(output[-2500:] or f"kicad-cli exited with code {result.returncode}.")


def save_png(image, path):
    path = Path(path)
    with NamedTemporaryFile(dir=path.parent, suffix=".png", delete=False) as handle:
        temporary = Path(handle.name)
    try:
        image.save(temporary, format="PNG")
        temporary.replace(path)
    finally:
        temporary.unlink(missing_ok=True)


def premade_font(size, bold=False):
    name = "DejaVuSans-Bold.ttf" if bold else "DejaVuSans.ttf"
    windows_dir = Path(os.environ.get("WINDIR", "C:/Windows")) / "Fonts"
    candidates = (name, str(windows_dir / ("segoeuib.ttf" if bold else "segoeui.ttf")),
                  "/System/Library/Fonts/Supplemental/Arial Bold.ttf" if bold
                  else "/System/Library/Fonts/Supplemental/Arial.ttf")
    for candidate in candidates:
        try:
            return ImageFont.truetype(candidate, max(8, round(size)))
        except OSError:
            continue
    return ImageFont.load_default(size=max(8, round(size)))


def backdrop(options, theme):
    if options.backdrop == "Transparent":
        return Image.new("RGBA", (options.width, options.height)), (226, 231, 246), (144, 156, 179)
    tones = {
        "KiCad theme": (mix(theme.background, (0, 0, 0), 0.32),
                        mix(theme.background, theme.grid, 0.49)),
        "Graphite": ((12, 15, 21), (59, 65, 76)),
        "Warm Ivory": ((204, 191, 169), (255, 251, 239)),
        "Midnight": ((12, 12, 26), (65, 39, 88)),
    }
    dark, light = tones[options.backdrop]
    gradient = Image.radial_gradient("L")
    gradient = ImageOps.colorize(gradient, light, dark)
    image = gradient.resize((options.width, options.height), Image.Resampling.BICUBIC).convert("RGBA")
    if sum(light) + sum(dark) > 760:
        return image, (31, 30, 33), (73, 65, 59)
    return image, (237, 239, 247), (163, 172, 193)


def scaled_title(options, accent, page, foreground, secondary):
    if not options.title and not options.subtitle:
        return 0
    width, height = page.size
    unit = min(width, height)
    left, top = round(width * 0.066), round(height * 0.076)
    draw = ImageDraw.Draw(page)
    if options.title:
        size = int(unit * 0.059)
        font = premade_font(size, True)
        while draw.textlength(options.title, font=font) > width * 0.86 and size > 13:
            size -= 2
            font = premade_font(size, True)
        draw.text((left, top), options.title, font=font, fill=foreground, anchor="lt")
        top += size + int(unit * 0.011)
    if options.subtitle:
        size = int(unit * 0.02)
        font = premade_font(size)
        while draw.textlength(options.subtitle, font=font) > width * 0.86 and size > 9:
            size -= 1
            font = premade_font(size)
        draw.text((left + 1, top), options.subtitle, font=font, fill=secondary, anchor="lt")
        top += size + int(unit * 0.018)
    accent_end = left + int(unit * 0.048)
    draw.rounded_rectangle((left, top, accent_end, top + max(2, int(unit * 0.0028))),
                           radius=max(1, int(unit * 0.0014)), fill=accent)
    return top + round(height * 0.04)


def raytrace_subject(cli, board, original_directory, options, workspace, spread=0):
    width, height = options.width, options.height
    subject_edge = min(max(width, height), 4096)
    zoom = 0.86 / (1 + 0.8 * spread)
    top, bottom, side, camera = LIGHT_VALUES[options.lighting]
    raw_path = workspace / "raytrace.png"
    cmd = ["pcb", "render", "--output", str(raw_path),
           "--width", str(subject_edge), "--height", str(subject_edge),
           "--rotate", ",".join(str(angle % 360) for angle in options.rotation),
           "--side", options.side.lower(), "--zoom", f"{zoom:.4f}",
           "--background", "transparent", "--quality", options.quality,
           "--light-top", top, "--light-bottom", bottom,
           "--light-side", side, "--light-camera", camera]
    if options.perspective:
        cmd.append("--perspective")
    if options.stackup_colors:
        cmd.append("--use-board-stackup-colors")
    def capture(edge, framing, quality):
        settings = cmd.copy()
        for flag, value in (("--width", edge), ("--height", edge), ("--zoom", framing),
                            ("--quality", quality)):
            settings[settings.index(flag) + 1] = str(value)
        run_cli(cli, settings, board, original_directory)
        with Image.open(raw_path) as raw:
            image = raw.convert("RGBA")
        box = image.getchannel("A").point(lambda alpha: 255 if alpha > 6 else 0).getbbox()
        fits = box and min(box[0], box[1], edge - box[2], edge - box[3]) >= 2
        return (image.crop(box) if fits else None), box

    # Solve framing on an inexpensive buffer before starting long high-quality renders.
    if options.quality == "high" and (subject_edge > 1600 or spread > 0.15 or options.perspective):
        for _ in range(4):
            probe, box = capture(300, zoom, "basic")
            if probe is not None:
                break
            zoom *= 0.70

    for _ in range(3):
        subject, box = capture(subject_edge, zoom, options.quality)
        if subject is not None:
            return subject
        zoom *= 0.67
    if not box:
        raise RuntimeError("KiCad produced an empty frame. Check the board outline and camera settings.")
    raise RuntimeError("A part extends outside the camera. Bring it closer to the board center or tilt the camera.")


def draw_subject(page, subject, x, y, transparent):
    if not transparent:
        unit = min(page.size)
        matte = Image.new("L", page.size)
        matte.paste(subject.getchannel("A").point(lambda value: value * 0.64),
                    (x + round(unit * 0.016), y + round(unit * 0.023)))
        matte = matte.filter(ImageFilter.GaussianBlur(unit * 0.014))
        shadow = Image.new("RGBA", page.size)
        shadow.putalpha(matte)
        page.alpha_composite(shadow)
    page.alpha_composite(subject, (x, y))


def raytrace(cli, board, original_directory, options, theme, workspace, spread=0):
    width, height = options.width, options.height
    subject = raytrace_subject(cli, board, original_directory, options, workspace, spread)
    page, foreground, secondary = backdrop(options, theme)
    top_edge = scaled_title(options, theme.accent, page, foreground, secondary)
    margin_x = round(width * 0.09)
    margin_y = round(height * 0.095)
    available_height = height - top_edge - margin_y * (1 if top_edge else 2)
    subject = ImageOps.contain(subject, (width - margin_x * 2, available_height),
                               Image.Resampling.LANCZOS)
    x = (width - subject.width) // 2
    y = (top_edge or margin_y) + (available_height - subject.height) // 2
    draw_subject(page, subject, x, y, options.backdrop == "Transparent")
    return page


def showcase(cli, board, assembled, original_directory, options, theme, workspace, spread,
             report: Progress):
    page, foreground, secondary = backdrop(options, theme)
    width, height = page.size
    top = scaled_title(options, theme.accent, page, foreground, secondary)
    area_top = max(top, round(height * 0.085))
    area_bottom = round(height * 0.92)
    area_height = area_bottom - area_top
    left = round(width * 0.068)
    available_width = width - 2 * left
    gap = round(min(width, height) * 0.045)

    if width >= height:
        card_width = (available_width - 2 * gap) // 3
        frames = [(left + i * (card_width + gap), area_top, card_width, area_height)
                  for i in range(3)]
    else:
        hero_height = round(area_height * 0.53)
        lower_height = area_height - hero_height - gap
        card_width = (available_width - gap) // 2
        frames = [(left, area_top, available_width, hero_height),
                  (left, area_top + hero_height + gap, card_width, lower_height),
                  (left + card_width + gap, area_top + hero_height + gap, card_width, lower_height)]

    x, y, z = options.rotation
    poses = [(assembled, "Top", (x, y, z), spread, "hero view"),
             (board, "Top", (x - 12, y, z + 14), 0, "front view"),
             (board, "Bottom", (x, y, z - 10), 0, "back view")]
    for index, ((source, side, rotation, framing, label), frame) in enumerate(zip(poses, frames)):
        report(f"Rendering {label} · {index + 1} of {len(poses)}")
        px, py, card_w, card_h = frame
        render_edge = max(card_w, card_h)
        view = replace(options, width=render_edge, height=render_edge, rotation=rotation, side=side)
        subject = raytrace_subject(cli, source, original_directory, view, workspace, framing)
        subject = ImageOps.contain(subject, (round(card_w * 0.98), round(card_h * 0.94)),
                                   Image.Resampling.LANCZOS)
        px += (card_w - subject.width) // 2
        py += (card_h - subject.height) // 2
        draw_subject(page, subject, px, py, options.backdrop == "Transparent")
    return page


def layer_color(layer, theme):
    if layer in theme.layers:
        return theme.layers[layer]
    if layer in DEFAULT_LAYERS:
        return DEFAULT_LAYERS[layer]
    return INNER_COLORS[(int(re.search(r"\d+", layer)[0]) - 1) % len(INNER_COLORS)]


def stack_render(cli, board, original_directory, options, theme, workspace, layers, geometry,
                 report: Progress):
    if not layers:
        raise RuntimeError("Enable at least one board layer to render the stack.")
    report(f"Plotting {len(layers)} board layers")
    flags = ["--exclude-drawing-sheet", "--page-size-mode", "2", "--black-and-white",
             "--drill-shape-opt", "2"]
    names = [name for name, _ in layers]
    cmd = ["pcb", "export", "svg", "--mode-multi", "--layers", ",".join(names),
           "--output", str(workspace) + os.sep, *flags]
    run_cli(cli, cmd, board, original_directory, timeout=90)
    plots = {}
    for name in names:
        suffix = name.replace(".", "_")
        destination = workspace / f"{board.stem}-{suffix}.svg"
        if not destination.is_file():
            # A custom layer name can change KiCad's output filename.
            destination = workspace / f"{suffix}.svg"
            cmd = ["pcb", "export", "svg", "--mode-single", "--layers", name,
                   "--output", str(destination), *flags]
            run_cli(cli, cmd, board, original_directory, timeout=45)
        plots[name] = destination

    view = ElementTree.parse(plots[names[0]]).getroot().attrib["viewBox"].split()
    physical_w, physical_h = (float(value) for value in view[2:])
    if min(physical_w, physical_h) <= 0:
        raise RuntimeError("The plot has no area. Draw a closed outline on Edge.Cuts first.")
    page, fg, muted = backdrop(options, theme)
    width, height = page.size
    unit = min(width, height)
    title_bottom = scaled_title(options, theme.accent, page, fg, muted)
    top = max(height * 0.085, title_bottom)
    avail_w = width * (0.67 if options.labels else 0.84)
    avail_h = height * 0.92 - top
    count = len(layers)

    # Orthographic projection of the plotted XY planes into an isometric view.
    angle = math.radians(30)
    u, v = math.cos(angle), math.sin(angle)
    extent = physical_w + physical_h
    preferred_gap = extent * 0.12 * options.spacing / math.sqrt(max(1, count / 8))
    visual_gap = preferred_gap * (count - 1)
    scale = min(avail_w / (u * extent), avail_h / (v * extent + visual_gap))
    plane_w, plane_h = math.ceil(u * extent * scale) + 4, math.ceil(v * extent * scale) + 4
    gap = preferred_gap * scale
    center_x = width * (0.375 if options.labels else 0.5)
    start_x = round(center_x - plane_w / 2)
    start_y = top + (avail_h - plane_h - gap * (count - 1)) / 2
    origin_y = v * physical_h * scale + 2

    def project(x, y):
        return (2 + u * (x + y) * scale, origin_y + v * (x - y) * scale)

    outline = Image.new("L", (plane_w, plane_h))
    draw = ImageDraw.Draw(outline)
    center_mm, polygons = geometry
    board_left = center_mm[0] - physical_w / 2
    board_top = center_mm[1] - physical_h / 2
    paths = []
    for outer, holes in polygons:
        boundary = [project(x - board_left, y - board_top) for x, y in outer]
        paths.append(boundary)
        draw.polygon(boundary, fill=255)
        for hole in holes:
            cutout = [project(x - board_left, y - board_top) for x, y in hole]
            paths.append(cutout)
            draw.polygon(cutout, fill=0)

    anchor = max((point for path in paths for point in path), key=lambda point: point[0])
    sample_scale = min(45, 4000 / max(physical_w, physical_h), scale * 2)
    raster_w = max(1, math.ceil(physical_w * sample_scale))
    raster_h = max(1, math.ceil(physical_h * sample_scale))
    coefficient = sample_scale / (2 * scale)
    inverse = (coefficient / u, coefficient / v, -coefficient * (2 / u + origin_y / v),
               coefficient / u, -coefficient / v, -coefficient * (2 / u - origin_y / v))
    markers = []
    for index, (name, label) in reversed(list(enumerate(layers))):
        report(f"Building layer stack · {len(layers) - index} of {len(layers)}")
        y = round(start_y + index * gap)
        color = layer_color(name, theme)
        svg = SVGimage.CreateFromFile(str(plots[name]))
        raw = svg.Rasterize(scale=raster_w / svg.width, width=raster_w, height=raster_h)
        artwork = Image.frombytes("RGBA", (raster_w, raster_h), raw)
        alpha = artwork.getchannel("A")
        luminance = artwork.convert("L")
        ink = ImageChops.multiply(alpha, ImageChops.invert(luminance))
        def transform(mask):
            return mask.transform((plane_w, plane_h), Image.Transform.AFFINE, inverse,
                                  resample=Image.Resampling.BICUBIC)

        ink = ImageChops.multiply(transform(ink), outline)
        face = Image.new("RGBA", (plane_w, plane_h))
        if name.endswith(".Mask"):
            ink = ImageChops.subtract(outline, ink).point(lambda a: a * 0.31)
        elif name.endswith(".Cu"):
            drill = transform(ImageChops.multiply(alpha, luminance))
            substrate = ImageChops.subtract(outline, drill)
            core = Image.new("RGBA", face.size, mix(color, theme.background, 0.76))
            core.putalpha(substrate.point(lambda a: a * 0.90))
            face.alpha_composite(core)
        paint = Image.new("RGBA", face.size, color)
        paint.putalpha(ink)
        face.alpha_composite(paint)
        sketch = ImageDraw.Draw(face)
        for path in paths:
            sketch.line([*path, path[0]], fill=(*color, 172), width=max(1, round(unit / 900)),
                        joint="curve")
        page.alpha_composite(face, (start_x, y))
        markers.append((start_x + anchor[0], y + anchor[1], label, color))

    if options.labels:
        draw = ImageDraw.Draw(page)
        markers.reverse()
        x_label = round(width * 0.736)
        font_size = min(unit * 0.020, avail_h * 0.77 / count)
        font = premade_font(font_size, True)
        line_height = min(max(gap, font_size * 1.53), (avail_h - font_size) / max(count - 1, 1))
        label_half = (count - 1) * line_height / 2
        preferred_center = (markers[0][1] + markers[-1][1]) / 2
        label_center = max(top + font_size / 2 + label_half,
                           min(preferred_center, top + avail_h - font_size / 2 - label_half))
        left_space = width - x_label - width * 0.045
        for index, (px, py, label, color) in enumerate(markers):
            ty = round(label_center + (index - (count - 1) / 2) * line_height)
            label = label if draw.textlength(label, font=font) <= left_space else layers[index][0]
            if sum(fg) < 360:
                label_color = mix(color, (22, 21, 30), 0.64)
            else:
                label_color = mix(color, fg, 0.45)
            turn = (x_label - 14 - px) * 0.45
            draw.line([(px, py), (px + turn, py), (x_label - 14, ty), (x_label - 5, ty)],
                      fill=mix(color, muted, 0.4), width=max(1, round(unit / 1000)))
            r = max(2, round(unit / 430))
            draw.ellipse((px - r, py - r, px + r, py + r), fill=color)
            draw.text((x_label, ty), label, font=font, fill=label_color, anchor="lm")
    return page
