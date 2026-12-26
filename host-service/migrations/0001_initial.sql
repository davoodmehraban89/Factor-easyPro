CREATE TABLE companies (
    id UUID PRIMARY KEY,
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE company_document_sequences (
    company_id UUID PRIMARY KEY REFERENCES companies(id) ON DELETE RESTRICT,
    next_number BIGINT NOT NULL DEFAULT 1 CHECK (next_number > 0)
);

CREATE FUNCTION create_company_document_sequence() RETURNS trigger AS $$
BEGIN
    INSERT INTO company_document_sequences (company_id, next_number) VALUES (NEW.id, 1);
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER companies_create_document_sequence
AFTER INSERT ON companies
FOR EACH ROW EXECUTE FUNCTION create_company_document_sequence();

CREATE TABLE accounts (
    id UUID NOT NULL,
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    code TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (company_id, id),
    UNIQUE (company_id, code),
    CHECK (length(trim(code)) > 0),
    CHECK (length(trim(name)) > 0)
);

CREATE TABLE journal_entries (
    id UUID NOT NULL,
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    document_number BIGINT NOT NULL CHECK (document_number > 0),
    business_date DATE NOT NULL,
    description TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (company_id, id),
    UNIQUE (company_id, document_number)
);

CREATE TABLE journal_lines (
    id UUID PRIMARY KEY,
    company_id UUID NOT NULL,
    journal_entry_id UUID NOT NULL,
    account_id UUID NOT NULL,
    debit_rial BIGINT NOT NULL DEFAULT 0 CHECK (debit_rial >= 0),
    credit_rial BIGINT NOT NULL DEFAULT 0 CHECK (credit_rial >= 0),
    CHECK ((debit_rial > 0 AND credit_rial = 0) OR (credit_rial > 0 AND debit_rial = 0)),
    FOREIGN KEY (company_id, journal_entry_id)
        REFERENCES journal_entries(company_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id, account_id)
        REFERENCES accounts(company_id, id) ON DELETE RESTRICT
);

CREATE INDEX journal_lines_company_account_idx ON journal_lines(company_id, account_id);

CREATE TABLE idempotency_records (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    idempotency_key VARCHAR(128) NOT NULL,
    request_hash CHAR(64) NOT NULL,
    response_json JSONB,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (company_id, idempotency_key)
);
