-- Legacy sealed entries remain untouched; new entries require an open period.
ALTER TABLE journal_entries ADD COLUMN fiscal_period_id UUID;
ALTER TABLE journal_entries ADD CONSTRAINT journal_period_scope FOREIGN KEY (company_id,fiscal_period_id) REFERENCES fiscal_periods(company_id,id);
CREATE FUNCTION require_open_journal_period() RETURNS trigger AS $$
DECLARE period_id UUID;
BEGIN
    SELECT id INTO period_id FROM fiscal_periods
    WHERE company_id=NEW.company_id AND NEW.business_date BETWEEN starts_on AND ends_on AND NOT closed
    FOR SHARE;
    IF period_id IS NULL THEN
        RAISE EXCEPTION 'No open fiscal period for journal date' USING ERRCODE='23514';
    END IF;
    IF NEW.fiscal_period_id IS NOT NULL AND NEW.fiscal_period_id <> period_id THEN
        RAISE EXCEPTION 'Journal fiscal period mismatch' USING ERRCODE='23514';
    END IF;
    NEW.fiscal_period_id := period_id;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER journal_period_guard BEFORE INSERT ON journal_entries
FOR EACH ROW EXECUTE FUNCTION require_open_journal_period();
