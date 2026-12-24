"""Read-only development probe. Never calls tools/call or records package contents."""
import json, subprocess as sp, shutil, tempfile
from pathlib import Path
def handshake(host):
    binary = shutil.which("litespm")
    if not binary:
        raise RuntimeError("LiteSPM unavailable")
    frames = [
        dict(id=1, method="initialize", params=dict(protocolVersion="2025-11-25", capabilities={}, clientInfo=dict(name="litecowork-contract-check", version="1"))),
        dict(method="notifications/initialized"),
        dict(id=2, method="tools/list", params={}),
    ]
    wire = "".join(json.dumps(dict(jsonrpc="2.0", **x))+"\n" for x in frames)
    with tempfile.TemporaryDirectory() as cwd:
        r=sp.run([binary,"bridge","stdio","--host",host],cwd=cwd,input=wire,text=True,capture_output=True,timeout=20,check=True)
    if len(r.stdout)>1048576:
        raise ValueError("oversized handshake")
    frames=[json.loads(line) for line in r.stdout.splitlines() if line.strip()]
    replies={f["id"]:f["result"] for f in frames if "id" in f}
    if set(replies)!={1,2} or len([f for f in frames if "id" in f])!=2:
        raise ValueError("missing or repeated response")
    return replies[1],replies[2]

def validate(server, listing, expected):
    if server["serverInfo"]["name"] != "litespm-bridge" or server["protocolVersion"] != "2025-11-25":
        raise ValueError("identity or protocol drift")
    if "tools" not in server["capabilities"] or listing.get("nextCursor"):
        raise ValueError("incomplete discovery")
    tools = listing["tools"]
    actual = {t["name"]:t["inputSchema"] for t in tools}
    if len(actual)!=len(tools) or actual!=expected:
        raise ValueError("duplicate, missing or changed tool contract")
    return len(actual)

if __name__=="__main__":
    pin=json.loads(Path(__file__).with_name("bridge-pin.json").read_text(encoding="utf8"))
    for host in pin["probeHosts"]:
        init,listing=handshake(host)
        count=validate(init,listing,pin["tools"])
        print(host,init["serverInfo"]["version"],count,"schemas match; installation unverified")
