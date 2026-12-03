$ErrorActionPreference = "Continue"
$src = "C:\Users\Sonali\AppData\Local\litecowork-e2e-23d3e555\litecowork.sqlite3"
$dst = Join-Path $env:TEMP "lc-e2e-copy.sqlite3"
Copy-Item $src $dst -Force
Copy-Item ($src + "-wal") ($dst + "-wal") -Force -ErrorAction SilentlyContinue
Copy-Item ($src + "-shm") ($dst + "-shm") -Force -ErrorAction SilentlyContinue
$py = @"
import sqlite3
con = sqlite3.connect(r'$dst')
con.row_factory = sqlite3.Row
print('turns:')
for r in con.execute('select turn_id,status,settled_at,version from conversation_turns'):
    print(dict(r))
print('message_cols:', [x[1] for x in con.execute('pragma table_info(conversation_messages)')])
print('messages:')
for r in con.execute('select * from conversation_messages'):
    d = dict(r)
    for k,v in list(d.items()):
        if isinstance(v,str) and len(v)>160:
            d[k]=v[:160]+'...'
    print(d)
print('events:')
for r in con.execute('select type, substr(payload_json,1,180) p from domain_events order by rowid desc limit 15'):
    print(dict(r))
"@
$pyFile = Join-Path $env:TEMP "lc-check-db.py"
Set-Content $pyFile $py -Encoding utf8
py -3 $pyFile
