/// Generates a rich multi-table SQL playground schema (e-commerce + analytics + views + triggers)
/// so beginners and evaluators can test queries, multi-cell editing, DDL, and autocomplete immediately.
pub const SAMPLE_SQLITE_SEED_SQL: &str = r#"
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS customers (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    full_name TEXT NOT NULL,
    email TEXT NOT NULL UNIQUE,
    tier TEXT NOT NULL DEFAULT 'standard',
    country TEXT NOT NULL DEFAULT 'US',
    lifetime_value REAL NOT NULL DEFAULT 0.0,
    is_active INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS products (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    sku TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    category TEXT NOT NULL,
    unit_price REAL NOT NULL,
    stock_qty INTEGER NOT NULL DEFAULT 0,
    metadata_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS orders (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    customer_id INTEGER NOT NULL REFERENCES customers(id) ON DELETE CASCADE,
    status TEXT NOT NULL DEFAULT 'pending',
    total_amount REAL NOT NULL DEFAULT 0.0,
    notes TEXT,
    ordered_at TEXT NOT NULL DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS order_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    order_id INTEGER NOT NULL REFERENCES orders(id) ON DELETE CASCADE,
    product_id INTEGER NOT NULL REFERENCES products(id),
    quantity INTEGER NOT NULL DEFAULT 1,
    unit_price REAL NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_orders_customer ON orders(customer_id);
CREATE INDEX IF NOT EXISTS idx_orders_status ON orders(status);
CREATE INDEX IF NOT EXISTS idx_products_category ON products(category);

CREATE VIEW IF NOT EXISTS v_customer_order_summary AS
SELECT
    c.id AS customer_id,
    c.full_name,
    c.tier,
    c.country,
    COUNT(o.id) AS order_count,
    COALESCE(SUM(o.total_amount), 0.0) AS total_spent
FROM customers c
LEFT JOIN orders o ON o.customer_id = c.id
GROUP BY c.id, c.full_name, c.tier, c.country;

CREATE TRIGGER IF NOT EXISTS trg_orders_touch_customer
AFTER INSERT ON orders
BEGIN
    UPDATE customers
    SET lifetime_value = lifetime_value + NEW.total_amount
    WHERE id = NEW.customer_id;
END;

INSERT OR IGNORE INTO customers (id, full_name, email, tier, country, lifetime_value, is_active) VALUES
    (1, 'Ada Lovelace', 'ada@analytical.io', 'enterprise', 'UK', 1420.50, 1),
    (2, 'Linus Torvalds', 'linus@kernel.org', 'pro', 'FI', 890.00, 1),
    (3, 'Grace Hopper', 'grace@compiler.navy', 'enterprise', 'US', 2340.75, 1),
    (4, 'Ken Thompson', 'ken@plan9.bell', 'standard', 'US', 199.00, 1),
    (5, 'Barbara Liskov', 'barbara@mit.edu', 'pro', 'US', 645.20, 1),
    (6, 'Margaret Hamilton', 'margaret@apollo.space', 'enterprise', 'US', 3120.00, 1),
    (7, 'Yukihiro Matsumoto', 'matz@ruby-lang.org', 'pro', 'JP', 450.00, 1),
    (8, 'Guido van Rossum', 'guido@python.org', 'standard', 'NL', 310.40, 0);

INSERT OR IGNORE INTO products (id, sku, title, category, unit_price, stock_qty, metadata_json) VALUES
    (1, 'VLT-PRO-01', 'Kosh Cluster License', 'Software', 499.00, 999, '{"edition":"enterprise","seats":25}'),
    (2, 'DB-SSD-4T', 'NVMe Analytics Array 4TB', 'Hardware', 680.00, 42, '{"interface":"PCIe5","iops":1400000}'),
    (3, 'KBD-MECH-65', 'Low-Profile Tactile Keyboard', 'Peripherals', 179.50, 125, '{"switches":"brown","layout":"ANSI"}'),
    (4, 'BOOK-SQL-99', 'Database Internals Field Guide', 'Books', 54.00, 210, '{"pages":412,"format":"hardcover"}'),
    (5, 'CLD-CRED-1K', 'Edge Query Compute Pack', 'Cloud', 250.00, 500, '{"region":"global","ttl_days":365}');

INSERT OR IGNORE INTO orders (id, customer_id, status, total_amount, notes) VALUES
    (1, 1, 'completed', 1179.00, 'Priority dispatch'),
    (2, 2, 'completed', 890.00, 'Linux foundation PO'),
    (3, 3, 'processing', 1439.50, NULL),
    (4, 4, 'shipped', 199.00, 'Leave at mailroom'),
    (5, 5, 'completed', 645.20, NULL),
    (6, 6, 'completed', 1840.00, 'Mission critical hardware'),
    (7, 7, 'pending', 450.00, 'Verify billing address'),
    (8, 1, 'completed', 241.50, 'Add-on accessories');

INSERT OR IGNORE INTO order_items (id, order_id, product_id, quantity, unit_price) VALUES
    (1, 1, 1, 1, 499.00),
    (2, 1, 2, 1, 680.00),
    (3, 2, 2, 1, 680.00),
    (4, 2, 4, 3, 54.00),
    (5, 3, 1, 2, 499.00),
    (6, 3, 3, 2, 179.50),
    (7, 4, 3, 1, 179.50),
    (8, 5, 5, 2, 250.00),
    (9, 6, 2, 2, 680.00),
    (10, 6, 1, 1, 480.00);
"#;
