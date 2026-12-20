-- Only pre-cutover values need transfer. New bindings have no display payload.
ALTER TABLE sessions RENAME COLUMN title TO legacy_title;
ALTER TABLE sessions RENAME COLUMN pinned TO legacy_pinned;
