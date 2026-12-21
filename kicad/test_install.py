"""Exercise failure boundaries without touching the user's plugins or catalog."""
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

import install


class InstallTests(unittest.TestCase):
    def test_publish_rejects_bad_target_and_preserves_previous(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            plugin, data = root / "plugins" / install.IDENTIFIER, root / "data"
            source = root / "input"
            source.mkdir()
            (source / "kicad-index.json").write_text("{}")
            conn = sqlite3.connect(source / "catalog.db")
            conn.executescript("CREATE TABLE parts([LCSC Part]); INSERT INTO parts VALUES('C1')")
            conn.close()

            def action(name):
                return install.manage(name, plugin, data, source, None)

            def build(folder, final, data, cli):
                folder.mkdir()
                (folder / "runtime").write_text(final.name)

            with patch("install.build", side_effect=build), patch("install.verify") as verify:
                first = action("install")
                settings = data / "picker-hotkey.txt"
                settings.write_text("Ctrl+Alt+L")
                pointer = plugin / "active.json"
                verify.side_effect = ValueError("damaged")
                with self.assertRaisesRegex(ValueError, "damaged"):
                    action("upgrade")
                self.assertEqual(first, json.loads(pointer.read_text()))
                verify.side_effect = None
                verify.return_value = {"config": {"LCSC_KICAD_CLI": first["cli"]}}
                second = action("upgrade")
                self.assertEqual(second["previous"], first["current"])
                self.assertEqual(action("rollback")["current"], first["current"])
                self.assertEqual(settings.read_text(), "Ctrl+Alt+L")
                with self.assertRaises(ValueError):
                    install.version_dir(plugin, "../outside")
                (plugin / "launch.py").write_text("modified")
                with self.assertRaisesRegex(ValueError, "入口"):
                    action("upgrade")

    def test_corrupt_file_stops_before_execution(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            binary = folder / "runtime"
            binary.write_text("one")
            install.write_json(folder / "inventory.json", {"files": install.inventory(folder)})
            binary.write_text("two")
            with patch("install.subprocess.run") as launch, self.assertRaisesRegex(ValueError, "校验"):
                install.verify(folder)
            launch.assert_not_called()
