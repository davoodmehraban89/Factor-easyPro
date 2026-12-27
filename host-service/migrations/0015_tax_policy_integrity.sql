-- P0: database-enforced tax policy history and non-overlapping effective windows.
CREATE EXTENSION IF NOT EXISTS btree_gist;

ALTER TABLE tax_rules
ADD CONSTRAINT tax_rules_no_overlapping_windows
EXCLUDE USING gist (
    company_id WITH =,
    code WITH =,
    daterange(effective_from,effective_to,'[)') WITH &&
);

CREATE FUNCTION reject_tax_rule_mutation() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION 'Tax policy history is immutable; create a new effective-dated version'
        USING ERRCODE='55000';
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER tax_rules_no_update_or_delete
BEFORE UPDATE OR DELETE ON tax_rules
FOR EACH ROW EXECUTE FUNCTION reject_tax_rule_mutation();

CREATE TRIGGER tax_rules_no_truncate
BEFORE TRUNCATE ON tax_rules
FOR EACH STATEMENT EXECUTE FUNCTION reject_tax_rule_mutation();
