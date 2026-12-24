"""Run with python -B test_grounding.py. Minimal parents, real v39 DDL."""
from pathlib import Path
import sqlite3
import unittest

HERE = Path(__file__).resolve().parent


class Grounding(unittest.TestCase):
    def setUp(self):
        db = self.db = sqlite3.connect(":memory:")
        self.addCleanup(db.close)
        db.execute("pragma foreign_keys=on")
        for table, columns, values in [
            ("workspaces", "workspace_id", "('w')"),
            ("conversations", "workspace_id,conversation_id", "('w','c')"),
            ("conversation_turns", "conversation_id,turn_id", "('c','a'),('c','b')"),
            ("resources", "workspace_id,resource_id", "('w','file')"),
            ("resource_revisions", "resource_id,resource_revision_id", "('file','v')"),
            ("workspace_roots", "workspace_id,workspace_root_id", "('w','root')"),
        ]:
            db.execute(f"CREATE TABLE {table}({columns},PRIMARY KEY({columns}))")
            db.execute(f"INSERT INTO {table} VALUES {values}")
        db.executescript((HERE.parents[1]/"sqlite-v39.sql").read_text(encoding="utf8"))
        self.digest = "sha256:" + "1"*64
        for rid, status in [("r","GROUNDED"),("no","INSUFFICIENT_EVIDENCE")]:
            db.execute("INSERT INTO retrieval_receipts VALUES (?,'w','c','a',?,'lex','[]',?,'now',?)",
                       (rid,self.digest,status,rid))

    def attach(self, turn, rid):
        self.db.execute("""INSERT INTO context_attachments VALUES
          ('i','w','c',?,'file','v',?,NULL,?,'now','k')""",(turn,self.digest,rid))

    def guard(self):
        self.db.executescript((HERE/"receipt-turn.sql").read_text(encoding="utf8"))

    def test_original_schema_accepts_wrong_turn(self):
        self.attach("b","r")

    def test_guard_blocks_wrong_turn_and_negative_outcome(self):
        self.guard()
        for turn, rid in [("b","r"),("a","no")]:
            with self.assertRaisesRegex(sqlite3.IntegrityError,"RECEIPT_TURN_MISMATCH"):
                self.attach(turn,rid)

    def test_matching_turn(self):
        self.guard()
        self.attach("a","r")

    def test_explicit_reference(self):
        self.guard()
        self.attach("b",None)


if __name__ == "__main__":
    unittest.main()
