-- Back to version 5 (SPEC 15.9, 15.14): the same data, with each id written as
-- the decimal digits version 5 keeps its ids as. Version 5's text ids of the
-- fixed rows are given back: Inflow is `inflow` and Ready to Assign is
-- `ready_to_assign` (SPEC 7.7), and Credit Card Payments, which version 5 gave
-- an id of its own, is `2`.
--
-- Version 5 has no id counter, so the next id after a file has been migrated
-- down is the largest one left, plus one. Its `position` of the tables that
-- list by id is rebuilt from the id order, which is the order those lists are
-- in, so going back up keeps every list order.
--
-- Version 6's tables are renamed first, then version 5's are built and filled
-- from them, then version 6's are dropped.

DROP INDEX payee_unique_name;
DROP INDEX import_option_by_statement;

ALTER TABLE account RENAME TO account_v6;
ALTER TABLE payee RENAME TO payee_v6;
ALTER TABLE category_group RENAME TO category_group_v6;
ALTER TABLE category RENAME TO category_v6;
ALTER TABLE transactions RENAME TO transactions_v6;
ALTER TABLE subtransaction RENAME TO subtransaction_v6;
ALTER TABLE import_file_transactions RENAME TO import_file_transactions_v6;
ALTER TABLE import_option RENAME TO import_option_v6;
ALTER TABLE assignment_history RENAME TO assignment_history_v6;
ALTER TABLE category_target RENAME TO category_target_v6;
ALTER TABLE pending_file_import RENAME TO pending_file_import_v6;
ALTER TABLE import_file_hash RENAME TO import_file_hash_v6;

-- Version 5's tables, as migration 5 makes them.

CREATE TABLE account (
    id       TEXT    NOT NULL PRIMARY KEY,
    position INTEGER NOT NULL UNIQUE,
    name     TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    type     TEXT    NOT NULL CHECK (type IN (
                 'checking', 'savings', 'cash', 'creditCard', 'lineOfCredit',
                 'otherAsset', 'otherLiability')),
    closed   INTEGER NOT NULL CHECK (closed IN (0, 1)),
    note     TEXT    CHECK (note IS NULL OR length(note) <= 500)
) STRICT;

-- Transfer payees included. Only payees that aren't transfer payees have
-- unique names (SPEC 6.2), enforced by the index after the table.
CREATE TABLE payee (
    id                  TEXT    NOT NULL PRIMARY KEY,
    position            INTEGER NOT NULL UNIQUE,
    name                TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
    -- The account this is the transfer payee of, if it is one.
    transfer_account_id TEXT    UNIQUE REFERENCES account
                                DEFERRABLE INITIALLY DEFERRED
) STRICT;

CREATE UNIQUE INDEX payee_unique_name
    ON payee (name) WHERE transfer_account_id IS NULL;

-- The internal Credit Card Payments group comes first. Inflow, which holds
-- Ready to Assign, is added below and never listed.
CREATE TABLE category_group (
    id       TEXT    NOT NULL PRIMARY KEY,
    position INTEGER NOT NULL UNIQUE,
    name     TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    hidden   INTEGER NOT NULL CHECK (hidden IN (0, 1)),
    internal INTEGER NOT NULL CHECK (internal IN (0, 1))
) STRICT;

-- Within a group, categories are in the order they joined it (SPEC 7.1).
-- Ready to Assign is a row here too, in Inflow, and is never listed.
CREATE TABLE category (
    id                 TEXT    NOT NULL PRIMARY KEY,
    position           INTEGER NOT NULL UNIQUE,
    group_id           TEXT    NOT NULL REFERENCES category_group
                               DEFERRABLE INITIALLY DEFERRED,
    name               TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    hidden             INTEGER NOT NULL CHECK (hidden IN (0, 1)),
    note               TEXT    CHECK (note IS NULL OR length(note) <= 500),
    -- The credit account whose payment category this is (SPEC 5.5).
    payment_account_id TEXT    UNIQUE REFERENCES account
                               DEFERRABLE INITIALLY DEFERRED
) STRICT;

-- `position` is the order transactions were created in, which orders those
-- on the same date (SPEC 8.5).
CREATE TABLE transactions (
    id                      TEXT    NOT NULL PRIMARY KEY,
    position                INTEGER NOT NULL UNIQUE,
    account_id              TEXT    NOT NULL REFERENCES account
                                    DEFERRABLE INITIALLY DEFERRED,
    date                    TEXT    NOT NULL
                                    CHECK (date IS date(date)
                                           AND date BETWEEN '1900-01-01' AND '2999-12-31'),
    amount                  INTEGER NOT NULL,
    payee_id                TEXT    REFERENCES payee
                                    DEFERRABLE INITIALLY DEFERRED,
    -- A category's id or `ready_to_assign`; NULL on a split and on a
    -- transfer half without a category.
    category_id             TEXT    REFERENCES category
                                    DEFERRABLE INITIALLY DEFERRED,
    memo                    TEXT    CHECK (memo IS NULL OR length(memo) <= 500),
    cleared                 TEXT    NOT NULL
                                    CHECK (cleared IN ('uncleared', 'cleared', 'reconciled')),
    approved                INTEGER NOT NULL CHECK (approved IN (0, 1)),
    flag_color              TEXT    CHECK (flag_color IN (
                                        'red', 'orange', 'yellow',
                                        'green', 'blue', 'purple')),
    -- The other half of a transfer (SPEC 9.1). Its account is that half's
    -- account, which isn't stored here.
    transfer_transaction_id TEXT    UNIQUE REFERENCES transactions
                                    DEFERRABLE INITIALLY DEFERRED
) STRICT;

-- A split's lines, in the order they were given (SPEC 10.3).
CREATE TABLE subtransaction (
    transaction_id TEXT    NOT NULL REFERENCES transactions
                           DEFERRABLE INITIALLY DEFERRED,
    position       INTEGER NOT NULL,
    amount         INTEGER NOT NULL,
    category_id    TEXT    NOT NULL REFERENCES category
                           DEFERRABLE INITIALLY DEFERRED,
    memo           TEXT    CHECK (memo IS NULL OR length(memo) <= 500),
    PRIMARY KEY (transaction_id, position)
) STRICT;

-- The bank transaction a transaction was imported from or matched to
-- (SPEC 17.9). The import ids an account has had are those of its
-- transactions' rows here.
CREATE TABLE import_file_transactions (
    transaction_id TEXT    NOT NULL PRIMARY KEY REFERENCES transactions
                           DEFERRABLE INITIALLY DEFERRED,
    import_id      TEXT    NOT NULL,
    date           TEXT    NOT NULL
                           CHECK (date IS date(date)
                                  AND date BETWEEN '1900-01-01' AND '2999-12-31'),
    amount         INTEGER NOT NULL,
    payee_name     TEXT    CHECK (payee_name IS NULL
                                  OR length(payee_name) BETWEEN 1 AND 200),
    memo           TEXT    CHECK (memo IS NULL OR length(memo) <= 500),
    matched        INTEGER NOT NULL CHECK (matched IN (0, 1))
) STRICT;

-- What the last import of each statement used (SPEC 17.13), under the
-- statement's type, bank id (NULL when it has none) and account number.
CREATE TABLE import_option (
    type            TEXT    NOT NULL CHECK (type IN ('bank', 'credit_card')),
    bank_id         TEXT,
    account_number  TEXT    NOT NULL,
    account_id      TEXT    NOT NULL REFERENCES account
                            DEFERRABLE INITIALLY DEFERRED,
    swap_payee_memo INTEGER NOT NULL CHECK (swap_payee_memo IN (0, 1)),
    invert_amounts  INTEGER NOT NULL CHECK (invert_amounts IN (0, 1))
) STRICT;

-- A bank id is never empty (SPEC 17.3), so '' can stand for NULL here.
CREATE UNIQUE INDEX import_option_by_statement
    ON import_option (type, IFNULL(bank_id, ''), account_number);

-- Every change to a category's assigned amount for a month (SPEC 18.2), in
-- the order they were made. A month's assigned amount is the sum of its
-- rows. `id` only identifies the row.
CREATE TABLE assignment_history (
    id          TEXT    NOT NULL PRIMARY KEY,
    position    INTEGER NOT NULL UNIQUE,
    category_id TEXT    NOT NULL REFERENCES category
                        DEFERRABLE INITIALLY DEFERRED,
    month       TEXT    NOT NULL
                        CHECK ((month || '-01') IS date(month || '-01')
                               AND month BETWEEN '1900-01' AND '2999-12'),
    -- The date it was made.
    date        TEXT    NOT NULL
                        CHECK (date IS date(date)
                               AND date BETWEEN '1900-01-01' AND '2999-12-31'),
    amount      INTEGER NOT NULL
) STRICT;

-- A category's targets (SPEC 18.4), in order of `start_month`.
CREATE TABLE category_target (
    category_id TEXT    NOT NULL REFERENCES category
                        DEFERRABLE INITIALLY DEFERRED,
    position    INTEGER NOT NULL,
    type        TEXT    NOT NULL CHECK (type IN ('set_aside', 'refill')),
    amount      INTEGER NOT NULL,
    -- NULL for the month's last day.
    by_date     INTEGER,
    start_month TEXT    NOT NULL
                        CHECK ((start_month || '-01') IS date(start_month || '-01')
                               AND start_month BETWEEN '1900-01' AND '2999-12'),
    -- The last month it applies to; NULL if it has no end.
    end_month   TEXT    CHECK (end_month IS NULL OR (
                    (end_month || '-01') IS date(end_month || '-01')
                    AND end_month BETWEEN '1900-01' AND '2999-12')),
    PRIMARY KEY (category_id, position)
) STRICT;

-- A file handed over to be imported later (SPEC 19.1). `account_id` is NULL
-- when the file was added without an account, or its account was deleted
-- (SPEC 19.5). Its transaction count is the file's own (SPEC 19.1), so it
-- isn't stored.
CREATE TABLE pending_file_import (
    id                  TEXT    NOT NULL PRIMARY KEY,
    position            INTEGER NOT NULL UNIQUE,
    file_name           TEXT    NOT NULL CHECK (length(file_name) BETWEEN 1 AND 255),
    account_id          TEXT    REFERENCES account
                                DEFERRABLE INITIALLY DEFERRED,
    received            TEXT    NOT NULL
                                CHECK (received IS date(received)
                                       AND received BETWEEN '1900-01-01' AND '2999-12-31'),
    import_file_hash_id INTEGER NOT NULL REFERENCES import_file_hash
                                DEFERRABLE INITIALLY DEFERRED,
    file                BLOB    NOT NULL
) STRICT;

-- The SHA-256 of every file the plan has had (SPEC 19.4), each once. A
-- pending import refers to its file's by `id`.
CREATE TABLE import_file_hash (
    id     INTEGER PRIMARY KEY,
    sha256 TEXT    NOT NULL UNIQUE
                   CHECK (length(sha256) = 64 AND sha256 NOT GLOB '*[^0-9a-f]*')
) STRICT;

-- Copying the rows. The fixed rows get their version 5 ids back, and the
-- position of each table listed by id is its rank by id.

INSERT INTO account (id, position, name, type, closed, note)
SELECT CAST(id AS TEXT), ROW_NUMBER() OVER (ORDER BY id), name, type, closed, note
FROM account_v6;

INSERT INTO payee (id, position, name, transfer_account_id)
SELECT CAST(id AS TEXT), ROW_NUMBER() OVER (ORDER BY id), name,
       CAST(transfer_account_id AS TEXT)
FROM payee_v6;

INSERT INTO category_group (id, position, name, hidden, internal)
SELECT CASE WHEN id = 1 THEN 'inflow' ELSE CAST(id AS TEXT) END,
       position, name, hidden, internal
FROM category_group_v6;

INSERT INTO category (id, position, group_id, name, hidden, note, payment_account_id)
SELECT CASE WHEN id = 1 THEN 'ready_to_assign' ELSE CAST(id AS TEXT) END,
       position,
       CASE WHEN group_id = 1 THEN 'inflow' ELSE CAST(group_id AS TEXT) END,
       name, hidden, note, CAST(payment_account_id AS TEXT)
FROM category_v6;

INSERT INTO transactions (id, position, account_id, date, amount, payee_id,
                          category_id, memo, cleared, approved, flag_color,
                          transfer_transaction_id)
SELECT CAST(id AS TEXT), ROW_NUMBER() OVER (ORDER BY id), CAST(account_id AS TEXT),
       date, amount, CAST(payee_id AS TEXT),
       CASE WHEN category_id = 1 THEN 'ready_to_assign' ELSE CAST(category_id AS TEXT) END,
       memo, cleared, approved, flag_color, CAST(transfer_transaction_id AS TEXT)
FROM transactions_v6;

INSERT INTO subtransaction (transaction_id, position, amount, category_id, memo)
SELECT CAST(transaction_id AS TEXT), position, amount,
       CASE WHEN category_id = 1 THEN 'ready_to_assign' ELSE CAST(category_id AS TEXT) END,
       memo
FROM subtransaction_v6;

INSERT INTO import_file_transactions
    (transaction_id, import_id, date, amount, payee_name, memo, matched)
SELECT CAST(transaction_id AS TEXT), import_id, date, amount, payee_name, memo, matched
FROM import_file_transactions_v6;

INSERT INTO import_option (type, bank_id, account_number, account_id,
                           swap_payee_memo, invert_amounts)
SELECT type, bank_id, account_number, CAST(account_id AS TEXT),
       swap_payee_memo, invert_amounts
FROM import_option_v6;

INSERT INTO assignment_history (id, position, category_id, month, date, amount)
SELECT CAST(id AS TEXT), ROW_NUMBER() OVER (ORDER BY id),
       CASE WHEN category_id = 1 THEN 'ready_to_assign' ELSE CAST(category_id AS TEXT) END,
       month, date, amount
FROM assignment_history_v6;

INSERT INTO category_target
    (category_id, position, type, amount, by_date, start_month, end_month)
SELECT CASE WHEN category_id = 1 THEN 'ready_to_assign' ELSE CAST(category_id AS TEXT) END,
       position, type, amount, by_date, start_month, end_month
FROM category_target_v6;

INSERT INTO pending_file_import (id, position, file_name, account_id, received,
                                 import_file_hash_id, file)
SELECT CAST(id AS TEXT), ROW_NUMBER() OVER (ORDER BY id), file_name,
       CAST(account_id AS TEXT), received, import_file_hash_id, file
FROM pending_file_import_v6;

INSERT INTO import_file_hash (id, sha256)
SELECT id, sha256 FROM import_file_hash_v6;

-- Children first, so no drop meets a row that still refers to its table.
DROP TABLE subtransaction_v6;
DROP TABLE import_file_transactions_v6;
DROP TABLE import_option_v6;
DROP TABLE assignment_history_v6;
DROP TABLE category_target_v6;
DROP TABLE pending_file_import_v6;
DROP TABLE transactions_v6;
DROP TABLE category_v6;
DROP TABLE category_group_v6;
DROP TABLE payee_v6;
DROP TABLE account_v6;
DROP TABLE import_file_hash_v6;
