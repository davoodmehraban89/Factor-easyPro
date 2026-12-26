CREATE TABLE purchase_receipts (
 company_id UUID NOT NULL REFERENCES companies(id),
 id UUID NOT NULL,
 supplier_id UUID NOT NULL,
 warehouse_id UUID NOT NULL,
 product_id UUID NOT NULL,
 business_date DATE NOT NULL,
 quantity_milli BIGINT NOT NULL CHECK(quantity_milli > 0),
 cost_rial BIGINT NOT NULL CHECK(cost_rial > 0),
 journal_entry_id UUID NOT NULL,
 PRIMARY KEY(company_id,id),
 UNIQUE(company_id,journal_entry_id),
 FOREIGN KEY(company_id,supplier_id) REFERENCES contacts(company_id,id),
 FOREIGN KEY(company_id,warehouse_id) REFERENCES warehouses(company_id,id),
 FOREIGN KEY(company_id,product_id) REFERENCES products(company_id,id),
 FOREIGN KEY(company_id,journal_entry_id) REFERENCES journal_entries(company_id,id)
);
CREATE TRIGGER purchase_receipts_immutable BEFORE UPDATE OR DELETE ON purchase_receipts
FOR EACH ROW EXECUTE FUNCTION reject_stock_movement_mutation();
