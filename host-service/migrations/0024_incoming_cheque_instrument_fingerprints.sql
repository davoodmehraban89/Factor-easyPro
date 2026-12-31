-- Store no raw bank, branch, cheque serial or drawer-account values.
-- Fingerprints are keyed HMAC-SHA-256 values computed by the Host with a retained keyring.
ALTER TABLE incoming_cheque_reservations
    ADD COLUMN instrument_masked TEXT NOT NULL DEFAULT '****'
        CHECK (length(instrument_masked) BETWEEN 4 AND 8 AND left(instrument_masked,4)='****');
ALTER TABLE incoming_cheque_reservations
    ALTER COLUMN instrument_masked DROP DEFAULT;

CREATE TABLE incoming_cheque_instrument_fingerprints (
    company_id UUID NOT NULL,
    cheque_id UUID NOT NULL,
    key_version INT NOT NULL CHECK (key_version>0),
    fingerprint BYTEA NOT NULL CHECK (octet_length(fingerprint)=32),
    PRIMARY KEY (company_id,cheque_id,key_version),
    CONSTRAINT incoming_cheque_instrument_fingerprint_unique UNIQUE (company_id,key_version,fingerprint),
    FOREIGN KEY (company_id,cheque_id)
        REFERENCES incoming_cheque_reservations(company_id,cheque_id) ON DELETE RESTRICT
);
CREATE INDEX incoming_cheque_instrument_fingerprint_cheque_idx
    ON incoming_cheque_instrument_fingerprints(company_id,cheque_id);

CREATE FUNCTION guard_incoming_cheque_instrument_fingerprint() RETURNS trigger AS $fingerprint$
DECLARE is_sealed BOOLEAN;
BEGIN
    SELECT sealed INTO is_sealed
    FROM incoming_cheque_reservations
    WHERE company_id=NEW.company_id AND cheque_id=NEW.cheque_id
    FOR UPDATE;
    IF NOT FOUND OR is_sealed IS DISTINCT FROM FALSE
       OR NEW.key_version<=0 OR octet_length(NEW.fingerprint)<>32 THEN
        RAISE EXCEPTION 'Instrument fingerprint must be added to an unsealed cheque with a valid key version' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$fingerprint$ LANGUAGE plpgsql;
CREATE TRIGGER incoming_cheque_instrument_fingerprint_guard
BEFORE INSERT ON incoming_cheque_instrument_fingerprints
FOR EACH ROW EXECUTE FUNCTION guard_incoming_cheque_instrument_fingerprint();
CREATE TRIGGER incoming_cheque_instrument_fingerprints_immutable
BEFORE UPDATE OR DELETE ON incoming_cheque_instrument_fingerprints
FOR EACH ROW EXECUTE FUNCTION prevent_posted_financial_mutation();
CREATE TRIGGER incoming_cheque_instrument_fingerprints_no_truncate
BEFORE TRUNCATE ON incoming_cheque_instrument_fingerprints
FOR EACH STATEMENT EXECUTE FUNCTION prevent_posted_financial_mutation();

CREATE OR REPLACE FUNCTION guard_incoming_cheque_reservation_header() RETURNS trigger AS $header$
DECLARE
    contact_role TEXT;
    contact_active BOOLEAN;
BEGIN
    IF TG_OP='INSERT' THEN
        IF NEW.sealed OR NEW.instrument_masked NOT LIKE '****%' THEN
            RAISE EXCEPTION 'Cheque reservation must be assembled with masked instrument data before sealing' USING ERRCODE='23514';
        END IF;
        SELECT role,is_active INTO contact_role,contact_active
        FROM contacts WHERE company_id=NEW.company_id AND id=NEW.contact_id FOR SHARE;
        IF NOT FOUND OR contact_active IS DISTINCT FROM TRUE OR contact_role NOT IN ('customer','both') THEN
            RAISE EXCEPTION 'Cheque reservation customer is missing, inactive or invalid' USING ERRCODE='23514';
        END IF;
        IF NOT EXISTS (
            SELECT 1 FROM company_memberships m
            JOIN host_users u ON u.id=m.user_id
            JOIN host_role_permissions rp ON rp.role_key=m.role_key
            WHERE m.company_id=NEW.company_id AND m.user_id=NEW.actor_user_id
              AND m.is_active AND u.is_active AND rp.permission_key='treasury.receive'
        ) THEN
            RAISE EXCEPTION 'Cheque reservation actor lacks active receive permission' USING ERRCODE='23514';
        END IF;
        RETURN NEW;
    ELSIF TG_OP='UPDATE' THEN
        IF OLD.sealed OR NEW.sealed IS DISTINCT FROM TRUE
           OR (NEW.company_id,NEW.cheque_id,NEW.command_id,NEW.contact_id,NEW.business_date,
               NEW.total_rial,NEW.actor_user_id,NEW.request_hash,NEW.instrument_masked,NEW.created_at)
              IS DISTINCT FROM
              (OLD.company_id,OLD.cheque_id,OLD.command_id,OLD.contact_id,OLD.business_date,
               OLD.total_rial,OLD.actor_user_id,OLD.request_hash,OLD.instrument_masked,OLD.created_at) THEN
            RAISE EXCEPTION 'Cheque reservation header is immutable except for one-way sealing' USING ERRCODE='55000';
        END IF;
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'Cheque reservation cannot be deleted' USING ERRCODE='55000';
END;
$header$ LANGUAGE plpgsql;

CREATE OR REPLACE FUNCTION verify_incoming_cheque_reservation() RETURNS trigger AS $verify$
DECLARE
    h incoming_cheque_reservations%ROWTYPE;
    allocation_count BIGINT;
    allocation_total NUMERIC;
    fingerprint_count BIGINT;
BEGIN
    SELECT * INTO STRICT h
    FROM incoming_cheque_reservations
    WHERE company_id=NEW.company_id AND cheque_id=NEW.cheque_id;
    SELECT count(*),COALESCE(sum(amount_rial),0)
    INTO allocation_count,allocation_total
    FROM incoming_cheque_reservation_allocations
    WHERE company_id=h.company_id AND cheque_id=h.cheque_id;
    SELECT count(*) INTO fingerprint_count
    FROM incoming_cheque_instrument_fingerprints
    WHERE company_id=h.company_id AND cheque_id=h.cheque_id;
    IF NOT h.sealed OR allocation_count NOT BETWEEN 1 AND 250
       OR allocation_total<>h.total_rial OR fingerprint_count<1 THEN
        RAISE EXCEPTION 'Cheque reservation requires sealed exact allocations and at least one instrument fingerprint' USING ERRCODE='23514';
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM host_security_audit_events a
        WHERE a.company_id=h.company_id AND a.event_type='treasury.cheque_reserved'
          AND a.target_type='incoming_cheque_reservation' AND a.target_id=h.cheque_id
          AND a.actor_user_id=h.actor_user_id
    ) THEN
        RAISE EXCEPTION 'Cheque reservation audit event is missing or mismatched' USING ERRCODE='23514';
    END IF;
    RETURN NULL;
END;
$verify$ LANGUAGE plpgsql;
