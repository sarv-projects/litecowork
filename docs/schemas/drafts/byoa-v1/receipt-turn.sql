-- Candidate guard for 003. Preflight existing rows before assigning a migration.
CREATE TRIGGER context_attachment_receipt_turn_guard
BEFORE INSERT ON context_attachments
WHEN NEW.retrieval_receipt_id IS NOT NULL AND NOT EXISTS (
 SELECT 1 FROM retrieval_receipts r
 WHERE r.workspace_id=NEW.workspace_id AND r.conversation_id=NEW.conversation_id
 AND r.turn_id=NEW.turn_id AND r.retrieval_receipt_id=NEW.retrieval_receipt_id
 AND r.outcome='GROUNDED'
)
BEGIN
 SELECT RAISE(ABORT,'RECEIPT_TURN_MISMATCH');
END;
