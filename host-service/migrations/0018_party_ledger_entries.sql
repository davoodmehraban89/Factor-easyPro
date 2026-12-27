-- Immutable customer/supplier subledger foundation.
-- Positive normalized balances mean the party owes the company (customer AR)
-- or the company owes the party (supplier AP).
CREATE TABLE party_ledger_entries (
    company_id UUID NOT NULL,
    id UUID NOT NULL,
    contact_id UUID NOT NULL,
    party_role TEXT NOT NULL CHECK (party_role IN ('customer','supplier')),
    source_type TEXT NOT NULL CHECK (source_type IN ('purchase_receipt','purchase_invoice','sales_invoice')),
    source_id UUID NOT NULL,
    business_date DATE NOT NULL,
    journal_entry_id UUID NOT NULL,
    debit_rial BIGINT NOT NULL DEFAULT 0 CHECK (debit_rial BETWEEN 0 AND 9007199254740991),
    credit_rial BIGINT NOT NULL DEFAULT 0 CHECK (credit_rial BETWEEN 0 AND 9007199254740991),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (company_id,id),
    UNIQUE (company_id,source_type,source_id,party_role),
    UNIQUE (company_id,journal_entry_id),
    FOREIGN KEY (company_id,contact_id) REFERENCES contacts(company_id,id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,journal_entry_id) REFERENCES journal_entries(company_id,id) ON DELETE RESTRICT,
    CHECK (
        (source_type IN ('purchase_receipt','purchase_invoice') AND party_role='supplier' AND debit_rial=0 AND credit_rial>0)
        OR
        (source_type='sales_invoice' AND party_role='customer' AND debit_rial>0 AND credit_rial=0)
    )
);
CREATE INDEX party_ledger_contact_date_idx
    ON party_ledger_entries(company_id,contact_id,party_role,business_date,created_at);

CREATE FUNCTION guard_party_ledger_entry() RETURNS trigger AS $$
DECLARE
    contact_role TEXT;
    contact_active BOOLEAN;
    journal_date DATE;
    journal_sealed BOOLEAN;
    source_party UUID;
    source_date DATE;
    source_journal UUID;
    source_total BIGINT;
    source_sealed BOOLEAN;
BEGIN
    SELECT role,is_active INTO contact_role,contact_active
    FROM contacts
    WHERE company_id=NEW.company_id AND id=NEW.contact_id
    FOR SHARE;
    IF NOT FOUND OR contact_active IS DISTINCT FROM TRUE THEN
        RAISE EXCEPTION 'Party ledger contact is missing or inactive' USING ERRCODE='23514';
    END IF;
    IF (NEW.party_role='customer' AND contact_role NOT IN ('customer','both'))
       OR (NEW.party_role='supplier' AND contact_role NOT IN ('supplier','both')) THEN
        RAISE EXCEPTION 'Party ledger role does not match contact role' USING ERRCODE='23514';
    END IF;

    SELECT business_date,sealed INTO journal_date,journal_sealed
    FROM journal_entries
    WHERE company_id=NEW.company_id AND id=NEW.journal_entry_id
    FOR SHARE;
    IF NOT FOUND OR journal_sealed IS DISTINCT FROM TRUE OR journal_date IS DISTINCT FROM NEW.business_date THEN
        RAISE EXCEPTION 'Party ledger journal is missing, unsealed or has a different date' USING ERRCODE='23514';
    END IF;

    IF NEW.source_type='purchase_invoice' THEN
        SELECT supplier_id,business_date,journal_entry_id,total_rial,sealed
        INTO source_party,source_date,source_journal,source_total,source_sealed
        FROM purchase_invoices
        WHERE company_id=NEW.company_id AND id=NEW.source_id
        FOR UPDATE;
        IF NOT FOUND OR source_sealed IS DISTINCT FROM FALSE
           OR NEW.party_role<>'supplier' OR NEW.contact_id IS DISTINCT FROM source_party
           OR NEW.business_date IS DISTINCT FROM source_date
           OR NEW.journal_entry_id IS DISTINCT FROM source_journal
           OR NEW.debit_rial<>0 OR NEW.credit_rial IS DISTINCT FROM source_total THEN
            RAISE EXCEPTION 'Supplier ledger entry does not match an unsealed purchase invoice' USING ERRCODE='23514';
        END IF;
    ELSIF NEW.source_type='purchase_receipt' THEN
        SELECT supplier_id,business_date,journal_entry_id,cost_rial
        INTO source_party,source_date,source_journal,source_total
        FROM purchase_receipts
        WHERE company_id=NEW.company_id AND id=NEW.source_id
        FOR UPDATE;
        IF NOT FOUND OR NEW.party_role<>'supplier' OR NEW.contact_id IS DISTINCT FROM source_party
           OR NEW.business_date IS DISTINCT FROM source_date
           OR NEW.journal_entry_id IS DISTINCT FROM source_journal
           OR NEW.debit_rial<>0 OR NEW.credit_rial IS DISTINCT FROM source_total THEN
            RAISE EXCEPTION 'Supplier ledger entry does not match purchase receipt' USING ERRCODE='23514';
        END IF;
    ELSE
        RAISE EXCEPTION 'Sales party ledger source is not installed yet' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

-- Preserve pre-existing single-line purchase receipts and multi-line purchase invoices.
-- This runs before the insert guard so historical sealed documents are not treated
-- as new postings. A journal reused by two source documents fails the unique key
-- and requires explicit historical reconciliation instead of silent omission.
INSERT INTO party_ledger_entries(
    company_id,id,contact_id,party_role,source_type,source_id,business_date,
    journal_entry_id,debit_rial,credit_rial
)
SELECT company_id,gen_random_uuid(),supplier_id,'supplier','purchase_receipt',id,
       business_date,journal_entry_id,0,cost_rial
FROM purchase_receipts;

INSERT INTO party_ledger_entries(
    company_id,id,contact_id,party_role,source_type,source_id,business_date,
    journal_entry_id,debit_rial,credit_rial
)
SELECT company_id,gen_random_uuid(),supplier_id,'supplier','purchase_invoice',id,
       business_date,journal_entry_id,0,total_rial
FROM purchase_invoices;

CREATE TRIGGER party_ledger_entry_guard
BEFORE INSERT ON party_ledger_entries
FOR EACH ROW EXECUTE FUNCTION guard_party_ledger_entry();

CREATE TRIGGER party_ledger_entries_immutable
BEFORE UPDATE OR DELETE ON party_ledger_entries
FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER party_ledger_entries_no_truncate
BEFORE TRUNCATE ON party_ledger_entries
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();

CREATE VIEW party_ledger_balances AS
SELECT
    company_id,
    contact_id,
    party_role,
    SUM(
        CASE WHEN party_role='customer'
             THEN debit_rial::numeric-credit_rial::numeric
             ELSE credit_rial::numeric-debit_rial::numeric
        END
    ) AS balance_rial
FROM party_ledger_entries
GROUP BY company_id,contact_id,party_role;

CREATE FUNCTION verify_purchase_party_ledger() RETURNS trigger AS $$
DECLARE
    h purchase_invoices%ROWTYPE;
    n BIGINT;
    e party_ledger_entries%ROWTYPE;
BEGIN
    SELECT * INTO STRICT h
    FROM purchase_invoices
    WHERE company_id=NEW.company_id AND id=NEW.id;

    SELECT count(*) INTO n
    FROM party_ledger_entries
    WHERE company_id=h.company_id AND source_type='purchase_invoice'
      AND source_id=h.id AND party_role='supplier';
    IF n<>1 THEN
        RAISE EXCEPTION 'Purchase invoice must have exactly one supplier ledger entry' USING ERRCODE='23514';
    END IF;

    SELECT * INTO STRICT e
    FROM party_ledger_entries
    WHERE company_id=h.company_id AND source_type='purchase_invoice'
      AND source_id=h.id AND party_role='supplier';
    IF e.contact_id IS DISTINCT FROM h.supplier_id
       OR e.business_date IS DISTINCT FROM h.business_date
       OR e.journal_entry_id IS DISTINCT FROM h.journal_entry_id
       OR e.debit_rial<>0 OR e.credit_rial IS DISTINCT FROM h.total_rial THEN
        RAISE EXCEPTION 'Supplier subledger does not reconcile to purchase invoice' USING ERRCODE='23514';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE CONSTRAINT TRIGGER purchase_party_ledger_complete
AFTER INSERT OR UPDATE ON purchase_invoices
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION verify_purchase_party_ledger();

CREATE FUNCTION verify_purchase_receipt_party_ledger() RETURNS trigger AS $$
DECLARE
    e party_ledger_entries%ROWTYPE;
    n BIGINT;
BEGIN
    SELECT count(*) INTO n
    FROM party_ledger_entries
    WHERE company_id=NEW.company_id AND source_type='purchase_receipt'
      AND source_id=NEW.id AND party_role='supplier';
    IF n<>1 THEN
        RAISE EXCEPTION 'Purchase receipt must have exactly one supplier ledger entry' USING ERRCODE='23514';
    END IF;

    SELECT * INTO STRICT e
    FROM party_ledger_entries
    WHERE company_id=NEW.company_id AND source_type='purchase_receipt'
      AND source_id=NEW.id AND party_role='supplier';
    IF e.contact_id IS DISTINCT FROM NEW.supplier_id
       OR e.business_date IS DISTINCT FROM NEW.business_date
       OR e.journal_entry_id IS DISTINCT FROM NEW.journal_entry_id
       OR e.debit_rial<>0 OR e.credit_rial IS DISTINCT FROM NEW.cost_rial THEN
        RAISE EXCEPTION 'Supplier subledger does not reconcile to purchase receipt' USING ERRCODE='23514';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE CONSTRAINT TRIGGER purchase_receipt_party_ledger_complete
AFTER INSERT ON purchase_receipts
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION verify_purchase_receipt_party_ledger();
