"""One-shot renderer invoked by the Rust workspace."""
from dataclasses import replace
from pathlib import Path
import json
import shutil
import sys
import tempfile

import pcbnew

from render import Part, RenderOptions, find_cli, load_theme, raytrace, save_png, showcase, stack_render


def board_geometry(board):
    outline = pcbnew.SHAPE_POLY_SET()
    if not board.GetBoardPolygonOutlines(outline, False, None, False, True) or not outline.OutlineCount():
        raise RuntimeError("Draw a closed board outline on Edge.Cuts before rendering.")
    bounds = board.GetBoardEdgesBoundingBox()
    midpoint = bounds.GetCenter()
    center = (pcbnew.ToMM(midpoint.x), pcbnew.ToMM(midpoint.y))

    def points(path):
        result = []
        for index in range(path.PointCount()):
            pt = path.CPoint(index)
            result.append((pcbnew.ToMM(pt.x), pcbnew.ToMM(pt.y)))
        return result

    polygons = [(points(outline.Outline(i)), [points(outline.Hole(i, j))
                for j in range(outline.HoleCount(i))]) for i in range(outline.OutlineCount())]
    return bounds, (center, polygons)


def stack_layers(board):
    coppers = [pcbnew.F_Cu, *[getattr(pcbnew, f"In{i}_Cu")
                             for i in range(1, board.GetCopperLayerCount() - 1)], pcbnew.B_Cu]
    layers = [pcbnew.F_SilkS, pcbnew.F_Mask, *coppers, pcbnew.B_Mask, pcbnew.B_SilkS]
    enabled = board.GetEnabledLayers()
    return [(board.GetStandardLayerName(layer), board.GetLayerName(layer))
            for layer in layers if enabled.Contains(layer)]


def exploded(board, lifts, parts, bounds):
    for footprint in board.GetFootprints():
        if footprint.GetReference() not in lifts:
            continue
        for model in footprint.Models():
            offset = model.m_Offset
            offset.z += lifts[footprint.GetReference()]
            model.m_Offset = offset
    for index, part in enumerate(parts, 1):
        if not part.path.is_file():
            raise RuntimeError(f"3D model file could not be found: {part.path}")
        footprint = pcbnew.FOOTPRINT(board)
        footprint.SetReference(f"RENDER_PART_{index}")
        footprint.Reference().SetVisible(False)
        footprint.Value().SetVisible(False)
        # The anchor stays at the board center. Positive Y is up in 3D model coordinates.
        footprint.SetPosition(bounds.GetCenter())
        footprint.SetFPIDAsString("RenderStudio:External3DModel")
        model = pcbnew.FP_3DMODEL()
        model.m_Filename = str(part.path)
        model.m_Offset = pcbnew.VECTOR3D(part.x, part.y, part.z)
        model.m_Scale = pcbnew.VECTOR3D(1, 1, 1)
        model.m_Rotation = pcbnew.VECTOR3D(0, 0, part.rotation)
        model.m_Show = True
        model.m_Opacity = 1.0
        footprint.Add3DModel(model)
        board.Add(footprint)
    distance = max([abs(value) for value in lifts.values()] +
                   [max(abs(part.x), abs(part.y), abs(part.z)) for part in parts] + [0])
    span = max(1, pcbnew.ToMM(max(bounds.GetWidth(), bounds.GetHeight())))
    return distance / span


def render(session, request, output):
    source = Path(session["snapshot"])
    original_directory = Path(session["original"]).parent
    options = RenderOptions(**request["options"])
    theme = load_theme(Path(session["config"]), Path(session["colors"]))
    cli = find_cli()
    progress_file = output.parent / "progress.txt"
    def report(message):
        staging_file = progress_file.with_suffix(".tmp")
        staging_file.write_text(message, encoding="utf-8")
        staging_file.replace(progress_file)

    with tempfile.TemporaryDirectory(dir=output.parent, prefix="render-") as directory:
        workspace = Path(directory)
        report("Preparing board")
        board_dir = workspace / "board"
        board_dir.mkdir()
        snapshot = board_dir / source.name
        shutil.copyfile(source, snapshot)
        source_project = source.with_suffix(".kicad_pro")
        if source_project.is_file():
            shutil.copyfile(source_project, snapshot.with_suffix(".kicad_pro"))
        board = pcbnew.LoadBoard(str(snapshot))
        if board is None:
            raise RuntimeError("KiCad could not read the board snapshot.")
        bounds, geometry = board_geometry(board)
        if options.mode == "Layer Stack":
            image = stack_render(cli, snapshot, original_directory, options, theme, workspace,
                                 stack_layers(board), geometry, report)
        else:
            spread = 0
            render_board = snapshot
            if options.mode in ("Showcase", "Exploded 3D"):
                parts = [Part(**{**part, "path": Path(part["path"])}) for part in request["parts"]]
                if options.mode == "Showcase":
                    parts = [replace(part, z=part.assembled_z) for part in parts]
                    lifts = {}
                else:
                    lifts = request["lifts"]
                if parts or lifts:
                    spread = exploded(board, lifts, parts, bounds)
                    render_board = workspace / snapshot.name
                    if not pcbnew.SaveBoard(str(render_board), board, True):
                        raise RuntimeError("KiCad could not prepare the assembly view.")
                    project = snapshot.with_suffix(".kicad_pro")
                    if project.is_file():
                        shutil.copyfile(project, render_board.with_suffix(".kicad_pro"))
            if options.mode == "Showcase":
                image = showcase(cli, snapshot, render_board, original_directory, options, theme, workspace,
                                 spread, report)
            else:
                report(f"Raytracing {options.mode.lower()}")
                image = raytrace(cli, render_board, original_directory, options, theme, workspace, spread)
        report("Encoding PNG")
        save_png(image, output)


def main():
    command, manifest, *args = sys.argv[1:]
    session = json.loads(Path(manifest).read_text(encoding="utf-8"))
    if command == "theme":
        theme = load_theme(Path(session["config"]), Path(session["colors"]))
        print(json.dumps({"name": theme.name, "background": theme.background,
                          "grid": theme.grid, "accent": theme.accent}))
    else:
        request, output = (Path(arg) for arg in args)
        render(session, json.loads(request.read_text(encoding="utf-8")), output)


if __name__ == "__main__":
    try:
        main()
    except Exception as error:
        print(str(error), file=sys.stderr)
        raise SystemExit(1)
