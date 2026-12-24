"""Run with Python 3.11+, PyYAML and jsonschema. No writes or network."""
from pathlib import Path
import json, re
import yaml
from jsonschema import Draft202012Validator, FormatChecker

from datetime import datetime

checker = FormatChecker()

@checker.checks('date-time', raises=ValueError)
def valid_timestamp(value):
    if not isinstance(value,str):
        return True
    return bool(re.fullmatch(r'\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)',value)) and datetime.fromisoformat(value).tzinfo is not None

root = Path(__file__).resolve().parent
schema = json.loads((root / 'records.schema.json').read_text(encoding='utf8'))
draft = yaml.safe_load((root / 'operator.openapi.yaml').read_text(encoding='utf8'))
live = yaml.safe_load((root.parents[1] / 'operator-api.openapi.yaml').read_text(encoding='utf8'))
defs = schema['$defs']
Draft202012Validator.check_schema(schema)
validators = {k: Draft202012Validator({'$defs': defs, '$ref': '#/$defs/'+k},
              format_checker=checker) for k in defs}

def sample(s):
    if '$ref' in s:
        return sample(defs[s['$ref'].split('/')[-1]])
    if 'const' in s:
        return s['const']
    if 'enum' in s:
        return s['enum'][0]
    for k in ('anyOf','oneOf'):
        if k in s:
            return sample(s[k][0])
    t = s['type']
    if t == 'object':
        return {k:sample(v) for k,v in s['properties'].items()}
    if t == 'array':
        return [sample(s['items']) for _ in range(s.get('minItems',0))]
    if t == 'integer':
        return s['minimum']
    if t == 'boolean':
        return True
    if s.get('format') == 'date-time':
        return '2026-12-12T00:00:00Z'
    return 'a' * s.get('minLength',1)

def valid(k,v):
    if not validators[k].is_valid(v):
        return False
    if k == 'Coverage' and v['verdict']=='COMPLETE':
        return v['inspected_unique'] >= v['required']
    if k == 'ImportView' and v['phase']=='PUBLISHED':
        return v['scanned']==sum(v[f] for f in ('imported','reused','excluded','unsupported','failed','unresolved'))
    if k == 'FormatReport':
        ids = [c['check_id'] for c in v['checks']]
        return len(ids)==len(set(ids))
    if k == 'EntitlementView':
        keys = [(c['kind'],c['constraint_id'],c['window_id']) for c in v['constraints']]
        return len(keys)==len(set(keys))
    return True

assert draft['security']==live['security'] and draft['components']['securitySchemes']==live['components']['securitySchemes']
ids = set()
live_ids = {o.get('operationId') for p in live['paths'].values() for o in p.values() if isinstance(o,dict)}
for path,methods in draft['paths'].items():
    for method,op in methods.items():
        name = op['operationId']
        assert name not in ids | live_ids
        ids.add(name)
        for p,m in live['paths'].items():
            assert method not in m or re.sub(r'{[^}]+}','{}',p)!=re.sub(r'{[^}]+}','{}',path)
        assert set(re.findall(r'{(\w+)}',path))=={x['name'] for x in op['parameters'] if x.get('in')=='path'}
        if method=='post':
            assert op['requestBody']['required'] and 'IdempotencyKey' in str(op['parameters'])
            assert name=='createImportPreview' or 'IfMatch' in str(op['parameters'])
        assert {'400','401','403','404','409','503'} <= op['responses'].keys()
for ref in re.findall(r'"\$ref": "([^"]+)"',json.dumps(draft)):
    filename,ptr = ref.split('#')
    node = {'./records.schema.json':schema,'../../operator-api.openapi.yaml':live}[filename]
    for part in ptr.strip('/').split('/'):
        node=node[part]

for k,s in defs.items():
    value=sample(s)
    assert valid(k,value),k
    assert not valid(k,{**value,'unexpected':True}),k
    for variant in s.get('oneOf',[]):
        assert valid(k,sample(variant)),k
bad = [
 ('Coverage',dict(required=500,inspected_unique=499,verdict='COMPLETE')),
 ('Coverage',dict(inspected_unique=500,missing_strata=1,verdict='COMPLETE')),
 ('Balance',dict(confidence='UNKNOWN',remaining=0)),
 ('ImportView',dict(routines_enabled=True)),
 ('ImportView',dict(phase='PUBLISHED',scanned=1,imported=1,reused=1)),
 ('ProgramControl',dict(command='RESUME')),
 ('ProgramStart',dict(program_sha256='short')),
 ('ProgramLimits',dict(parallelism=17)),
 ('Inspection',dict(state='INSPECTED')),
 ('FormatReport',dict(verdict='PASS',checks=[dict(check_id='x',outcome='FAIL',evidence_id='a')])),
 ('RestoreCommand',dict(review_version=0)),
 ('PerformanceRun',dict(cold_ms=[1]*29)),
 ('SuggestionRank',dict(expires_at='yesterday')),
 ('EntitlementView',dict(constraints=[sample(defs['Constraint'])]*2))]
for k,patch in bad:
    assert not valid(k,{**sample(defs[k]),**patch}), (k,patch)
assert valid('Coverage',{**sample(defs['Coverage']),'required':500,'inspected_unique':500,'verdict':'COMPLETE'})
assert len(ids)==13 and len(defs)==23
print('PASS',len(ids),'operations,',len(defs),'record families,',len(bad),'negative cases plus closed-object and variant checks')
