#!/bin/sh
# Re-records the website, README and docs media from the real app with scripted models
# (apps/desktop/tests/demo). Needs ffmpeg, ImageMagick, git, a GPU or Mesa, and signed-in
# `claude` and `agy` CLIs, whose real start screens the terminals picture shows.
set -eu
cd "$(dirname "$0")/.."

out="$(pwd)/target/demo-media"
rm -rf "$out"
# One at a time: each test sets `HOME` and `PATH` for the whole process.
demo() {
  XADE_DEMO_OUT="$out" XADE_DEMO_FFMPEG="$(command -v ffmpeg)" cargo test -p xade --release --test demo -- --ignored --test-threads=1 "$@"
}
# First and in its own process: it needs the real `HOME` and `PATH`, which the other tests replace.
demo --exact record_terminals
demo --skip record_terminals --skip record_computer_use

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
# The Themes slide: smaller, as six load for one tab.
for theme in abyss sunset blood circuit dark light; do
  still "theme-$theme" "$web/app-theme-$theme.webp" 1920x
done
# Shown at two thirds of the carousel's width, beside the phone.
still remote "$web/app-remote.webp" 2400x
# The New Multi-Session dialog alone, cut from the middle of its frame.
magick "$out/modal.png" -gravity center -crop 2420x1342+0+0 +repage -resize 1620x \
  -quality 86 "$web/multi-session-new.webp"
cp "$web/multi-session-new.webp" "$docs/multi-session-new.webp"
# The README's picture.
still team "$docs/multi-session-hero.webp" 1920x
still member "$docs/multi-session-member.webp" 1480x
still team-done "$docs/multi-session-team.webp" 1480x

ls -l "$web"/multi-session.* "$web"/app*.webp "$docs"
