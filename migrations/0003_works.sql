-- Versions of one work: the same book in another format, edition, translation or language.
-- Each book gets an automatic key from its title + authors (works::auto_key); books sharing a key
-- are versions of each other. Hand-made links cover what the key cannot see (another title,
-- another language): an alias says "books with this automatic key belong to that work".
ALTER TABLE books ADD COLUMN work_key TEXT;
CREATE INDEX books_work_key ON books(work_key);

CREATE TABLE work_aliases (
    alias TEXT PRIMARY KEY,  -- an automatic key
    work  TEXT NOT NULL      -- the work it was linked into (never itself an alias)
);
CREATE INDEX work_aliases_work ON work_aliases(work);

-- books kept out of their automatic group by hand
CREATE TABLE work_detached (
    book_id INTEGER PRIMARY KEY REFERENCES books(id) ON DELETE CASCADE
);

CREATE VIEW book_work AS
SELECT b.id AS book_id,
       CASE WHEN d.book_id IS NOT NULL THEN 'b:' || b.uuid ELSE COALESCE(a.work, b.work_key, 'b:' || b.uuid) END AS work
FROM books b
LEFT JOIN work_aliases a ON a.alias = b.work_key
LEFT JOIN work_detached d ON d.book_id = b.id
WHERE b.missing = 0;
