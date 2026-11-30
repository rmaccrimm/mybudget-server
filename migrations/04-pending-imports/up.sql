-- Schema version 4: pending imports and file fingerprints (SPEC 19.6).

-- A file handed over to be imported later (SPEC 19.1). `account_id` is NULL
-- when the file was added without an account, or its account was deleted
-- (SPEC 19.5).
CREATE TABLE pending_imports (
    id                TEXT    NOT NULL PRIMARY KEY,
    position          INTEGER NOT NULL UNIQUE,
    file_name         TEXT    NOT NULL,
    account_id        TEXT,
    received          TEXT    NOT NULL,
    sha256            TEXT    NOT NULL,
    transaction_count INTEGER NOT NULL,
    file              BLOB    NOT NULL
) STRICT;

-- The SHA-256 of every file the plan has had (SPEC 19.4).
CREATE TABLE fingerprints (
    sha256 TEXT NOT NULL PRIMARY KEY
) STRICT;
