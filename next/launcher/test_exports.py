import os
from pathlib import Path
import runpy
import sys
import tempfile
import time
import unittest

organize = runpy.run_path(str(Path(__file__).with_name("archive-exports.py")))["organize"]


@unittest.skipUnless(sys.platform == "darwin", "Mac Desktop organizer")
class ExportTests(unittest.TestCase):
    def test_tidy_and_restore_protect_active_and_replaced_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            desktop, state = root / "Desktop", root / "state"
            desktop.mkdir()
            old = time.time() - 90000
            export = desktop / "My export.mov"
            busy = desktop / "Editing.pdf"
            for item in (export, busy):
                item.write_bytes(b"original")
                os.utime(item, (old, old))
            (desktop / "New.png").write_bytes(b"fresh")
            (desktop / "Link.mov").symlink_to(export)
            with busy.open("rb"):
                self.assertEqual(organize(desktop, state)["changed"], 1)
                self.assertFalse(export.exists())
                self.assertTrue((desktop / "Link.mov").is_symlink())
                export.write_bytes(b"new")
                self.assertEqual(organize(desktop, state, True)["remaining"], 1)
                self.assertEqual(export.read_bytes(), b"new")
                export.rename(desktop / "New.mov")
                self.assertEqual(organize(desktop, state, True)["remaining"], 0)
                self.assertEqual(export.read_bytes(), b"original")
                self.assertEqual(organize(desktop, state)["changed"], 0)
