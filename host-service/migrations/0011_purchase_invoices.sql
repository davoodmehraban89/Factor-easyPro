-- Separate experimental multi-line credit-purchase workflow.
-- No modification of previously posted single-line purchase receipts.
CREATE TABLE purchase_account_mappings (
 company_id UUID NOT NULL REFERENCES companies(id),
 role TEXT NOT NULL CHECK(role IN ('inventory','expense','input_vat','payable')),
 account_id UUID NOT NULL,
 PRIMARY KEY(company_id,role),
 UNIQUE(company_id,account_id),
 FOREIGN KEY(company_id,account_id) REFERENCES accounts(company_id,id)
);
CREATE TABLE purchase_invoice_sequences (
 company_id UUID PRIMARY KEY REFERENCES companies(id),
 next_number BIGINT NOT NULL CHECK(next_number BETWEEN 1 AND 9007199254740991)
);
CREATE TABLE purchase_invoices (
 company_id UUID NOT NULL REFERENCES companies(id),
 id UUID NOT NULL,
 number BIGINT NOT NULL CHECK(number > 0),
 supplier_id UUID NOT NULL,
 supplier_name TEXT NOT NULL,
 warehouse_id UUID NOT NULL,
 business_date DATE NOT NULL,
 journal_entry_id UUID NOT NULL,
 subtotal_rial BIGINT NOT NULL CHECK(subtotal_rial BETWEEN 0 AND 9007199254740991),
 discount_rial BIGINT NOT NULL CHECK(discount_rial BETWEEN 0 AND subtotal_rial),
 net_rial BIGINT NOT NULL CHECK(net_rial = subtotal_rial - discount_rial),
 vat_bps INTEGER NOT NULL CHECK(vat_bps BETWEEN 0 AND 10000),
 vat_rial BIGINT NOT NULL CHECK(vat_rial = round(net_rial::numeric * vat_bps / 10000)),
 total_rial BIGINT NOT NULL CHECK(total_rial = net_rial + vat_rial AND total_rial BETWEEN 1 AND 9007199254740991),
 sealed BOOLEAN NOT NULL DEFAULT FALSE,
 PRIMARY KEY(company_id,id),
 UNIQUE(company_id,number),
 UNIQUE(company_id,journal_entry_id),
 FOREIGN KEY(company_id,supplier_id) REFERENCES contacts(company_id,id),
 FOREIGN KEY(company_id,warehouse_id) REFERENCES warehouses(company_id,id),
 FOREIGN KEY(company_id,journal_entry_id) REFERENCES journal_entries(company_id,id)
);
CREATE TABLE purchase_invoice_commands (
 company_id UUID NOT NULL REFERENCES companies(id),
 id UUID NOT NULL,
 request_hash CHAR(64) NOT NULL,
 PRIMARY KEY(company_id,id),
 FOREIGN KEY(company_id,id) REFERENCES purchase_invoices(company_id,id) DEFERRABLE INITIALLY DEFERRED
);
CREATE TABLE purchase_invoice_lines (
 company_id UUID NOT NULL,
 invoice_id UUID NOT NULL,
 position INTEGER NOT NULL CHECK(position BETWEEN 1 AND 250),
 product_id UUID NOT NULL,
 product_name TEXT NOT NULL,
 unit_label TEXT NOT NULL,
 track_inventory BOOLEAN NOT NULL,
 quantity_milli BIGINT NOT NULL CHECK(quantity_milli BETWEEN 1 AND 9007199254740991),
 unit_price_rial BIGINT NOT NULL CHECK(unit_price_rial BETWEEN 0 AND 9007199254740991),
 gross_rial BIGINT NOT NULL CHECK(gross_rial = round(quantity_milli::numeric * unit_price_rial / 1000) AND gross_rial BETWEEN 0 AND 9007199254740991),
 line_discount_rial BIGINT NOT NULL CHECK(line_discount_rial BETWEEN 0 AND gross_rial),
 net_rial BIGINT NOT NULL CHECK(net_rial BETWEEN 0 AND gross_rial-line_discount_rial),
 PRIMARY KEY(company_id,invoice_id,position),
 FOREIGN KEY(company_id,invoice_id) REFERENCES purchase_invoices(company_id,id),
 FOREIGN KEY(company_id,product_id) REFERENCES products(company_id,id)
);
CREATE TRIGGER purchase_invoice_header_guard BEFORE INSERT OR UPDATE OR DELETE ON purchase_invoices
FOR EACH ROW EXECUTE FUNCTION guard_journal_header();
CREATE FUNCTION guard_purchase_invoice_line() RETURNS trigger AS $$
DECLARE closed BOOLEAN;
BEGIN
 SELECT sealed INTO closed FROM purchase_invoices WHERE company_id=NEW.company_id AND id=NEW.invoice_id FOR UPDATE;
 IF closed IS DISTINCT FROM FALSE THEN
  RAISE EXCEPTION 'Purchase invoice is sealed or missing' USING ERRCODE='55000';
 END IF;
 RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER purchase_invoice_line_insert BEFORE INSERT ON purchase_invoice_lines
FOR EACH ROW EXECUTE FUNCTION guard_purchase_invoice_line();
CREATE TRIGGER purchase_invoice_line_immutable BEFORE UPDATE OR DELETE ON purchase_invoice_lines
FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER purchase_invoice_command_immutable BEFORE UPDATE OR DELETE ON purchase_invoice_commands
FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER purchase_invoice_no_truncate BEFORE TRUNCATE ON purchase_invoices
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER purchase_invoice_lines_no_truncate BEFORE TRUNCATE ON purchase_invoice_lines
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER purchase_invoice_commands_no_truncate BEFORE TRUNCATE ON purchase_invoice_commands
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE FUNCTION verify_purchase_invoice() RETURNS trigger AS $$
DECLARE h purchase_invoices%ROWTYPE; n BIGINT; s NUMERIC; v NUMERIC;
BEGIN
 SELECT * INTO h FROM purchase_invoices WHERE company_id=NEW.company_id AND id=NEW.id;
 SELECT count(*),sum(gross_rial-line_discount_rial),sum(net_rial) INTO n,s,v
 FROM purchase_invoice_lines WHERE company_id=h.company_id AND invoice_id=h.id;
 IF NOT h.sealed OR n=0 OR s IS DISTINCT FROM h.subtotal_rial::numeric OR v IS DISTINCT FROM h.net_rial::numeric
    OR NOT EXISTS (SELECT 1 FROM purchase_invoice_commands WHERE company_id=h.company_id AND id=h.id)
    OR NOT EXISTS (SELECT 1 FROM journal_entries WHERE company_id=h.company_id AND id=h.journal_entry_id AND sealed AND business_date=h.business_date)
 THEN RAISE EXCEPTION 'Purchase invoice is incomplete or inconsistent' USING ERRCODE='23514';
 END IF;
 RETURN NULL;
END;
$$ LANGUAGE plpgsql;
CREATE CONSTRAINT TRIGGER purchase_invoice_complete AFTER INSERT ON purchase_invoices
DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION verify_purchase_invoice();
