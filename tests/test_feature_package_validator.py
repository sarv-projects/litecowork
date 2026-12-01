import importlib.util
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
MODULE_PATH = ROOT / ".specify" / "scripts" / "validate_feature_package.py"
SPEC = importlib.util.spec_from_file_location("validate_feature_package", MODULE_PATH)
assert SPEC is not None and SPEC.loader is not None
validator = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(validator)


class FeaturePackageTaskReferenceTests(unittest.TestCase):
    def test_task_definitions_ignore_references_in_task_bodies(self):
        tasks = """## 002-T01 - First
- Depends on: 002-T02 and Feature 015 T03

## 002-T02 - Second
- Depends on: NONE
"""

        self.assertEqual(
            validator.task_heading_ids(tasks),
            ["002-T01", "002-T02"],
        )

    def test_dependency_parser_separates_local_and_cross_feature_edges(self):
        local, external = validator.parse_task_dependencies(
            "T01-T03, Feature 015 T23, and 002-T20", "008"
        )

        self.assertEqual(local, {"008-T01", "008-T02", "008-T03"})
        self.assertEqual(external, {"015-T23", "002-T20"})

    def test_dependency_parser_does_not_turn_foreign_task_into_local_edge(self):
        local, external = validator.parse_task_dependencies(
            "Feature 008-T29 and Feature 015 T23", "023"
        )

        self.assertEqual(local, set())
        self.assertEqual(external, {"008-T29", "015-T23"})

    def test_dependency_parser_expands_compact_and_conjoined_cross_feature_refs(self):
        local, external = validator.parse_task_dependencies(
            "T03, T04; Feature 002 T03 and T17; Feature 023-T01/T02/T04/T06",
            "001",
        )

        self.assertEqual(local, {"001-T03", "001-T04"})
        self.assertEqual(
            external,
            {"002-T03", "002-T17", "023-T01", "023-T02", "023-T04", "023-T06"},
        )

    def test_task_graph_rejects_descending_dependency_ranges(self):
        from pathlib import Path

        tasks = """## 001-T01 - Task
- **Status:** NOT STARTED
- **Depends on:** T03-T01
- **Owner:** Test
- **Allowed paths:** tests/
- **Contract:** test
- **Change intent:** test
- **Acceptance:** test
- **Command:** `python -m unittest`
"""

        errors = validator.check_task_graph(Path("001-sample"), tasks)

        self.assertTrue(any("descending dependency range" in error for error in errors))


if __name__ == "__main__":
    unittest.main()
