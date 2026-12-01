#!/usr/bin/env python3
import os
import subprocess
import sys
from pathlib import Path

HOME = Path(os.environ.get("PANEL_USER_HOME") or Path.home() / ".appgeapanel")
PAGE = Path(os.environ.get("PANEL_STATE_DIR") or HOME / "state" / "atlas-page") / "page"
TYPES = {".html": "text/html; charset=utf-8", ".json": "application/json"}


def reply(status, ctype, body):
    sys.stdout.buffer.write(f"{status}\n{ctype}\n\n".encode() + body)


def main():
    path = sys.argv[2].split("?", 1)[0] if len(sys.argv) > 2 else "/"
    rel = path.strip("/") or "index.html"
    if rel == "index.html":
        run = subprocess.run([sys.executable, str(HOME / "ops" / "runbooks" / "atlas.py"), "page", str(PAGE)],
                             capture_output=True, text=True, timeout=55)
        if run.returncode:
            return reply(500, "text/plain; charset=utf-8", f"atlas.py page failed:\n{run.stderr[-2000:]}".encode())
    file = (PAGE / rel).resolve()
    if PAGE.resolve() not in file.parents or not file.is_file() or file.suffix not in TYPES:
        return reply(404, "text/plain; charset=utf-8", f"No {rel} in the atlas page.".encode())
    reply(200, TYPES[file.suffix], file.read_bytes())


main()
