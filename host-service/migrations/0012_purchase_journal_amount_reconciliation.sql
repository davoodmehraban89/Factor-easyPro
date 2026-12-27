-- P0: a balanced journal is insufficient unless both sides equal the purchase.
-- Fail closed for existing records; never silently rewrite posted data.
DO $$
BEGIN
 IF EXISTS (
   SELECT 1 FROM purchase_invoices h
   LEFT JOIN LATERAL (
     SELECT COALESCE(sum(debit_rial),0) AS debit_total,
            COALESCE(sum(credit_rial),0) AS credit_total
     FROM journal_lines l
     WHERE l.company_id=h.company_id AND l.journal_entry_id=h.journal_entry_id
   ) j ON TRUE
   WHERE j.debit_total IS DISTINCT FROM h.total_rial::numeric
      OR j.credit_total IS DISTINCT FROM h.total_rial::numeric
 ) THEN
   RAISE EXCEPTION 'Existing purchase journal amount mismatch: review required before migration' USING ERRCODE='23514';
 END IF;
END;
$$;

CREATE OR REPLACE FUNCTION verify_purchase_invoice() RETURNS trigger AS $$
DECLARE h purchase_invoices%ROWTYPE; n BIGINT; s NUMERIC; v NUMERIC; debit_total NUMERIC; credit_total NUMERIC;
BEGIN
 SELECT * INTO h FROM purchase_invoices WHERE company_id=NEW.company_id AND id=NEW.id;
 SELECT count(*),sum(gross_rial-line_discount_rial),sum(net_rial) INTO n,s,v
 FROM purchase_invoice_lines WHERE company_id=h.company_id AND invoice_id=h.id;
 SELECT COALESCE(sum(debit_rial),0),COALESCE(sum(credit_rial),0)
 INTO debit_total,credit_total
 FROM journal_lines WHERE company_id=h.company_id AND journal_entry_id=h.journal_entry_id;
 IF debit_total IS DISTINCT FROM h.total_rial::numeric OR credit_total IS DISTINCT FROM h.total_rial::numeric
 THEN RAISE EXCEPTION 'Purchase journal amount does not reconcile to invoice total' USING ERRCODE='23514';
 END IF;
 IF NOT h.sealed OR n=0 OR s IS DISTINCT FROM h.subtotal_rial::numeric OR v IS DISTINCT FROM h.net_rial::numeric
    OR NOT EXISTS (SELECT 1 FROM purchase_invoice_commands WHERE company_id=h.company_id AND id=h.id)
    OR NOT EXISTS (SELECT 1 FROM journal_entries WHERE company_id=h.company_id AND id=h.journal_entry_id AND sealed AND business_date=h.business_date)
 THEN RAISE EXCEPTION 'Purchase invoice is incomplete or inconsistent' USING ERRCODE='23514';
 END IF;
 RETURN NULL;
END;
$$ LANGUAGE plpgsql;

