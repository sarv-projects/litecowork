"""Regression tests against the actual Operator response schema."""
from pathlib import Path
import unittest
import yaml
from jsonschema import Draft202012Validator

ROOT = Path(__file__).resolve().parents[1]


class GroundingResponse(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        api = yaml.safe_load((ROOT / "docs/schemas/operator-api.openapi.yaml").read_text(encoding="utf8"))
        cls.api = api
        cls.schema = Draft202012Validator({
            "components": api["components"],
            "$ref": "#/components/schemas/GroundedRetrievalResponse",
        })

    def check(self, status, citations, valid, **extra):
        record = dict(requestId="request", workspaceId="workspace", status=status,
                      provider=dict(providerId="lexical", providerVersion="1", availability="QUALIFIED",
                                    retrievalMode="LEXICAL_ONLY", placement="LOCAL"),
                      citations=citations, scannedCandidates=1, truncated=False, **extra)
        errors = list(self.schema.iter_errors(record))
        self.assertEqual(not errors, valid, [e.message for e in errors])

    def test_selected_scope(self):
        schema = Draft202012Validator({
            "components": self.api["components"],
            "$ref": "#/components/schemas/GroundedRetrievalRequest",
        })
        self.assertTrue(schema.is_valid({"query":"x"}))
        self.assertFalse(schema.is_valid({"query":"x", "scope":[]}))
        self.assertTrue(schema.is_valid({"query":"x", "scope":[{"resourceId":"doc"}]}))

    def test_declared_path_parameters(self):
        import re
        for path, item in self.api["paths"].items():
            for verb, op in item.items():
                if verb not in {"get", "post", "put", "delete", "patch", "head", "options", "trace"}:
                    continue
                declared = set()
                for param in item.get("parameters", []) + op.get("parameters", []):
                    if "$ref" in param:
                        param = self.api["components"]["parameters"][param["$ref"].split("/")[-1]]
                    if param["in"] == "path":
                        declared.add(param["name"])
                self.assertEqual(set(re.findall(r"{([^}]+)}", path)), declared, (path, verb))

    def test_empty_success(self):
        self.check("GROUNDED", [], False)

    def test_insufficient(self):
        self.check("INSUFFICIENT_EVIDENCE", [], True, insufficientReason="NO_AUTHORIZED_MATCH")
        self.check("INSUFFICIENT_EVIDENCE", [], False)
        self.check("INSUFFICIENT_EVIDENCE", [], False, insufficientReason=None)
        self.check("INSUFFICIENT_EVIDENCE", [], False, insufficientReason="UNKNOWN")

    def test_unavailable(self):
        self.check("PROVIDER_UNAVAILABLE", [], True)
        self.check("PROVIDER_UNAVAILABLE", [], False, insufficientReason="EMPTY_SCOPE")

    def test_evidence(self):
        citation = dict(citationId="c", resourceId="res", resourceRevisionId="rev",
                        contentDigest="sha256:" + "a"*64, excerpt="X", providerId="lexical",
                        providerVersion="1", locator=dict(kind="TEXT_SPAN",
                            span=dict(startUtf8Byte=0, endUtf8ByteExclusive=1)))
        self.check("GROUNDED", [citation], True)
        self.check("GROUNDED", [citation], False, insufficientReason="EMPTY_SCOPE")
        self.check("INSUFFICIENT_EVIDENCE", [citation], False, insufficientReason="EMPTY_SCOPE")
        self.check("PROVIDER_UNAVAILABLE", [citation], False)


if __name__ == "__main__":
    unittest.main()
