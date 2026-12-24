"""Offline contract tests only. Never opens an installed LiteCowork database."""
from pathlib import Path
import json, sqlite3, tempfile, threading
from concurrent.futures import ThreadPoolExecutor
import yaml

if not __debug__:
    raise RuntimeError("Assertions required")
root=Path(__file__).resolve().parent
repo=root.parents[3]
def read(p):
    return p.read_text(encoding='utf8')

ipc=json.loads(read(root/'ipc.json'))
models=json.loads(read(root/'records.schema.json'))['$defs']
packages={p.parent.name[:3]:p for p in (repo/'specs').glob('0*/WIRING.yaml')}
seen=[]
records=[]
services=set()
for fid,path in packages.items():
    wiring=yaml.safe_load(read(path))
    for owner,entry in wiring.get('draft_dec12',{}).items():
        assert owner not in services and entry['status']=='DRAFT'
        services.add(owner)
        assert entry['anchor'] in {x['id'] for x in wiring['nodes']}
        assert set(entry['dependencies'])<=packages.keys()
        for cmd in entry['commands']:
            assert ipc[cmd]['service']==owner
            assert ipc[cmd]['result'] in entry['records']
            assert not ipc[cmd]['body'] or ipc[cmd]['body'] in entry['records']
            seen.append(cmd)
        records.extend(entry['records'])
        for file in ('PLAN.md','DATA-MODEL.md','SPEC.md','contracts/ui-behavior.md'):
            assert read(path.parent/file).count('## D12-'+owner.upper()+' (draft review)')==1
assert sorted(seen)==sorted(ipc) and sorted(records)==sorted(models)
assert len(services)==8

def connect():
    db=sqlite3.connect(path,timeout=15)
    db.execute('pragma foreign_keys=on')
    return db

with tempfile.TemporaryDirectory() as tmp:
    path=Path(tmp)/'fixture.sqlite'
    db=connect()
    db.execute('CREATE TABLE workspaces(workspace_id TEXT PRIMARY KEY)')
    db.executemany('INSERT INTO workspaces VALUES (?)',[('one',),('two',)])
    db.commit()
    ddl=read(root/'storage.sql')+'\n'+read(root/'guards.sql')
    db.executescript('BEGIN IMMEDIATE;'+ddl+'COMMIT;')
    db.execute("INSERT INTO draft_import VALUES('one','batch',?,1,0,'PREVIEW')",('a'*64,))
    db.execute("UPDATE draft_import SET phase='STAGING',version=2")
    db.commit()
    def batch(offset):
        db.execute('BEGIN IMMEDIATE')
        db.executemany("INSERT INTO draft_import_item VALUES('one','batch',?,'IMPORTED',?)",
                       [(str(i),'public-'+str(i)) for i in range(offset,offset+1000)])
        assert db.execute("UPDATE draft_import SET cursor=cursor+1000,version=version+1 WHERE cursor=? AND phase='STAGING'",(offset,)).rowcount==1

    for start in range(0,10000,1000):
        if start==4000:
            batch(start)
            db.close()
            db=connect()
            assert db.execute('SELECT cursor FROM draft_import').fetchone()==(4000,)
            assert db.execute('SELECT count(*) FROM draft_import_item').fetchone()==(4000,)
        batch(start)
        db.commit()
    visible="SELECT count(*) FROM draft_import_item JOIN draft_import USING(workspace_id,import_id) WHERE phase='PUBLISHED'"
    assert db.execute(visible).fetchone()==(0,)
    db.execute("UPDATE draft_import SET version=version+1,phase='PUBLISHED' WHERE cursor=10000")
    db.commit()
    db.close()
    db=connect()
    assert db.execute(visible).fetchone()==(10000,)
    gate=threading.Barrier(2)
    def reserve(workspace):
        conn=connect()
        try:
            gate.wait(timeout=10)
            conn.execute('BEGIN IMMEDIATE')
            used=conn.execute("SELECT coalesce(sum(amount),0) FROM draft_allowance_hold WHERE constraint_id='shared' AND window_id='w' AND unit='tokens' AND state IN ('HELD','AMBIGUOUS')").fetchone()[0]
            if used+6>8:
                conn.rollback()
                return False
            conn.execute("INSERT INTO draft_allowance_hold VALUES(?,?,'shared','w','tokens',6,'HELD')",(workspace,workspace))
            conn.commit()
            return True
        finally:
            conn.close()
    with ThreadPoolExecutor(2) as pool:
        assert sorted(pool.map(reserve,['one','two']))==[False,True]
    assert db.execute('SELECT sum(amount) FROM draft_allowance_hold').fetchone()==(6,)
    assert db.execute('pragma integrity_check').fetchone()==('ok',)
    db.close()
print('PASS 8 draft designs, 13 IPC commands, 23 records, 10000 staged outcomes with rollback/reopen, 2 competing reservations')
