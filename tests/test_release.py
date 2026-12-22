import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from scripts.prepare_release import (
    friendly_commit_note,
    friendly_release_notes,
    next_version,
    prepare_release,
    replace_package_version,
)

CARGO = """[package]
name = "jpdf"
version = "0.1.9"
edition = "2024"

[dependencies]
serde = "1"
"""


class ReleaseTests(unittest.TestCase):
    def test_first_release_keeps_manifest_version(self):
        self.assertEqual(next_version("0.1.0", None), "0.1.0")

    def test_patch_increments_and_explicit_minor_major(self):
        self.assertEqual(next_version("0.1.5", "v0.1.5"), "0.1.6")
        self.assertEqual(next_version("0.1.0", "v0.1.9"), "0.1.10")
        self.assertEqual(next_version("0.2.0", "v0.1.5"), "0.2.0")
        self.assertEqual(next_version("1.0.0", "v0.2.5"), "1.0.0")
        with self.assertRaises(ValueError):
            next_version("1.0", None)

    def test_only_package_version_changes(self):
        cargo = CARGO + '\n[package.metadata]\nversion = "9.9.9"\n'
        updated = replace_package_version(cargo, "0.1.10")
        self.assertIn('name = "jpdf"\nversion = "0.1.10"\n', updated)
        self.assertIn('version = "9.9.9"', updated)

    def test_version_and_generated_notes_match_release(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "Cargo.toml").write_text(CARGO, encoding="utf-8")
            (root / "RELEASE_NOTES.md").write_text("Previous notes\n", encoding="utf-8")
            with patch(
                "scripts.prepare_release.git",
                side_effect=[
                    "v0.1.2\nv0.1.9",
                    "head-sha",
                    "tag-sha",
                    "Previous notes",
                    "\n".join(
                        [
                            "chore: release v0.1.9",
                            "docs: refresh README",
                            "ci: split jobs",
                            "test: add coverage",
                            "refactor: clean viewer",
                            "fix: correct reading ribbon",
                            "feat(ui): add update checks",
                            "perf: render pages faster",
                            "chore: tidy scripts",
                            "Unprefixed change",
                        ]
                    ),
                ],
            ):
                self.assertEqual(prepare_release(root), "0.1.10")
            cargo = (root / "Cargo.toml").read_text(encoding="utf-8")
            self.assertIn('version = "0.1.10"', cargo)
            self.assertNotIn('"0.1.9"', cargo)
            notes = (root / "RELEASE_NOTES.md").read_text(encoding="utf-8")
            self.assertTrue(notes.startswith("What's new in jpdf v0.1.10\n"))
            self.assertIn("- Correct reading ribbon", notes)
            self.assertIn("- Add update checks", notes)
            self.assertIn("- Render pages faster", notes)
            for skipped in [
                "chore:",
                "docs:",
                "ci:",
                "test:",
                "refactor:",
                "Unprefixed",
                "feat(",
                "fix:",
                "perf:",
            ]:
                self.assertNotIn(skipped, notes)

    def test_commit_notes_are_filtered_and_sentence_cased(self):
        self.assertEqual(friendly_commit_note("fix: lower case start"), "Lower case start")
        self.assertEqual(friendly_commit_note("feat(ai): Add notes."), "Add notes")
        self.assertIsNone(friendly_commit_note("docs: explain release flow"))
        self.assertIsNone(friendly_commit_note("chore: release v0.2.0"))
        self.assertIsNone(friendly_commit_note("refactor: split module"))
        self.assertIsNone(friendly_commit_note("Plain subject"))
        notes = friendly_release_notes(
            "0.2.0",
            [
                "feat: add search",
                "feat: Add search",
                "fix: stop flicker",
                "test: ignored",
            ],
        )
        self.assertEqual(
            notes,
            "What's new in jpdf v0.2.0\n\n- Add search\n- Stop flicker\n",
        )

    def test_custom_release_notes_are_preserved_and_heading_updated(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            cargo = CARGO.replace('version = "0.1.9"', 'version = "0.2.0"')
            (root / "Cargo.toml").write_text(cargo, encoding="utf-8")
            (root / "RELEASE_NOTES.md").write_text(
                "What's new in jpdf v0.1.0\n\nNew features for friends\n",
                encoding="utf-8",
            )
            with patch(
                "scripts.prepare_release.git",
                side_effect=["v0.1.0", "head-sha", "tag-sha", "Previous notes"],
            ):
                self.assertEqual(prepare_release(root), "0.2.0")
            self.assertEqual(
                (root / "RELEASE_NOTES.md").read_text(encoding="utf-8"),
                "What's new in jpdf v0.2.0\n\nNew features for friends\n",
            )
            self.assertIn('version = "0.2.0"', (root / "Cargo.toml").read_text(encoding="utf-8"))

    def test_custom_notes_without_heading_are_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            cargo = CARGO.replace('version = "0.1.9"', 'version = "0.2.0"')
            (root / "Cargo.toml").write_text(cargo, encoding="utf-8")
            (root / "RELEASE_NOTES.md").write_text("New features for friends\n", encoding="utf-8")
            with patch(
                "scripts.prepare_release.git",
                side_effect=["v0.1.0", "head-sha", "tag-sha", "Previous notes"],
            ):
                with self.assertRaises(ValueError):
                    prepare_release(root)

    def test_empty_release_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            cargo = CARGO.replace('version = "0.1.9"', 'version = "0.1.9"')
            (root / "Cargo.toml").write_text(cargo, encoding="utf-8")
            (root / "RELEASE_NOTES.md").write_text("Previous notes\n", encoding="utf-8")
            with patch(
                "scripts.prepare_release.git",
                side_effect=["v0.1.9", "same-sha", "same-sha"],
            ):
                with self.assertRaises(RuntimeError):
                    prepare_release(root)


if __name__ == "__main__":
    unittest.main()
