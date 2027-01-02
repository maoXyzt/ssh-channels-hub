import tomllib
import unittest
from pathlib import Path

from changelog import CHANGELOG, UNRELEASED, extract, prepare, sections


OLD = "## [1.0.0] - 2026-01-01\n\n- Existing notes.\n"
EMPTY = f"# Changelog\n\n{UNRELEASED}\n\n{OLD}"
PENDING = EMPTY.replace(OLD, "### Upgrade notes\n\nKeep this.\n\n" + OLD)
GENERATED = UNRELEASED + "\n\n### Features\n\n- New feature (#1)"


class ChangelogTests(unittest.TestCase):
    def test_latest_section_matches_manifest(self):
        manifest = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))
        _, history = sections(CHANGELOG.read_text(encoding="utf-8"))
        self.assertEqual(next(iter(history)), manifest["package"]["version"])

    def test_round_trip(self):
        result = prepare(PENDING, "1.0.0", "1.1.0", GENERATED)
        self.assertTrue(result.endswith(OLD))
        self.assertEqual(sections(result)[0], "")
        self.assertEqual(
            extract(result, "1.1.0").split("\n\n", 1)[1],
            "### Upgrade notes\n\nKeep this.\n\n### Features\n\n- New feature (#1)",
        )
        with self.assertRaises(ValueError):
            extract(result, "1.0.0")

    def test_manual_only_and_generated_only(self):
        for source, generated in [(PENDING, ""), (EMPTY, GENERATED)]:
            result = prepare(source, "1.0.0", "1.0.1", generated)
            self.assertIn("## [1.0.1]", extract(result, "1.0.1"))

    def test_heading_whitespace_preserves_markdown(self):
        notes = "    indented code\n\nLine one  \nLine two"
        source = PENDING.replace("### Upgrade notes\n\nKeep this.", notes)
        source = source.replace(UNRELEASED, UNRELEASED + "  ").replace("01-01", "01-01\t")
        result = prepare(source, "1.0.0", "1.1.0", "")
        self.assertIn(notes, extract(result, "1.1.0"))
        self.assertTrue(result.endswith(OLD.replace("01-01", "01-01\t")))

    def test_invalid_releases(self):
        for source, previous, version, generated in [
            (EMPTY, "1.0.0", "1.0.1", UNRELEASED),
            (EMPTY, "1.0.0", "1.0.0", GENERATED),
            (EMPTY, "0.9.0", "1.0.1", GENERATED),
            (EMPTY + OLD, "1.0.0", "1.0.1", GENERATED),
            (EMPTY, "1.0.0", "1.0.1", "unexpected output"),
            (PENDING, "1.0.0", "1.0.1", GENERATED + "\n## [0.9.0] - 2026-01-01\n- stale"),
        ]:
            with self.subTest(source=source, version=version), self.assertRaises(ValueError):
                prepare(source, previous, version, generated)

    def test_cannot_publish_pending_notes(self):
        with self.assertRaises(ValueError):
            extract(PENDING, "1.0.0")
