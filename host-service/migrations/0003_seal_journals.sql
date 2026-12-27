-- Existing committed journals are sealed; new ones must be sealed before commit.
ALTER TABLE journal_entries ADD COLUMN sealed BOOLEAN NOT NULL DEFAULT TRUE;
ALTER TABLE journal_entries ALTER COLUMN sealed SET DEFAULT FALSE;

CREATE FUNCTION guard_journal_header() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'INSERT' THEN
        IF NEW.sealed THEN RAISE EXCEPTION 'New journal must start unsealed' USING ERRCODE = '55000'; END IF;
        RETURN NEW;
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF NOT OLD.sealed AND NEW.sealed
           AND (to_jsonb(NEW) - 'sealed') = (to_jsonb(OLD) - 'sealed') THEN
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION 'Journal header is immutable' USING ERRCODE = '55000';
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER journal_entries_are_immutable ON journal_entries;
CREATE TRIGGER journal_header_guard BEFORE INSERT OR UPDATE OR DELETE ON journal_entries
FOR EACH ROW EXECUTE FUNCTION guard_journal_header();

CREATE FUNCTION guard_journal_line_insert() RETURNS trigger AS $$
DECLARE is_sealed BOOLEAN;
BEGIN
    SELECT sealed INTO is_sealed FROM journal_entries
    WHERE company_id = NEW.company_id AND id = NEW.journal_entry_id FOR UPDATE;
    IF is_sealed IS DISTINCT FROM FALSE THEN
        RAISE EXCEPTION 'Cannot append to sealed or missing journal' USING ERRCODE = '55000';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER journal_line_insert_guard BEFORE INSERT ON journal_lines
FOR EACH ROW EXECUTE FUNCTION guard_journal_line_insert();

CREATE FUNCTION require_sealed_journal() RETURNS trigger AS $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM journal_entries WHERE company_id = NEW.company_id AND id = NEW.id AND sealed) THEN
        RAISE EXCEPTION 'Journal must be sealed before commit' USING ERRCODE = '23514';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE CONSTRAINT TRIGGER journal_must_be_sealed AFTER INSERT ON journal_entries
DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION require_sealed_journal();

CREATE TRIGGER journal_headers_no_truncate BEFORE TRUNCATE ON journal_entries
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER journal_lines_no_truncate BEFORE TRUNCATE ON journal_lines
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();
