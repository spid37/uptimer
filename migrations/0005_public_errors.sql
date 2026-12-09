-- Opt-in per monitor: show the full error text on the public dashboard instead of a short category.
ALTER TABLE monitors ADD COLUMN public_errors INTEGER NOT NULL DEFAULT 0;
