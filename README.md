# K-RNDR

**A render studio that opens inside KiCad.** Create polished PCB visuals from the board in your editor: multi-view showcases, single-scene studio shots, exploded assemblies, and layer stack diagrams.

K-RNDR is a KiCad 10 action plugin with a Rust desktop interface. It uses KiCad's own raytracer and plotting tools, reads the active PCB Editor palette, and exports PNGs up to 3840 px on the long edge.

## Render gallery

These examples were rendered from the [Kyro PCB project](https://github.com/FBIopeningUPP/kyro). The board files and LCD model are not included in this repository.

<table>
  <tr>
    <td><img src="examples/kyro-showcase.png" alt="Kyro three-view PCB showcase" width="480"></td>
    <td><img src="examples/kyro-studio.png" alt="Kyro studio render" width="480"></td>
  </tr>
  <tr>
    <td><img src="examples/kyro-exploded.png" alt="Kyro exploded PCB assembly" width="480"></td>
    <td><img src="examples/kyro-layer-stack.png" alt="Kyro PCB layer stack diagram" width="480"></td>
  </tr>
</table>

## Features

- **Showcase:** compose three angled PCB views, with an optional assembled model view.
- **Studio:** render a single scene with camera, perspective, lighting, backdrop, and transparent-background controls.
- **Exploded 3D:** lift footprint models or position external STEP and VRML parts in millimeters.
- **Layer Stack:** build labeled diagrams from KiCad's copper, mask, and silkscreen layers, colored from the active board palette.
- **KiCad-native colors:** match the PCB Editor's saved palette and grid tones; use the board's fabrication stackup colors for 3D materials.
- **Board-aware workflow:** launch from the PCB Editor, preview changes, cancel active renders, zoom and pan, and export PNGs at the dimensions shown in the interface.
- **Portable setups:** save and load scene settings per board.

## Open from KiCad

In the PCB Editor, choose **Tools → External Plugins → K-RNDR**, or click its toolbar button. If KiCad was already open during installation, use **Refresh Plugins** in the External Plugins menu.

K-RNDR captures the board currently open in the editor when it launches. The original board remains open while the app renders a temporary snapshot. Scenes and imported parts are saved with the render setup, so reopening K-RNDR for the board restores the previous session.

To see the included Kyro setup, open `hardware/pcb/pcb.kicad_pcb` from the [Kyro project](https://github.com/FBIopeningUPP/kyro), launch K-RNDR, then choose **Setup → Open Setup…** and select `kyro-render-setup.json`. This setup uses the LCD model from Kyro's repository. For another board, add your own STEP or VRML model under **Assembly parts**.

## Install on Linux

The bundled build is for **x86-64 Linux** and was verified with KiCad 10.0.8 on CachyOS. It needs GTK 3, OpenGL, and a Python interpreter able to import `pcbnew`, `wx.svg`, and `PIL`. On CachyOS/Arch, those Python modules come from KiCad, `python-wxpython`, and `python-pillow`. The bundled executable needs glibc 2.43 or newer.

1. Download `k-rndr-linux-x86_64.zip` from [Releases](https://github.com/FBIopeningUPP/k-rndr/releases/latest).
2. Extract the archive.
3. Run `./install-linux.sh` from the extracted directory.

The installer uses KiCad 10's default scripting plugins folder. Pass a custom plugins directory as the first argument to `install-linux.sh`. Set `KICAD_RENDER_STUDIO_PYTHON` in KiCad's environment to choose a specific Python interpreter.

## Build from source

Install Rust 1.88 or newer and GTK 3 development files, then run:

```sh
cargo build --release --locked --manifest-path ui/Cargo.toml
cp ui/target/release/kicad-render-studio plugins/kicad_render_studio/kicad-render-studio
./install-linux.sh
```

KiCad 10 and its Python modules are required to use the plugin. Windows and macOS packages are not currently provided.

## License

This repository does not yet include a license. It is public to view, but is not currently offered under an open-source reuse license.
