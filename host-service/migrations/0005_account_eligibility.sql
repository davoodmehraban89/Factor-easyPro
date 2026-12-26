-- Enforce the same account eligibility for direct SQL and API posting.
CREATE FUNCTION require_postable_account() RETURNS trigger AS $$
DECLARE eligible BOOLEAN;
BEGIN
    SELECT active AND postable INTO eligible FROM accounts
    WHERE company_id = NEW.company_id AND id = NEW.account_id FOR SHARE;
    IF eligible IS DISTINCT FROM TRUE THEN
        RAISE EXCEPTION 'Account is inactive or non-postable' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER journal_line_account_eligibility BEFORE INSERT ON journal_lines
FOR EACH ROW EXECUTE FUNCTION require_postable_account();
