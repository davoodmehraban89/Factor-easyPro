-- Commercial master-data and inventory foundation.
-- Legacy IndexedDB IDs are preserved through legacy_entity_map; relational IDs
-- remain UUIDs so company-scoped foreign keys are enforceable.

CREATE TABLE contacts (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    id UUID NOT NULL,
    entity_type TEXT NOT NULL DEFAULT 'natural' CHECK (entity_type IN ('natural','legal')),
    role TEXT NOT NULL DEFAULT 'customer' CHECK (role IN ('customer','supplier','both')),
    prefix TEXT NOT NULL DEFAULT '',
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    mobile TEXT NOT NULL DEFAULT '',
    phone TEXT NOT NULL DEFAULT '',
    national_id TEXT NOT NULL DEFAULT '',
    economic_code TEXT NOT NULL DEFAULT '',
    registration_number TEXT NOT NULL DEFAULT '',
    postal_code TEXT NOT NULL DEFAULT '',
    address TEXT NOT NULL DEFAULT '',
    tags JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(tags) = 'array'),
    note TEXT NOT NULL DEFAULT '',
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (company_id,id)
);
CREATE INDEX contacts_company_name_idx ON contacts(company_id,name);
CREATE INDEX contacts_company_mobile_idx ON contacts(company_id,mobile) WHERE mobile <> '';
CREATE INDEX contacts_company_national_id_idx ON contacts(company_id,national_id) WHERE national_id <> '';

CREATE TABLE units (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    id UUID NOT NULL,
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    symbol TEXT NOT NULL DEFAULT '',
    active BOOLEAN NOT NULL DEFAULT TRUE,
    PRIMARY KEY (company_id,id),
    UNIQUE (company_id,name)
);

CREATE TABLE product_categories (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    id UUID NOT NULL,
    parent_id UUID,
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    active BOOLEAN NOT NULL DEFAULT TRUE,
    PRIMARY KEY (company_id,id),
    FOREIGN KEY (company_id,parent_id) REFERENCES product_categories(company_id,id) ON DELETE RESTRICT,
    CHECK (parent_id IS NULL OR parent_id <> id)
);
CREATE INDEX product_categories_parent_idx ON product_categories(company_id,parent_id);

CREATE FUNCTION guard_product_category_parent() RETURNS trigger AS $$
DECLARE has_cycle BOOLEAN;
BEGIN
    IF NEW.parent_id IS NULL THEN RETURN NEW; END IF;
    WITH RECURSIVE ancestors(id,parent_id) AS (
        SELECT id,parent_id FROM product_categories
        WHERE company_id=NEW.company_id AND id=NEW.parent_id
        UNION ALL
        SELECT c.id,c.parent_id FROM product_categories c
        JOIN ancestors a ON c.company_id=NEW.company_id AND c.id=a.parent_id
    )
    SELECT EXISTS(SELECT 1 FROM ancestors WHERE id=NEW.id) INTO has_cycle;
    IF has_cycle THEN
        RAISE EXCEPTION 'Product category hierarchy cycle' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER product_category_parent_guard
BEFORE INSERT OR UPDATE OF parent_id ON product_categories
FOR EACH ROW EXECUTE FUNCTION guard_product_category_parent();

CREATE TABLE warehouses (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    id UUID NOT NULL,
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    active BOOLEAN NOT NULL DEFAULT TRUE,
    is_default BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (company_id,id),
    UNIQUE (company_id,name),
    CHECK (NOT is_default OR active)
);
CREATE UNIQUE INDEX one_default_warehouse_per_company
ON warehouses(company_id) WHERE is_default;

CREATE TABLE products (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    id UUID NOT NULL,
    code TEXT NOT NULL DEFAULT '',
    barcode TEXT NOT NULL DEFAULT '',
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    category_id UUID,
    unit_id UUID,
    unit_label TEXT NOT NULL DEFAULT 'عدد',
    buy_price_rial BIGINT NOT NULL DEFAULT 0 CHECK (buy_price_rial BETWEEN 0 AND 9007199254740991),
    sell_price_rial BIGINT NOT NULL DEFAULT 0 CHECK (sell_price_rial BETWEEN 0 AND 9007199254740991),
    track_inventory BOOLEAN NOT NULL DEFAULT TRUE,
    active_for_sale BOOLEAN NOT NULL DEFAULT TRUE,
    active_for_purchase BOOLEAN NOT NULL DEFAULT TRUE,
    min_stock_milli BIGINT NOT NULL DEFAULT 0 CHECK (min_stock_milli BETWEEN 0 AND 9007199254740991),
    description TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (company_id,id),
    FOREIGN KEY (company_id,category_id) REFERENCES product_categories(company_id,id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,unit_id) REFERENCES units(company_id,id) ON DELETE RESTRICT
);
CREATE UNIQUE INDEX products_company_code_unique ON products(company_id,code) WHERE code <> '';
CREATE UNIQUE INDEX products_company_barcode_unique ON products(company_id,barcode) WHERE barcode <> '';
CREATE INDEX products_company_name_idx ON products(company_id,name);

CREATE TABLE legacy_entity_map (
    company_id UUID NOT NULL REFERENCES companies(id) ON DELETE RESTRICT,
    source_system TEXT NOT NULL CHECK (length(trim(source_system)) > 0),
    entity_type TEXT NOT NULL CHECK (length(trim(entity_type)) > 0),
    legacy_id TEXT NOT NULL CHECK (length(trim(legacy_id)) > 0),
    entity_id UUID NOT NULL,
    imported_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (company_id,source_system,entity_type,legacy_id),
    UNIQUE (company_id,entity_type,entity_id)
);
CREATE INDEX legacy_entity_map_target_idx ON legacy_entity_map(company_id,entity_type,entity_id);

CREATE TABLE inventory_balances (
    company_id UUID NOT NULL,
    warehouse_id UUID NOT NULL,
    product_id UUID NOT NULL,
    quantity_milli BIGINT NOT NULL DEFAULT 0 CHECK (quantity_milli BETWEEN 0 AND 9007199254740991),
    value_rial BIGINT NOT NULL DEFAULT 0 CHECK (value_rial BETWEEN 0 AND 9007199254740991),
    version BIGINT NOT NULL DEFAULT 1 CHECK (version > 0),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (company_id,warehouse_id,product_id),
    FOREIGN KEY (company_id,warehouse_id) REFERENCES warehouses(company_id,id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,product_id) REFERENCES products(company_id,id) ON DELETE RESTRICT,
    CHECK (quantity_milli <> 0 OR value_rial = 0)
);

CREATE TABLE stock_movements (
    company_id UUID NOT NULL,
    id UUID NOT NULL,
    warehouse_id UUID NOT NULL,
    product_id UUID NOT NULL,
    direction TEXT NOT NULL CHECK (direction IN ('in','out')),
    quantity_milli BIGINT NOT NULL CHECK (quantity_milli BETWEEN 1 AND 9007199254740991),
    cost_rial BIGINT NOT NULL CHECK (cost_rial BETWEEN 0 AND 9007199254740991),
    reference_type TEXT NOT NULL CHECK (length(trim(reference_type)) > 0),
    reference_id TEXT NOT NULL CHECK (length(trim(reference_id)) > 0),
    business_date DATE NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (company_id,id),
    FOREIGN KEY (company_id,warehouse_id) REFERENCES warehouses(company_id,id) ON DELETE RESTRICT,
    FOREIGN KEY (company_id,product_id) REFERENCES products(company_id,id) ON DELETE RESTRICT
);
CREATE INDEX stock_movements_product_date_idx ON stock_movements(company_id,product_id,business_date,created_at);
CREATE INDEX stock_movements_warehouse_date_idx ON stock_movements(company_id,warehouse_id,business_date,created_at);

CREATE FUNCTION guard_stock_movement_insert() RETURNS trigger AS $$
DECLARE inventory_tracked BOOLEAN;
BEGIN
    SELECT track_inventory INTO inventory_tracked FROM products
    WHERE company_id=NEW.company_id AND id=NEW.product_id FOR SHARE;
    IF inventory_tracked IS DISTINCT FROM TRUE THEN
        RAISE EXCEPTION 'Services and missing products cannot create stock movements' USING ERRCODE='23514';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER stock_movement_product_guard
BEFORE INSERT ON stock_movements FOR EACH ROW EXECUTE FUNCTION guard_stock_movement_insert();

CREATE FUNCTION reject_stock_movement_mutation() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION 'Stock movements are append-only; post a correcting movement' USING ERRCODE='55000';
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER stock_movements_immutable
BEFORE UPDATE OR DELETE ON stock_movements FOR EACH ROW EXECUTE FUNCTION reject_stock_movement_mutation();
CREATE TRIGGER stock_movements_no_truncate
BEFORE TRUNCATE ON stock_movements FOR EACH STATEMENT EXECUTE FUNCTION reject_stock_movement_mutation();

CREATE FUNCTION guard_product_inventory_type() RETURNS trigger AS $$
BEGIN
    IF NEW.track_inventory IS DISTINCT FROM OLD.track_inventory
       AND EXISTS (SELECT 1 FROM stock_movements WHERE company_id=OLD.company_id AND product_id=OLD.id) THEN
        RAISE EXCEPTION 'Product inventory type cannot change after stock movement' USING ERRCODE='55000';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;
CREATE TRIGGER product_inventory_type_guard
BEFORE UPDATE OF track_inventory ON products FOR EACH ROW EXECUTE FUNCTION guard_product_inventory_type();
