-- Host-local identity, company membership and append-only security audit.
-- This migration deliberately adds no HTTP routes and creates no default user.

CREATE TABLE host_users (
    id UUID PRIMARY KEY,
    username TEXT NOT NULL CHECK (
        username = trim(username)
        AND username ~ '^[A-Za-z0-9][A-Za-z0-9._-]{2,63}$'
    ),
    username_normalized TEXT GENERATED ALWAYS AS (lower(trim(username))) STORED,
    password_hash TEXT NOT NULL CHECK (password_hash LIKE '$argon2id$%'),
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    failed_login_count SMALLINT NOT NULL DEFAULT 0 CHECK (failed_login_count BETWEEN 0 AND 5),
    locked_until TIMESTAMPTZ,
    credential_version BIGINT NOT NULL DEFAULT 1 CHECK (credential_version > 0),
    last_login_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (username_normalized)
);

CREATE TABLE host_roles (
    role_key TEXT PRIMARY KEY CHECK (role_key IN ('owner','admin','accountant','cashier','inventory','viewer')),
    display_name TEXT NOT NULL CHECK (length(trim(display_name)) > 0)
);

INSERT INTO host_roles(role_key,display_name) VALUES
    ('owner','مالک'),
    ('admin','مدیر'),
    ('accountant','حسابدار'),
    ('cashier','صندوقدار'),
    ('inventory','انباردار'),
    ('viewer','مشاهده‌گر');

CREATE TABLE host_permissions (
    permission_key TEXT PRIMARY KEY CHECK (permission_key IN (
        'company.read',
        'company.settings.manage',
        'accounts.read',
        'journals.post',
        'contacts.read',
        'contacts.manage',
        'products.read',
        'products.manage',
        'sales.read',
        'sales.post',
        'purchases.read',
        'purchases.post',
        'inventory.read',
        'inventory.move',
        'treasury.read',
        'treasury.receive',
        'treasury.pay',
        'reports.read',
        'users.manage',
        'audit.read',
        'backups.manage'
    )),
    description TEXT NOT NULL
);

INSERT INTO host_permissions(permission_key,description) VALUES
    ('company.read','Read company profile and active period'),
    ('company.settings.manage','Manage company settings'),
    ('accounts.read','Read chart of accounts'),
    ('journals.post','Post journal entries'),
    ('contacts.read','Read contacts'),
    ('contacts.manage','Create and update contacts'),
    ('products.read','Read products and warehouses'),
    ('products.manage','Create and update products and warehouses'),
    ('sales.read','Read sales documents'),
    ('sales.post','Post sales documents'),
    ('purchases.read','Read purchase documents'),
    ('purchases.post','Post purchase documents'),
    ('inventory.read','Read stock and kardex'),
    ('inventory.move','Post inventory movements'),
    ('treasury.read','Read cash, bank and cheque records'),
    ('treasury.receive','Record receipts'),
    ('treasury.pay','Record payments'),
    ('reports.read','Read financial and operational reports'),
    ('users.manage','Manage company memberships and roles'),
    ('audit.read','Read security and financial audit records'),
    ('backups.manage','Create and restore approved backups');

CREATE TABLE host_role_permissions (
    role_key TEXT NOT NULL REFERENCES host_roles(role_key) ON DELETE RESTRICT,
    permission_key TEXT NOT NULL REFERENCES host_permissions(permission_key) ON DELETE RESTRICT,
    PRIMARY KEY (role_key,permission_key)
);

-- Owner and admin start with the full permission catalogue.
INSERT INTO host_role_permissions(role_key,permission_key)
SELECT r.role_key,p.permission_key
FROM host_roles r CROSS JOIN host_permissions p
WHERE r.role_key IN ('owner','admin');

INSERT INTO host_role_permissions(role_key,permission_key) VALUES
    ('accountant','company.read'),
    ('accountant','accounts.read'),
    ('accountant','journals.post'),
    ('accountant','contacts.read'),
    ('accountant','contacts.manage'),
    ('accountant','products.read'),
    ('accountant','sales.read'),
    ('accountant','sales.post'),
    ('accountant','purchases.read'),
    ('accountant','purchases.post'),
    ('accountant','inventory.read'),
    ('accountant','treasury.read'),
    ('accountant','treasury.receive'),
    ('accountant','treasury.pay'),
    ('accountant','reports.read'),
    ('accountant','audit.read'),
    ('cashier','company.read'),
    ('cashier','contacts.read'),
    ('cashier','products.read'),
    ('cashier','sales.read'),
    ('cashier','sales.post'),
    ('cashier','treasury.read'),
    ('cashier','treasury.receive'),
    ('cashier','reports.read'),
    ('inventory','company.read'),
    ('inventory','contacts.read'),
    ('inventory','products.read'),
    ('inventory','inventory.read'),
    ('inventory','inventory.move'),
    ('inventory','reports.read'),
    ('viewer','company.read'),
    ('viewer','accounts.read'),
    ('viewer','contacts.read'),
    ('viewer','products.read'),
    ('viewer','sales.read'),
    ('viewer','purchases.read'),
    ('viewer','inventory.read'),
    ('viewer','treasury.read'),
    ('viewer','reports.read'),
    ('viewer','audit.read');

CREATE TABLE company_memberships (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    user_id UUID NOT NULL REFERENCES host_users(id) ON DELETE RESTRICT,
    role_key TEXT NOT NULL REFERENCES host_roles(role_key) ON DELETE RESTRICT,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (company_id,user_id)
);
CREATE INDEX company_memberships_user_active_idx
    ON company_memberships(user_id,company_id) WHERE is_active;

CREATE TABLE host_sessions (
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL REFERENCES host_users(id) ON DELETE RESTRICT,
    token_hash BYTEA NOT NULL UNIQUE CHECK (octet_length(token_hash)=32),
    credential_version BIGINT NOT NULL CHECK (credential_version > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    revoked_at TIMESTAMPTZ,
    CHECK (expires_at > created_at),
    CHECK (revoked_at IS NULL OR revoked_at >= created_at)
);
CREATE INDEX host_sessions_user_expiry_idx
    ON host_sessions(user_id,expires_at) WHERE revoked_at IS NULL;

CREATE TABLE host_security_audit_events (
    id UUID PRIMARY KEY,
    company_id UUID REFERENCES companies(id) ON DELETE RESTRICT,
    actor_user_id UUID REFERENCES host_users(id) ON DELETE RESTRICT,
    subject_user_id UUID REFERENCES host_users(id) ON DELETE RESTRICT,
    event_type TEXT NOT NULL CHECK (event_type IN (
        'auth.login_succeeded',
        'auth.login_failed',
        'auth.session_revoked',
        'auth.password_change_failed',
        'authorization.denied',
        'user.created',
        'user.deactivated',
        'user.password_changed',
        'membership.created',
        'membership.role_changed',
        'membership.deactivated',
        'membership.reactivated'
    )),
    request_id UUID NOT NULL,
    metadata JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(metadata)='object'),
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX host_security_audit_company_time_idx
    ON host_security_audit_events(company_id,occurred_at DESC);
CREATE INDEX host_security_audit_actor_time_idx
    ON host_security_audit_events(actor_user_id,occurred_at DESC);

CREATE FUNCTION reject_host_identity_mutation() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION 'Host identity reference and audit records are immutable' USING ERRCODE='55000';
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER host_roles_immutable
BEFORE UPDATE OR DELETE ON host_roles
FOR EACH ROW EXECUTE FUNCTION reject_host_identity_mutation();
CREATE TRIGGER host_roles_no_truncate
BEFORE TRUNCATE ON host_roles
FOR EACH STATEMENT EXECUTE FUNCTION reject_host_identity_mutation();

CREATE TRIGGER host_permissions_immutable
BEFORE UPDATE OR DELETE ON host_permissions
FOR EACH ROW EXECUTE FUNCTION reject_host_identity_mutation();
CREATE TRIGGER host_permissions_no_truncate
BEFORE TRUNCATE ON host_permissions
FOR EACH STATEMENT EXECUTE FUNCTION reject_host_identity_mutation();

CREATE TRIGGER host_role_permissions_immutable
BEFORE UPDATE OR DELETE ON host_role_permissions
FOR EACH ROW EXECUTE FUNCTION reject_host_identity_mutation();
CREATE TRIGGER host_role_permissions_no_truncate
BEFORE TRUNCATE ON host_role_permissions
FOR EACH STATEMENT EXECUTE FUNCTION reject_host_identity_mutation();

CREATE TRIGGER host_security_audit_events_immutable
BEFORE UPDATE OR DELETE ON host_security_audit_events
FOR EACH ROW EXECUTE FUNCTION reject_host_identity_mutation();
CREATE TRIGGER host_security_audit_events_no_truncate
BEFORE TRUNCATE ON host_security_audit_events
FOR EACH STATEMENT EXECUTE FUNCTION reject_host_identity_mutation();

CREATE FUNCTION guard_host_user_mutation() RETURNS trigger AS $$
BEGIN
    IF TG_OP='DELETE' THEN
        RAISE EXCEPTION 'Host users cannot be deleted; deactivate the identity instead' USING ERRCODE='55000';
    END IF;
    IF NEW.id IS DISTINCT FROM OLD.id
       OR NEW.username IS DISTINCT FROM OLD.username
       OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
        RAISE EXCEPTION 'Host user identity is immutable' USING ERRCODE='55000';
    END IF;
    IF NEW.password_hash IS DISTINCT FROM OLD.password_hash
       AND NEW.credential_version IS DISTINCT FROM OLD.credential_version+1 THEN
        RAISE EXCEPTION 'Password changes must advance credential version exactly once' USING ERRCODE='55000';
    END IF;
    IF NEW.credential_version IS DISTINCT FROM OLD.credential_version
       AND NEW.credential_version IS DISTINCT FROM OLD.credential_version+1 THEN
        RAISE EXCEPTION 'Credential version must advance exactly once' USING ERRCODE='55000';
    END IF;
    IF NEW.credential_version IS DISTINCT FROM OLD.credential_version
       AND NEW.password_hash IS NOT DISTINCT FROM OLD.password_hash
       AND NOT (OLD.is_active AND NOT NEW.is_active) THEN
        RAISE EXCEPTION 'Credential version may advance only for password change or deactivation' USING ERRCODE='55000';
    END IF;
    IF OLD.is_active IS DISTINCT FROM NEW.is_active
       AND NEW.credential_version IS DISTINCT FROM OLD.credential_version+1 THEN
        RAISE EXCEPTION 'User activation changes must invalidate existing sessions' USING ERRCODE='55000';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER host_users_guard
BEFORE UPDATE OR DELETE ON host_users
FOR EACH ROW EXECUTE FUNCTION guard_host_user_mutation();
CREATE TRIGGER host_users_no_truncate
BEFORE TRUNCATE ON host_users
FOR EACH STATEMENT EXECUTE FUNCTION reject_host_identity_mutation();

CREATE FUNCTION guard_host_session_mutation() RETURNS trigger AS $$
BEGIN
    IF TG_OP='DELETE' THEN
        RAISE EXCEPTION 'Host sessions cannot be deleted; revoke the session instead' USING ERRCODE='55000';
    END IF;
    IF NEW.id IS DISTINCT FROM OLD.id
       OR NEW.user_id IS DISTINCT FROM OLD.user_id
       OR NEW.token_hash IS DISTINCT FROM OLD.token_hash
       OR NEW.credential_version IS DISTINCT FROM OLD.credential_version
       OR NEW.created_at IS DISTINCT FROM OLD.created_at
       OR NEW.expires_at IS DISTINCT FROM OLD.expires_at
       OR OLD.revoked_at IS NOT NULL
       OR NEW.revoked_at IS NULL THEN
        RAISE EXCEPTION 'Host session permits only one-way revocation' USING ERRCODE='55000';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER host_sessions_guard
BEFORE UPDATE OR DELETE ON host_sessions
FOR EACH ROW EXECUTE FUNCTION guard_host_session_mutation();
CREATE TRIGGER host_sessions_no_truncate
BEFORE TRUNCATE ON host_sessions
FOR EACH STATEMENT EXECUTE FUNCTION reject_host_identity_mutation();

CREATE FUNCTION guard_company_membership_mutation() RETURNS trigger AS $$
BEGIN
    IF TG_OP='DELETE' THEN
        RAISE EXCEPTION 'Company memberships cannot be deleted; deactivate them instead' USING ERRCODE='55000';
    END IF;
    IF NEW.company_id IS DISTINCT FROM OLD.company_id
       OR NEW.user_id IS DISTINCT FROM OLD.user_id
       OR NEW.created_at IS DISTINCT FROM OLD.created_at THEN
        RAISE EXCEPTION 'Company membership identity is immutable' USING ERRCODE='55000';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER company_memberships_guard
BEFORE UPDATE OR DELETE ON company_memberships
FOR EACH ROW EXECUTE FUNCTION guard_company_membership_mutation();
CREATE TRIGGER company_memberships_no_truncate
BEFORE TRUNCATE ON company_memberships
FOR EACH STATEMENT EXECUTE FUNCTION reject_host_identity_mutation();
