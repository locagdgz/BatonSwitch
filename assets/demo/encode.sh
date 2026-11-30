#!/usr/bin/env bash
# Encode recorded frames (see record.mjs) into the README animation.
#
#   assets/demo/encode.sh <frames-dir> [width=1140]
#
# Writes assets/demo.gif (plays inline on GitHub) and assets/demo.mp4
# (smaller, sharper; for releases and social posts).
set -euo pipefail

frames=${1:?usage: encode.sh <frames-dir> [width]}
width=${2:-1140}
here=$(cd "$(dirname "$0")/.." && pwd)

# One palette for the whole loop (stats_mode=diff weights what moves), and
# only changed rectangles re-dithered, so static UI doesn't crawl.
ffmpeg -loglevel error -y -framerate 30 -i "$frames/f%05d.png" \
  -vf "scale=${width}:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=160:stats_mode=diff[p];[b][p]paletteuse=dither=sierra2_4a:diff_mode=rectangle" \
  -loop 0 "$here/demo.gif"

ffmpeg -loglevel error -y -framerate 30 -i "$frames/f%05d.png" \
  -vf "scale=$((width * 2)):-2:flags=lanczos,format=yuv420p" \
  -c:v libx264 -preset slow -crf 20 -movflags +faststart "$here/demo.mp4"

ls -lh "$here/demo.gif" "$here/demo.mp4"
