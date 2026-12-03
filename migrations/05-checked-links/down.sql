-- Back to version 4 (SPEC 15.13): the same data, with each fact stored in the
-- table version 4 kept it in. Version 4 has no foreign keys and no checks.
--
-- Before this runs, `down_with_hook` (src/persistence/mod.rs) puts each pending
-- import's transaction count, read from its file, into the temporary table
-- `pending_transaction_count`. This file drops that table.
--
-- Version 5's tables are renamed first, then version 4's are built and filled
-- from them, then version 5's are dropped.

ALTER TABLE plan RENAME TO plan_v5;
ALTER TABLE account RENAME TO account_v5;
ALTER TABLE payee RENAME TO payee_v5;
ALTER TABLE category_group RENAME TO category_group_v5;
ALTER TABLE category RENAME TO category_v5;
ALTER TABLE transactions RENAME TO transactions_v5;
ALTER TABLE subtransaction RENAME TO subtransaction_v5;
ALTER TABLE import_file_transactions RENAME TO import_file_transactions_v5;
ALTER TABLE import_option RENAME TO import_option_v5;
ALTER TABLE assignment_history RENAME TO assignment_history_v5;
ALTER TABLE category_target RENAME TO category_target_v5;
ALTER TABLE pending_file_import RENAME TO pending_file_import_v5;
ALTER TABLE import_file_hash RENAME TO import_file_hash_v5;

-- The plan itself, in one row.
CREATE TABLE plan (
    id            TEXT    NOT NULL PRIMARY KEY,
    name          TEXT    NOT NULL,
    currency_code TEXT    NOT NULL,
    created_at    INTEGER NOT NULL
) STRICT;

CREATE TABLE accounts (
    id                  TEXT    NOT NULL PRIMARY KEY,
    position            INTEGER NOT NULL UNIQUE,
    name                TEXT    NOT NULL,
    type                TEXT    NOT NULL,
    closed              INTEGER NOT NULL,
    note                TEXT,
    transfer_payee_id   TEXT    NOT NULL,
    payment_category_id TEXT
) STRICT;

-- Transfer payees included.
CREATE TABLE payees (
    id                  TEXT    NOT NULL PRIMARY KEY,
    position            INTEGER NOT NULL UNIQUE,
    name                TEXT    NOT NULL,
    transfer_account_id TEXT
) STRICT;

-- The internal Credit Card Payments group comes first.
CREATE TABLE category_groups (
    id       TEXT    NOT NULL PRIMARY KEY,
    position INTEGER NOT NULL UNIQUE,
    name     TEXT    NOT NULL,
    hidden   INTEGER NOT NULL,
    internal INTEGER NOT NULL
) STRICT;

-- Within a group, categories are in the order they joined it (SPEC 7.1).
CREATE TABLE categories (
    id                 TEXT    NOT NULL PRIMARY KEY,
    position           INTEGER NOT NULL UNIQUE,
    group_id           TEXT    NOT NULL,
    name               TEXT    NOT NULL,
    hidden             INTEGER NOT NULL,
    note               TEXT,
    payment_account_id TEXT
) STRICT;

-- `position` is the order transactions were created in, which orders those
-- on the same date (SPEC 8.5).
CREATE TABLE transactions (
    id                      TEXT    NOT NULL PRIMARY KEY,
    position                INTEGER NOT NULL UNIQUE,
    account_id              TEXT    NOT NULL,
    date                    TEXT    NOT NULL,
    amount                  INTEGER NOT NULL,
    payee_id                TEXT,
    category_id             TEXT,
    memo                    TEXT,
    cleared                 TEXT    NOT NULL,
    approved                INTEGER NOT NULL,
    flag_color              TEXT,
    transfer_account_id     TEXT,
    transfer_transaction_id TEXT
) STRICT;

-- A split's lines, in the order they were given (SPEC 10.3).
CREATE TABLE subtransactions (
    transaction_id TEXT    NOT NULL,
    position       INTEGER NOT NULL,
    amount         INTEGER NOT NULL,
    category_id    TEXT    NOT NULL,
    memo           TEXT,
    PRIMARY KEY (transaction_id, position)
) STRICT;

-- A transaction's `import` (SPEC 17.9); a transaction without a row has
-- `"import": null`.
CREATE TABLE transaction_imports (
    transaction_id TEXT    NOT NULL PRIMARY KEY,
    import_id      TEXT    NOT NULL,
    date           TEXT    NOT NULL,
    amount         INTEGER NOT NULL,
    payee_name     TEXT,
    memo           TEXT,
    matched        INTEGER NOT NULL
) STRICT;

-- The import ids each account has had (SPEC 17.9).
CREATE TABLE account_import_ids (
    account_id TEXT NOT NULL,
    import_id  TEXT NOT NULL,
    PRIMARY KEY (account_id, import_id)
) STRICT;

-- What the last import of each statement used (SPEC 17.13), under the
-- statement's type, bank id (NULL when it has none) and account number.
CREATE TABLE import_options (
    type            TEXT    NOT NULL,
    bank_id         TEXT,
    account_number  TEXT    NOT NULL,
    account_id      TEXT    NOT NULL,
    swap_payee_memo INTEGER NOT NULL,
    invert_amounts  INTEGER NOT NULL
) STRICT;

-- A bank id is never empty (SPEC 17.3), so '' can stand for NULL here.
CREATE UNIQUE INDEX import_options_by_statement
    ON import_options (type, IFNULL(bank_id, ''), account_number);

-- Every change to a category's assigned amount for a month (SPEC 18.2), in
-- the order they were made. A month's assigned amount is the sum of its
-- rows. `id` only identifies the row.
CREATE TABLE assignment_history (
    id          TEXT    NOT NULL PRIMARY KEY,
    position    INTEGER NOT NULL UNIQUE,
    category_id TEXT    NOT NULL,
    month       TEXT    NOT NULL,
    -- The date it was made.
    date        TEXT    NOT NULL,
    amount      INTEGER NOT NULL
) STRICT;

-- A category's targets (SPEC 18.4), in order of `start_month`.
CREATE TABLE category_targets (
    category_id TEXT    NOT NULL,
    position    INTEGER NOT NULL,
    type        TEXT    NOT NULL,
    amount      INTEGER NOT NULL,
    -- NULL for the month's last day.
    by_date     INTEGER,
    start_month TEXT    NOT NULL,
    -- The last month it applies to; NULL if it has no end.
    end_month   TEXT,
    PRIMARY KEY (category_id, position)
) STRICT;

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

INSERT INTO plan (id, name, currency_code, created_at)
SELECT id, name, currency_code, created_at FROM plan_v5;

-- An account's transfer payee and payment category are the rows that refer
-- to it (SPEC 5.5, 6.1).
INSERT INTO accounts (id, position, name, type, closed, note,
                      transfer_payee_id, payment_category_id)
SELECT a.id, a.position, a.name, a.type, a.closed, a.note,
       (SELECT p.id FROM payee_v5 AS p WHERE p.transfer_account_id = a.id),
       (SELECT c.id FROM category_v5 AS c WHERE c.payment_account_id = a.id)
FROM account_v5 AS a;

INSERT INTO payees (id, position, name, transfer_account_id)
SELECT id, position, name, transfer_account_id FROM payee_v5;

-- Inflow and Ready to Assign are version 5's own rows (SPEC 7.7), so they're
-- left out.
INSERT INTO category_groups (id, position, name, hidden, internal)
SELECT id, position, name, hidden, internal
FROM category_group_v5
WHERE id <> 'inflow';

INSERT INTO categories (id, position, group_id, name, hidden, note, payment_account_id)
SELECT id, position, group_id, name, hidden, note, payment_account_id
FROM category_v5
WHERE id <> 'ready_to_assign';

-- A transfer's account is its other half's (SPEC 9.1).
INSERT INTO transactions (id, position, account_id, date, amount, payee_id,
                          category_id, memo, cleared, approved, flag_color,
                          transfer_account_id, transfer_transaction_id)
SELECT t.id, t.position, t.account_id, t.date, t.amount, t.payee_id,
       t.category_id, t.memo, t.cleared, t.approved, t.flag_color,
       (SELECT o.account_id FROM transactions_v5 AS o
        WHERE o.id = t.transfer_transaction_id),
       t.transfer_transaction_id
FROM transactions_v5 AS t;

INSERT INTO subtransactions (transaction_id, position, amount, category_id, memo)
SELECT transaction_id, position, amount, category_id, memo
FROM subtransaction_v5;

INSERT INTO transaction_imports
    (transaction_id, import_id, date, amount, payee_name, memo, matched)
SELECT transaction_id, import_id, date, amount, payee_name, memo, matched
FROM import_file_transactions_v5;

-- The import ids an account has had are those of its transactions' imports
-- (SPEC 17.9).
INSERT INTO account_import_ids (account_id, import_id)
SELECT DISTINCT t.account_id, i.import_id
FROM import_file_transactions_v5 AS i
JOIN transactions_v5 AS t ON t.id = i.transaction_id;

INSERT INTO import_options (type, bank_id, account_number, account_id,
                            swap_payee_memo, invert_amounts)
SELECT type, bank_id, account_number, account_id,
       swap_payee_memo, invert_amounts
FROM import_option_v5;

INSERT INTO assignment_history (id, position, category_id, month, date, amount)
SELECT id, position, category_id, month, date, amount FROM assignment_history_v5;

INSERT INTO category_targets
    (category_id, position, type, amount, by_date, start_month, end_month)
SELECT category_id, position, type, amount, by_date, start_month, end_month
FROM category_target_v5;

-- The transaction counts come from the hook, which read each file.
INSERT INTO pending_imports (id, position, file_name, account_id, received,
                             sha256, transaction_count, file)
SELECT p.id, p.position, p.file_name, p.account_id, p.received,
       h.sha256, c.transaction_count, p.file
FROM pending_file_import_v5 AS p
JOIN import_file_hash_v5 AS h ON h.id = p.import_file_hash_id
JOIN temp.pending_transaction_count AS c ON c.id = p.id;

INSERT INTO fingerprints (sha256)
SELECT sha256 FROM import_file_hash_v5;

DROP TABLE temp.pending_transaction_count;
DROP TABLE plan_v5;
DROP TABLE account_v5;
DROP TABLE payee_v5;
DROP TABLE category_group_v5;
DROP TABLE category_v5;
DROP TABLE transactions_v5;
DROP TABLE subtransaction_v5;
DROP TABLE import_file_transactions_v5;
DROP TABLE import_option_v5;
DROP TABLE assignment_history_v5;
DROP TABLE category_target_v5;
DROP TABLE pending_file_import_v5;
DROP TABLE import_file_hash_v5;
