-- Foundation only: journal integration follows after legacy reconciliation.
CREATE TABLE fiscal_periods (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    id UUID NOT NULL,
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    starts_on DATE NOT NULL,
    ends_on DATE NOT NULL,
    closed BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (company_id, id),
    CHECK (starts_on <= ends_on)
);

-- Serialize period changes per company without requiring extensions.
CREATE FUNCTION guard_fiscal_period() RETURNS trigger AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Fiscal periods cannot be deleted' USING ERRCODE = '55000';
    END IF;
    IF TG_OP = 'UPDATE' THEN
        IF OLD.closed OR NEW.company_id <> OLD.company_id OR NEW.id <> OLD.id
           OR NEW.starts_on <> OLD.starts_on OR NEW.ends_on <> OLD.ends_on THEN
            RAISE EXCEPTION 'Fiscal period identity, dates and closed periods are immutable' USING ERRCODE = '55000';
        END IF;
        RETURN NEW;
    END IF;
    -- Actual row update creates a write conflict under repeatable-read isolation.
    UPDATE companies SET name = name WHERE id = NEW.company_id;
    IF EXISTS (SELECT 1 FROM fiscal_periods
        WHERE company_id = NEW.company_id
        AND starts_on <= NEW.ends_on AND ends_on >= NEW.starts_on) THEN
        RAISE EXCEPTION 'Overlapping fiscal period' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER fiscal_period_guard BEFORE INSERT OR UPDATE OR DELETE ON fiscal_periods
FOR EACH ROW EXECUTE FUNCTION guard_fiscal_period();

ALTER TABLE accounts ADD COLUMN parent_id UUID;
ALTER TABLE accounts ADD COLUMN account_level SMALLINT NOT NULL DEFAULT 1 CHECK (account_level BETWEEN 1 AND 4);
ALTER TABLE accounts ADD COLUMN active BOOLEAN NOT NULL DEFAULT TRUE;
ALTER TABLE accounts ADD COLUMN postable BOOLEAN NOT NULL DEFAULT TRUE;
ALTER TABLE accounts ADD COLUMN normal_side TEXT CHECK (normal_side IN ('debit','credit'));
ALTER TABLE accounts ADD CONSTRAINT account_parent_scope
    FOREIGN KEY (company_id, parent_id) REFERENCES accounts(company_id,id) ON DELETE RESTRICT;
ALTER TABLE accounts ADD CONSTRAINT account_root_level
    CHECK ((parent_id IS NULL AND account_level = 1) OR (parent_id IS NOT NULL AND account_level > 1));

CREATE FUNCTION guard_account_hierarchy() RETURNS trigger AS $$
DECLARE p accounts%ROWTYPE;
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF NEW.company_id <> OLD.company_id OR NEW.id <> OLD.id
           OR NEW.parent_id IS DISTINCT FROM OLD.parent_id OR NEW.account_level <> OLD.account_level THEN
            RAISE EXCEPTION 'Account hierarchy identity cannot be rewritten' USING ERRCODE = '55000';
        END IF;
    END IF;
    IF NEW.parent_id IS NOT NULL THEN
        SELECT * INTO p FROM accounts WHERE company_id = NEW.company_id AND id = NEW.parent_id FOR UPDATE;
        IF NOT FOUND OR p.account_level + 1 <> NEW.account_level OR p.postable THEN
            RAISE EXCEPTION 'Invalid account parent' USING ERRCODE = '23514';
        END IF;
    END IF;
    IF NEW.postable AND EXISTS (SELECT 1 FROM accounts WHERE company_id = NEW.company_id AND parent_id = NEW.id) THEN
        RAISE EXCEPTION 'Group account cannot be postable' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER account_hierarchy_guard BEFORE INSERT OR UPDATE ON accounts
FOR EACH ROW EXECUTE FUNCTION guard_account_hierarchy();
