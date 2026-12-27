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

-- Snapshot the two control-account destinations used by the legacy
-- single-line purchase command. Historical snapshots are inferred only after
-- proving that the sealed source journal has exactly the expected two lines.
CREATE TABLE purchase_receipt_account_snapshots (
    company_id UUID NOT NULL,
    receipt_id UUID NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('inventory','payable')),
    account_id UUID NOT NULL,
    PRIMARY KEY (company_id,receipt_id,role),
    UNIQUE (company_id,receipt_id,account_id),
    FOREIGN KEY (company_id,receipt_id) REFERENCES purchase_receipts(company_id,id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,account_id) REFERENCES accounts(company_id,id) ON DELETE RESTRICT
);

DO $$
BEGIN
    IF EXISTS (
        SELECT 1
        FROM purchase_receipts r
        WHERE NOT EXISTS (
            SELECT 1 FROM journal_entries j
            WHERE j.company_id=r.company_id AND j.id=r.journal_entry_id
              AND j.sealed AND j.business_date=r.business_date
        )
        OR (SELECT count(*) FROM journal_lines l
            WHERE l.company_id=r.company_id AND l.journal_entry_id=r.journal_entry_id)<>2
        OR (SELECT count(*) FROM journal_lines l
            WHERE l.company_id=r.company_id AND l.journal_entry_id=r.journal_entry_id
              AND l.debit_rial=r.cost_rial AND l.credit_rial=0)<>1
        OR (SELECT count(*) FROM journal_lines l
            WHERE l.company_id=r.company_id AND l.journal_entry_id=r.journal_entry_id
              AND l.debit_rial=0 AND l.credit_rial=r.cost_rial)<>1
    ) THEN
        RAISE EXCEPTION 'Existing purchase receipt journal cannot be safely mapped to inventory and payable roles';
    END IF;
END;
$$ LANGUAGE plpgsql;

INSERT INTO purchase_receipt_account_snapshots(company_id,receipt_id,role,account_id)
SELECT r.company_id,r.id,'inventory',l.account_id
FROM purchase_receipts r
JOIN journal_lines l
  ON l.company_id=r.company_id AND l.journal_entry_id=r.journal_entry_id
 AND l.debit_rial=r.cost_rial AND l.credit_rial=0;

INSERT INTO purchase_receipt_account_snapshots(company_id,receipt_id,role,account_id)
SELECT r.company_id,r.id,'payable',l.account_id
FROM purchase_receipts r
JOIN journal_lines l
  ON l.company_id=r.company_id AND l.journal_entry_id=r.journal_entry_id
 AND l.debit_rial=0 AND l.credit_rial=r.cost_rial;

CREATE FUNCTION guard_purchase_receipt_account_snapshot() RETURNS trigger AS $$
BEGIN
    PERFORM 1 FROM purchase_receipts
    WHERE company_id=NEW.company_id AND id=NEW.receipt_id
    FOR UPDATE;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Purchase receipt account snapshot has no source receipt' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER purchase_receipt_account_snapshot_guard
BEFORE INSERT ON purchase_receipt_account_snapshots
FOR EACH ROW EXECUTE FUNCTION guard_purchase_receipt_account_snapshot();
CREATE TRIGGER purchase_receipt_account_snapshots_immutable
BEFORE UPDATE OR DELETE ON purchase_receipt_account_snapshots
FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER purchase_receipt_account_snapshots_no_truncate
BEFORE TRUNCATE ON purchase_receipt_account_snapshots
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();

CREATE FUNCTION reconcile_purchase_receipt_sources(c UUID, receipt_uuid UUID) RETURNS void AS $$
DECLARE
    r purchase_receipts%ROWTYPE;
    inventory_account UUID;
    payable_account UUID;
    journal_date DATE;
    journal_sealed BOOLEAN;
    line_count BIGINT;
BEGIN
    SELECT * INTO STRICT r
    FROM purchase_receipts
    WHERE company_id=c AND id=receipt_uuid;

    SELECT account_id INTO inventory_account
    FROM purchase_receipt_account_snapshots
    WHERE company_id=c AND receipt_id=receipt_uuid AND role='inventory';
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Purchase receipt inventory account snapshot is missing' USING ERRCODE='23514';
    END IF;

    SELECT account_id INTO payable_account
    FROM purchase_receipt_account_snapshots
    WHERE company_id=c AND receipt_id=receipt_uuid AND role='payable';
    IF NOT FOUND OR inventory_account=payable_account THEN
        RAISE EXCEPTION 'Purchase receipt payable account snapshot is missing or duplicates inventory' USING ERRCODE='23514';
    END IF;

    SELECT business_date,sealed INTO journal_date,journal_sealed
    FROM journal_entries
    WHERE company_id=c AND id=r.journal_entry_id
    FOR SHARE;
    IF NOT FOUND OR journal_sealed IS DISTINCT FROM TRUE OR journal_date IS DISTINCT FROM r.business_date THEN
        RAISE EXCEPTION 'Purchase receipt journal is missing, unsealed or has a different date' USING ERRCODE='23514';
    END IF;

    SELECT count(*) INTO line_count
    FROM journal_lines
    WHERE company_id=c AND journal_entry_id=r.journal_entry_id;
    IF line_count<>2
       OR NOT EXISTS (
            SELECT 1 FROM journal_lines
            WHERE company_id=c AND journal_entry_id=r.journal_entry_id
              AND account_id=inventory_account AND debit_rial=r.cost_rial AND credit_rial=0
       )
       OR NOT EXISTS (
            SELECT 1 FROM journal_lines
            WHERE company_id=c AND journal_entry_id=r.journal_entry_id
              AND account_id=payable_account AND debit_rial=0 AND credit_rial=r.cost_rial
       ) THEN
        RAISE EXCEPTION 'Purchase receipt journal roles do not reconcile to inventory and supplier payable' USING ERRCODE='23514';
    END IF;
END;
$$ LANGUAGE plpgsql;

DO $$
DECLARE receipt_row RECORD;
BEGIN
    FOR receipt_row IN SELECT company_id,id FROM purchase_receipts LOOP
        PERFORM reconcile_purchase_receipt_sources(receipt_row.company_id,receipt_row.id);
    END LOOP;
END;
$$ LANGUAGE plpgsql;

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
        PERFORM reconcile_purchase_receipt_sources(NEW.company_id,NEW.source_id);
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
    PERFORM reconcile_purchase_receipt_sources(NEW.company_id,NEW.id);
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE CONSTRAINT TRIGGER purchase_receipt_party_ledger_complete
AFTER INSERT ON purchase_receipts
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION verify_purchase_receipt_party_ledger();
