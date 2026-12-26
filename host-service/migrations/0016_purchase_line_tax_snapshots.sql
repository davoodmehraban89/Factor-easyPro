-- P0: immutable per-line tax policy snapshots for purchases.
-- Existing invoices remain legacy_uniform. We do not infer their historical
-- line tax classifications from a header-only rate.
ALTER TABLE purchase_invoices
    ADD COLUMN tax_policy_mode TEXT NOT NULL DEFAULT 'legacy_uniform'
    CHECK (tax_policy_mode IN ('legacy_uniform','effective_dated'));

ALTER TABLE purchase_invoices ALTER COLUMN vat_bps DROP NOT NULL;
ALTER TABLE purchase_invoices
    ADD CONSTRAINT purchase_tax_mode_rate_consistency
    CHECK (
        (tax_policy_mode='legacy_uniform' AND vat_bps IS NOT NULL)
        OR (tax_policy_mode='effective_dated' AND vat_bps IS NULL)
    );

ALTER TABLE purchase_invoice_lines
    ADD COLUMN tax_rule_id UUID,
    ADD COLUMN tax_code_snapshot TEXT,
    ADD COLUMN tax_rule_version_snapshot INTEGER,
    ADD COLUMN tax_effective_from_snapshot DATE,
    ADD COLUMN tax_effective_to_snapshot DATE,
    ADD COLUMN tax_rate_bps_snapshot INTEGER,
    ADD COLUMN tax_classification_snapshot TEXT,
    ADD COLUMN tax_legal_reference_snapshot TEXT,
    ADD COLUMN tax_base_rial BIGINT,
    ADD COLUMN tax_rial BIGINT;

ALTER TABLE purchase_invoice_lines
    ADD CONSTRAINT purchase_line_tax_rule_fk
        FOREIGN KEY (company_id,tax_rule_id)
        REFERENCES tax_rules(company_id,id) ON DELETE RESTRICT,
    ADD CONSTRAINT purchase_line_tax_snapshot_complete
        CHECK (
            (
                tax_rule_id IS NULL
                AND tax_code_snapshot IS NULL
                AND tax_rule_version_snapshot IS NULL
                AND tax_effective_from_snapshot IS NULL
                AND tax_effective_to_snapshot IS NULL
                AND tax_rate_bps_snapshot IS NULL
                AND tax_classification_snapshot IS NULL
                AND tax_legal_reference_snapshot IS NULL
                AND tax_base_rial IS NULL
                AND tax_rial IS NULL
            )
            OR
            (
                tax_rule_id IS NOT NULL
                AND tax_code_snapshot IS NOT NULL
                AND tax_rule_version_snapshot IS NOT NULL
                AND tax_effective_from_snapshot IS NOT NULL
                AND tax_effective_to_snapshot IS NOT NULL
                AND tax_rate_bps_snapshot IS NOT NULL
                AND tax_classification_snapshot IS NOT NULL
                AND tax_legal_reference_snapshot IS NOT NULL
                AND tax_base_rial IS NOT NULL
                AND tax_rial IS NOT NULL
                AND tax_code_snapshot ~ '^[A-Z][A-Z0-9_]{0,63}
                AND tax_rule_version_snapshot > 0
                AND tax_effective_from_snapshot < tax_effective_to_snapshot
                AND tax_rate_bps_snapshot BETWEEN 0 AND 10000
                AND tax_classification_snapshot IN ('taxable','exempt','zero_rated')
                AND length(trim(tax_legal_reference_snapshot)) > 0
                AND tax_base_rial = net_rial
                AND tax_base_rial BETWEEN 0 AND 9007199254740991
                AND tax_rial BETWEEN 0 AND 9007199254740991
                AND (
                    (tax_classification_snapshot='taxable' AND tax_rate_bps_snapshot>0)
                    OR
                    (tax_classification_snapshot IN ('exempt','zero_rated') AND tax_rate_bps_snapshot=0 AND tax_rial=0)
                )
            )
        );

CREATE INDEX purchase_line_tax_rule_idx
    ON purchase_invoice_lines(company_id,tax_rule_id)
    WHERE tax_rule_id IS NOT NULL;

CREATE OR REPLACE FUNCTION verify_purchase_invoice() RETURNS trigger AS $$
DECLARE
    h purchase_invoices%ROWTYPE;
    n BIGINT;
    s NUMERIC;
    v NUMERIC;
    debit_total NUMERIC;
    credit_total NUMERIC;
    tax_base_total NUMERIC;
    line_tax_total NUMERIC;
BEGIN
    SELECT * INTO STRICT h
    FROM purchase_invoices
    WHERE company_id=NEW.company_id AND id=NEW.id;

    SELECT count(*),sum(gross_rial-line_discount_rial),sum(net_rial)
    INTO n,s,v
    FROM purchase_invoice_lines
    WHERE company_id=h.company_id AND invoice_id=h.id;

    SELECT COALESCE(sum(debit_rial),0),COALESCE(sum(credit_rial),0)
    INTO debit_total,credit_total
    FROM journal_lines
    WHERE company_id=h.company_id AND journal_entry_id=h.journal_entry_id;

    IF debit_total IS DISTINCT FROM h.total_rial::numeric
       OR credit_total IS DISTINCT FROM h.total_rial::numeric THEN
        RAISE EXCEPTION 'Purchase journal amount does not reconcile to invoice'
            USING ERRCODE='23514';
    END IF;

    IF h.tax_policy_mode='legacy_uniform' THEN
        IF EXISTS (
            SELECT 1 FROM purchase_invoice_lines
            WHERE company_id=h.company_id AND invoice_id=h.id AND tax_rule_id IS NOT NULL
        ) THEN
            RAISE EXCEPTION 'Legacy purchase cannot contain effective-dated tax snapshots'
                USING ERRCODE='23514';
        END IF;
    ELSE
        SELECT COALESCE(sum(tax_base_rial),0),COALESCE(sum(tax_rial),0)
        INTO tax_base_total,line_tax_total
        FROM purchase_invoice_lines
        WHERE company_id=h.company_id AND invoice_id=h.id;

        IF tax_base_total IS DISTINCT FROM h.net_rial::numeric
           OR line_tax_total IS DISTINCT FROM h.vat_rial::numeric
           OR EXISTS (
                SELECT 1
                FROM purchase_invoice_lines l
                JOIN tax_rules r
                  ON r.company_id=l.company_id AND r.id=l.tax_rule_id
                WHERE l.company_id=h.company_id AND l.invoice_id=h.id
                  AND (
                    l.tax_rule_id IS NULL
                    OR l.tax_code_snapshot IS DISTINCT FROM r.code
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
           )
           OR EXISTS (
                SELECT 1 FROM purchase_invoice_lines l
                WHERE l.company_id=h.company_id AND l.invoice_id=h.id
                  AND l.tax_rule_id IS NULL
           ) THEN
            RAISE EXCEPTION 'Purchase line tax snapshots do not reconcile to immutable rules or invoice totals'
                USING ERRCODE='23514';
        END IF;

        -- Independently verify the same per-rate group rounding and stable
        -- largest-remainder allocation used by Rust invoice_math.
        IF EXISTS (
            WITH ranked AS (
                SELECT
                    position,
                    tax_rial,
                    floor(tax_base_rial::numeric * tax_rate_bps_snapshot / 10000)::bigint AS base_tax,
                    row_number() OVER (
                        PARTITION BY tax_rate_bps_snapshot
                        ORDER BY mod(tax_base_rial::numeric * tax_rate_bps_snapshot,10000) DESC,
                                 position ASC
                    ) AS remainder_rank,
                    (
                        round(sum(tax_base_rial::numeric * tax_rate_bps_snapshot)
                              OVER (PARTITION BY tax_rate_bps_snapshot) / 10000)
                        - sum(floor(tax_base_rial::numeric * tax_rate_bps_snapshot / 10000))
                          OVER (PARTITION BY tax_rate_bps_snapshot)
                    )::bigint AS extra_rials
                FROM purchase_invoice_lines
                WHERE company_id=h.company_id AND invoice_id=h.id
            )
            SELECT 1 FROM ranked
            WHERE tax_rial IS DISTINCT FROM
                base_tax + CASE WHEN remainder_rank <= extra_rials THEN 1 ELSE 0 END
        ) THEN
            RAISE EXCEPTION 'Purchase line tax allocation violates deterministic rate-group rounding'
                USING ERRCODE='23514';
        END IF;
    END IF;

    IF NOT h.sealed OR n=0
       OR s IS DISTINCT FROM h.subtotal_rial::numeric
       OR v IS DISTINCT FROM h.net_rial::numeric
       OR NOT EXISTS (
            SELECT 1 FROM purchase_invoice_commands
            WHERE company_id=h.company_id AND id=h.id
       )
       OR NOT EXISTS (
            SELECT 1 FROM journal_entries
            WHERE company_id=h.company_id AND id=h.journal_entry_id
              AND sealed AND business_date=h.business_date
       ) THEN
        RAISE EXCEPTION 'Purchase invoice is incomplete or inconsistent'
            USING ERRCODE='23514';
    END IF;

    PERFORM reconcile_purchase_sources(h.company_id,h.id);
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;

                AND tax_rule_version_snapshot > 0
                AND tax_effective_from_snapshot < tax_effective_to_snapshot
                AND tax_rate_bps_snapshot BETWEEN 0 AND 10000
                AND tax_classification_snapshot IN ('taxable','exempt','zero_rated')
                AND length(trim(tax_legal_reference_snapshot)) > 0
                AND tax_base_rial = net_rial
                AND tax_base_rial BETWEEN 0 AND 9007199254740991
                AND tax_rial BETWEEN 0 AND 9007199254740991
                AND (
                    (tax_classification_snapshot='taxable' AND tax_rate_bps_snapshot>0)
                    OR
                    (tax_classification_snapshot IN ('exempt','zero_rated') AND tax_rate_bps_snapshot=0 AND tax_rial=0)
                )
            )
        );

CREATE INDEX purchase_line_tax_rule_idx
    ON purchase_invoice_lines(company_id,tax_rule_id)
    WHERE tax_rule_id IS NOT NULL;

CREATE OR REPLACE FUNCTION verify_purchase_invoice() RETURNS trigger AS $$
DECLARE
    h purchase_invoices%ROWTYPE;
    n BIGINT;
    s NUMERIC;
    v NUMERIC;
    debit_total NUMERIC;
    credit_total NUMERIC;
    tax_base_total NUMERIC;
    line_tax_total NUMERIC;
BEGIN
    SELECT * INTO STRICT h
    FROM purchase_invoices
    WHERE company_id=NEW.company_id AND id=NEW.id;

    SELECT count(*),sum(gross_rial-line_discount_rial),sum(net_rial)
    INTO n,s,v
    FROM purchase_invoice_lines
    WHERE company_id=h.company_id AND invoice_id=h.id;

    SELECT COALESCE(sum(debit_rial),0),COALESCE(sum(credit_rial),0)
    INTO debit_total,credit_total
    FROM journal_lines
    WHERE company_id=h.company_id AND journal_entry_id=h.journal_entry_id;

    IF debit_total IS DISTINCT FROM h.total_rial::numeric
       OR credit_total IS DISTINCT FROM h.total_rial::numeric THEN
        RAISE EXCEPTION 'Purchase journal amount does not reconcile to invoice'
            USING ERRCODE='23514';
    END IF;

    IF h.tax_policy_mode='legacy_uniform' THEN
        IF EXISTS (
            SELECT 1 FROM purchase_invoice_lines
            WHERE company_id=h.company_id AND invoice_id=h.id AND tax_rule_id IS NOT NULL
        ) THEN
            RAISE EXCEPTION 'Legacy purchase cannot contain effective-dated tax snapshots'
                USING ERRCODE='23514';
        END IF;
    ELSE
        SELECT COALESCE(sum(tax_base_rial),0),COALESCE(sum(tax_rial),0)
        INTO tax_base_total,line_tax_total
        FROM purchase_invoice_lines
        WHERE company_id=h.company_id AND invoice_id=h.id;

        IF tax_base_total IS DISTINCT FROM h.net_rial::numeric
           OR line_tax_total IS DISTINCT FROM h.vat_rial::numeric
           OR EXISTS (
                SELECT 1
                FROM purchase_invoice_lines l
                JOIN tax_rules r
                  ON r.company_id=l.company_id AND r.id=l.tax_rule_id
                WHERE l.company_id=h.company_id AND l.invoice_id=h.id
                  AND (
                    l.tax_rule_id IS NULL
                    OR l.tax_code_snapshot IS DISTINCT FROM r.code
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
           )
           OR EXISTS (
                SELECT 1 FROM purchase_invoice_lines l
                WHERE l.company_id=h.company_id AND l.invoice_id=h.id
                  AND l.tax_rule_id IS NULL
           ) THEN
            RAISE EXCEPTION 'Purchase line tax snapshots do not reconcile to immutable rules or invoice totals'
                USING ERRCODE='23514';
        END IF;

        -- Independently verify the same per-rate group rounding and stable
        -- largest-remainder allocation used by Rust invoice_math.
        IF EXISTS (
            WITH ranked AS (
                SELECT
                    position,
                    tax_rial,
                    floor(tax_base_rial::numeric * tax_rate_bps_snapshot / 10000)::bigint AS base_tax,
                    row_number() OVER (
                        PARTITION BY tax_rate_bps_snapshot
                        ORDER BY mod(tax_base_rial::numeric * tax_rate_bps_snapshot,10000) DESC,
                                 position ASC
                    ) AS remainder_rank,
                    (
                        round(sum(tax_base_rial::numeric * tax_rate_bps_snapshot)
                              OVER (PARTITION BY tax_rate_bps_snapshot) / 10000)
                        - sum(floor(tax_base_rial::numeric * tax_rate_bps_snapshot / 10000))
                          OVER (PARTITION BY tax_rate_bps_snapshot)
                    )::bigint AS extra_rials
                FROM purchase_invoice_lines
                WHERE company_id=h.company_id AND invoice_id=h.id
            )
            SELECT 1 FROM ranked
            WHERE tax_rial IS DISTINCT FROM
                base_tax + CASE WHEN remainder_rank <= extra_rials THEN 1 ELSE 0 END
        ) THEN
            RAISE EXCEPTION 'Purchase line tax allocation violates deterministic rate-group rounding'
                USING ERRCODE='23514';
        END IF;
    END IF;

    IF NOT h.sealed OR n=0
       OR s IS DISTINCT FROM h.subtotal_rial::numeric
       OR v IS DISTINCT FROM h.net_rial::numeric
       OR NOT EXISTS (
            SELECT 1 FROM purchase_invoice_commands
            WHERE company_id=h.company_id AND id=h.id
       )
       OR NOT EXISTS (
            SELECT 1 FROM journal_entries
            WHERE company_id=h.company_id AND id=h.journal_entry_id
              AND sealed AND business_date=h.business_date
       ) THEN
        RAISE EXCEPTION 'Purchase invoice is incomplete or inconsistent'
            USING ERRCODE='23514';
    END IF;

    PERFORM reconcile_purchase_sources(h.company_id,h.id);
    RETURN NULL;
END;
$$ LANGUAGE plpgsql;
