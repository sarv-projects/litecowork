"""Contract regression for the owner-facing Task proposal."""
import unittest
from pathlib import Path
import yaml
from jsonschema import Draft202012Validator


class PlanReview(unittest.TestCase):
    def test_review_envelope(self):
        source = Path(__file__).resolve().parents[1] / "docs/schemas/operator-api.openapi.yaml"
        api = yaml.safe_load(source.read_text(encoding="utf8"))
        validator = Draft202012Validator({
            "components": api["components"],
            "$ref": "#/components/schemas/ProposedPlanResponse",
        })
        step = {"title": "Read", "objective": "Review", "dependencies": [], "required_capabilities": [], "acceptance_criteria": []}
        digest = "sha256:" + "a" * 64
        for field in ("required_capabilities", "acceptance_criteria"):
            incomplete = {k: v for k, v in step.items() if k != field}
            self.assertFalse(validator.is_valid({"items": [incomplete], "task_spec_revision": 1,
                                                "agent_session_id": "agent",
                                                "proposal_digest": digest}))
        for count, revision, session, valid in [
            (0, None, None, True), (0, 1, "agent", False),
            (1, 1, None, False), (1, None, "agent", False),
            (1, 0, "agent", False), (1, 1, " ", False),
            (1, 1, "agent", True), (100, 1, "agent", True),
            (101, 1, "agent", False),
        ]:
            with self.subTest(count=count, revision=revision, session=session):
                record = {"items": [step] * count, "task_spec_revision": revision,
                          "agent_session_id": session,
                          "proposal_digest": None if count == 0 else digest}
                self.assertEqual(validator.is_valid(record), valid)
        for invalid_digest in (None, "sha256:bad", "sha256:" + "A" * 64):
            with self.subTest(invalid_digest=invalid_digest):
                record = {"items": [step], "task_spec_revision": 1,
                          "agent_session_id": "agent", "proposal_digest": invalid_digest}
                self.assertFalse(validator.is_valid(record))


if __name__ == "__main__":
    unittest.main()
