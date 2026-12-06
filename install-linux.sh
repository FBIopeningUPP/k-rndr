#!/bin/sh
set -eu
package_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
plugin_dir="${1:-${XDG_DATA_HOME:-$HOME/.local/share}/kicad/10.0/scripting/plugins}"
source_dir="$package_dir/plugins/kicad_render_studio"
destination="$plugin_dir/kicad_render_studio"
if [ ! -x "$source_dir/kicad-render-studio" ]; then
    printf '%s\n' "K-RNDR executable is missing. See README.md for build steps." >&2
    exit 1
fi
install -d "$destination"
install -m 644 "$source_dir/__init__.py" "$source_dir/worker.py" "$source_dir/render.py" "$source_dir/icon.png" "$destination"
install -m 755 "$source_dir/kicad-render-studio" "$destination"
printf 'Installed K-RNDR in %s\n' "$destination"
