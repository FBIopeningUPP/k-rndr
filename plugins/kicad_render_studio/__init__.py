"""KiCad PCB Editor action that launches the Rust render workspace."""
from pathlib import Path
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

import pcbnew
import wx


PLUGIN = Path(__file__).resolve().parent


def external_environment():
    environ = os.environ.copy()
    if environ.get("APPIMAGE"):
        for key in ("LD_LIBRARY_PATH", "LD_PRELOAD", "PYTHONHOME", "PYTHONPATH"):
            environ.pop(key, None)
    return environ


def worker_python():
    search = [os.environ.get("KICAD_RENDER_STUDIO_PYTHON"), "/usr/bin/python3",
              shutil.which("python3"), shutil.which("python")]
    for executable in dict.fromkeys(filter(None, search)):
        try:
            checker = subprocess.run(
                [executable, "-c", "import pcbnew, wx.svg, PIL"],
                capture_output=True, timeout=5, env=external_environment(),
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            )
            if checker.returncode == 0:
                return executable
        except (OSError, subprocess.TimeoutExpired):
            continue
    raise RuntimeError("The renderer needs Python with pcbnew, wxPython and Pillow. See the installation guide.")


def parent_xid():
    if not sys.platform.startswith("linux") or not os.environ.get("DISPLAY"):
        return None
    executable = shutil.which("xprop")
    if executable:
        try:
            result = subprocess.run([executable, "-root", "_NET_ACTIVE_WINDOW"],
                                    capture_output=True, text=True, timeout=1)
            if match := re.search(r"0x[0-9a-fA-F]+", result.stdout):
                window = int(match.group(), 16)
                if window:
                    identity = subprocess.run([executable, "-id", match.group(), "_NET_WM_PID"],
                                              capture_output=True, text=True, timeout=1)
                    owner = re.search(r"= (\d+)", identity.stdout)
                    if owner and int(owner.group(1)) == os.getpid():
                        return window
        except (OSError, subprocess.TimeoutExpired):
            pass
    return None


def check_launch(process, directory):
    result = process.poll()
    if result is None or result == 0:
        return
    log = directory / "startup.log"
    details = log.read_text(encoding="utf-8", errors="replace").strip() if log.is_file() else ""
    shutil.rmtree(directory, ignore_errors=True)
    message = "Could not open K-RNDR."
    if details:
        message += f"\n\n{details[-900:]}"
    wx.MessageBox(message, "K-RNDR", wx.OK | wx.ICON_ERROR)


class RenderStudio(pcbnew.ActionPlugin):
    def defaults(self):
        self.name = "K-RNDR"
        self.category = "3D and documentation"
        self.description = "Create studio renders, exploded assemblies and PCB layer stacks"
        self.show_toolbar_button = True
        self.icon_file_name = str(PLUGIN / "icon.png")
        self.dark_icon_file_name = str(PLUGIN / "icon.png")

    def Run(self):
        work = None
        try:
            board = pcbnew.GetBoard()
            if not board or not board.GetFileName():
                raise RuntimeError("Save the board once so KiCad can resolve project and 3D model paths.")
            executable = PLUGIN / ("kicad-render-studio.exe" if os.name == "nt" else "kicad-render-studio")
            if not executable.is_file():
                raise RuntimeError("The Rust workspace executable is missing. Install the complete K-RNDR package.")
            parent = parent_xid()
            interpreter = worker_python()
            source = Path(board.GetFileName()).resolve()
            work = Path(tempfile.mkdtemp(prefix="kicad-render-studio-"))
            snapshot = work / source.name
            pcbnew.PCB_IO_MGR.Save(pcbnew.PCB_IO_MGR.KICAD_SEXP, str(snapshot), board)
            project = source.with_suffix(".kicad_pro")
            if project.is_file():
                shutil.copyfile(project, snapshot.with_suffix(".kicad_pro"))
            settings = pcbnew.GetSettingsManager()
            config = Path(settings.GetUserSettingsPath())
            scene_key = hashlib.sha256(os.fsencode(source)).hexdigest()[:24]
            preferences = config / "render-studio" / f"{scene_key}.json"
            outlines = pcbnew.SHAPE_POLY_SET()
            box = None
            if board.GetBoardPolygonOutlines(outlines, False) and outlines.OutlineCount():
                bounds = outlines.BBox()
                box = [pcbnew.ToMM(bounds.GetWidth()), pcbnew.ToMM(bounds.GetHeight())]
            name = source.stem
            if name.casefold() in {"pcb", "board"}:
                directory = source.parent
                while directory.parent != directory and directory.name.casefold() in {
                    "hardware", "pcb", "electronics"
                }:
                    directory = directory.parent
                name = directory.name
            references = sorted({f.GetReference() for f in board.GetFootprints()
                                 if any(model.m_Show for model in f.Models())})
            session = {
                "python": interpreter, "worker": str(PLUGIN / "worker.py"), "snapshot": str(snapshot),
                "original": str(source), "name": name,
                "config": str(config), "colors": settings.GetColorSettingsPath(),
                "references": references, "parent_xid": parent, "preferences": str(preferences),
                "board_size": box, "copper_layers": board.GetCopperLayerCount(),
            }
            manifest = work / "session.json"
            manifest.write_text(json.dumps(session), encoding="utf-8")
            environment = external_environment()
            if session["parent_xid"]:
                # Match the PCB Editor's X11 surface so the window can be transient to it.
                environment.pop("WAYLAND_DISPLAY", None)
                environment.pop("WAYLAND_SOCKET", None)
            with (work / "startup.log").open("w", encoding="utf-8") as log:
                process = subprocess.Popen([str(executable), str(manifest)], cwd=source.parent,
                                           env=environment, stdin=subprocess.DEVNULL,
                                           stdout=log, stderr=subprocess.STDOUT)
            wx.CallLater(2100, check_launch, process, work)
            work = None
        except Exception as error:
            wx.MessageBox(str(error), "K-RNDR", wx.OK | wx.ICON_ERROR)
        finally:
            if work:
                shutil.rmtree(work, ignore_errors=True)


RenderStudio().register()
