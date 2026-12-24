-- Private review journal. Owner events remain in the canonical domain journal.
CREATE TABLE review_call (
 workspace_id TEXT NOT NULL, invocation_id TEXT NOT NULL, call_key TEXT NOT NULL,
 args_digest TEXT NOT NULL CHECK(length(args_digest)=64 AND args_digest NOT GLOB '*[^0-9a-f]*'),
 state TEXT NOT NULL CHECK(state IN ('PENDING','AMBIGUOUS','COMMITTED')),
 receipt_ref TEXT,
 CHECK((state='COMMITTED')=(receipt_ref IS NOT NULL)),
 PRIMARY KEY(workspace_id,invocation_id,call_key),
 FOREIGN KEY(workspace_id,invocation_id) REFERENCES draft_program
) STRICT;
CREATE TABLE review_call_event (
 workspace_id TEXT NOT NULL, invocation_id TEXT NOT NULL, seq INTEGER NOT NULL CHECK(seq>0),
 call_key TEXT NOT NULL, state TEXT NOT NULL CHECK(state IN ('PENDING','AMBIGUOUS','COMMITTED')),
 PRIMARY KEY(workspace_id,invocation_id,seq),
 UNIQUE(workspace_id,invocation_id,call_key,state),
 FOREIGN KEY(workspace_id,invocation_id,call_key) REFERENCES review_call
) STRICT;
CREATE TRIGGER review_call_transition BEFORE UPDATE ON review_call
WHEN OLD.workspace_id!=NEW.workspace_id OR OLD.invocation_id!=NEW.invocation_id OR
 OLD.call_key!=NEW.call_key OR OLD.args_digest!=NEW.args_digest OR
 NOT ((OLD.state='PENDING' AND NEW.state IN ('AMBIGUOUS','COMMITTED')) OR
 (OLD.state='AMBIGUOUS' AND NEW.state='COMMITTED'))
BEGIN SELECT RAISE(ABORT,'invalid call transition'); END;
CREATE TRIGGER review_event_fixed BEFORE UPDATE ON review_call_event
BEGIN SELECT RAISE(ABORT,'immutable event'); END;
CREATE TRIGGER review_event_keep BEFORE DELETE ON review_call_event
BEGIN SELECT RAISE(ABORT,'retained event'); END;
