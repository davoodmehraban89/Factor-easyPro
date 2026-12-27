-- Atomic credit sales with immutable tax, account, stock-cost and customer-ledger snapshots.

CREATE TABLE sales_account_mappings (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    role TEXT NOT NULL CHECK (role IN ('receivable','goods_revenue','service_revenue','output_vat','cogs','inventory')),
    account_id UUID NOT NULL,
    PRIMARY KEY (company_id,role),
    FOREIGN KEY (company_id,account_id) REFERENCES accounts(company_id,id) ON DELETE RESTRICT
);

CREATE TABLE sales_invoice_sequences (
    company_id UUID PRIMARY KEY REFERENCES companies(id) ON DELETE RESTRICT,
    next_number BIGINT NOT NULL CHECK (next_number BETWEEN 1 AND 9007199254740991)
);

CREATE FUNCTION guard_sales_invoice_sequence() RETURNS trigger AS $$
BEGIN
    IF TG_OP='INSERT' THEN
        IF NEW.next_number<>2 THEN
            RAISE EXCEPTION 'Sales invoice sequence must start at 1' USING ERRCODE='23514';
        END IF;
        RETURN NEW;
    ELSIF TG_OP='UPDATE' THEN
        IF NEW.company_id IS DISTINCT FROM OLD.company_id
           OR NEW.next_number IS DISTINCT FROM OLD.next_number+1 THEN
            RAISE EXCEPTION 'Sales invoice sequence may only advance by one' USING ERRCODE='55000';
        END IF;
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'Sales invoice sequence cannot be deleted' USING ERRCODE='55000';
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER sales_invoice_sequence_guard
BEFORE INSERT OR UPDATE OR DELETE ON sales_invoice_sequences
FOR EACH ROW EXECUTE FUNCTION guard_sales_invoice_sequence();
CREATE TRIGGER sales_invoice_sequences_no_truncate
BEFORE TRUNCATE ON sales_invoice_sequences
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();

CREATE TABLE sales_invoices (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    id UUID NOT NULL,
    number BIGINT NOT NULL CHECK (number > 0),
    customer_id UUID NOT NULL,
    customer_name TEXT NOT NULL,
    warehouse_id UUID NOT NULL,
    business_date DATE NOT NULL,
    journal_entry_id UUID NOT NULL,
    subtotal_rial BIGINT NOT NULL CHECK (subtotal_rial BETWEEN 0 AND 9007199254740991),
    discount_rial BIGINT NOT NULL CHECK (discount_rial BETWEEN 0 AND subtotal_rial),
    net_rial BIGINT NOT NULL CHECK (net_rial = subtotal_rial-discount_rial),
    vat_rial BIGINT NOT NULL CHECK (vat_rial BETWEEN 0 AND 9007199254740991),
    total_rial BIGINT NOT NULL CHECK (total_rial = net_rial+vat_rial AND total_rial BETWEEN 1 AND 9007199254740991),
    cogs_total_rial BIGINT NOT NULL DEFAULT 0 CHECK (cogs_total_rial BETWEEN 0 AND 9007199254740991),
    tax_policy_mode TEXT NOT NULL DEFAULT 'effective_dated' CHECK (tax_policy_mode='effective_dated'),
    sealed BOOLEAN NOT NULL DEFAULT FALSE,
    PRIMARY KEY (company_id,id),
    UNIQUE (company_id,number),
    UNIQUE (company_id,journal_entry_id),
    FOREIGN KEY (company_id,customer_id) REFERENCES contacts(company_id,id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,warehouse_id) REFERENCES warehouses(company_id,id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,journal_entry_id) REFERENCES journal_entries(company_id,id) ON DELETE RESTRICT
);

CREATE TABLE sales_invoice_commands (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    id UUID NOT NULL,
    request_hash CHAR(64) NOT NULL,
    PRIMARY KEY (company_id,id),
    FOREIGN KEY (company_id,id) REFERENCES sales_invoices(company_id,id)
        DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE sales_invoice_lines (
    company_id UUID NOT NULL,
    invoice_id UUID NOT NULL,
    position INTEGER NOT NULL CHECK (position BETWEEN 1 AND 250),
    product_id UUID NOT NULL,
    product_name TEXT NOT NULL,
    unit_label TEXT NOT NULL,
    track_inventory BOOLEAN NOT NULL,
    quantity_milli BIGINT NOT NULL CHECK (quantity_milli BETWEEN 1 AND 9007199254740991),
    unit_price_rial BIGINT NOT NULL CHECK (unit_price_rial BETWEEN 0 AND 9007199254740991),
    gross_rial BIGINT NOT NULL CHECK (
        gross_rial=round(quantity_milli::numeric*unit_price_rial/1000)
        AND gross_rial BETWEEN 0 AND 9007199254740991
    ),
    line_discount_rial BIGINT NOT NULL CHECK (line_discount_rial BETWEEN 0 AND gross_rial),
    net_rial BIGINT NOT NULL CHECK (net_rial BETWEEN 0 AND gross_rial-line_discount_rial),
    inventory_cost_rial BIGINT NOT NULL DEFAULT 0
        CHECK (inventory_cost_rial BETWEEN 0 AND 9007199254740991),
    tax_rule_id UUID NOT NULL,
    tax_code_snapshot TEXT NOT NULL CHECK (tax_code_snapshot ~ '^[A-Z][A-Z0-9_]{0,63}$'),
    tax_rule_version_snapshot INTEGER NOT NULL CHECK (tax_rule_version_snapshot > 0),
    tax_effective_from_snapshot DATE NOT NULL,
    tax_effective_to_snapshot DATE NOT NULL,
    tax_rate_bps_snapshot INTEGER NOT NULL CHECK (tax_rate_bps_snapshot BETWEEN 0 AND 10000),
    tax_classification_snapshot TEXT NOT NULL CHECK (tax_classification_snapshot IN ('taxable','exempt','zero_rated')),
    tax_legal_reference_snapshot TEXT NOT NULL CHECK (length(trim(tax_legal_reference_snapshot)) > 0),
    tax_base_rial BIGINT NOT NULL CHECK (tax_base_rial BETWEEN 0 AND 9007199254740991),
    tax_rial BIGINT NOT NULL CHECK (tax_rial BETWEEN 0 AND 9007199254740991),
    PRIMARY KEY (company_id,invoice_id,position),
    FOREIGN KEY (company_id,invoice_id) REFERENCES sales_invoices(company_id,id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,product_id) REFERENCES products(company_id,id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,tax_rule_id) REFERENCES tax_rules(company_id,id) ON DELETE RESTRICT,
    CHECK (tax_effective_from_snapshot < tax_effective_to_snapshot),
    CHECK (tax_base_rial=net_rial),
    CHECK (track_inventory OR inventory_cost_rial=0),
    CHECK (
        (tax_classification_snapshot='taxable' AND tax_rate_bps_snapshot>0)
        OR
        (tax_classification_snapshot IN ('exempt','zero_rated') AND tax_rate_bps_snapshot=0 AND tax_rial=0)
    )
);

CREATE TABLE sales_invoice_account_snapshots (
    company_id UUID NOT NULL,
    invoice_id UUID NOT NULL,
    role TEXT NOT NULL CHECK (role IN ('receivable','goods_revenue','service_revenue','output_vat','cogs','inventory')),
    account_id UUID NOT NULL,
    PRIMARY KEY (company_id,invoice_id,role),
    FOREIGN KEY (company_id,invoice_id) REFERENCES sales_invoices(company_id,id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,account_id) REFERENCES accounts(company_id,id) ON DELETE RESTRICT
);

CREATE TRIGGER sales_invoice_header_guard
BEFORE INSERT OR UPDATE OR DELETE ON sales_invoices
FOR EACH ROW EXECUTE FUNCTION guard_journal_header();

CREATE FUNCTION guard_sales_invoice_master_data() RETURNS trigger AS $$
DECLARE
    contact_name TEXT;
    contact_role TEXT;
    contact_active BOOLEAN;
    warehouse_active BOOLEAN;
BEGIN
    SELECT name,role,is_active
    INTO contact_name,contact_role,contact_active
    FROM contacts
    WHERE company_id=NEW.company_id AND id=NEW.customer_id
    FOR SHARE;
    IF NOT FOUND OR contact_active IS DISTINCT FROM TRUE
       OR contact_role NOT IN ('customer','both')
       OR contact_name IS DISTINCT FROM NEW.customer_name THEN
        RAISE EXCEPTION 'Sales customer snapshot is missing, inactive or inconsistent' USING ERRCODE='23514';
    END IF;

    SELECT active INTO warehouse_active
    FROM warehouses
    WHERE company_id=NEW.company_id AND id=NEW.warehouse_id
    FOR SHARE;
    IF NOT FOUND OR warehouse_active IS DISTINCT FROM TRUE THEN
        RAISE EXCEPTION 'Sales warehouse is missing or inactive' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER sales_invoice_master_data_guard
BEFORE INSERT ON sales_invoices
FOR EACH ROW EXECUTE FUNCTION guard_sales_invoice_master_data();

CREATE FUNCTION guard_sales_invoice_line() RETURNS trigger AS $$
DECLARE
    is_sealed BOOLEAN;
    product_name TEXT;
    product_unit_label TEXT;
    product_track_inventory BOOLEAN;
    product_active BOOLEAN;
BEGIN
    SELECT sealed INTO is_sealed
    FROM sales_invoices
    WHERE company_id=NEW.company_id AND id=NEW.invoice_id
    FOR UPDATE;
    IF is_sealed IS DISTINCT FROM FALSE THEN
        RAISE EXCEPTION 'Sales invoice is sealed or missing' USING ERRCODE='55000';
    END IF;

    SELECT name,unit_label,track_inventory,active_for_sale
    INTO product_name,product_unit_label,product_track_inventory,product_active
    FROM products
    WHERE company_id=NEW.company_id AND id=NEW.product_id
    FOR SHARE;
    IF NOT FOUND OR product_active IS DISTINCT FROM TRUE
       OR product_track_inventory IS DISTINCT FROM NEW.track_inventory
       OR product_name IS DISTINCT FROM NEW.product_name
       OR product_unit_label IS DISTINCT FROM NEW.unit_label THEN
        RAISE EXCEPTION 'Sales product snapshot is inactive or inconsistent' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER sales_invoice_line_insert
BEFORE INSERT ON sales_invoice_lines
FOR EACH ROW EXECUTE FUNCTION guard_sales_invoice_line();
CREATE TRIGGER sales_invoice_lines_immutable
BEFORE UPDATE OR DELETE ON sales_invoice_lines
FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER sales_invoice_commands_immutable
BEFORE UPDATE OR DELETE ON sales_invoice_commands
FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER sales_invoice_account_snapshots_immutable
BEFORE UPDATE OR DELETE ON sales_invoice_account_snapshots
FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();

CREATE TRIGGER sales_invoices_no_truncate
BEFORE TRUNCATE ON sales_invoices
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER sales_invoice_lines_no_truncate
BEFORE TRUNCATE ON sales_invoice_lines
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER sales_invoice_commands_no_truncate
BEFORE TRUNCATE ON sales_invoice_commands
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER sales_invoice_account_snapshots_no_truncate
BEFORE TRUNCATE ON sales_invoice_account_snapshots
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();

CREATE FUNCTION guard_sales_snapshot_insert() RETURNS trigger AS $$
DECLARE is_sealed BOOLEAN;
BEGIN
    SELECT sealed INTO is_sealed
    FROM sales_invoices
    WHERE company_id=NEW.company_id AND id=NEW.invoice_id
    FOR UPDATE;
    IF is_sealed IS DISTINCT FROM FALSE THEN
        RAISE EXCEPTION 'Cannot append account snapshot to sealed sales invoice' USING ERRCODE='55000';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER sales_snapshot_insert_guard
BEFORE INSERT ON sales_invoice_account_snapshots
FOR EACH ROW EXECUTE FUNCTION guard_sales_snapshot_insert();

CREATE FUNCTION snapshot_sales_accounts() RETURNS trigger AS $$
BEGIN
    INSERT INTO sales_invoice_account_snapshots(company_id,invoice_id,role,account_id)
    SELECT NEW.company_id,NEW.id,m.role,m.account_id
    FROM sales_account_mappings m
    WHERE m.company_id=NEW.company_id
    ORDER BY m.role
    FOR SHARE;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER sales_snapshot_on_header
AFTER INSERT ON sales_invoices
FOR EACH ROW EXECUTE FUNCTION snapshot_sales_accounts();

CREATE UNIQUE INDEX sales_stock_line_ref_unique
ON stock_movements(company_id,reference_id,note)
WHERE reference_type='sales_invoice';

CREATE FUNCTION guard_sales_stock_reference() RETURNS trigger AS $$
DECLARE invoice_uuid UUID; is_sealed BOOLEAN;
BEGIN
    IF NEW.reference_type<>'sales_invoice' THEN RETURN NEW; END IF;
    IF NEW.direction<>'out' THEN
        RAISE EXCEPTION 'Sales invoice stock movements must be outbound' USING ERRCODE='23514';
    END IF;
    BEGIN
        invoice_uuid:=NEW.reference_id::uuid;
    EXCEPTION WHEN invalid_text_representation THEN
        RAISE EXCEPTION 'Invalid sales stock reference' USING ERRCODE='23514';
    END;
    IF NEW.reference_id<>invoice_uuid::text THEN
        RAISE EXCEPTION 'Sales reference must be canonical UUID' USING ERRCODE='23514';
    END IF;
    SELECT sealed INTO is_sealed
    FROM sales_invoices
    WHERE company_id=NEW.company_id AND id=invoice_uuid
    FOR UPDATE;
    -- The sales command applies stock before it knows the final COGS journal
    -- amount and therefore inserts the invoice header later in the same tx.
    -- A deferred source trigger below rejects any orphan at commit.
    IF FOUND AND is_sealed IS DISTINCT FROM FALSE THEN
        RAISE EXCEPTION 'Cannot add stock movement to sealed or missing sales invoice' USING ERRCODE='55000';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER sales_stock_reference_guard
BEFORE INSERT ON stock_movements
FOR EACH ROW EXECUTE FUNCTION guard_sales_stock_reference();

CREATE FUNCTION verify_sales_stock_source() RETURNS trigger AS $$
DECLARE invoice_uuid UUID; is_sealed BOOLEAN;
BEGIN
    BEGIN
        invoice_uuid:=NEW.reference_id::uuid;
    EXCEPTION WHEN invalid_text_representation THEN
        RAISE EXCEPTION 'Invalid sales stock reference' USING ERRCODE='23514';
    END;
    SELECT sealed INTO is_sealed
    FROM sales_invoices
    WHERE company_id=NEW.company_id AND id=invoice_uuid;
    IF NOT FOUND OR is_sealed IS DISTINCT FROM TRUE THEN
        RAISE EXCEPTION 'Sales stock movement has no sealed source invoice' USING ERRCODE='23514';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE CONSTRAINT TRIGGER sales_stock_source_complete
AFTER INSERT ON stock_movements
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW
WHEN (NEW.reference_type='sales_invoice')
EXECUTE FUNCTION verify_sales_stock_source();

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

CREATE FUNCTION guard_contact_party_role_change() RETURNS trigger AS $$
BEGIN
    IF NEW.role IS DISTINCT FROM OLD.role AND EXISTS (
        SELECT 1 FROM party_ledger_entries e
        WHERE e.company_id=OLD.company_id AND e.contact_id=OLD.id
          AND (
            (e.party_role='customer' AND NEW.role NOT IN ('customer','both'))
            OR
            (e.party_role='supplier' AND NEW.role NOT IN ('supplier','both'))
          )
    ) THEN
        RAISE EXCEPTION 'Contact role cannot invalidate posted party ledger history' USING ERRCODE='55000';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER contacts_party_role_guard
BEFORE UPDATE OF role ON contacts
FOR EACH ROW EXECUTE FUNCTION guard_contact_party_role_change();

CREATE FUNCTION reconcile_sales_sources(c UUID, invoice_uuid UUID) RETURNS void AS $$
DECLARE
    h sales_invoices%ROWTYPE;
    goods_revenue NUMERIC;
    service_revenue NUMERIC;
    cogs_total NUMERIC;
BEGIN
    SELECT * INTO STRICT h
    FROM sales_invoices
    WHERE company_id=c AND id=invoice_uuid;

    SELECT
        COALESCE(sum(net_rial) FILTER (WHERE track_inventory),0),
        COALESCE(sum(net_rial) FILTER (WHERE NOT track_inventory),0),
        COALESCE(sum(inventory_cost_rial) FILTER (WHERE track_inventory),0)
    INTO goods_revenue,service_revenue,cogs_total
    FROM sales_invoice_lines
    WHERE company_id=c AND invoice_id=invoice_uuid;

    IF EXISTS (
        SELECT 1
        FROM sales_invoice_account_snapshots a
        JOIN sales_invoice_account_snapshots b
          ON b.company_id=a.company_id AND b.invoice_id=a.invoice_id
         AND b.account_id=a.account_id AND a.role<b.role
        WHERE a.company_id=c AND a.invoice_id=invoice_uuid
          AND NOT (
            a.role IN ('goods_revenue','service_revenue')
            AND b.role IN ('goods_revenue','service_revenue')
          )
    ) THEN
        RAISE EXCEPTION 'A sales account cannot serve incompatible posting roles' USING ERRCODE='23514';
    END IF;

    IF EXISTS (
        WITH required_roles(role,debit,credit) AS (
            VALUES ('receivable',h.total_rial::numeric,0::numeric),
                   ('goods_revenue',0::numeric,goods_revenue),
                   ('service_revenue',0::numeric,service_revenue),
                   ('output_vat',0::numeric,h.vat_rial::numeric),
                   ('cogs',cogs_total,0::numeric),
                   ('inventory',0::numeric,cogs_total)
        ), expected_raw AS (
            SELECT s.account_id,r.debit,r.credit
            FROM required_roles r
            LEFT JOIN sales_invoice_account_snapshots s
              ON s.company_id=c AND s.invoice_id=invoice_uuid AND s.role=r.role
            WHERE r.debit<>0 OR r.credit<>0
        ), expected AS (
            SELECT account_id,sum(debit) AS debit,sum(credit) AS credit
            FROM expected_raw GROUP BY account_id
        ), actual AS (
            SELECT account_id,sum(debit_rial) AS debit,sum(credit_rial) AS credit
            FROM journal_lines
            WHERE company_id=c AND journal_entry_id=h.journal_entry_id
            GROUP BY account_id
        )
        SELECT 1 FROM expected e FULL JOIN actual a ON a.account_id=e.account_id
        WHERE e.account_id IS NULL OR a.account_id IS NULL
           OR e.debit IS DISTINCT FROM a.debit OR e.credit IS DISTINCT FROM a.credit
    ) THEN
        RAISE EXCEPTION 'Sales account roles do not reconcile to invoice and COGS' USING ERRCODE='23514';
    END IF;

    IF EXISTS (
        WITH expected AS (
            SELECT format('line %s',position) AS line_ref,product_id,quantity_milli,inventory_cost_rial
            FROM sales_invoice_lines
            WHERE company_id=c AND invoice_id=invoice_uuid AND track_inventory
        ), actual AS (
            SELECT note AS line_ref,product_id,warehouse_id,direction,quantity_milli,cost_rial,business_date
            FROM stock_movements
            WHERE company_id=c AND reference_type='sales_invoice'
              AND reference_id=invoice_uuid::text
        )
        SELECT 1
        FROM expected e FULL JOIN actual a USING(line_ref)
        WHERE e.line_ref IS NULL OR a.line_ref IS NULL
           OR e.product_id IS DISTINCT FROM a.product_id
           OR e.quantity_milli IS DISTINCT FROM a.quantity_milli
           OR e.inventory_cost_rial IS DISTINCT FROM a.cost_rial
           OR a.warehouse_id IS DISTINCT FROM h.warehouse_id
           OR a.direction IS DISTINCT FROM 'out'
           OR a.business_date IS DISTINCT FROM h.business_date
    ) THEN
        RAISE EXCEPTION 'Sales stock movements do not reconcile to invoice lines and COGS' USING ERRCODE='23514';
    END IF;
END;
$$ LANGUAGE plpgsql;

CREATE FUNCTION verify_sales_invoice() RETURNS trigger AS $$
DECLARE
    h sales_invoices%ROWTYPE;
    n BIGINT;
    s NUMERIC;
    v NUMERIC;
    tax_base_total NUMERIC;
    line_tax_total NUMERIC;
    debit_total NUMERIC;
    credit_total NUMERIC;
    cogs_total NUMERIC;
BEGIN
    SELECT * INTO STRICT h
    FROM sales_invoices
    WHERE company_id=NEW.company_id AND id=NEW.id;

    SELECT count(*),sum(gross_rial-line_discount_rial),sum(net_rial),
           COALESCE(sum(tax_base_rial),0),COALESCE(sum(tax_rial),0),
           COALESCE(sum(inventory_cost_rial) FILTER (WHERE track_inventory),0)
    INTO n,s,v,tax_base_total,line_tax_total,cogs_total
    FROM sales_invoice_lines
    WHERE company_id=h.company_id AND invoice_id=h.id;

    IF tax_base_total IS DISTINCT FROM h.net_rial::numeric
       OR line_tax_total IS DISTINCT FROM h.vat_rial::numeric
       OR EXISTS (
            SELECT 1
            FROM sales_invoice_lines l
            JOIN tax_rules r
              ON r.company_id=l.company_id AND r.id=l.tax_rule_id
            WHERE l.company_id=h.company_id AND l.invoice_id=h.id
              AND (
                l.tax_code_snapshot IS DISTINCT FROM r.code
                OR l.tax_rule_version_snapshot IS DISTINCT FROM r.version
                OR l.tax_effective_from_snapshot IS DISTINCT FROM r.effective_from
                OR l.tax_effective_to_snapshot IS DISTINCT FROM r.effective_to
                OR l.tax_rate_bps_snapshot IS DISTINCT FROM r.rate_bps
                OR l.tax_classification_snapshot IS DISTINCT FROM r.classification
                OR l.tax_legal_reference_snapshot IS DISTINCT FROM r.legal_reference
                OR h.business_date < l.tax_effective_from_snapshot
                OR h.business_date >= l.tax_effective_to_snapshot
                OR l.tax_base_rial IS DISTINCT FROM l.net_rial
              )
       ) THEN
        RAISE EXCEPTION 'Sales line tax snapshots do not reconcile to immutable rules or invoice totals' USING ERRCODE='23514';
    END IF;

    IF EXISTS (
        WITH ranked AS (
            SELECT
                position,
                tax_rial,
                floor(tax_base_rial::numeric*tax_rate_bps_snapshot/10000)::bigint AS base_tax,
                row_number() OVER (
                    PARTITION BY tax_rate_bps_snapshot
                    ORDER BY mod(tax_base_rial::numeric*tax_rate_bps_snapshot,10000) DESC,
                             position ASC
                ) AS remainder_rank,
                (
                    round(sum(tax_base_rial::numeric*tax_rate_bps_snapshot)
                          OVER (PARTITION BY tax_rate_bps_snapshot)/10000)
                    - sum(floor(tax_base_rial::numeric*tax_rate_bps_snapshot/10000))
                      OVER (PARTITION BY tax_rate_bps_snapshot)
                )::bigint AS extra_rials
            FROM sales_invoice_lines
            WHERE company_id=h.company_id AND invoice_id=h.id
        )
        SELECT 1 FROM ranked
        WHERE tax_rial IS DISTINCT FROM base_tax+CASE WHEN remainder_rank<=extra_rials THEN 1 ELSE 0 END
    ) THEN
        RAISE EXCEPTION 'Sales line tax allocation violates deterministic rate-group rounding' USING ERRCODE='23514';
    END IF;

    SELECT COALESCE(sum(debit_rial),0),COALESCE(sum(credit_rial),0)
    INTO debit_total,credit_total
    FROM journal_lines
    WHERE company_id=h.company_id AND journal_entry_id=h.journal_entry_id;

    IF NOT h.sealed OR n=0
       OR s IS DISTINCT FROM h.subtotal_rial::numeric
       OR v IS DISTINCT FROM h.net_rial::numeric
       OR h.cogs_total_rial IS DISTINCT FROM cogs_total::numeric
       OR debit_total IS DISTINCT FROM (h.total_rial::numeric+cogs_total)
       OR credit_total IS DISTINCT FROM (h.total_rial::numeric+cogs_total)
       OR NOT EXISTS (
            SELECT 1 FROM sales_invoice_commands
            WHERE company_id=h.company_id AND id=h.id
       )
       OR NOT EXISTS (
            SELECT 1 FROM journal_entries
            WHERE company_id=h.company_id AND id=h.journal_entry_id
              AND sealed AND business_date=h.business_date
       ) THEN
        RAISE EXCEPTION 'Sales invoice, journal or line totals are incomplete or inconsistent' USING ERRCODE='23514';
    END IF;

    PERFORM reconcile_sales_sources(h.company_id,h.id);
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE CONSTRAINT TRIGGER sales_invoice_complete
AFTER INSERT OR UPDATE ON sales_invoices
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION verify_sales_invoice();

CREATE FUNCTION verify_sales_party_ledger() RETURNS trigger AS $$
DECLARE
    h sales_invoices%ROWTYPE;
    n BIGINT;
    e party_ledger_entries%ROWTYPE;
BEGIN
    SELECT * INTO STRICT h
    FROM sales_invoices
    WHERE company_id=NEW.company_id AND id=NEW.id;

    SELECT count(*) INTO n
    FROM party_ledger_entries
    WHERE company_id=h.company_id AND source_type='sales_invoice'
      AND source_id=h.id AND party_role='customer';
    IF n<>1 THEN
        RAISE EXCEPTION 'Sales invoice must have exactly one customer ledger entry' USING ERRCODE='23514';
    END IF;

    SELECT * INTO STRICT e
    FROM party_ledger_entries
    WHERE company_id=h.company_id AND source_type='sales_invoice'
      AND source_id=h.id AND party_role='customer';
    IF e.contact_id IS DISTINCT FROM h.customer_id
       OR e.business_date IS DISTINCT FROM h.business_date
       OR e.journal_entry_id IS DISTINCT FROM h.journal_entry_id
       OR e.debit_rial IS DISTINCT FROM h.total_rial OR e.credit_rial<>0 THEN
        RAISE EXCEPTION 'Customer subledger does not reconcile to sales invoice' USING ERRCODE='23514';
    END IF;
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

CREATE CONSTRAINT TRIGGER sales_party_ledger_complete
AFTER INSERT OR UPDATE ON sales_invoices
DEFERRABLE INITIALLY DEFERRED
FOR EACH ROW EXECUTE FUNCTION verify_sales_party_ledger();
