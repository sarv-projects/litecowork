"""Verify the review bundle against Feature 013 without changing canonical contracts."""
from pathlib import Path
import json
import re
from jsonschema import Draft202012Validator as Validator

p=Path(__file__).resolve().parent
spec=p.parents[3]/"specs/013-litespm-package-lifecycle-bridge/contracts/api-events.md"
source=spec.read_text(encoding="utf8")
doc=json.loads((p/"operator.json").read_text())
events=json.loads((p/"event-payloads.json").read_text())
routes=set(re.findall(r"`(GET|POST) /v1(/package[^ `]+)`",source))
actual={(verb.upper(),path) for path,ops in doc["paths"].items() for verb in ops}
assert actual==routes and len(actual)==7,(actual,routes)
assert set(events)==set(re.findall(r"`(package\.operation\.[a-z]+\.v1)`",source))
schemas=doc["components"]["schemas"]
for obj in list(schemas.values())+list(events.values()):
    Validator.check_schema(obj)
for name in re.findall(r"#/components/schemas/(\w+)",json.dumps(doc)):
    assert name in schemas
v=Validator(schemas["Preview"])
sample=dict(operation_kind="INSTALL",host_profile_id="local",scope="USER",litespm_listing_ref="pkg",expected_fingerprint="sha256:"+"a"*64)
v.validate(sample)
for patch in [dict(scope="PROJECT"),dict(approvalToken="not-allowed"),dict(litespm_registration_ref="ambiguous"),dict(expected_fingerprint="")]:
    assert not v.is_valid({**sample,**patch})
assert not Validator(schemas["Plan"]).is_valid(dict(plan_digest=sample["expected_fingerprint"],diff="",hazards=[],expires_at="2026-12-12T00:00:00Z",grants_included=True))
print(len(routes),"draft routes,",len(events),"event payloads,",len(schemas),"component schemas. No runtime registrations.")
