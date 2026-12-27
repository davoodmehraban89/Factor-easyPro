-- Serialize tax-policy writes per company before checking effective-window exclusion.
-- This keeps concurrent overlapping inserts deterministic: the second writer
-- observes the committed first row and receives the exclusion violation rather
-- than entering a deadlock while both transactions check the GiST constraint.
CREATE FUNCTION serialize_tax_rule_insert() RETURNS trigger AS $$
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended(NEW.company_id::text, 0));
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER tax_rules_serialize_insert
BEFORE INSERT ON tax_rules
FOR EACH ROW EXECUTE FUNCTION serialize_tax_rule_insert();
