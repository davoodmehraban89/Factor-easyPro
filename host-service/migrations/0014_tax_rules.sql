-- P0 tax-rule foundation, isolated RED scaffold; no statutory rates seeded.
-- Finite half-open windows: effective_from <= business_date < effective_to.
CREATE TABLE tax_rules (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    id UUID NOT NULL,
    code TEXT NOT NULL CHECK (code ~ '^[A-Z][A-Z0-9_]{0,63}$'),
    version INTEGER NOT NULL CHECK (version > 0),
    effective_from DATE NOT NULL,
    effective_to DATE NOT NULL,
    rate_bps INTEGER NOT NULL CHECK (rate_bps BETWEEN 0 AND 10000),
    classification TEXT NOT NULL CHECK (classification IN ('taxable','exempt','zero_rated')),
    legal_reference TEXT NOT NULL CHECK (length(trim(legal_reference)) > 0),
    PRIMARY KEY (company_id,id),
    UNIQUE (company_id,code,version),
    CHECK (isfinite(effective_from) AND isfinite(effective_to) AND effective_from < effective_to),
    CHECK ((classification='taxable' AND rate_bps>0) OR (classification IN ('exempt','zero_rated') AND rate_bps=0))
);
CREATE INDEX tax_rules_lookup_idx ON tax_rules(company_id,code,effective_from,effective_to);
-- RED: overlap and immutability guards are not implemented yet.
