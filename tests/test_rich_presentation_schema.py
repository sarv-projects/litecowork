"""Schema-level guards for the Feature 016 RichPresentation profile."""
import json
import unittest
from pathlib import Path

from jsonschema import Draft202012Validator


ROOT = Path(__file__).resolve().parents[1]
SCHEMA_PATH = ROOT / "docs" / "schemas" / "rich-presentation.schema.json"


def valid_document(block, origin="SEMANTIC_MESSAGE"):
    return {
        "schema_version": 1,
        "renderer_contract_version": 1,
        "presentation_id": "presentation-test",
        "message_id": "message-test",
        "semantic_content_digest": "sha256:" + "a" * 64,
        "root_blocks": [block],
        "block_provenance": [{
            "block_path": "/0",
            "origin": origin,
            "resource_refs": [],
            "artifact_refs": [],
            "evidence_refs": [],
            "verification_refs": [],
        }],
    }


class RichPresentationSchemaTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.schema = json.loads(SCHEMA_PATH.read_text(encoding="utf-8"))
        Draft202012Validator.check_schema(cls.schema)
        cls.validator = Draft202012Validator(cls.schema)

    def test_semantic_text_slice_remains_in_the_closed_profile(self):
        document = valid_document({
            "kind": "TEXT_SLICE",
            "source": {
                "start_utf8_byte": 0,
                "end_utf8_byte_exclusive": 1,
                "slice_digest": "sha256:" + "b" * 64,
            },
        })
        self.assertEqual(list(self.validator.iter_errors(document)), [])

    def test_block_kinds_match_the_live_v1_and_v2_allowlists(self):
        kinds = set()
        for branch in self.schema["$defs"]["block"]["oneOf"]:
            kind = branch.get("properties", {}).get("kind", {})
            if "const" in kind:
                kinds.add(kind["const"])
            elif "enum" in kind:
                kinds.update(kind["enum"])
        self.assertEqual(kinds, {
            "TEXT_SLICE", "LAYOUT", "CARD", "CALLOUT", "TABLE",
            "METRIC", "CHART", "SAFE_CALCULATOR",
        })

    def test_provenance_matches_the_current_validated_renderer_boundary(self):
        definition = self.schema["$defs"]["block_provenance"]
        self.assertEqual(
            definition["properties"]["origin"]["enum"],
            ["SEMANTIC_MESSAGE", "MODEL_INTENT"],
        )
        self.assertEqual(
            set(definition["properties"]),
            {"block_path", "origin", "resource_refs", "artifact_refs", "evidence_refs", "verification_refs"},
        )
        for field in ("resource_refs", "artifact_refs", "evidence_refs", "verification_refs"):
            self.assertEqual(definition["properties"][field]["maxItems"], 0)

    def test_actions_and_citations_are_empty_until_their_binders_exist(self):
        self.assertEqual(self.schema["properties"]["actions"]["maxItems"], 0)
        self.assertEqual(self.schema["properties"]["citations"]["maxItems"], 0)

    def test_mcp_app_is_rejected_as_a_rich_presentation_block(self):
        for kind in (
            "MCP_APP", "HOST_PROJECTION", "DIAGRAM", "MEDIA", "CHECKLIST",
            "DELIVERABLE_GROUP", "ARTIFACT_COLLECTION", "UNKNOWN_FUTURE_KIND",
        ):
            with self.subTest(kind=kind):
                document = valid_document({"kind": kind})
                self.assertTrue(list(self.validator.iter_errors(document)))

    def test_nonempty_citations_actions_and_source_provenance_are_rejected(self):
        document = valid_document({
            "kind": "TEXT_SLICE",
            "source": {
                "start_utf8_byte": 0,
                "end_utf8_byte_exclusive": 1,
                "slice_digest": "sha256:" + "b" * 64,
            },
        })
        for mutation in (
            lambda value: value.update(citations=[{}]),
            lambda value: value.update(actions=[{}]),
            lambda value: value["block_provenance"][0].update(resource_refs=[{}]),
            lambda value: value["block_provenance"][0].update(artifact_refs=[{}]),
            lambda value: value["block_provenance"][0].update(evidence_refs=["evidence-1"]),
            lambda value: value["block_provenance"][0].update(verification_refs=["verification-1"]),
        ):
            with self.subTest(mutation=mutation):
                candidate = json.loads(json.dumps(document))
                mutation(candidate)
                self.assertTrue(list(self.validator.iter_errors(candidate)))

    def test_mcp_app_is_not_a_rich_presentation_block_provenance_origin(self):
        document = valid_document({
            "kind": "TEXT_SLICE",
            "source": {
                "start_utf8_byte": 0,
                "end_utf8_byte_exclusive": 1,
                "slice_digest": "sha256:" + "b" * 64,
            },
        }, origin="MCP_APP")
        self.assertTrue(list(self.validator.iter_errors(document)))


if __name__ == "__main__":
    unittest.main()
