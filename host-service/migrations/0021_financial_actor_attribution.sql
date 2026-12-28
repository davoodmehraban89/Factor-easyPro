-- Extend the previous migration without changing its checksum.
ALTER TABLE host_permissions DROP CONSTRAINT host_permissions_permission_key_check;
ALTER TABLE host_permissions ADD CONSTRAINT host_permissions_permission_key_check CHECK (permission_key IN (
        'company.read',
        'company.settings.manage',
        'accounts.read',
        'contacts.read',
        'contacts.manage',
        'products.read',
        'products.manage',
        'sales.read',
        'sales.post',
        'purchases.read',
        'purchases.post',
        'inventory.read',
        'inventory.move',
        'treasury.read',
        'treasury.receive',
        'treasury.pay',
        'reports.read',
        'users.manage',
        'audit.read',
        'backups.manage'
    ,'journals.post'));
INSERT INTO host_permissions(permission_key,description) VALUES ('journals.post','Post journal entries');
INSERT INTO host_role_permissions(role_key,permission_key) VALUES ('owner','journals.post'),('admin','journals.post'),('accountant','journals.post');

-- Authenticated actor attribution for every new Host-originated financial write.
-- Existing historical rows remain NULL; no human actor is fabricated for legacy data.

ALTER TABLE journal_entries ADD COLUMN actor_user_id UUID;
ALTER TABLE stock_movements ADD COLUMN actor_user_id UUID;
ALTER TABLE purchase_receipts ADD COLUMN actor_user_id UUID;
ALTER TABLE purchase_invoices ADD COLUMN actor_user_id UUID;
ALTER TABLE sales_invoices ADD COLUMN actor_user_id UUID;
ALTER TABLE party_ledger_entries ADD COLUMN actor_user_id UUID;

ALTER TABLE journal_entries ADD CONSTRAINT journal_entries_actor_membership_fk
    FOREIGN KEY(company_id,actor_user_id) REFERENCES company_memberships(company_id,user_id) ON DELETE RESTRICT;
ALTER TABLE stock_movements ADD CONSTRAINT stock_movements_actor_membership_fk
    FOREIGN KEY(company_id,actor_user_id) REFERENCES company_memberships(company_id,user_id) ON DELETE RESTRICT;
ALTER TABLE purchase_receipts ADD CONSTRAINT purchase_receipts_actor_membership_fk
    FOREIGN KEY(company_id,actor_user_id) REFERENCES company_memberships(company_id,user_id) ON DELETE RESTRICT;
ALTER TABLE purchase_invoices ADD CONSTRAINT purchase_invoices_actor_membership_fk
    FOREIGN KEY(company_id,actor_user_id) REFERENCES company_memberships(company_id,user_id) ON DELETE RESTRICT;
ALTER TABLE sales_invoices ADD CONSTRAINT sales_invoices_actor_membership_fk
    FOREIGN KEY(company_id,actor_user_id) REFERENCES company_memberships(company_id,user_id) ON DELETE RESTRICT;
ALTER TABLE party_ledger_entries ADD CONSTRAINT party_ledger_actor_membership_fk
    FOREIGN KEY(company_id,actor_user_id) REFERENCES company_memberships(company_id,user_id) ON DELETE RESTRICT;

CREATE INDEX journal_entries_actor_idx ON journal_entries(company_id,actor_user_id) WHERE actor_user_id IS NOT NULL;
CREATE INDEX stock_movements_actor_idx ON stock_movements(company_id,actor_user_id) WHERE actor_user_id IS NOT NULL;
CREATE INDEX purchase_receipts_actor_idx ON purchase_receipts(company_id,actor_user_id) WHERE actor_user_id IS NOT NULL;
CREATE INDEX purchase_invoices_actor_idx ON purchase_invoices(company_id,actor_user_id) WHERE actor_user_id IS NOT NULL;
CREATE INDEX sales_invoices_actor_idx ON sales_invoices(company_id,actor_user_id) WHERE actor_user_id IS NOT NULL;
CREATE INDEX party_ledger_actor_idx ON party_ledger_entries(company_id,actor_user_id) WHERE actor_user_id IS NOT NULL;

CREATE FUNCTION guard_active_financial_actor() RETURNS trigger AS $$
BEGIN
    IF NEW.actor_user_id IS NULL THEN
        RAISE EXCEPTION 'New Host financial writes require an authenticated actor' USING ERRCODE='23514';
    END IF;
    IF NOT EXISTS (
        SELECT 1
        FROM host_users u
        JOIN company_memberships m ON m.user_id=u.id
        WHERE u.id=NEW.actor_user_id
          AND u.is_active
          AND m.company_id=NEW.company_id
          AND m.user_id=NEW.actor_user_id
          AND m.is_active
    ) THEN
        RAISE EXCEPTION 'Financial actor is not an active member of this company' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER zz_journal_entries_actor_guard
BEFORE INSERT ON journal_entries
FOR EACH ROW EXECUTE FUNCTION guard_active_financial_actor();
CREATE TRIGGER zz_stock_movements_actor_guard
BEFORE INSERT ON stock_movements
FOR EACH ROW EXECUTE FUNCTION guard_active_financial_actor();
CREATE TRIGGER zz_purchase_receipts_actor_guard
BEFORE INSERT ON purchase_receipts
FOR EACH ROW EXECUTE FUNCTION guard_active_financial_actor();
CREATE TRIGGER zz_purchase_invoices_actor_guard
BEFORE INSERT ON purchase_invoices
FOR EACH ROW EXECUTE FUNCTION guard_active_financial_actor();
CREATE TRIGGER zz_sales_invoices_actor_guard
BEFORE INSERT ON sales_invoices
FOR EACH ROW EXECUTE FUNCTION guard_active_financial_actor();
CREATE TRIGGER zz_party_ledger_entries_actor_guard
BEFORE INSERT ON party_ledger_entries
FOR EACH ROW EXECUTE FUNCTION guard_active_financial_actor();

CREATE FUNCTION guard_document_actor_matches_journal() RETURNS trigger AS $$
DECLARE journal_actor UUID;
BEGIN
    SELECT actor_user_id INTO journal_actor
    FROM journal_entries
    WHERE company_id=NEW.company_id AND id=NEW.journal_entry_id
    FOR SHARE;
    IF journal_actor IS DISTINCT FROM NEW.actor_user_id THEN
        RAISE EXCEPTION 'Source document actor must match its journal actor' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER zz_purchase_receipts_journal_actor_guard
BEFORE INSERT ON purchase_receipts
FOR EACH ROW EXECUTE FUNCTION guard_document_actor_matches_journal();
CREATE TRIGGER zz_purchase_invoices_journal_actor_guard
BEFORE INSERT ON purchase_invoices
FOR EACH ROW EXECUTE FUNCTION guard_document_actor_matches_journal();
CREATE TRIGGER zz_sales_invoices_journal_actor_guard
BEFORE INSERT ON sales_invoices
FOR EACH ROW EXECUTE FUNCTION guard_document_actor_matches_journal();

CREATE FUNCTION guard_party_ledger_actor_matches_source() RETURNS trigger AS $$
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
    END IF;
    IF source_actor IS DISTINCT FROM NEW.actor_user_id THEN
        RAISE EXCEPTION 'Party ledger actor must match its source document actor' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER zz_party_ledger_source_actor_guard
BEFORE INSERT ON party_ledger_entries
FOR EACH ROW EXECUTE FUNCTION guard_party_ledger_actor_matches_source();

CREATE FUNCTION verify_stock_movement_actor_matches_source() RETURNS trigger AS $$
DECLARE source_actor UUID;
BEGIN
    IF NEW.reference_type='purchase_receipt' THEN
        SELECT actor_user_id INTO source_actor
        FROM purchase_receipts
        WHERE company_id=NEW.company_id AND id=NEW.reference_id::uuid;
    ELSIF NEW.reference_type='purchase_invoice' THEN
        SELECT actor_user_id INTO source_actor
        FROM purchase_invoices
        WHERE company_id=NEW.company_id AND id=NEW.reference_id::uuid;
    ELSIF NEW.reference_type='sales_invoice' THEN
        SELECT actor_user_id INTO source_actor
        FROM sales_invoices
        WHERE company_id=NEW.company_id AND id=NEW.reference_id::uuid;
    ELSE
        RETURN NULL;
    END IF;
    IF source_actor IS NULL OR source_actor IS DISTINCT FROM NEW.actor_user_id THEN
        RAISE EXCEPTION 'Stock movement actor must match its source document actor' USING ERRCODE='23514';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE CONSTRAINT TRIGGER stock_movement_source_actor_reconciliation
AFTER INSERT ON stock_movements
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION verify_stock_movement_actor_matches_source();

ALTER TABLE host_security_audit_events
    ADD COLUMN target_type TEXT,
    ADD COLUMN target_id UUID,
    ADD COLUMN journal_entry_id UUID;

ALTER TABLE host_security_audit_events
    DROP CONSTRAINT host_security_audit_events_event_type_check;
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
        'financial.sales_invoice_posted'
    ));
ALTER TABLE host_security_audit_events
    ADD CONSTRAINT host_security_audit_financial_target_check
    CHECK (
        event_type NOT LIKE 'financial.%'
        OR (
            company_id IS NOT NULL
            AND actor_user_id IS NOT NULL
            AND target_type IS NOT NULL
            AND target_type IN ('journal_entry','stock_movement','party_ledger_entry','purchase_receipt','purchase_invoice','sales_invoice')
            AND target_id IS NOT NULL
        )
    ),
    ADD CONSTRAINT host_security_audit_target_type_check
    CHECK (
        target_type IS NULL
        OR target_type IN ('journal_entry','stock_movement','party_ledger_entry','purchase_receipt','purchase_invoice','sales_invoice')
    ),
    ADD CONSTRAINT host_security_audit_journal_scope_fk
    FOREIGN KEY(company_id,journal_entry_id) REFERENCES journal_entries(company_id,id) ON DELETE RESTRICT;

CREATE INDEX host_security_audit_target_idx
    ON host_security_audit_events(company_id,target_type,target_id)
    WHERE target_id IS NOT NULL;
