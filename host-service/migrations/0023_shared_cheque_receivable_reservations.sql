-- Shared customer receivable capacity for cash settlements and incoming-cheque reservations.
-- This migration implements the reservation layer only. It deliberately adds no cheque posting,
-- instrument identity, state transition, HTTP route or user interface.
DO $do$
DECLARE
    k RECORD;
    dropped_count INT:=0;
BEGIN
    -- Do not assume PostgreSQL's generated name for the inline column CHECK.
    FOR k IN
        SELECT conname FROM pg_constraint
        WHERE conrelid='treasury_source_totals'::regclass
          AND contype='c' AND pg_get_constraintdef(oid) ILIKE '%settled_rial%'
    LOOP
        EXECUTE format('ALTER TABLE treasury_source_totals DROP CONSTRAINT %I',k.conname);
        dropped_count:=dropped_count+1;
    END LOOP;
    IF dropped_count<>1 THEN
        RAISE EXCEPTION 'Expected one existing settled_rial check, found %',dropped_count;
    END IF;
END;
$do$;

ALTER TABLE treasury_source_totals
    ADD COLUMN cheque_reserved_rial BIGINT NOT NULL DEFAULT 0,
    ADD COLUMN cheque_cleared_rial BIGINT NOT NULL DEFAULT 0,
    ADD CONSTRAINT treasury_source_totals_shared_capacity_check CHECK (
        settled_rial BETWEEN 0 AND face_rial
        AND cheque_reserved_rial BETWEEN 0 AND face_rial
        AND cheque_cleared_rial BETWEEN 0 AND face_rial
        AND settled_rial + cheque_reserved_rial + cheque_cleared_rial <= face_rial
    );

CREATE TABLE incoming_cheque_reservations (
    company_id UUID NOT NULL,
    cheque_id UUID NOT NULL,
    command_id UUID NOT NULL,
    contact_id UUID NOT NULL,
    business_date DATE NOT NULL,
    total_rial BIGINT NOT NULL CHECK (total_rial BETWEEN 1 AND 9007199254740991),
    actor_user_id UUID NOT NULL,
    request_hash TEXT NOT NULL CHECK (request_hash ~ '^[0-9a-f]{64}$'),
    sealed BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (company_id,cheque_id),
    UNIQUE (company_id,command_id),
    FOREIGN KEY (company_id,contact_id) REFERENCES contacts(company_id,id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,actor_user_id) REFERENCES company_memberships(company_id,user_id) ON DELETE RESTRICT
);

CREATE TABLE incoming_cheque_reservation_allocations (
    company_id UUID NOT NULL,
    cheque_id UUID NOT NULL,
    source_ledger_id UUID NOT NULL,
    control_account_id UUID NOT NULL,
    amount_rial BIGINT NOT NULL CHECK (amount_rial BETWEEN 1 AND 9007199254740991),
    PRIMARY KEY (company_id,cheque_id,source_ledger_id),
    FOREIGN KEY (company_id,cheque_id) REFERENCES incoming_cheque_reservations(company_id,cheque_id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,source_ledger_id) REFERENCES party_ledger_entries(company_id,id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,control_account_id) REFERENCES accounts(company_id,id) ON DELETE RESTRICT
);
CREATE INDEX incoming_cheque_reservation_source_idx
    ON incoming_cheque_reservation_allocations(company_id,source_ledger_id);

-- Keep the cash writer and cheque writer on the same row-level capacity lock.
CREATE OR REPLACE FUNCTION guard_treasury_allocation() RETURNS trigger AS $fn$
DECLARE
    h treasury_settlements%ROWTYPE;
    e party_ledger_entries%ROWTYPE;
    face BIGINT;
BEGIN
    SELECT * INTO STRICT h
    FROM treasury_settlements
    WHERE company_id=NEW.company_id AND id=NEW.settlement_id
    FOR UPDATE;
    IF h.sealed THEN
        RAISE EXCEPTION 'Settlement is sealed' USING ERRCODE='55000';
    END IF;

    SELECT * INTO STRICT e
    FROM party_ledger_entries
    WHERE company_id=NEW.company_id AND id=NEW.source_ledger_id
    FOR UPDATE;
    IF e.source_type NOT IN ('sales_invoice','purchase_invoice','purchase_receipt')
       OR e.contact_id<>h.contact_id OR e.party_role<>h.party_role
       OR e.business_date>h.business_date THEN
        RAISE EXCEPTION 'Settlement source party, role or date mismatch' USING ERRCODE='23514';
    END IF;
    IF NEW.control_account_id IS DISTINCT FROM treasury_source_control_account(NEW.company_id,NEW.source_ledger_id)
       OR NEW.control_account_id=h.liquidity_account_id THEN
        RAISE EXCEPTION 'Settlement historical control account mismatch' USING ERRCODE='23514';
    END IF;

    face:=CASE WHEN e.party_role='customer' THEN e.debit_rial ELSE e.credit_rial END;
    INSERT INTO treasury_source_totals(
        company_id,source_ledger_id,face_rial,settled_rial,cheque_reserved_rial,cheque_cleared_rial
    ) VALUES(NEW.company_id,NEW.source_ledger_id,face,NEW.amount_rial,0,0)
    ON CONFLICT(company_id,source_ledger_id) DO UPDATE
    SET settled_rial=treasury_source_totals.settled_rial+EXCLUDED.settled_rial
    WHERE treasury_source_totals.face_rial=EXCLUDED.face_rial
      AND treasury_source_totals.settled_rial
          <= EXCLUDED.face_rial-treasury_source_totals.cheque_reserved_rial
             -treasury_source_totals.cheque_cleared_rial-EXCLUDED.settled_rial;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Settlement exceeds shared cash and cheque receivable capacity' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$fn$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION guard_treasury_total_update() RETURNS trigger AS $$
BEGIN
    IF TG_OP='UPDATE'
       AND NEW.company_id=OLD.company_id
       AND NEW.source_ledger_id=OLD.source_ledger_id
       AND NEW.face_rial=OLD.face_rial
       AND NEW.settled_rial>=OLD.settled_rial
       AND NEW.cheque_reserved_rial>=OLD.cheque_reserved_rial
       AND NEW.cheque_cleared_rial>=OLD.cheque_cleared_rial
       AND NEW.settled_rial+NEW.cheque_reserved_rial+NEW.cheque_cleared_rial<=NEW.face_rial
    THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'Shared receivable projection cannot be deleted, rewound or over-allocated' USING ERRCODE='55000';
END;
$$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION reconcile_treasury_source() RETURNS trigger AS $$
DECLARE
    expected_cash NUMERIC;
    expected_cheque_reserved NUMERIC;
    actual_cash BIGINT;
    actual_cheque_reserved BIGINT;
    actual_cheque_cleared BIGINT;
    face BIGINT;
    original BIGINT;
BEGIN
    SELECT settled_rial,cheque_reserved_rial,cheque_cleared_rial,face_rial
    INTO actual_cash,actual_cheque_reserved,actual_cheque_cleared,face
    FROM treasury_source_totals
    WHERE company_id=NEW.company_id AND source_ledger_id=NEW.source_ledger_id;

    SELECT CASE WHEN party_role='customer' THEN debit_rial ELSE credit_rial END
    INTO original
    FROM party_ledger_entries
    WHERE company_id=NEW.company_id AND id=NEW.source_ledger_id
      AND source_type IN ('sales_invoice','purchase_invoice','purchase_receipt');

    SELECT COALESCE(sum(amount_rial),0) INTO expected_cash
    FROM treasury_settlement_allocations
    WHERE company_id=NEW.company_id AND source_ledger_id=NEW.source_ledger_id;

    SELECT COALESCE(sum(amount_rial),0) INTO expected_cheque_reserved
    FROM incoming_cheque_reservation_allocations
    WHERE company_id=NEW.company_id AND source_ledger_id=NEW.source_ledger_id;

    -- Clearance and bounce release are intentionally not enabled in this slice.
    IF original IS NULL
       OR actual_cash::numeric IS DISTINCT FROM expected_cash
       OR actual_cheque_reserved::numeric IS DISTINCT FROM expected_cheque_reserved
       OR actual_cheque_cleared IS DISTINCT FROM 0
       OR face IS DISTINCT FROM original
       OR actual_cash::numeric+actual_cheque_reserved::numeric+actual_cheque_cleared::numeric>face::numeric
    THEN
        RAISE EXCEPTION 'Shared cash/cheque receivable projection does not reconcile' USING ERRCODE='23514';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE FUNCTION guard_incoming_cheque_reservation_header() RETURNS trigger AS $$
DECLARE
    contact_role TEXT;
    contact_active BOOLEAN;
BEGIN
    IF TG_OP='INSERT' THEN
        IF NEW.sealed THEN
            RAISE EXCEPTION 'Cheque reservation must be assembled before sealing' USING ERRCODE='23514';
        END IF;
        SELECT role,is_active INTO contact_role,contact_active
        FROM contacts
        WHERE company_id=NEW.company_id AND id=NEW.contact_id
        FOR SHARE;
        IF NOT FOUND OR contact_active IS DISTINCT FROM TRUE
           OR contact_role NOT IN ('customer','both') THEN
            RAISE EXCEPTION 'Cheque reservation customer is missing, inactive or invalid' USING ERRCODE='23514';
        END IF;
        IF NOT EXISTS (
            SELECT 1
            FROM company_memberships m
            JOIN host_users u ON u.id=m.user_id
            JOIN host_role_permissions rp ON rp.role_key=m.role_key
            WHERE m.company_id=NEW.company_id AND m.user_id=NEW.actor_user_id
              AND m.is_active AND u.is_active AND rp.permission_key='treasury.receive'
        ) THEN
            RAISE EXCEPTION 'Cheque reservation actor lacks active receive permission' USING ERRCODE='23514';
        END IF;
        RETURN NEW;
    ELSIF TG_OP='UPDATE' THEN
        IF OLD.sealed OR NEW.sealed IS DISTINCT FROM TRUE
           OR (NEW.company_id,NEW.cheque_id,NEW.command_id,NEW.contact_id,NEW.business_date,
               NEW.total_rial,NEW.actor_user_id,NEW.request_hash,NEW.created_at)
              IS DISTINCT FROM
              (OLD.company_id,OLD.cheque_id,OLD.command_id,OLD.contact_id,OLD.business_date,
               OLD.total_rial,OLD.actor_user_id,OLD.request_hash,OLD.created_at) THEN
            RAISE EXCEPTION 'Cheque reservation header is immutable except for one-way sealing' USING ERRCODE='55000';
        END IF;
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'Cheque reservation cannot be deleted' USING ERRCODE='55000';
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER incoming_cheque_reservation_header_guard
BEFORE INSERT OR UPDATE OR DELETE ON incoming_cheque_reservations
FOR EACH ROW EXECUTE FUNCTION guard_incoming_cheque_reservation_header();
CREATE TRIGGER incoming_cheque_reservations_no_truncate
BEFORE TRUNCATE ON incoming_cheque_reservations
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();

CREATE FUNCTION guard_incoming_cheque_reservation_allocation() RETURNS trigger AS $$
DECLARE
    h incoming_cheque_reservations%ROWTYPE;
    e party_ledger_entries%ROWTYPE;
    invoice_sealed BOOLEAN;
    face BIGINT;
BEGIN
    SELECT * INTO STRICT h
    FROM incoming_cheque_reservations
    WHERE company_id=NEW.company_id AND cheque_id=NEW.cheque_id
    FOR UPDATE;
    IF h.sealed THEN
        RAISE EXCEPTION 'Cheque reservation is sealed' USING ERRCODE='55000';
    END IF;

    -- Enforce deterministic source lock order even for direct SQL callers.
    IF EXISTS (
        SELECT 1 FROM incoming_cheque_reservation_allocations
        WHERE company_id=NEW.company_id AND cheque_id=NEW.cheque_id
          AND source_ledger_id>=NEW.source_ledger_id
    ) THEN
        RAISE EXCEPTION 'Cheque source allocations must be inserted in ascending source order' USING ERRCODE='23514';
    END IF;

    SELECT * INTO STRICT e
    FROM party_ledger_entries
    WHERE company_id=NEW.company_id AND id=NEW.source_ledger_id
    FOR UPDATE;
    IF e.source_type<>'sales_invoice' OR e.party_role<>'customer'
       OR e.contact_id IS DISTINCT FROM h.contact_id
       OR e.business_date>h.business_date OR e.debit_rial<=0 OR e.credit_rial<>0 THEN
        RAISE EXCEPTION 'Cheque reservation source must be a matching original customer invoice' USING ERRCODE='23514';
    END IF;

    SELECT sealed INTO invoice_sealed
    FROM sales_invoices
    WHERE company_id=NEW.company_id AND id=e.source_id
    FOR SHARE;
    IF invoice_sealed IS DISTINCT FROM TRUE THEN
        RAISE EXCEPTION 'Cheque reservation source invoice is not sealed' USING ERRCODE='23514';
    END IF;
    IF NEW.control_account_id IS DISTINCT FROM treasury_source_control_account(NEW.company_id,NEW.source_ledger_id) THEN
        RAISE EXCEPTION 'Cheque reservation must preserve the historical receivable account' USING ERRCODE='23514';
    END IF;

    face:=e.debit_rial;
    INSERT INTO treasury_source_totals(
        company_id,source_ledger_id,face_rial,settled_rial,cheque_reserved_rial,cheque_cleared_rial
    ) VALUES(NEW.company_id,NEW.source_ledger_id,face,0,NEW.amount_rial,0)
    ON CONFLICT(company_id,source_ledger_id) DO UPDATE
    SET cheque_reserved_rial=treasury_source_totals.cheque_reserved_rial+EXCLUDED.cheque_reserved_rial
    WHERE treasury_source_totals.face_rial=EXCLUDED.face_rial
      AND treasury_source_totals.settled_rial
          <= EXCLUDED.face_rial-treasury_source_totals.cheque_reserved_rial
             -treasury_source_totals.cheque_cleared_rial-EXCLUDED.cheque_reserved_rial;
    IF NOT FOUND THEN
        RAISE EXCEPTION 'Cheque reservation exceeds shared cash and cheque receivable capacity' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER incoming_cheque_reservation_allocation_guard
BEFORE INSERT ON incoming_cheque_reservation_allocations
FOR EACH ROW EXECUTE FUNCTION guard_incoming_cheque_reservation_allocation();
CREATE TRIGGER incoming_cheque_reservation_allocations_immutable
BEFORE UPDATE OR DELETE ON incoming_cheque_reservation_allocations
FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER incoming_cheque_reservation_allocations_no_truncate
BEFORE TRUNCATE ON incoming_cheque_reservation_allocations
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();

CREATE FUNCTION verify_incoming_cheque_reservation() RETURNS trigger AS $$
DECLARE
    h incoming_cheque_reservations%ROWTYPE;
    allocation_count BIGINT;
    allocation_total NUMERIC;
BEGIN
    SELECT * INTO STRICT h
    FROM incoming_cheque_reservations
    WHERE company_id=NEW.company_id AND cheque_id=NEW.cheque_id;
    SELECT count(*),COALESCE(sum(amount_rial),0)
    INTO allocation_count,allocation_total
    FROM incoming_cheque_reservation_allocations
    WHERE company_id=h.company_id AND cheque_id=h.cheque_id;
    IF NOT h.sealed OR allocation_count NOT BETWEEN 1 AND 250 OR allocation_total<>h.total_rial THEN
        RAISE EXCEPTION 'Cheque reservation must be sealed with 1..250 allocations exactly matching face value' USING ERRCODE='23514';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM host_security_audit_events a
        WHERE a.company_id=h.company_id
          AND a.event_type='treasury.cheque_reserved'
          AND a.target_type='incoming_cheque_reservation'
          AND a.target_id=h.cheque_id
          AND a.actor_user_id=h.actor_user_id
    ) THEN
        RAISE EXCEPTION 'Cheque reservation audit event is missing or mismatched' USING ERRCODE='23514';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE CONSTRAINT TRIGGER incoming_cheque_reservation_complete
AFTER INSERT OR UPDATE ON incoming_cheque_reservations
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION verify_incoming_cheque_reservation();

CREATE CONSTRAINT TRIGGER incoming_cheque_reservation_reconcile
AFTER INSERT ON incoming_cheque_reservation_allocations
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION reconcile_treasury_source();

CREATE OR REPLACE FUNCTION guard_treasury_cheque_reservation_audit() RETURNS trigger AS $$
BEGIN
    IF NEW.event_type='treasury.cheque_reserved' AND NOT EXISTS (
        SELECT 1 FROM incoming_cheque_reservations h
        WHERE h.company_id=NEW.company_id AND h.cheque_id=NEW.target_id
          AND NEW.target_type='incoming_cheque_reservation'
          AND h.actor_user_id=NEW.actor_user_id
    ) THEN
        RAISE EXCEPTION 'Cheque reservation audit target mismatch' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER incoming_cheque_reservation_audit_guard
BEFORE INSERT ON host_security_audit_events
FOR EACH ROW EXECUTE FUNCTION guard_treasury_cheque_reservation_audit();

CREATE UNIQUE INDEX incoming_cheque_reservation_audit_unique
    ON host_security_audit_events(company_id,target_id)
    WHERE event_type='treasury.cheque_reserved';

ALTER TABLE host_security_audit_events
    DROP CONSTRAINT host_security_audit_events_event_type_check,
    DROP CONSTRAINT host_security_audit_target_type_check;
ALTER TABLE host_security_audit_events
    ADD CONSTRAINT host_security_audit_events_event_type_check CHECK (event_type IN (
        'auth.login_succeeded','auth.login_failed','auth.session_revoked','auth.password_change_failed',
        'authorization.denied','user.created','user.deactivated','user.password_changed',
        'membership.created','membership.role_changed','membership.deactivated','membership.reactivated',
        'financial.journal_posted','financial.stock_movement_posted','financial.party_ledger_posted',
        'financial.purchase_receipt_posted','financial.purchase_invoice_posted','financial.sales_invoice_posted',
        'financial.settlement_posted','treasury.cheque_reserved'
    )),
    ADD CONSTRAINT host_security_audit_target_type_check CHECK (
        target_type IS NULL OR target_type IN (
            'journal_entry','stock_movement','party_ledger_entry','purchase_receipt','purchase_invoice',
            'sales_invoice','treasury_settlement','incoming_cheque_reservation'
        )
    );
