# Runs a CLI in its own terminal and passes its screen through, with any email replaced by a
# made-up one as wide, and spinner dots (no glyph in the recorder's fonts) blanked.
import fcntl, os, pty, re, select, sys, termios, tty

# Escape sequences are matched first and kept: one ends in a letter that an email would swallow.
EMAIL = re.compile(r"(\x1b\[[0-9;:?<>=]*[ -/]*[@-~])|[\w.+-]+@[\w-]+(?:\.[\w-]+)+")
SPINNER = re.compile("[\u2800-\u28ff]")

size = fcntl.ioctl(0, termios.TIOCGWINSZ, bytes(8))
pid, fd = pty.fork()
if pid == 0:
    os.execv(sys.argv[1], sys.argv[1:])
fcntl.ioctl(fd, termios.TIOCSWINSZ, size)
tty.setraw(0)
pending = b""
while True:
    ready = select.select([0, fd], [], [], 0.2)[0]
    if 0 in ready:
        os.write(fd, os.read(0, 4096))
    if fd in ready:
        try:
            chunk = os.read(fd, 65536)
        except OSError:
            chunk = b""
        if not chunk:
            break
        pending += chunk
        # Read on until the output pauses, so an email is never split between two writes.
        continue
    if pending:
        text = pending.decode("utf-8", "replace")
        text = EMAIL.sub(lambda m: m[1] or "dev@example.com".ljust(len(m[0])), SPINNER.sub(" ", text))
        # `os.write` can stop part way through a large screen; this writes all of it.
        sys.stdout.buffer.write(text.encode())
        sys.stdout.buffer.flush()
        pending = b""
