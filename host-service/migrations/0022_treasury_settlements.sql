-- Allocated cash/bank settlements; no advances, cheques or refunds.
-- Previous migration checksums remain unchanged.
CREATE TABLE treasury_liquidity_accounts (
    company_id UUID NOT NULL,
    account_id UUID NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('cash','bank')),
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    PRIMARY KEY (company_id,account_id),
    FOREIGN KEY (company_id,account_id) REFERENCES accounts(company_id,id) ON DELETE RESTRICT
);

CREATE TABLE treasury_settlements (
    company_id UUID NOT NULL,
    id UUID NOT NULL,
    contact_id UUID NOT NULL,
    party_role TEXT NOT NULL CHECK (party_role IN ('customer','supplier')),
    liquidity_account_id UUID NOT NULL,
    business_date DATE NOT NULL,
    journal_entry_id UUID NOT NULL,
    total_rial BIGINT NOT NULL CHECK (total_rial BETWEEN 1 AND 9007199254740991),
    actor_user_id UUID NOT NULL,
    sealed BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY(company_id,id),
    UNIQUE(company_id,journal_entry_id),
    FOREIGN KEY(company_id,contact_id) REFERENCES contacts(company_id,id),
    FOREIGN KEY(company_id,liquidity_account_id) REFERENCES treasury_liquidity_accounts(company_id,account_id),
    FOREIGN KEY(company_id,journal_entry_id) REFERENCES journal_entries(company_id,id),
    FOREIGN KEY(company_id,actor_user_id) REFERENCES company_memberships(company_id,user_id)
);

CREATE TABLE treasury_settlement_commands (
    company_id UUID NOT NULL REFERENCES companies(id),
    id UUID NOT NULL,
    request_hash TEXT NOT NULL CHECK (request_hash ~ '^[0-9a-f]{64}$'),
    PRIMARY KEY(company_id,id),
    FOREIGN KEY(company_id,id) REFERENCES treasury_settlements(company_id,id) DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE treasury_settlement_allocations (
    company_id UUID NOT NULL,
    settlement_id UUID NOT NULL,
    source_ledger_id UUID NOT NULL,
    control_account_id UUID NOT NULL,
    amount_rial BIGINT NOT NULL CHECK (amount_rial BETWEEN 1 AND 9007199254740991),
    PRIMARY KEY(company_id,settlement_id,source_ledger_id),
    FOREIGN KEY(company_id,settlement_id) REFERENCES treasury_settlements(company_id,id),
    FOREIGN KEY(company_id,source_ledger_id) REFERENCES party_ledger_entries(company_id,id),
    FOREIGN KEY(company_id,control_account_id) REFERENCES accounts(company_id,id)
);
CREATE INDEX treasury_allocations_source_idx ON treasury_settlement_allocations(company_id,source_ledger_id);

-- A row updated atomically per original source protects the cap even when
-- concurrent direct SQL uses repeatable-read isolation.
CREATE TABLE treasury_source_totals (
    company_id UUID NOT NULL,
    source_ledger_id UUID NOT NULL,
    face_rial BIGINT NOT NULL CHECK (face_rial BETWEEN 1 AND 9007199254740991),
    settled_rial BIGINT NOT NULL CHECK (settled_rial BETWEEN 1 AND face_rial),
    PRIMARY KEY(company_id,source_ledger_id),
    FOREIGN KEY(company_id,source_ledger_id) REFERENCES party_ledger_entries(company_id,id)
);

CREATE FUNCTION treasury_source_control_account(c UUID, source_ledger UUID) RETURNS UUID AS $$
DECLARE e party_ledger_entries%ROWTYPE; result UUID;
BEGIN
    SELECT * INTO STRICT e FROM party_ledger_entries WHERE company_id=c AND id=source_ledger;
    IF e.source_type='sales_invoice' THEN
        SELECT account_id INTO result FROM sales_invoice_account_snapshots
        WHERE company_id=c AND invoice_id=e.source_id AND role='receivable';
    ELSIF e.source_type='purchase_invoice' THEN
        SELECT account_id INTO result FROM purchase_invoice_account_snapshots
        WHERE company_id=c AND invoice_id=e.source_id AND role='payable';
    ELSIF e.source_type='purchase_receipt' THEN
        SELECT account_id INTO result FROM purchase_receipt_account_snapshots
        WHERE company_id=c AND receipt_id=e.source_id AND role='payable';
    END IF;
    IF result IS NULL THEN
        RAISE EXCEPTION 'Settlement source lacks a historical control account' USING ERRCODE='23514';
    END IF;
    RETURN result;
END;
$$ LANGUAGE plpgsql STABLE;

CREATE FUNCTION guard_treasury_header() RETURNS trigger AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM treasury_liquidity_accounts l JOIN accounts a ON a.company_id=l.company_id AND a.id=l.account_id
        WHERE l.company_id=NEW.company_id AND l.account_id=NEW.liquidity_account_id
          AND l.is_active AND a.active AND a.postable
    ) THEN
        RAISE EXCEPTION 'Settlement liquidity account is unavailable' USING ERRCODE='23514';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM journal_entries j WHERE j.company_id=NEW.company_id AND j.id=NEW.journal_entry_id
        AND j.sealed AND j.business_date=NEW.business_date AND j.actor_user_id=NEW.actor_user_id
    ) THEN
        RAISE EXCEPTION 'Settlement journal date, seal or actor mismatch' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER treasury_header_guard BEFORE INSERT OR UPDATE OR DELETE ON treasury_settlements
FOR EACH ROW EXECUTE FUNCTION guard_journal_header();
CREATE TRIGGER treasury_header_source_guard BEFORE INSERT ON treasury_settlements
FOR EACH ROW EXECUTE FUNCTION guard_treasury_header();
CREATE TRIGGER zz_treasury_actor_guard BEFORE INSERT ON treasury_settlements
FOR EACH ROW EXECUTE FUNCTION guard_active_financial_actor();

CREATE FUNCTION guard_treasury_allocation() RETURNS trigger AS $$
DECLARE h treasury_settlements%ROWTYPE; e party_ledger_entries%ROWTYPE; face BIGINT;
BEGIN
    SELECT * INTO STRICT h FROM treasury_settlements
    WHERE company_id=NEW.company_id AND id=NEW.settlement_id FOR UPDATE;
    IF h.sealed THEN RAISE EXCEPTION 'Settlement is sealed' USING ERRCODE='55000'; END IF;
    SELECT * INTO STRICT e FROM party_ledger_entries
    WHERE company_id=NEW.company_id AND id=NEW.source_ledger_id FOR UPDATE;
    IF e.source_type NOT IN ('sales_invoice','purchase_invoice','purchase_receipt')
       OR e.contact_id<>h.contact_id OR e.party_role<>h.party_role OR e.business_date>h.business_date THEN
        RAISE EXCEPTION 'Settlement source party, role or date mismatch' USING ERRCODE='23514';
    END IF;
    IF NEW.control_account_id IS DISTINCT FROM treasury_source_control_account(NEW.company_id,NEW.source_ledger_id)
       OR NEW.control_account_id=h.liquidity_account_id THEN
        RAISE EXCEPTION 'Settlement historical control account mismatch' USING ERRCODE='23514';
    END IF;
    face:=CASE WHEN e.party_role='customer' THEN e.debit_rial ELSE e.credit_rial END;
    INSERT INTO treasury_source_totals(company_id,source_ledger_id,face_rial,settled_rial)
    VALUES(NEW.company_id,NEW.source_ledger_id,face,NEW.amount_rial)
    ON CONFLICT(company_id,source_ledger_id) DO UPDATE
    SET settled_rial=treasury_source_totals.settled_rial+EXCLUDED.settled_rial
    WHERE treasury_source_totals.face_rial=EXCLUDED.face_rial
      AND treasury_source_totals.settled_rial<=EXCLUDED.face_rial-EXCLUDED.settled_rial;
    IF NOT FOUND THEN RAISE EXCEPTION 'Settlement exceeds outstanding source balance' USING ERRCODE='23514'; END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER treasury_allocation_guard BEFORE INSERT ON treasury_settlement_allocations
FOR EACH ROW EXECUTE FUNCTION guard_treasury_allocation();

CREATE FUNCTION reconcile_treasury_source() RETURNS trigger AS $$
DECLARE expected NUMERIC; actual BIGINT; face BIGINT; original BIGINT;
BEGIN
    SELECT settled_rial,face_rial INTO actual,face FROM treasury_source_totals
    WHERE company_id=NEW.company_id AND source_ledger_id=NEW.source_ledger_id;
    SELECT CASE WHEN party_role='customer' THEN debit_rial ELSE credit_rial END INTO original
    FROM party_ledger_entries WHERE company_id=NEW.company_id AND id=NEW.source_ledger_id
      AND source_type IN ('sales_invoice','purchase_invoice','purchase_receipt');
    SELECT COALESCE(sum(amount_rial),0) INTO expected FROM treasury_settlement_allocations
    WHERE company_id=NEW.company_id AND source_ledger_id=NEW.source_ledger_id;
    IF original IS NULL OR actual IS DISTINCT FROM expected OR face IS DISTINCT FROM original THEN
        RAISE EXCEPTION 'Settlement source totals do not reconcile' USING ERRCODE='23514';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;
CREATE CONSTRAINT TRIGGER treasury_allocation_reconcile AFTER INSERT ON treasury_settlement_allocations
DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION reconcile_treasury_source();
CREATE CONSTRAINT TRIGGER treasury_total_reconcile AFTER INSERT OR UPDATE ON treasury_source_totals
DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION reconcile_treasury_source();

CREATE FUNCTION guard_treasury_total_update() RETURNS trigger AS $$
BEGIN
    IF TG_OP='UPDATE' AND NEW.company_id=OLD.company_id AND NEW.source_ledger_id=OLD.source_ledger_id
       AND NEW.face_rial=OLD.face_rial AND NEW.settled_rial>=OLD.settled_rial THEN RETURN NEW; END IF;
    RAISE EXCEPTION 'Settlement source projection cannot be deleted or rewound' USING ERRCODE='55000';
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER treasury_total_update_guard BEFORE UPDATE OR DELETE ON treasury_source_totals
FOR EACH ROW EXECUTE FUNCTION guard_treasury_total_update();
CREATE TRIGGER treasury_settlements_no_truncate BEFORE TRUNCATE ON treasury_settlements FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER treasury_settlement_commands_no_truncate BEFORE TRUNCATE ON treasury_settlement_commands FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER treasury_settlement_allocations_no_truncate BEFORE TRUNCATE ON treasury_settlement_allocations FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER treasury_source_totals_no_truncate BEFORE TRUNCATE ON treasury_source_totals FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER treasury_settlement_commands_immutable BEFORE UPDATE OR DELETE ON treasury_settlement_commands FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER treasury_settlement_allocations_immutable BEFORE UPDATE OR DELETE ON treasury_settlement_allocations FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();

-- Extend the previous ledger source checks without altering migration 0018.
DO $$
DECLARE k RECORD; n INT:=0;
BEGIN
    FOR k IN SELECT conname FROM pg_constraint WHERE conrelid='party_ledger_entries'::regclass
        AND contype='c' AND pg_get_constraintdef(oid) LIKE '%source_type%'
    LOOP
        EXECUTE format('ALTER TABLE party_ledger_entries DROP CONSTRAINT %I',k.conname);
        n:=n+1;
    END LOOP;
    IF n<>2 THEN RAISE EXCEPTION 'Unexpected party ledger source constraints: %',n; END IF;
END;
$$;
ALTER TABLE party_ledger_entries ADD CONSTRAINT party_ledger_source_direction_check CHECK (
    (source_type IN ('purchase_receipt','purchase_invoice') AND party_role='supplier' AND debit_rial=0 AND credit_rial>0)
    OR (source_type='sales_invoice' AND party_role='customer' AND debit_rial>0 AND credit_rial=0)
    OR (source_type='treasury_settlement' AND (
        (party_role='customer' AND debit_rial=0 AND credit_rial>0)
        OR (party_role='supplier' AND credit_rial=0 AND debit_rial>0)))
);
CREATE OR REPLACE FUNCTION guard_party_ledger_entry() RETURNS trigger AS $$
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
    ELSIF NEW.source_type='treasury_settlement' THEN
        SELECT contact_id,business_date,journal_entry_id,total_rial,sealed
        INTO source_party,source_date,source_journal,source_total,source_sealed
        FROM treasury_settlements
        WHERE company_id=NEW.company_id AND id=NEW.source_id AND party_role=NEW.party_role
        FOR UPDATE;
        IF NOT FOUND OR source_sealed IS DISTINCT FROM FALSE
           OR NEW.contact_id IS DISTINCT FROM source_party
           OR NEW.business_date IS DISTINCT FROM source_date
           OR NEW.journal_entry_id IS DISTINCT FROM source_journal
           OR (NEW.party_role='customer' AND (NEW.debit_rial<>0 OR NEW.credit_rial IS DISTINCT FROM source_total))
           OR (NEW.party_role='supplier' AND (NEW.credit_rial<>0 OR NEW.debit_rial IS DISTINCT FROM source_total)) THEN
            RAISE EXCEPTION 'Party ledger entry does not match an unsealed treasury settlement' USING ERRCODE='23514';
        END IF;
    ELSE
        SELECT customer_id,business_date,journal_entry_id,total_rial,sealed
        INTO source_party,source_date,source_journal,source_total,source_sealed
        FROM sales_invoices
        WHERE company_id=NEW.company_id AND id=NEW.source_id
        FOR UPDATE;
        IF NOT FOUND OR source_sealed IS DISTINCT FROM FALSE
           OR NEW.party_role<>'customer' OR NEW.contact_id IS DISTINCT FROM source_party
           OR NEW.business_date IS DISTINCT FROM source_date
           OR NEW.journal_entry_id IS DISTINCT FROM source_journal
           OR NEW.debit_rial IS DISTINCT FROM source_total OR NEW.credit_rial<>0 THEN
            RAISE EXCEPTION 'Customer ledger entry does not match an unsealed sales invoice' USING ERRCODE='23514';
        END IF;
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION guard_party_ledger_actor_matches_source() RETURNS trigger AS $$
DECLARE source_actor UUID;
BEGIN
    IF NEW.source_type='purchase_receipt' THEN
        SELECT actor_user_id INTO source_actor
        FROM purchase_receipts WHERE company_id=NEW.company_id AND id=NEW.source_id FOR SHARE;
    ELSIF NEW.source_type='purchase_invoice' THEN
        SELECT actor_user_id INTO source_actor
        FROM purchase_invoices WHERE company_id=NEW.company_id AND id=NEW.source_id FOR SHARE;
    ELSIF NEW.source_type='sales_invoice' THEN
        SELECT actor_user_id INTO source_actor
        FROM sales_invoices WHERE company_id=NEW.company_id AND id=NEW.source_id FOR SHARE;
    ELSIF NEW.source_type='treasury_settlement' THEN
        SELECT actor_user_id INTO source_actor
        FROM treasury_settlements WHERE company_id=NEW.company_id AND id=NEW.source_id FOR SHARE;
    END IF;
    IF source_actor IS DISTINCT FROM NEW.actor_user_id THEN
        RAISE EXCEPTION 'Party ledger actor must match its source document actor' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

ALTER TABLE host_security_audit_events
    DROP CONSTRAINT host_security_audit_events_event_type_check,
    DROP CONSTRAINT host_security_audit_financial_target_check,
    DROP CONSTRAINT host_security_audit_target_type_check;
ALTER TABLE host_security_audit_events
    ADD CONSTRAINT host_security_audit_events_event_type_check
    CHECK (event_type IN (
        'auth.login_succeeded',
        'auth.login_failed',
        'auth.session_revoked',
        'auth.password_change_failed',
        'authorization.denied',
        'user.created',
        'user.deactivated',
        'user.password_changed',
        'membership.created',
        'membership.role_changed',
        'membership.deactivated',
        'membership.reactivated',
        'financial.journal_posted',
        'financial.stock_movement_posted',
        'financial.party_ledger_posted',
        'financial.purchase_receipt_posted',
        'financial.purchase_invoice_posted',
        'financial.sales_invoice_posted',
        'financial.settlement_posted'
    ));
ALTER TABLE host_security_audit_events
    ADD CONSTRAINT host_security_audit_financial_target_check
    CHECK (
        event_type NOT LIKE 'financial.%'
        OR (
            company_id IS NOT NULL
            AND actor_user_id IS NOT NULL
            AND target_type IS NOT NULL
            AND target_type IN ('journal_entry','stock_movement','party_ledger_entry','purchase_receipt','purchase_invoice','sales_invoice','treasury_settlement')
            AND target_id IS NOT NULL
        )
    ),
    ADD CONSTRAINT host_security_audit_target_type_check
    CHECK (
        target_type IS NULL
        OR target_type IN ('journal_entry','stock_movement','party_ledger_entry','purchase_receipt','purchase_invoice','sales_invoice','treasury_settlement')
    );

CREATE UNIQUE INDEX treasury_audit_target_unique ON host_security_audit_events(company_id,target_id)
WHERE event_type='financial.settlement_posted';

CREATE FUNCTION verify_treasury_settlement() RETURNS trigger AS $$
DECLARE h treasury_settlements%ROWTYPE; n BIGINT; total NUMERIC;
BEGIN
    SELECT * INTO STRICT h FROM treasury_settlements WHERE company_id=NEW.company_id AND id=NEW.id;
    SELECT count(*),COALESCE(sum(amount_rial),0) INTO n,total FROM treasury_settlement_allocations
    WHERE company_id=h.company_id AND settlement_id=h.id;
    IF NOT h.sealed OR n NOT BETWEEN 1 AND 250 OR total<>h.total_rial
        OR NOT EXISTS (SELECT 1 FROM treasury_settlement_commands WHERE company_id=h.company_id AND id=h.id) THEN
        RAISE EXCEPTION 'Settlement seal, command or allocation totals invalid' USING ERRCODE='23514';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM party_ledger_entries e
        WHERE e.company_id=h.company_id AND e.source_type='treasury_settlement' AND e.source_id=h.id
        AND e.actor_user_id=h.actor_user_id AND e.contact_id=h.contact_id AND e.party_role=h.party_role
        AND e.business_date=h.business_date AND e.journal_entry_id=h.journal_entry_id
        AND ((h.party_role='customer' AND e.debit_rial=0 AND e.credit_rial=h.total_rial)
          OR (h.party_role='supplier' AND e.credit_rial=0 AND e.debit_rial=h.total_rial))) THEN
        RAISE EXCEPTION 'Settlement party ledger does not reconcile' USING ERRCODE='23514';
    END IF;
    IF NOT EXISTS (SELECT 1 FROM host_security_audit_events a
        WHERE a.company_id=h.company_id AND a.event_type='financial.settlement_posted'
        AND a.target_type='treasury_settlement' AND a.target_id=h.id AND a.actor_user_id=h.actor_user_id
        AND a.journal_entry_id=h.journal_entry_id) THEN
        RAISE EXCEPTION 'Settlement financial audit is missing' USING ERRCODE='23514';
    END IF;
    IF EXISTS (
        WITH expected AS (
            SELECT control_account_id AS account_id,
                sum(CASE WHEN h.party_role='supplier' THEN amount_rial ELSE 0 END)::numeric AS debit,
                sum(CASE WHEN h.party_role='customer' THEN amount_rial ELSE 0 END)::numeric AS credit
            FROM treasury_settlement_allocations WHERE company_id=h.company_id AND settlement_id=h.id
            GROUP BY control_account_id
            UNION ALL
            SELECT h.liquidity_account_id,
                CASE WHEN h.party_role='customer' THEN h.total_rial ELSE 0 END::numeric,
                CASE WHEN h.party_role='supplier' THEN h.total_rial ELSE 0 END::numeric
        ), actual AS (
            SELECT account_id,sum(debit_rial) AS debit,sum(credit_rial) AS credit
            FROM journal_lines WHERE company_id=h.company_id AND journal_entry_id=h.journal_entry_id
            GROUP BY account_id
        )
        SELECT 1 FROM expected FULL JOIN actual USING(account_id)
        WHERE expected.debit IS DISTINCT FROM actual.debit OR expected.credit IS DISTINCT FROM actual.credit
    ) THEN
        RAISE EXCEPTION 'Settlement journal does not reconcile to allocation accounts' USING ERRCODE='23514';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;
CREATE CONSTRAINT TRIGGER treasury_settlement_complete AFTER INSERT OR UPDATE ON treasury_settlements
DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION verify_treasury_settlement();

CREATE FUNCTION guard_treasury_audit_target() RETURNS trigger AS $$
BEGIN
    IF NEW.event_type='financial.settlement_posted' AND NOT EXISTS (
        SELECT 1 FROM treasury_settlements h WHERE h.company_id=NEW.company_id AND h.id=NEW.target_id
          AND NEW.target_type='treasury_settlement' AND h.actor_user_id=NEW.actor_user_id
          AND h.journal_entry_id=NEW.journal_entry_id
    ) THEN RAISE EXCEPTION 'Settlement audit target mismatch' USING ERRCODE='23514'; END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER treasury_audit_target_guard BEFORE INSERT ON host_security_audit_events
FOR EACH ROW EXECUTE FUNCTION guard_treasury_audit_target();
