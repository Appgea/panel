"""Move settled, loose exports only. The latest batch can be restored without overwriting."""
import datetime
import fcntl
import json
import os
from pathlib import Path
import subprocess
import sys
import time

GROUPS = {
    "Images": "png jpg jpeg webp heic gif",
    "Video": "mov mp4 webm m4v",
    "Audio": "m4a wav mp3",
    "Documents": "pdf",
}
TYPES = {ext: group for group, extensions in GROUPS.items() for ext in extensions.split()}


def identity(path):
    stat = path.lstat()
    return [stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns]


def move(source, target):
    if target.exists() or target.is_symlink() or source.is_symlink():
        return False
    subprocess.run(["/bin/mv", "-n", str(source), str(target)], check=True)
    return not source.exists() and target.is_file()


def organize(desktop, state, undo=False):
    state.mkdir(parents=True, exist_ok=True)
    with (state / "exports.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        return run(desktop, state, undo)


def run(desktop, state, undo):
    archive = desktop / "Archive"
    if archive.is_symlink() or not desktop.is_dir():
        raise ValueError("Check the Desktop archive folder.")
    manifest = state / "exports.json"
    data = json.loads(manifest.read_text()) if manifest.exists() else {}
    keep = data.get("keep", {})
    last = data.get("last", {})
    changed = 0

    def save():
        temp = state / ("exports-" + str(os.getpid()) + ".tmp")
        temp.write_text(json.dumps({"keep": keep, "last": last}))
        temp.replace(manifest)

    if undo:
        for name, (relative, stamp) in list(last.items()):
            source = archive / relative
            if (Path(name).name != name or source.name != name or not source.is_file()
                    or source.resolve() != source or archive not in source.parents
                    or identity(source) != stamp):
                continue
            if move(source, desktop / name):
                keep[name] = stamp
                del last[name]
                changed += 1
                save()
    else:
        today = datetime.date.today().isoformat()
        batch = {}
        for source in desktop.iterdir():
            kind = TYPES.get(source.suffix.lower()[1:])
            if not kind or source.name.startswith(".") or source.is_symlink() or not source.is_file():
                continue
            stamp = identity(source)
            if not stamp[2] or time.time() - stamp[3] / 1e9 < 86400 or keep.get(source.name) == stamp:
                continue
            if subprocess.run(["/usr/sbin/lsof", "-t", "--", str(source)],
                              capture_output=True).returncode != 1:
                continue
            folder = archive / today / kind
            if folder.resolve() != folder:
                continue
            folder.mkdir(parents=True, exist_ok=True)
            target = folder / source.name
            if identity(source) == stamp and move(source, target):
                batch[source.name] = [str(target.relative_to(archive)), stamp]
                last = batch
                changed += 1
                save()
    return {"changed": changed, "remaining": len(last)}


if __name__ == "__main__":
    print(json.dumps(organize(Path.home() / "Desktop", Path(sys.argv[1]), sys.argv[2] == "undo")))
