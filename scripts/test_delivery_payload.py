"""Check the production delivery payload against the SQLite state vocabulary."""
import json
import re
import unittest
from pathlib import Path
from jsonschema import Draft202012Validator

S = Path(__file__).resolve().parents[1] / "docs/schemas"


class DeliveryPayload(unittest.TestCase):
    def test_status_vocabulary(self):
        domain = json.loads((S / "domain-event.schema.json").read_text(encoding="utf8"))
        schema = domain["$defs"]["payloads"]["notification_delivery_changed"]
        check = Draft202012Validator(schema)
        ddl = (S / "sqlite-v1.sql").read_text(encoding="utf8")
        table = ddl.split("CREATE TABLE notification_deliveries (", 1)[1].split(");", 1)[0]
        allowed = re.findall("'([A-Z_]+)'", table.split("status IN (", 1)[1].split(")", 1)[0])
        self.assertEqual(len(allowed), 6)
        base = {"delivery_id":"d", "source_event_id":"e", "dedupe_key":"k",
                "from":"PENDING", "to":"SENDING", "attempt_count":1}
        for field in ("from", "to"):
            self.assertEqual(set(schema["properties"][field]["enum"]), set(allowed))
            for value in allowed + ["UNKNOWN", "sent", "", None, 0]:
                with self.subTest(field=field, value=value):
                    self.assertEqual(check.is_valid({**base, field:value}), value in allowed)


if __name__ == "__main__":
    unittest.main()
