import tempfile
import unittest
from pathlib import Path

from scripts import audit_v1_design_depth


class DesignDepthPackageManifestTests(unittest.TestCase):
    def test_inventory_reads_active_packages_from_the_specs_manifest(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            specs = root / "specs"
            specs.mkdir()
            (specs / "README.md").write_text(
                "| 001 | First package | [001-first](001-first/README.md) |\n"
                "| 023 | New package | [023-new](023-new/README.md) |\n",
                encoding="utf-8",
            )
            (specs / "001-first").mkdir()
            (specs / "023-new").mkdir()

            actual, manifest = audit_v1_design_depth.feature_package_ids(root)

        self.assertEqual(actual, {"001", "023"})
        self.assertEqual(manifest, {"001", "023"})

    def test_inventory_reports_unregistered_or_missing_package_ids(self):
        with tempfile.TemporaryDirectory() as temporary_directory:
            root = Path(temporary_directory)
            specs = root / "specs"
            specs.mkdir()
            (specs / "README.md").write_text(
                "| 001 | First package | [001-first](001-first/README.md) |\n",
                encoding="utf-8",
            )
            (specs / "001-first").mkdir()
            (specs / "023-new").mkdir()

            actual, manifest = audit_v1_design_depth.feature_package_ids(root)

        self.assertEqual(actual - manifest, {"023"})
        self.assertEqual(manifest - actual, set())


if __name__ == "__main__":
    unittest.main()
