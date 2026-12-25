#!/bin/sh
# Re-records the website, README and docs media from the real app with scripted models
# (apps/desktop/tests/demo). Needs ffmpeg, ImageMagick, git and a GPU or Mesa.
set -eu
cd "$(dirname "$0")/.."

out="$(pwd)/target/demo-media"
rm -rf "$out"
# One at a time: each test sets `HOME` and `PATH` for the whole process.
XADE_DEMO_OUT="$out" XADE_DEMO_FFMPEG="$(command -v ffmpeg)" cargo test -p xade --release --test demo -- --ignored --test-threads=1

web=site/public
docs=docs/images
mkdir -p "$docs"
video() { ffmpeg -y -loglevel error -i "$out/master.mp4" -an "$@"; }
still() { magick "$out/$1.png" -resize "$3" -quality 86 "$2"; }

# Hero video, in two codecs. The live water moves in every frame, so it is kept smaller than the
# master to load with the page.
hero="fps=24,scale=1920:-2:flags=lanczos"
video -vf "$hero" -c:v libx264 -preset veryslow -crf 34 \
  -pix_fmt yuv420p -movflags +faststart "$web/multi-session.mp4"
video -vf "$hero" -c:v libvpx-vp9 -crf 50 -b:v 0 -row-mt 1 \
  -pix_fmt yuv420p "$web/multi-session.webm"

# GitHub plays no repository video inline, so the README gets an animated WebP.
video -vf "fps=8,scale=960:-2:flags=lanczos" -c:v libwebp_anim -quality 50 \
  -compression_level 6 -loop 0 "$docs/multi-session.webp"

still team "$web/app.webp" 2960x
# The hero video's still: small, because it loads with the page.
magick "$out/team.png" -resize 1480x -quality 80 "$web/app-poster.webp"
still home "$web/app-home.webp" 2960x
still terminals "$web/app-terminals.webp" 2960x
still usage "$web/app-usage.webp" 2960x
# The New Multi-Session dialog alone, cut from the middle of its frame.
magick "$out/modal.png" -gravity center -crop 2420x1342+0+0 +repage -resize 1620x \
  -quality 86 "$web/multi-session-new.webp"
cp "$web/multi-session-new.webp" "$docs/multi-session-new.webp"
still member "$docs/multi-session-member.webp" 1480x
still team-done "$docs/multi-session-team.webp" 1480x

# The Computer Use clip, and its still: the note sent, the Stop strip still up. Each video's
# scene times, for captions, are in $out/*.beats.txt.
clip="$out/computer-use-master.mp4"
ffmpeg -y -loglevel error -i "$clip" -an -c:v libx264 -preset veryslow -crf 26 \
  -pix_fmt yuv420p -movflags +faststart "$web/computer-use.mp4"
ffmpeg -y -loglevel error -i "$clip" -an -c:v libvpx-vp9 -crf 38 -b:v 0 -row-mt 1 \
  -pix_fmt yuv420p "$web/computer-use.webm"
still_at=$(awk -F'\t' '/Done:/ { print $1 - 0.2 }' "$out/computer-use-master.beats.txt")
ffmpeg -y -loglevel error -ss "$still_at" -i "$clip" -frames:v 1 "$out/computer-use.png"
magick "$out/computer-use.png" -resize 1480x -quality 80 "$web/computer-use-poster.webp"

ls -l "$web"/multi-session.* "$web"/computer-use* "$web"/app*.webp "$docs"
