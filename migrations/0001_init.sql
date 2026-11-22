CREATE TABLE users (
    id            INTEGER PRIMARY KEY,
    username      TEXT NOT NULL UNIQUE COLLATE NOCASE,
    password_hash TEXT NOT NULL,
    is_admin      INTEGER NOT NULL DEFAULT 0,
    disabled      INTEGER NOT NULL DEFAULT 0,
    created_at    INTEGER NOT NULL,
    last_login_at INTEGER
);

CREATE TABLE sessions (
    token_hash TEXT PRIMARY KEY,
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    last_seen  INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX sessions_user ON sessions(user_id);

-- device/app credentials for OPDS and KOReader; the token itself is never stored
CREATE TABLE app_passwords (
    id           INTEGER PRIMARY KEY,
    user_id      INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    token_sha256 TEXT NOT NULL UNIQUE,
    token_md5    TEXT NOT NULL,             -- md5 of the password as shown (with dashes)
    token_md5_alt TEXT NOT NULL,            -- md5 of the password without dashes
    hint         TEXT NOT NULL,
    created_at   INTEGER NOT NULL,
    last_used_at INTEGER
);
CREATE INDEX app_passwords_user ON app_passwords(user_id);

CREATE TABLE books (
    id           INTEGER PRIMARY KEY,
    uuid         TEXT NOT NULL UNIQUE,
    path         TEXT NOT NULL UNIQUE,      -- relative to library_dir
    format       TEXT NOT NULL,             -- epub | pdf | cbz
    size         INTEGER NOT NULL,
    mtime        INTEGER NOT NULL,
    sha256       TEXT NOT NULL,
    kosync_md5   TEXT NOT NULL,
    title        TEXT NOT NULL,
    sort_title   TEXT NOT NULL,
    language     TEXT,
    publisher    TEXT,
    description  TEXT,
    published    TEXT,
    identifier   TEXT,
    series       TEXT,
    series_index REAL,
    subjects     TEXT NOT NULL DEFAULT '[]', -- JSON array
    spine_count  INTEGER,
    has_cover    INTEGER NOT NULL DEFAULT 0,
    missing      INTEGER NOT NULL DEFAULT 0,
    added_at     INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL
);
CREATE INDEX books_sha256 ON books(sha256);
CREATE INDEX books_added ON books(added_at);
CREATE INDEX books_sort_title ON books(sort_title);
CREATE INDEX books_series ON books(series);

CREATE TABLE authors (
    id        INTEGER PRIMARY KEY,
    name      TEXT NOT NULL UNIQUE COLLATE NOCASE,
    sort_name TEXT NOT NULL
);

CREATE TABLE book_authors (
    book_id   INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
    author_id INTEGER NOT NULL REFERENCES authors(id) ON DELETE CASCADE,
    pos       INTEGER NOT NULL,
    PRIMARY KEY (book_id, author_id)
);
CREATE INDEX book_authors_author ON book_authors(author_id);

-- every KOReader partial MD5 a book has had
CREATE TABLE book_hashes (
    md5        TEXT NOT NULL,
    book_id    INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (md5, book_id)
);

-- our own locator (web reader), one row per user and book
CREATE TABLE progress (
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    book_id     INTEGER NOT NULL REFERENCES books(id) ON DELETE CASCADE,
    cfi         TEXT,
    fraction    REAL NOT NULL,
    spine_index INTEGER,
    source      TEXT NOT NULL,   -- web | kosync
    device      TEXT,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (user_id, book_id)
);
CREATE INDEX progress_recent ON progress(user_id, updated_at);

-- KOReader's raw position, exactly as sent, keyed by document hash
CREATE TABLE kosync_progress (
    user_id    INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    document   TEXT NOT NULL,
    book_id    INTEGER REFERENCES books(id) ON DELETE SET NULL,
    progress   TEXT NOT NULL,
    percentage REAL NOT NULL,
    device     TEXT NOT NULL,
    device_id  TEXT,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, document)
);

CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
