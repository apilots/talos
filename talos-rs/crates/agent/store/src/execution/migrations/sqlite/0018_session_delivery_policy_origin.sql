ALTER TABLE session_delivery_policy ADD COLUMN origin TEXT NOT NULL DEFAULT 'product'
    CHECK (origin IN ('product', 'localFallback'));
