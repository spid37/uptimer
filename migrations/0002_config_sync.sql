-- Monitors are now defined by config files. Removed ones are archived (history kept).
ALTER TABLE monitors ADD COLUMN archived INTEGER NOT NULL DEFAULT 0;
-- JSON array of channel names this monitor alerts; NULL means all enabled channels.
ALTER TABLE monitors ADD COLUMN channels TEXT;
