"""Disposable design tests. Run with python -B, assertions enabled."""
from pathlib import Path
import json, re, sqlite3, subprocess, tempfile
import yaml
from jsonschema import Draft202012Validator
if not __debug__:
    raise RuntimeError('Assertions must be enabled')
root=Path(__file__).resolve().parent
sc=root.parents[1]
def read(p):return p.read_text(encoding='utf8')
import sqlite3
c=sqlite3.connect(':memory:')
c.execute('pragma foreign_keys=off')
c.execute('pragma legacy_alter_table=on')
for i in range(1,41):
 c.execute("pragma foreign_keys=off")
 c.execute("pragma legacy_alter_table=on")
 try:c.executescript(read(sc/f'sqlite-v{i}.sql'))
 except Exception as exc:print(i,str(exc)[:180]);raise
c.execute('pragma legacy_alter_table=off')
c.execute('pragma foreign_keys=on')
print('ok',c.execute('pragma integrity_check').fetchone(),c.execute('pragma foreign_key_check').fetchall()[:1])
assert c.execute('pragma foreign_keys').fetchone()==(1,)
ddl=read(root/'storage.sql')+'\n'+read(root/'guards.sql')
c.executescript('BEGIN IMMEDIATE;'+ddl+'ROLLBACK;')
assert not c.execute("SELECT name FROM sqlite_master WHERE name GLOB 'draft_*'").fetchall()
c.executescript('BEGIN IMMEDIATE;'+ddl+'COMMIT;')
for w in ('w','other'):
    c.execute("INSERT INTO workspaces(workspace_id,name,owner_principal_id,replication_policy,status,created_at,updated_at) VALUES(?,?,?,'LOCAL_ONLY','ACTIVE','2026-12-12','2026-12-12')",(w,w,'p'))
def reject(sql):
    try:c.execute(sql)
    except sqlite3.IntegrityError:return
    raise AssertionError(sql)
c.execute("INSERT INTO draft_import VALUES('w','i',?,1,0,'PREVIEW')",('a'*64,))
item="INSERT INTO draft_import_item VALUES('w','i','source','IMPORTED','local')"
reject(item)
reject("UPDATE draft_import SET phase='PUBLISHED',version=2")
c.execute("UPDATE draft_import SET phase='STAGING',version=2")
reject(item.replace("'w'","'other'"))
c.execute('SAVEPOINT batch')
c.execute(item)
c.execute('ROLLBACK TO batch')
c.execute('RELEASE batch')
c.execute(item)
reject(item)
c.execute("UPDATE draft_import SET phase='PUBLISHED',version=3,cursor=1")
reject("UPDATE draft_import SET phase='STAGING',version=4")
reject(item.replace('source','new'))
hold="INSERT INTO draft_allowance_hold VALUES('w','r','cap','month','unit',6,'HELD')"
c.execute(hold)
reject(hold)
reject(hold.replace("'r'","'s'").replace('6','-1'))
reject("UPDATE draft_import_item SET local_ref='different'")
reject("DELETE FROM draft_import_item")
reject("INSERT INTO draft_format_report VALUES('w','missing',1,'engine','profile','ref')")
for layer in ('CONVERSATION','TASK','PROGRAM'):
    reject(f"INSERT INTO draft_checkpoint VALUES('w','cp','{layer}','missing',1,printf('%064d',1),printf('%064d',2),0)")
reject("UPDATE draft_allowance_hold SET amount=500")
reject("DELETE FROM draft_allowance_hold")
c.execute("UPDATE draft_allowance_hold SET state='AMBIGUOUS'")
reject("DELETE FROM draft_allowance_hold")
c.execute("UPDATE draft_allowance_hold SET state='SETTLED'")
reject("UPDATE draft_allowance_hold SET state='HELD'")
c.execute("INSERT INTO draft_import VALUES('w','cleanup',?,1,0,'PREVIEW')",('b'*64,))
c.execute("UPDATE draft_import SET phase='STAGING',version=2 WHERE import_id='cleanup'")
c.execute(item.replace("'i'","'cleanup'"))
c.execute("UPDATE draft_import SET phase='CANCELLED',version=3 WHERE import_id='cleanup'")
assert c.execute("DELETE FROM draft_import_item WHERE import_id='cleanup'").rowcount==1
c.commit()
assert not c.execute('pragma foreign_key_check').fetchall()
assert c.execute('pragma integrity_check').fetchone()==('ok',)
c.close()
events=json.loads(read(root/'event-fragments.schema.json'))
Draft202012Validator.check_schema(events)
v=Draft202012Validator(events)
new=set()
for row in events['oneOf']:
    props=row['properties']
    event=props['type']['const']
    new.add(event)
    field=next(k for k in props['payload']['required'] if k!='projection_version')
    data={'type':event,'payload':{field:'ref','projection_version':1}}
    assert v.is_valid(data)
    data['payload']['native_handle']='forbidden'
    assert not v.is_valid(data)
api=yaml.safe_load(read(root/'operator.openapi.yaml'))
ipc=json.loads(read(root/'ipc.json'))
rust=read(root/'services.rs')
catalog=read(sc.parent/'EVENTS.md')
assert len(ipc)==len(api['paths'])==13
assert len(new)==5 and all(t not in catalog for t in new)
for cmd,row in ipc.items():
    op=api['paths'][row['path']][row['method'].lower()]
    assert row['operation']==op['operationId']
    assert row['if_match']==('IfMatch' in str(op['parameters']))
    assert row['idempotency']==('IdempotencyKey' in str(op['parameters']))
    assert row['invalidate_on'] in new or row['invalidate_on'] in catalog
    assert 'fn '+cmd+'(' in rust and 'pub trait '+row['service'] in rust
    assert row['result'] in str(op['responses'])
    if row['body']:assert row['body'] in str(op['requestBody'])
with tempfile.TemporaryDirectory() as tmp:
    subprocess.run(['rustc','--edition=2021','--crate-type=lib','--emit=metadata','--out-dir',tmp,str(root/'services.rs')],check=True)
print('PASS v1-v40 DDL fixture, rollback, staging, workspace isolation, hold checks, event pairs, IPC mapping, Rust metadata')
