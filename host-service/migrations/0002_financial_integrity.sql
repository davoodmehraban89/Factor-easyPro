-- Enforce the financial invariants at the database boundary as well as in the API.
ALTER TABLE idempotency_records
    ALTER COLUMN request_hash TYPE VARCHAR(64)
    USING rtrim(request_hash)::VARCHAR(64);

ALTER TABLE idempotency_records
    ADD CONSTRAINT idempotency_request_hash_length
    CHECK (length(request_hash) = 64);

CREATE FUNCTION enforce_journal_entry_balance() RETURNS trigger AS $$
DECLARE
    target_company UUID;
    target_entry UUID;
    debit_total BIGINT;
    credit_total BIGINT;
BEGIN
    IF TG_TABLE_NAME = 'journal_entries' THEN
        target_company := NEW.company_id;
        target_entry := NEW.id;
    ELSIF TG_OP = 'DELETE' THEN
        target_company := OLD.company_id;
        target_entry := OLD.journal_entry_id;
    ELSE
        target_company := NEW.company_id;
        target_entry := NEW.journal_entry_id;
    END IF;

    SELECT COALESCE(SUM(debit_rial), 0), COALESCE(SUM(credit_rial), 0)
      INTO debit_total, credit_total
      FROM journal_lines
     WHERE company_id = target_company AND journal_entry_id = target_entry;

    IF debit_total <= 0 OR debit_total <> credit_total THEN
        RAISE EXCEPTION 'Journal entry % is not balanced (debit %, credit %)',
            target_entry, debit_total, credit_total
            USING ERRCODE = '23514', CONSTRAINT = 'journal_entry_must_balance';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE CONSTRAINT TRIGGER journal_entry_header_balance_check
AFTER INSERT ON journal_entries
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION enforce_journal_entry_balance();

CREATE CONSTRAINT TRIGGER journal_entry_lines_balance_check
AFTER INSERT OR UPDATE OR DELETE ON journal_lines
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION enforce_journal_entry_balance();

CREATE FUNCTION prevent_posted_financial_mutation() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION 'Posted financial records are immutable; use a referenced correction document'
        USING ERRCODE = '55000';
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER journal_entries_are_immutable
BEFORE UPDATE OR DELETE ON journal_entries
FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();

CREATE TRIGGER journal_lines_are_immutable
BEFORE UPDATE OR DELETE ON journal_lines
FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();
