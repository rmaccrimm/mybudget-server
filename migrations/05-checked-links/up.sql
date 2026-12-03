-- Schema version 5: the same data as version 4, laid out so that SQLite checks
-- the links between rows (SPEC 15.13).
--
-- Every link is a foreign key, deferred to the end of the transaction that
-- makes it, with no `ON DELETE` or `ON UPDATE` action: the server deletes
-- dependent rows itself. Each fact is stored once. Where a table already holds
-- another, the file doesn't store it again: an account's transfer payee and
-- payment category, a transfer's other account, the import ids an account has
-- had, a pending import's transaction count and its fingerprint's text.
--
-- The CHECK constraints hold the values the server writes, so a hand edit with
-- a typo is refused. Dates are checked as `YYYY-MM-DD` dates in SPEC 3.8's
-- range, months as `YYYY-MM` months in that range.
--
-- Migration 4's tables are renamed first, then copied into these, then dropped.
-- Ready to Assign's two rows (SPEC 7.7) are added last. Their ids are the
-- constants INFLOW_GROUP and READY_TO_ASSIGN in src/model.rs.

ALTER TABLE plan RENAME TO plan_v4;
ALTER TABLE accounts RENAME TO accounts_v4;
ALTER TABLE payees RENAME TO payees_v4;
ALTER TABLE category_groups RENAME TO category_groups_v4;
ALTER TABLE categories RENAME TO categories_v4;
ALTER TABLE transactions RENAME TO transactions_v4;
ALTER TABLE subtransactions RENAME TO subtransactions_v4;
ALTER TABLE transaction_imports RENAME TO transaction_imports_v4;
ALTER TABLE account_import_ids RENAME TO account_import_ids_v4;
ALTER TABLE import_options RENAME TO import_options_v4;
ALTER TABLE assignment_history RENAME TO assignment_history_v4;
ALTER TABLE category_targets RENAME TO category_targets_v4;
ALTER TABLE pending_imports RENAME TO pending_imports_v4;
ALTER TABLE fingerprints RENAME TO fingerprints_v4;

-- The plan itself, in one row.
CREATE TABLE plan (
    id            TEXT    NOT NULL PRIMARY KEY,
    name          TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    currency_code TEXT    NOT NULL CHECK (currency_code GLOB '[A-Z][A-Z][A-Z]'),
    -- Microseconds since the Unix epoch. Plans are listed oldest first
    -- (SPEC 4.2).
    created_at    INTEGER NOT NULL
) STRICT;

-- An account. Its transfer payee is the payee whose `transfer_account_id` is
-- the account, and its payment category the category whose
-- `payment_account_id` is.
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

-- Copying what version 4 holds. `position` values are kept, so the lists keep
-- their order.
INSERT INTO plan (id, name, currency_code, created_at)
SELECT id, name, currency_code, created_at FROM plan_v4;

INSERT INTO account (id, position, name, type, closed, note)
SELECT id, position, name, type, closed, note FROM accounts_v4;

INSERT INTO payee (id, position, name, transfer_account_id)
SELECT id, position, name, transfer_account_id FROM payees_v4;

INSERT INTO category_group (id, position, name, hidden, internal)
SELECT id, position, name, hidden, internal FROM category_groups_v4;

INSERT INTO category (id, position, group_id, name, hidden, note, payment_account_id)
SELECT id, position, group_id, name, hidden, note, payment_account_id FROM categories_v4;

INSERT INTO transactions (id, position, account_id, date, amount, payee_id,
                          category_id, memo, cleared, approved, flag_color,
                          transfer_transaction_id)
SELECT id, position, account_id, date, amount, payee_id,
       category_id, memo, cleared, approved, flag_color,
       transfer_transaction_id
FROM transactions_v4;

INSERT INTO subtransaction (transaction_id, position, amount, category_id, memo)
SELECT transaction_id, position, amount, category_id, memo FROM subtransactions_v4;

INSERT INTO import_file_transactions
    (transaction_id, import_id, date, amount, payee_name, memo, matched)
SELECT transaction_id, import_id, date, amount, payee_name, memo, matched
FROM transaction_imports_v4;

INSERT INTO import_option (type, bank_id, account_number, account_id,
                           swap_payee_memo, invert_amounts)
SELECT type, bank_id, account_number, account_id,
       swap_payee_memo, invert_amounts
FROM import_options_v4;

INSERT INTO assignment_history (id, position, category_id, month, date, amount)
SELECT id, position, category_id, month, date, amount FROM assignment_history_v4;

INSERT INTO category_target
    (category_id, position, type, amount, by_date, start_month, end_month)
SELECT category_id, position, type, amount, by_date, start_month, end_month
FROM category_targets_v4;

-- Every fingerprint, and every pending import's, once each.
INSERT INTO import_file_hash (sha256)
SELECT sha256 FROM fingerprints_v4
UNION
SELECT sha256 FROM pending_imports_v4
ORDER BY sha256;

INSERT INTO pending_file_import
    (id, position, file_name, account_id, received, import_file_hash_id, file)
SELECT p.id, p.position, p.file_name, p.account_id, p.received, h.id, p.file
FROM pending_imports_v4 AS p
JOIN import_file_hash AS h ON h.sha256 = p.sha256;

DROP TABLE plan_v4;
DROP TABLE accounts_v4;
DROP TABLE payees_v4;
DROP TABLE category_groups_v4;
DROP TABLE categories_v4;
DROP TABLE transactions_v4;
DROP TABLE subtransactions_v4;
DROP TABLE transaction_imports_v4;
DROP TABLE account_import_ids_v4;
DROP TABLE import_options_v4;
DROP TABLE assignment_history_v4;
DROP TABLE category_targets_v4;
DROP TABLE pending_imports_v4;
DROP TABLE fingerprints_v4;

-- Inflow: Ready to Assign's rows (SPEC 7.7). No group lists Inflow, and the
-- category is never listed, returned or changed. Each position is 0, below
-- every position the plan's own rows have, since those start at 1.
INSERT INTO category_group (id, position, name, hidden, internal)
VALUES ('inflow', 0, 'Inflow', 1, 1);

INSERT INTO category (id, position, group_id, name, hidden, note, payment_account_id)
VALUES ('ready_to_assign', 0, 'inflow', 'Inflow: Ready to Assign', 1, NULL, NULL);
