-- Schema version 6: whole-number ids (SPEC 3.5, 15.14).
--
-- Every table but `plan` gets an `id` INTEGER PRIMARY KEY AUTOINCREMENT, and
-- every column that names a row of another table is an INTEGER. AUTOINCREMENT
-- keeps the largest id each table has handed out in `sqlite_sequence`, so an
-- id is never handed out again once its row is deleted (SPEC 3.5). The plan
-- keeps its UUID. The tables with no id in the API keep their keys:
-- `subtransaction`, `category_target`, `import_file_transactions` and
-- `import_option`.
--
-- The fixed rows (SPEC 7.1, 7.7) have constant ids, which the model and
-- `src/ids.rs` name: category group 1 is Inflow, group 2 is Credit Card
-- Payments, and category 1 is Ready to Assign. Ids of other groups start at 3,
-- and of other categories at 2.
--
-- Up numbers the rest of each kind in the order it was made in, which is the
-- `position` order for accounts, payees, transactions, assignments and pending
-- imports. A version 5 file doesn't record when a group or category was made,
-- so those are numbered in the order SPEC 7.1 lists them: groups by
-- `position`, and each group's categories by `position` within it. Groups and
-- categories keep their `position`, which is their list order (SPEC 7.9, 7.10).
--
-- A file migrated down from version 6 (down.sql) has its numbers as decimal
-- digits. Up keeps them, if every id of a kind is written as the API writes
-- one (SPEC 3.5), so going down and back up gives every object its id again
-- (SPEC 15.14).
--
-- A link that names no row of its kind is left as it was, and so is the text
-- of a link that isn't an id, which the INTEGER columns refuse. The check
-- after the migration catches a link to a number that no row has.

-- These two indexes are made again below, on the new tables.
DROP INDEX payee_unique_name;
DROP INDEX import_option_by_statement;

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

-- The tables, as version 6 holds them.

CREATE TABLE account (
    id       INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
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
    id                  INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    name                TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
    -- The account this is the transfer payee of, if it is one.
    transfer_account_id INTEGER UNIQUE REFERENCES account
                                DEFERRABLE INITIALLY DEFERRED
) STRICT;

CREATE UNIQUE INDEX payee_unique_name
    ON payee (name) WHERE transfer_account_id IS NULL;

-- The internal Credit Card Payments group comes first. Inflow, which holds
-- Ready to Assign, is never listed.
CREATE TABLE category_group (
    id       INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    position INTEGER NOT NULL UNIQUE,
    name     TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    hidden   INTEGER NOT NULL CHECK (hidden IN (0, 1)),
    internal INTEGER NOT NULL CHECK (internal IN (0, 1))
) STRICT;

-- Within a group, categories are in the order they joined it (SPEC 7.1).
-- Ready to Assign is a row here too, in Inflow, and is never listed.
CREATE TABLE category (
    id                 INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    position           INTEGER NOT NULL UNIQUE,
    group_id           INTEGER NOT NULL REFERENCES category_group
                               DEFERRABLE INITIALLY DEFERRED,
    name               TEXT    NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    hidden             INTEGER NOT NULL CHECK (hidden IN (0, 1)),
    note               TEXT    CHECK (note IS NULL OR length(note) <= 500),
    -- The credit account whose payment category this is (SPEC 5.5).
    payment_account_id INTEGER UNIQUE REFERENCES account
                               DEFERRABLE INITIALLY DEFERRED
) STRICT;

-- The order transactions were made in is their id order, which orders those
-- on the same date (SPEC 8.5).
CREATE TABLE transactions (
    id                      INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    account_id              INTEGER NOT NULL REFERENCES account
                                    DEFERRABLE INITIALLY DEFERRED,
    date                    TEXT    NOT NULL
                                    CHECK (date IS date(date)
                                           AND date BETWEEN '1900-01-01' AND '2999-12-31'),
    amount                  INTEGER NOT NULL,
    payee_id                INTEGER REFERENCES payee
                                    DEFERRABLE INITIALLY DEFERRED,
    -- A category's id, which is Ready to Assign's for income (SPEC 7.7). NULL
    -- on a split and on a transfer half without a category.
    category_id             INTEGER REFERENCES category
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
    transfer_transaction_id INTEGER UNIQUE REFERENCES transactions
                                    DEFERRABLE INITIALLY DEFERRED
) STRICT;

-- A split's lines, in the order they were given (SPEC 10.3).
CREATE TABLE subtransaction (
    transaction_id INTEGER NOT NULL REFERENCES transactions
                           DEFERRABLE INITIALLY DEFERRED,
    position       INTEGER NOT NULL,
    amount         INTEGER NOT NULL,
    category_id    INTEGER NOT NULL REFERENCES category
                           DEFERRABLE INITIALLY DEFERRED,
    memo           TEXT    CHECK (memo IS NULL OR length(memo) <= 500),
    PRIMARY KEY (transaction_id, position)
) STRICT;

-- The bank transaction a transaction was imported from or matched to
-- (SPEC 17.9). The import ids an account has had are those of its
-- transactions' rows here.
CREATE TABLE import_file_transactions (
    transaction_id INTEGER NOT NULL PRIMARY KEY REFERENCES transactions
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
    account_id      INTEGER NOT NULL REFERENCES account
                            DEFERRABLE INITIALLY DEFERRED,
    swap_payee_memo INTEGER NOT NULL CHECK (swap_payee_memo IN (0, 1)),
    invert_amounts  INTEGER NOT NULL CHECK (invert_amounts IN (0, 1))
) STRICT;

-- A bank id is never empty (SPEC 17.3), so '' can stand for NULL here.
CREATE UNIQUE INDEX import_option_by_statement
    ON import_option (type, IFNULL(bank_id, ''), account_number);

-- Every change to a category's assigned amount for a month (SPEC 18.2), in
-- the order they were made. A month's assigned amount is the sum of its
-- rows.
CREATE TABLE assignment_history (
    id          INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    category_id INTEGER NOT NULL REFERENCES category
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
    category_id INTEGER NOT NULL REFERENCES category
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
-- isn't stored. Its id order is the order it was added in.
CREATE TABLE pending_file_import (
    id                  INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT,
    file_name           TEXT    NOT NULL CHECK (length(file_name) BETWEEN 1 AND 255),
    account_id          INTEGER REFERENCES account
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
    id     INTEGER PRIMARY KEY AUTOINCREMENT,
    sha256 TEXT    NOT NULL UNIQUE
                   CHECK (length(sha256) = 64 AND sha256 NOT GLOB '*[^0-9a-f]*')
) STRICT;

-- The new id of each row, by its version 5 id. A kind keeps the numbers its
-- ids already are when all of them are canonical digits, `1` and up (no sign,
-- no leading zero), and otherwise is numbered in position order from its
-- first number.

CREATE TEMP TABLE map_account (old TEXT NOT NULL PRIMARY KEY, new INTEGER NOT NULL UNIQUE);
INSERT INTO map_account (old, new)
SELECT id,
       CASE WHEN NOT EXISTS (SELECT 1 FROM account_v5
                             WHERE NOT (CAST(CAST(id AS INTEGER) AS TEXT) = id
                                        AND CAST(id AS INTEGER) >= 1))
            THEN CAST(id AS INTEGER)
            ELSE ROW_NUMBER() OVER (ORDER BY position) END
FROM account_v5;

CREATE TEMP TABLE map_payee (old TEXT NOT NULL PRIMARY KEY, new INTEGER NOT NULL UNIQUE);
INSERT INTO map_payee (old, new)
SELECT id,
       CASE WHEN NOT EXISTS (SELECT 1 FROM payee_v5
                             WHERE NOT (CAST(CAST(id AS INTEGER) AS TEXT) = id
                                        AND CAST(id AS INTEGER) >= 1))
            THEN CAST(id AS INTEGER)
            ELSE ROW_NUMBER() OVER (ORDER BY position) END
FROM payee_v5;

-- Inflow is 1 and Credit Card Payments is 2, whatever their version 5 ids are.
-- Credit Card Payments is the internal group that isn't Inflow.
CREATE TEMP TABLE map_group (old TEXT NOT NULL PRIMARY KEY, new INTEGER NOT NULL UNIQUE);
INSERT INTO map_group (old, new)
SELECT id, 1 FROM category_group_v5 WHERE id = 'inflow'
UNION ALL
SELECT id, 2 FROM category_group_v5 WHERE id <> 'inflow' AND internal = 1
UNION ALL
SELECT id,
       CASE WHEN NOT EXISTS (SELECT 1 FROM category_group_v5
                             WHERE internal = 0
                               AND NOT (CAST(CAST(id AS INTEGER) AS TEXT) = id
                                        AND CAST(id AS INTEGER) >= 3))
            THEN CAST(id AS INTEGER)
            ELSE ROW_NUMBER() OVER (ORDER BY position) + 2 END
FROM category_group_v5
WHERE internal = 0;

-- Ready to Assign is 1, and the other categories start at 2.
-- Categories are numbered in 7.1's order: the internal groups first, then the
-- other groups by position, and each group's categories by position within
-- it. Ready to Assign is set aside, as 1.
CREATE TEMP TABLE map_category (old TEXT NOT NULL PRIMARY KEY, new INTEGER NOT NULL UNIQUE);
INSERT INTO map_category (old, new)
SELECT id, 1 FROM category_v5 WHERE id = 'ready_to_assign'
UNION ALL
SELECT c.id,
       CASE WHEN NOT EXISTS (SELECT 1 FROM category_v5
                             WHERE id <> 'ready_to_assign'
                               AND NOT (CAST(CAST(id AS INTEGER) AS TEXT) = id
                                        AND CAST(id AS INTEGER) >= 2))
            THEN CAST(c.id AS INTEGER)
            ELSE ROW_NUMBER() OVER (ORDER BY g.internal DESC, g.position, c.position) + 1 END
FROM category_v5 AS c
JOIN category_group_v5 AS g ON g.id = c.group_id
WHERE c.id <> 'ready_to_assign';

CREATE TEMP TABLE map_transaction (old TEXT NOT NULL PRIMARY KEY, new INTEGER NOT NULL UNIQUE);
INSERT INTO map_transaction (old, new)
SELECT id,
       CASE WHEN NOT EXISTS (SELECT 1 FROM transactions_v5
                             WHERE NOT (CAST(CAST(id AS INTEGER) AS TEXT) = id
                                        AND CAST(id AS INTEGER) >= 1))
            THEN CAST(id AS INTEGER)
            ELSE ROW_NUMBER() OVER (ORDER BY position) END
FROM transactions_v5;

-- Assignments keep their numbers as the others do, so a file that lost a
-- category, and the assignments it had, keeps the rest of its numbers.
CREATE TEMP TABLE map_assignment (old TEXT NOT NULL PRIMARY KEY, new INTEGER NOT NULL UNIQUE);
INSERT INTO map_assignment (old, new)
SELECT id,
       CASE WHEN NOT EXISTS (SELECT 1 FROM assignment_history_v5
                             WHERE NOT (CAST(CAST(id AS INTEGER) AS TEXT) = id
                                        AND CAST(id AS INTEGER) >= 1))
            THEN CAST(id AS INTEGER)
            ELSE ROW_NUMBER() OVER (ORDER BY position) END
FROM assignment_history_v5;

CREATE TEMP TABLE map_pending (old TEXT NOT NULL PRIMARY KEY, new INTEGER NOT NULL UNIQUE);
INSERT INTO map_pending (old, new)
SELECT id,
       CASE WHEN NOT EXISTS (SELECT 1 FROM pending_file_import_v5
                             WHERE NOT (CAST(CAST(id AS INTEGER) AS TEXT) = id
                                        AND CAST(id AS INTEGER) >= 1))
            THEN CAST(id AS INTEGER)
            ELSE ROW_NUMBER() OVER (ORDER BY position) END
FROM pending_file_import_v5;

-- The plan itself is unchanged, and is kept as it is.

INSERT INTO account (id, name, type, closed, note)
SELECT m.new, a.name, a.type, a.closed, a.note
FROM account_v5 AS a
JOIN map_account AS m ON m.old = a.id;

INSERT INTO payee (id, name, transfer_account_id)
SELECT m.new, p.name, COALESCE(ma.new, p.transfer_account_id)
FROM payee_v5 AS p
JOIN map_payee AS m ON m.old = p.id
LEFT JOIN map_account AS ma ON ma.old = p.transfer_account_id;

-- A file with no plan in it yet has no Credit Card Payments row, which version
-- 5 makes with the plan, so it's made here.
INSERT INTO category_group (id, position, name, hidden, internal)
SELECT m.new, g.position, g.name, g.hidden, g.internal
FROM category_group_v5 AS g
JOIN map_group AS m ON m.old = g.id;

INSERT INTO category_group (id, position, name, hidden, internal)
SELECT 2, 1, 'Credit Card Payments', 0, 1
WHERE NOT EXISTS (SELECT 1 FROM map_group WHERE new = 2);

INSERT INTO category (id, position, group_id, name, hidden, note, payment_account_id)
SELECT m.new, c.position, COALESCE(mg.new, c.group_id), c.name, c.hidden, c.note,
       COALESCE(ma.new, c.payment_account_id)
FROM category_v5 AS c
JOIN map_category AS m ON m.old = c.id
LEFT JOIN map_group AS mg ON mg.old = c.group_id
LEFT JOIN map_account AS ma ON ma.old = c.payment_account_id;

INSERT INTO transactions (id, account_id, date, amount, payee_id, category_id, memo,
                          cleared, approved, flag_color, transfer_transaction_id)
SELECT m.new, COALESCE(ma.new, t.account_id), t.date, t.amount,
       COALESCE(mp.new, t.payee_id), COALESCE(mc.new, t.category_id), t.memo,
       t.cleared, t.approved, t.flag_color, COALESCE(mo.new, t.transfer_transaction_id)
FROM transactions_v5 AS t
JOIN map_transaction AS m ON m.old = t.id
LEFT JOIN map_account AS ma ON ma.old = t.account_id
LEFT JOIN map_payee AS mp ON mp.old = t.payee_id
LEFT JOIN map_category AS mc ON mc.old = t.category_id
LEFT JOIN map_transaction AS mo ON mo.old = t.transfer_transaction_id;

INSERT INTO subtransaction (transaction_id, position, amount, category_id, memo)
SELECT COALESCE(mt.new, s.transaction_id), s.position, s.amount,
       COALESCE(mc.new, s.category_id), s.memo
FROM subtransaction_v5 AS s
LEFT JOIN map_transaction AS mt ON mt.old = s.transaction_id
LEFT JOIN map_category AS mc ON mc.old = s.category_id;

INSERT INTO import_file_transactions
    (transaction_id, import_id, date, amount, payee_name, memo, matched)
SELECT COALESCE(mt.new, i.transaction_id), i.import_id, i.date, i.amount,
       i.payee_name, i.memo, i.matched
FROM import_file_transactions_v5 AS i
LEFT JOIN map_transaction AS mt ON mt.old = i.transaction_id;

INSERT INTO import_option (type, bank_id, account_number, account_id,
                           swap_payee_memo, invert_amounts)
SELECT o.type, o.bank_id, o.account_number, COALESCE(ma.new, o.account_id),
       o.swap_payee_memo, o.invert_amounts
FROM import_option_v5 AS o
LEFT JOIN map_account AS ma ON ma.old = o.account_id;

INSERT INTO assignment_history (id, category_id, month, date, amount)
SELECT m.new, COALESCE(mc.new, h.category_id), h.month, h.date, h.amount
FROM assignment_history_v5 AS h
JOIN map_assignment AS m ON m.old = h.id
LEFT JOIN map_category AS mc ON mc.old = h.category_id;

INSERT INTO category_target
    (category_id, position, type, amount, by_date, start_month, end_month)
SELECT COALESCE(mc.new, t.category_id), t.position, t.type, t.amount, t.by_date,
       t.start_month, t.end_month
FROM category_target_v5 AS t
LEFT JOIN map_category AS mc ON mc.old = t.category_id;

INSERT INTO pending_file_import (id, file_name, account_id, received, import_file_hash_id, file)
SELECT m.new, p.file_name, COALESCE(ma.new, p.account_id), p.received,
       p.import_file_hash_id, p.file
FROM pending_file_import_v5 AS p
JOIN map_pending AS m ON m.old = p.id
LEFT JOIN map_account AS ma ON ma.old = p.account_id;

-- The fingerprints keep their ids, which were never shown.
INSERT INTO import_file_hash (id, sha256)
SELECT id, sha256 FROM import_file_hash_v5;

-- Children first, so no drop meets a row that still refers to its table.
DROP TABLE temp.map_account;
DROP TABLE temp.map_payee;
DROP TABLE temp.map_group;
DROP TABLE temp.map_category;
DROP TABLE temp.map_transaction;
DROP TABLE temp.map_assignment;
DROP TABLE temp.map_pending;
DROP TABLE subtransaction_v5;
DROP TABLE import_file_transactions_v5;
DROP TABLE import_option_v5;
DROP TABLE assignment_history_v5;
DROP TABLE category_target_v5;
DROP TABLE pending_file_import_v5;
DROP TABLE transactions_v5;
DROP TABLE category_v5;
DROP TABLE category_group_v5;
DROP TABLE payee_v5;
DROP TABLE account_v5;
DROP TABLE import_file_hash_v5;
