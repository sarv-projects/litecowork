from dataclasses import replace
import sqlite3, tempfile, unittest, json
from pathlib import Path
from review import Plan, DDL, move
from probe import validate

class Check(unittest.TestCase):
    def setUp(self):
        tmp=tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path=Path(tmp.name)/"test.db"
        self.db=sqlite3.connect(self.path)
        self.db.executescript(DDL)
        self.p=Plan("w","owner","b","opencode","p","USER","skill","sheet","1.1","a"*64,"b"*64,1,"plan1","c"*64,100)
    def tearDown(self):
        self.db.close()
    def go(self,i,s,**kw):
        args=dict(principal="owner",workspace="w",binding="b",now_ms=50,authorized=True,
                  current_digest=self.p.digest(),receipt_digest=self.p.digest())
        args.update(kw)
        plan=args.pop("plan",self.p)
        return move(self.db,plan,"req",i,s,**args)
    def start(self):
        self.go(0,"PREVIEW")
        self.go(1,"APPROVED",human=True)
        self.assertEqual(self.go(2,"STARTED",upstream_approved=True),("STARTED",True))
    def test_denials(self):
        self.go(0,"PREVIEW")
        for k in [dict(authorized=False),dict(workspace="foreign"),dict(principal="agent"),dict(binding="other")]:
            with self.assertRaises(PermissionError):self.go(0,"PREVIEW",**k)
        with self.assertRaises(PermissionError):self.go(1,"APPROVED")
        with self.assertRaisesRegex(ValueError,"EXPIRED"):self.go(1,"APPROVED",human=True,now_ms=100)
        self.go(1,"APPROVED",human=True)
        with self.assertRaises(PermissionError):self.go(2,"STARTED")
        with self.assertRaisesRegex(ValueError,"REPLAN"):self.go(2,"STARTED",current_digest="changed",upstream_approved=True)
        for key in ["profile","version","policy_revision","config_digest","upstream_hash"]:
            with self.assertRaisesRegex(ValueError,"KEY_REUSE"):
                self.go(2,"STARTED",plan=replace(self.p,**{key:"changed"}))
    def test_target_fence(self):
        self.start()
        self.go(3,"UNKNOWN")
        other=replace(self.p,binding="other")
        def issue(i,phase):
            return move(self.db,other,"req2",i,phase,principal="owner",workspace="w",binding="other",
                        now_ms=51,authorized=True,human=True,upstream_approved=True,current_digest=other.digest())
        issue(0,"PREVIEW")
        issue(1,"APPROVED")
        with self.assertRaises(sqlite3.IntegrityError):issue(2,"STARTED")
        self.go(4,"FAILED")
        self.assertTrue(issue(2,"STARTED")[1])
    def test_profile(self):
        for k,v in [("scope","PROJECT"),("kind","plugin"),("kind","mcp"),("host","unknown")]:
            with self.assertRaises(ValueError):self.go(0,"PREVIEW",plan=replace(self.p,**{k:v}))
    def test_restart(self):
        self.start()
        self.db.close()
        self.db=sqlite3.connect(self.path)
        self.assertEqual(self.go(2,"STARTED",upstream_approved=True),("STARTED",False))
        self.go(3,"UNKNOWN")
        with self.assertRaises(ValueError):self.go(4,"STARTED",upstream_approved=True)
        with self.assertRaises(ValueError):self.go(4,"APPLIED",receipt_digest="other")
        self.go(4,"APPLIED",now_ms=200)
        self.go(5,"VERIFIED",now_ms=201)
        self.assertEqual(self.db.execute("SELECT count(*) FROM review_event").fetchone()[0],6)
    def test_atomicity(self):
        self.db.execute("CREATE TRIGGER stop BEFORE INSERT ON review_event BEGIN SELECT RAISE(ABORT,'test'); END")
        with self.assertRaises(sqlite3.IntegrityError):self.go(0,"PREVIEW")
        self.assertEqual(self.db.execute("SELECT count(*) FROM review_operation").fetchone()[0],0)
    def test_repair(self):
        self.start()
        self.go(3,"APPLIED")
        self.go(4,"REPAIR_REQUIRED")
        self.go(5,"RESTORED")
        with self.assertRaises(ValueError):self.go(6,"VERIFIED")
    def test_bridge(self):
        pin=json.loads(Path(__file__).with_name("bridge-pin.json").read_text())["tools"]
        server={"serverInfo":{"name":"litespm-bridge"},"protocolVersion":"2025-11-25","capabilities":{"tools":{}}}
        tools=[dict(name=n,inputSchema=s) for n,s in pin.items()]
        self.assertEqual(validate(server,dict(tools=tools),pin),13)
        for bad in [tools[:-1],tools+tools[:1],tools[:-1]+[dict(tools[-1],inputSchema={})]]:
            with self.assertRaises(ValueError):validate(server,dict(tools=bad),pin)

if __name__=="__main__":unittest.main()
