-- Version tracking: the version a service reports is recorded only when it changes.
CREATE TABLE IF NOT EXISTS version_changes (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    monitor_id  INTEGER NOT NULL REFERENCES monitors(id) ON DELETE CASCADE,
    version     TEXT NOT NULL,
    seen_at     INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_version_changes_monitor ON version_changes(monitor_id, seen_at);
ALTER TABLE monitors ADD COLUMN notify_version_change INTEGER NOT NULL DEFAULT 0;
