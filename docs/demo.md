# Recording Demo Media

The demo video and screenshots used on the website, README, and docs are recorded from the real Xade Code app running against scripted models (`apps/desktop/tests/demo/`). Never publish captures of a real session.

## Requirements

- `ffmpeg`
- ImageMagick (`magick`)
- `git`
- `claude` and `agy` installed and signed in: the terminals picture shows their real start screens
- A GPU or Mesa (software Vulkan/OpenGL)

## Run

```sh
./scripts/record-demo.sh
```

The script runs the ignored `demo` release tests, writes intermediate captures to `target/demo-media`, and encodes the final assets into:

- `site/public/` (`multi-session.mp4`, `multi-session.webm`, `app.webp`, `app-poster.webp`, `app-home.webp`, `app-terminals.webp`, `app-usage.webp`, `app-theme-*.webp`, `app-remote.webp`, `multi-session-new.webp`)
- `docs/images/` (`multi-session.webp`, `multi-session-hero.webp`, `multi-session-new.webp`, `multi-session-member.webp`, `multi-session-team.webp`)

The social share image (`site/public/og.png`) is made by hand, not by this script.
