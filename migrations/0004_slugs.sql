-- Readable addresses: /books/vakif-ve-imparatorluk. A slug is the title in ASCII; books with the
-- same title get a meaningful suffix (format, year, author; a number only as a last resort).
-- Old slugs (a title was edited) stay in book_slugs and redirect to the current one.
ALTER TABLE books ADD COLUMN slug TEXT;
CREATE UNIQUE INDEX books_slug ON books(slug);

CREATE TABLE book_slugs (
    slug    TEXT PRIMARY KEY,
    book_id INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE
);
