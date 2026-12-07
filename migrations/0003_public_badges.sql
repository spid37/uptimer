-- Opt-in public badges: only monitors with public=1 (and a slug) can be shown by /badge/{slug}/*.svg.
ALTER TABLE monitors ADD COLUMN public INTEGER NOT NULL DEFAULT 0;
ALTER TABLE monitors ADD COLUMN slug TEXT;
CREATE UNIQUE INDEX IF NOT EXISTS idx_monitors_slug ON monitors(slug) WHERE slug IS NOT NULL;
