//! Plans as rows of a plan file's tables (schema version 6, in
//! `migrations/01-plans` to `migrations/06-integer-ids`).
//!
//! Each kind of object is a [`Record`]: a row of its own table, with an integer
//! `id` (SPEC 3.5). Groups and categories also keep a `position` giving their
//! list order, which clients move (SPEC 7.9, 7.10); the other kinds are listed
//! by `id`, which is the order they were made in. A field another table already
//! holds, such as an account's transfer payee, is read from that table and not
//! stored again (SPEC 15.13). Saving a change writes only the rows that differ
//! from what the file holds.
//!
//! The fixed rows of migration 6 (SPEC 7.7, 15.14) are never inserted or
//! deleted by a save: they're there from the file's creation. Inflow and Ready
//! to Assign aren't shown in the model; Credit Card Payments is.

use rusqlite::types::{FromSql, FromSqlResult, ToSql, ToSqlOutput, Type, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use std::collections::{BTreeSet, HashMap};

use serde::Deserialize;
use serde::de::IntoDeserializer;

use super::Failure;
use crate::calendar::Month;
use crate::ids::{
    AccountId, AssignmentId, CREDIT_CARD_PAYMENTS_GROUP, CategoryId, GroupId, INFLOW_GROUP, Id,
    PayeeId, PendingImportId, READY_TO_ASSIGN, TransactionId,
};
use crate::import::{ImportOptions, StatementKey};
use crate::model::{
    Account, AccountType, Assignment, BankData, Category, Cleared, FlagColor, Goal, Group, Import,
    Keyed, NextNumbers, Payee, PendingImport, Plan, PlanInfo, Subtransaction, Table, Target,
    TargetType, Transaction,
};
use crate::ofx::{self, StatementType};

/// Stores serde enums by their wire names, such as `creditCard`, so a plan
/// file reads like the API.
macro_rules! wire_name_columns {
    ($($t:ty),*) => {$(
        impl ToSql for $t {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                match serde_json::to_value(self) {
                    Ok(serde_json::Value::String(name)) => Ok(name.into()),
                    _ => unreachable!("a unit variant serializes to its name"),
                }
            }
        }

        impl FromSql for $t {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                Self::deserialize(value.as_str()?.into_deserializer())
                    .map_err(|e: serde::de::value::Error| {
                        rusqlite::types::FromSqlError::Other(e.into())
                    })
            }
        }
    )*};
}

wire_name_columns!(AccountType, Cleared, FlagColor, StatementType, TargetType);

/// Stores ids as the whole numbers they are (SPEC 3.5).
macro_rules! id_columns {
    ($($t:ty),*) => {$(
        impl ToSql for $t {
            fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
                Ok(self.number().into())
            }
        }

        impl FromSql for $t {
            fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
                i64::column_result(value).map(<$t as Id>::from_number)
            }
        }
    )*};
}

id_columns!(
    AccountId,
    AssignmentId,
    CategoryId,
    GroupId,
    PayeeId,
    PendingImportId,
    TransactionId
);

impl ToSql for Month {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(self.to_string().into())
    }
}

impl FromSql for Month {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        value
            .as_str()?
            .parse()
            .map_err(|_| rusqlite::types::FromSqlError::Other("not a month YYYY-MM".into()))
    }
}

/// Reads a column a file whose links hold never leaves NULL. A NULL there
/// means the file lacks `problem`, which stops it being read (SPEC 15.7).
fn required<T: FromSql>(row: &Row, column: &str, problem: &str) -> rusqlite::Result<T> {
    row.get::<_, Option<T>>(column)?.ok_or_else(|| {
        let index = row.as_ref().column_index(column).unwrap_or(0);
        rusqlite::Error::FromSqlConversionFailure(index, Type::Null, problem.into())
    })
}

/// An object kept as a row of its own table, which has an `id` primary key.
trait Record: Keyed + PartialEq + Sized {
    /// The table the object's row is in, which saves write to.
    const TABLE: &str;
    /// Selects one row per object, with the columns [`Record::from_row`]
    /// reads. [`read_table`] adds the order.
    const SELECT: &str;
    /// Whether the rows have a `position` giving the list's order. The others
    /// are listed by id, which is the order they were made in.
    const POSITIONED: bool = false;

    /// Whether `key` is one of the fixed rows (migration 6, SPEC 7.7). A save
    /// never inserts or deletes such a row.
    fn is_fixed(_key: Self::Key) -> bool {
        false
    }

    /// Whether `key` is a fixed row the model doesn't hold, so it's never
    /// read (SPEC 7.7).
    fn is_hidden(_key: Self::Key) -> bool {
        false
    }

    /// The row's other columns, and their values. `conn` is for a value the
    /// file keeps as the id of another row (see [`PendingImport`]).
    fn columns(&self, conn: &Connection) -> rusqlite::Result<Vec<(&'static str, ToSqlOutput<'_>)>>;

    fn from_row(row: &Row) -> rusqlite::Result<Self>;

    /// Writes the rows kept in other tables as part of this object, such as
    /// a transaction's subtransactions, replacing any there were.
    fn write_parts(&self, _conn: &Connection) -> rusqlite::Result<()> {
        Ok(())
    }

    /// Deletes the rows kept in other tables as part of the object `key`.
    fn delete_parts(_conn: &Connection, _key: Self::Key) -> rusqlite::Result<()> {
        Ok(())
    }
}

impl Record for Account {
    const TABLE: &str = "account";
    // The transfer payee and payment category are the rows that refer to the
    // account (SPEC 5.5, 6.1), so they are read from there.
    const SELECT: &str = "SELECT a.id, a.name, a.type, a.closed, a.note, \
        (SELECT p.id FROM payee AS p WHERE p.transfer_account_id = a.id) AS transfer_payee_id, \
        (SELECT c.id FROM category AS c WHERE c.payment_account_id = a.id) AS payment_category_id \
        FROM account AS a";

    fn columns(
        &self,
        _conn: &Connection,
    ) -> rusqlite::Result<Vec<(&'static str, ToSqlOutput<'_>)>> {
        Ok(vec![
            ("name", self.name.to_sql()?),
            ("type", self.kind.to_sql()?),
            ("closed", self.closed.to_sql()?),
            ("note", self.note.to_sql()?),
        ])
    }

    fn from_row(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            kind: row.get("type")?,
            closed: row.get("closed")?,
            note: row.get("note")?,
            transfer_payee_id: required(
                row,
                "transfer_payee_id",
                "an account has no transfer payee",
            )?,
            payment_category_id: row.get("payment_category_id")?,
        })
    }
}

impl Record for Payee {
    const TABLE: &str = "payee";
    const SELECT: &str = "SELECT * FROM payee";

    fn columns(
        &self,
        _conn: &Connection,
    ) -> rusqlite::Result<Vec<(&'static str, ToSqlOutput<'_>)>> {
        Ok(vec![
            ("name", self.name.to_sql()?),
            ("transfer_account_id", self.transfer_account_id.to_sql()?),
        ])
    }

    fn from_row(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            transfer_account_id: row.get("transfer_account_id")?,
        })
    }
}

impl Record for Group {
    const TABLE: &str = "category_group";
    const SELECT: &str = "SELECT * FROM category_group";
    const POSITIONED: bool = true;

    fn is_fixed(key: GroupId) -> bool {
        key == INFLOW_GROUP || key == CREDIT_CARD_PAYMENTS_GROUP
    }

    fn is_hidden(key: GroupId) -> bool {
        key == INFLOW_GROUP
    }

    fn columns(
        &self,
        _conn: &Connection,
    ) -> rusqlite::Result<Vec<(&'static str, ToSqlOutput<'_>)>> {
        Ok(vec![
            ("name", self.name.to_sql()?),
            ("hidden", self.hidden.to_sql()?),
            ("internal", self.internal.to_sql()?),
        ])
    }

    fn from_row(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            name: row.get("name")?,
            hidden: row.get("hidden")?,
            internal: row.get("internal")?,
        })
    }
}

impl Record for Category {
    const TABLE: &str = "category";
    const SELECT: &str = "SELECT * FROM category";
    const POSITIONED: bool = true;

    fn is_fixed(key: CategoryId) -> bool {
        key == READY_TO_ASSIGN
    }

    fn is_hidden(key: CategoryId) -> bool {
        key == READY_TO_ASSIGN
    }

    fn columns(
        &self,
        _conn: &Connection,
    ) -> rusqlite::Result<Vec<(&'static str, ToSqlOutput<'_>)>> {
        Ok(vec![
            ("group_id", self.group_id.to_sql()?),
            ("name", self.name.to_sql()?),
            ("hidden", self.hidden.to_sql()?),
            ("note", self.note.to_sql()?),
            ("payment_account_id", self.payment_account_id.to_sql()?),
        ])
    }

    /// The category without its targets, which [`read_categories`] reads from
    /// their own table.
    fn from_row(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            group_id: row.get("group_id")?,
            name: row.get("name")?,
            hidden: row.get("hidden")?,
            note: row.get("note")?,
            payment_account_id: row.get("payment_account_id")?,
            targets: Vec::new(),
        })
    }

    fn write_parts(&self, conn: &Connection) -> rusqlite::Result<()> {
        Self::delete_parts(conn, self.id)?;
        let mut insert = conn.prepare_cached(
            "INSERT INTO category_target \
             (category_id, position, type, amount, by_date, start_month, end_month) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for (position, t) in (1_i64..).zip(&self.targets) {
            insert.execute(params![
                self.id,
                position,
                t.goal.kind,
                t.goal.amount,
                t.goal.by_date,
                t.start_month,
                t.end_month
            ])?;
        }
        Ok(())
    }

    fn delete_parts(conn: &Connection, key: CategoryId) -> rusqlite::Result<()> {
        conn.prepare_cached("DELETE FROM category_target WHERE category_id = ?1")?
            .execute([key])?;
        Ok(())
    }
}

impl Record for Assignment {
    const TABLE: &str = "assignment_history";
    const SELECT: &str = "SELECT * FROM assignment_history";

    fn columns(
        &self,
        _conn: &Connection,
    ) -> rusqlite::Result<Vec<(&'static str, ToSqlOutput<'_>)>> {
        Ok(vec![
            ("category_id", self.category_id.to_sql()?),
            ("month", self.month.to_sql()?),
            ("date", self.date.to_sql()?),
            ("amount", self.amount.to_sql()?),
        ])
    }

    fn from_row(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            category_id: row.get("category_id")?,
            month: row.get("month")?,
            date: row.get("date")?,
            amount: row.get("amount")?,
        })
    }
}

impl Record for PendingImport {
    const TABLE: &str = "pending_file_import";
    // The fingerprint is the text of its row in `import_file_hash`.
    const SELECT: &str = "SELECT p.id, p.file_name, p.account_id, p.received, h.sha256, p.file \
        FROM pending_file_import AS p \
        JOIN import_file_hash AS h ON h.id = p.import_file_hash_id";

    /// The fingerprint is stored as its row's id, which is looked up here. Every
    /// pending import's fingerprint is one the plan has had (SPEC 19.4), so
    /// its row is there when the pending import is written.
    fn columns(&self, conn: &Connection) -> rusqlite::Result<Vec<(&'static str, ToSqlOutput<'_>)>> {
        let import_file_hash_id: i64 = conn.query_row(
            "SELECT id FROM import_file_hash WHERE sha256 = ?1",
            [&self.sha256],
            |r| r.get(0),
        )?;
        Ok(vec![
            ("file_name", self.file_name.to_sql()?),
            ("account_id", self.account_id.to_sql()?),
            ("received", self.received.to_sql()?),
            (
                "import_file_hash_id",
                ToSqlOutput::from(import_file_hash_id),
            ),
            ("file", self.file.to_sql()?),
        ])
    }

    /// The pending import without its transaction count, which
    /// [`check_pending_imports`] reads from the file.
    fn from_row(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            file_name: row.get("file_name")?,
            account_id: row.get("account_id")?,
            received: row.get("received")?,
            sha256: row.get("sha256")?,
            transaction_count: 0,
            file: row.get("file")?,
        })
    }
}

impl Record for Transaction {
    const TABLE: &str = "transactions";
    // The other half's account is the account of the row the transfer names
    // (SPEC 9.1), so it's read from there.
    const SELECT: &str = "SELECT t.id, t.account_id, t.date, t.amount, t.payee_id, \
        t.category_id, t.memo, t.cleared, t.approved, t.flag_color, t.transfer_transaction_id, \
        (SELECT o.account_id FROM transactions AS o WHERE o.id = t.transfer_transaction_id) \
            AS transfer_account_id \
        FROM transactions AS t";

    fn columns(
        &self,
        _conn: &Connection,
    ) -> rusqlite::Result<Vec<(&'static str, ToSqlOutput<'_>)>> {
        Ok(vec![
            ("account_id", self.account_id.to_sql()?),
            ("date", self.date.to_sql()?),
            ("amount", self.amount.to_sql()?),
            ("payee_id", self.payee_id.to_sql()?),
            ("category_id", self.category_id.to_sql()?),
            ("memo", self.memo.to_sql()?),
            ("cleared", self.cleared.to_sql()?),
            ("approved", self.approved.to_sql()?),
            ("flag_color", self.flag_color.to_sql()?),
            (
                "transfer_transaction_id",
                self.transfer_transaction_id.to_sql()?,
            ),
        ])
    }

    /// The transaction without its subtransactions and its import, which
    /// [`read_transactions`] reads from their own tables.
    fn from_row(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get("id")?,
            account_id: row.get("account_id")?,
            date: row.get("date")?,
            amount: row.get("amount")?,
            payee_id: row.get("payee_id")?,
            category_id: row.get("category_id")?,
            memo: row.get("memo")?,
            cleared: row.get("cleared")?,
            approved: row.get("approved")?,
            flag_color: row.get("flag_color")?,
            transfer_account_id: row.get("transfer_account_id")?,
            transfer_transaction_id: row.get("transfer_transaction_id")?,
            subtransactions: Vec::new(),
            import: None,
        })
    }

    fn write_parts(&self, conn: &Connection) -> rusqlite::Result<()> {
        Self::delete_parts(conn, self.id)?;
        let mut insert = conn.prepare_cached(
            "INSERT INTO subtransaction (transaction_id, position, amount, category_id, memo) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (position, s) in (1_i64..).zip(&self.subtransactions) {
            insert.execute(params![self.id, position, s.amount, s.category_id, s.memo])?;
        }
        if let Some(Import { data, matched }) = &self.import {
            conn.prepare_cached(
                "INSERT INTO import_file_transactions \
                 (transaction_id, import_id, date, amount, payee_name, memo, matched) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?
            .execute(params![
                self.id,
                data.id,
                data.date,
                data.amount,
                data.payee_name,
                data.memo,
                matched
            ])?;
        }
        Ok(())
    }

    fn delete_parts(conn: &Connection, key: TransactionId) -> rusqlite::Result<()> {
        conn.prepare_cached("DELETE FROM subtransaction WHERE transaction_id = ?1")?
            .execute([key])?;
        conn.prepare_cached("DELETE FROM import_file_transactions WHERE transaction_id = ?1")?
            .execute([key])?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Writing

/// Writes the rows of `new` that differ from `old`, which is what the table
/// holds.
///
/// A table listed by id gets its new rows at the end, with ids that follow
/// the others, and nothing else changes order. A table with positions works
/// as [`write_positioned`] describes.
fn write_table<R: Record>(
    conn: &Connection,
    old: &Table<R>,
    new: &Table<R>,
) -> rusqlite::Result<()> {
    for key in old
        .keys()
        .filter(|key| !new.contains_key(*key) && !R::is_fixed(**key))
    {
        conn.prepare_cached(&format!("DELETE FROM {} WHERE id = ?1", R::TABLE))?
            .execute([key.number()])?;
        R::delete_parts(conn, *key)?;
    }
    if R::POSITIONED {
        return write_positioned(conn, old, new);
    }
    for row in new.values() {
        match old.get(&row.key()) {
            Some(before) if before == row => {}
            Some(_) => update(conn, row)?,
            // Already there, from migration 6 (SPEC 7.7).
            None if R::is_fixed(row.key()) => {}
            None => put(conn, row, None)?,
        }
    }
    Ok(())
}

/// Writes a table of rows with a `position`, which gives the list's order
/// (SPEC 7.1). Rows keep their `position` while they stay in the order they
/// were in. From the first row that's new, or that now comes before a row it
/// used to follow, every row is written at the end, in order. That's where a
/// `Table` puts new objects, and categories that move to another group (SPEC
/// 7.6), so usually only those rows get a new `position`.
fn write_positioned<R: Record>(
    conn: &Connection,
    old: &Table<R>,
    new: &Table<R>,
) -> rusqlite::Result<()> {
    let mut last_kept = None;
    let mut next_position = None;
    for row in new.values() {
        let key = row.key();
        match old.get_full(&key) {
            Some((index, _, before)) if next_position.is_none() && last_kept < Some(index) => {
                last_kept = Some(index);
                if before != row {
                    update(conn, row)?;
                }
            }
            // Already there, from migration 6 (SPEC 7.7).
            None if R::is_fixed(key) => {}
            _ => {
                let position = match next_position {
                    Some(position) => position,
                    None => conn.query_row(
                        &format!("SELECT IFNULL(MAX(position), 0) + 1 FROM {}", R::TABLE),
                        [],
                        |r| r.get(0),
                    )?,
                };
                put(conn, row, Some(position))?;
                next_position = Some(position + 1);
            }
        }
    }
    Ok(())
}

/// Writes a row's columns in place, keeping its position. Only a row the file
/// holds is updated, so exactly one must change (SPEC 15.10): if none does,
/// the change is an error rather than a lost row.
fn update<R: Record>(conn: &Connection, row: &R) -> rusqlite::Result<()> {
    let columns = row.columns(conn)?;
    let set: Vec<String> = columns
        .iter()
        .enumerate()
        .map(|(i, (name, _))| format!("{name} = ?{}", i + 2))
        .collect();
    let sql = format!("UPDATE {} SET {} WHERE id = ?1", R::TABLE, set.join(", "));
    let mut values = vec![ToSqlOutput::from(row.key().number())];
    values.extend(columns.into_iter().map(|(_, v)| v));
    let changed = conn
        .prepare_cached(&sql)?
        .execute(params_from_iter(&values))?;
    if changed != 1 {
        return Err(rusqlite::Error::StatementChangedRows(changed));
    }
    row.write_parts(conn)
}

/// Adds a row, at `position` for a table with positions, which replaces the
/// row if the file already holds one with its id (a move).
fn put<R: Record>(conn: &Connection, row: &R, position: Option<i64>) -> rusqlite::Result<()> {
    let columns = row.columns(conn)?;
    let mut names: Vec<&str> = vec!["id"];
    let mut values = vec![ToSqlOutput::from(row.key().number())];
    if let Some(position) = position {
        names.push("position");
        values.push(ToSqlOutput::from(position));
    }
    for (name, value) in columns {
        names.push(name);
        values.push(value);
    }
    let placeholders: Vec<String> = (1..=names.len()).map(|i| format!("?{i}")).collect();
    let mut sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        R::TABLE,
        names.join(", "),
        placeholders.join(", ")
    );
    if position.is_some() {
        let updates: Vec<String> = names[1..]
            .iter()
            .map(|name| format!("{name} = excluded.{name}"))
            .collect();
        sql = format!(
            "{sql} ON CONFLICT (id) DO UPDATE SET {}",
            updates.join(", ")
        );
    }
    conn.prepare_cached(&sql)?
        .execute(params_from_iter(&values))?;
    row.write_parts(conn)
}

/// Records the fingerprints `new` has and `old` hasn't (SPEC 19.4). A plan
/// never forgets one, so none is deleted.
fn write_fingerprints(
    conn: &Connection,
    old: &BTreeSet<String>,
    new: &BTreeSet<String>,
) -> rusqlite::Result<()> {
    for sha256 in new.difference(old) {
        conn.prepare_cached("INSERT INTO import_file_hash (sha256) VALUES (?1)")?
            .execute([sha256])?;
    }
    Ok(())
}

/// What imports remember, by statement (SPEC 17.13).
type RememberedOptions = HashMap<StatementKey, ImportOptions>;

fn write_import_options(
    conn: &Connection,
    old: &RememberedOptions,
    new: &RememberedOptions,
) -> rusqlite::Result<()> {
    for (key, options) in old {
        if new.get(key) != Some(options) {
            conn.prepare_cached(
                "DELETE FROM import_option \
                 WHERE type = ?1 AND bank_id IS ?2 AND account_number = ?3",
            )?
            .execute(params![key.kind, key.bank_id, key.account_number])?;
        }
    }
    for (key, options) in new {
        if old.get(key) != Some(options) {
            conn.prepare_cached(
                "INSERT INTO import_option (type, bank_id, account_number, account_id, \
                 swap_payee_memo, invert_amounts) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?
            .execute(params![
                key.kind,
                key.bank_id,
                key.account_number,
                options.account_id,
                options.swap_payee_memo,
                options.invert_amounts
            ])?;
        }
    }
    Ok(())
}

/// Writes the changes from `old`, the plan the file holds, to `new`. With no
/// `old`, the file is new and holds no plan yet.
///
/// The import ids an account has had (SPEC 17.9) aren't written: they are the
/// imports of its transactions, so they follow from those rows. Nor are the
/// ids' counters: a row inserted with its id moves its table's counter on
/// (SPEC 3.5), so the file keeps it.
pub fn write_plan(conn: &Connection, old: Option<&Plan>, new: &Plan) -> rusqlite::Result<()> {
    let info = &new.info;
    match old {
        None => {
            conn.execute(
                "INSERT INTO plan (id, name, currency_code, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![info.id, info.name, info.currency_code, new.created_at],
            )?;
        }
        Some(old) if old.info != new.info => {
            conn.execute(
                "UPDATE plan SET name = ?1, currency_code = ?2",
                params![info.name, info.currency_code],
            )?;
        }
        Some(_) => {}
    }
    write_table(
        conn,
        old.map_or(&Table::new(), |p| &p.accounts),
        &new.accounts,
    )?;
    write_table(conn, old.map_or(&Table::new(), |p| &p.payees), &new.payees)?;
    write_table(conn, old.map_or(&Table::new(), |p| &p.groups), &new.groups)?;
    write_table(
        conn,
        old.map_or(&Table::new(), |p| &p.categories),
        &new.categories,
    )?;
    write_table(
        conn,
        old.map_or(&Table::new(), |p| &p.transactions),
        &new.transactions,
    )?;
    write_table(
        conn,
        old.map_or(&Table::new(), |p| &p.assignments),
        &new.assignments,
    )?;
    write_import_options(
        conn,
        old.map_or(&RememberedOptions::new(), |p| &p.import_options),
        &new.import_options,
    )?;
    // Before the pending imports, which refer to their fingerprints (SPEC 19.4).
    write_fingerprints(
        conn,
        old.map_or(&BTreeSet::new(), |p| &p.fingerprints),
        &new.fingerprints,
    )?;
    write_table(
        conn,
        old.map_or(&Table::new(), |p| &p.pending_imports),
        &new.pending_imports,
    )
}

// ---------------------------------------------------------------------------
// Reading

/// The rows of a table, in their order, as objects. The rows [`Record::is_hidden`]
/// names are left out.
fn read_table<R: Record>(conn: &Connection) -> rusqlite::Result<Table<R>> {
    // Ordered outside the select, where its columns are named alone: a join
    // has two `id` columns, which an `ORDER BY id` inside it can't pick between.
    let order = if R::POSITIONED { "position" } else { "id" };
    conn.prepare(&format!("SELECT * FROM ({}) ORDER BY {order}", R::SELECT))?
        .query_map([], R::from_row)?
        .filter_map(|row| match row {
            Ok(r) if R::is_hidden(r.key()) => None,
            Ok(r) => Some(Ok((r.key(), r))),
            Err(e) => Some(Err(e)),
        })
        .collect()
}

/// The import ids each account has had (SPEC 17.9): those of the imports of
/// its transactions.
type ImportIds = HashMap<AccountId, BTreeSet<String>>;

fn read_import_ids(conn: &Connection) -> rusqlite::Result<ImportIds> {
    let rows: Vec<(AccountId, String)> = conn
        .prepare(
            "SELECT t.account_id, i.import_id \
             FROM import_file_transactions AS i \
             JOIN transactions AS t ON t.id = i.transaction_id",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut ids = ImportIds::new();
    for (account_id, import_id) in rows {
        ids.entry(account_id).or_default().insert(import_id);
    }
    Ok(ids)
}

fn read_import_options(
    conn: &Connection,
) -> rusqlite::Result<HashMap<StatementKey, ImportOptions>> {
    conn.prepare("SELECT * FROM import_option")?
        .query_map([], |r| {
            let key = StatementKey {
                kind: r.get("type")?,
                bank_id: r.get("bank_id")?,
                account_number: r.get("account_number")?,
            };
            let options = ImportOptions {
                account_id: r.get("account_id")?,
                swap_payee_memo: r.get("swap_payee_memo")?,
                invert_amounts: r.get("invert_amounts")?,
            };
            Ok((key, options))
        })?
        .collect()
}

fn read_fingerprints(conn: &Connection) -> rusqlite::Result<BTreeSet<String>> {
    conn.prepare("SELECT sha256 FROM import_file_hash")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect()
}

/// Each kind's next number (SPEC 3.5): one more than the largest it has handed
/// out, which `sqlite_sequence` keeps even for ids since deleted.
fn read_next_numbers(conn: &Connection) -> rusqlite::Result<NextNumbers> {
    conn.prepare("SELECT name, seq FROM sqlite_sequence")?
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? + 1))
        })?
        .collect()
}

/// Reads the plan a file holds, checking that it's one the server can serve
/// (SPEC 15.7).
pub fn read_plan(conn: &Connection) -> Result<Plan, Failure> {
    check_foreign_keys(conn)?;
    check_fixed_rows(conn)?;
    let mut plan_rows = conn.prepare("SELECT id, name, currency_code, created_at FROM plan")?;
    let plan_rows: Vec<(PlanInfo, i64)> = plan_rows
        .query_map([], |r| {
            Ok((
                PlanInfo {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    currency_code: r.get(2)?,
                },
                r.get(3)?,
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let [(info, created_at)] =
        <[_; 1]>::try_from(plan_rows).map_err(|_| "the plan table must have one row")?;

    let mut plan = Plan {
        info,
        created_at,
        accounts: read_table(conn)?,
        payees: read_table(conn)?,
        groups: read_table(conn)?,
        categories: read_categories(conn)?,
        transactions: read_transactions(conn)?,
        assignments: read_table(conn)?,
        import_ids: read_import_ids(conn)?,
        import_options: read_import_options(conn)?,
        pending_imports: read_table(conn)?,
        fingerprints: read_fingerprints(conn)?,
        next_numbers: read_next_numbers(conn)?,
    };
    check_links(&mut plan)?;
    Ok(plan)
}

/// Every link between rows holds (SPEC 15.7). `SQLite` checks each one; this
/// catches a file edited with foreign keys off, as the `sqlite3` tool leaves
/// them.
fn check_foreign_keys(conn: &Connection) -> Result<(), Failure> {
    let broken = conn
        .query_row("PRAGMA foreign_key_check", [], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .optional()?;
    match broken {
        None => Ok(()),
        Some((table, row, parent)) => {
            Err(format!("row {row} of {table} refers to a row of {parent} that isn't there").into())
        }
    }
}

/// The fixed rows (migration 6, SPEC 7.1, 7.7): Inflow, Credit Card Payments,
/// and Ready to Assign, which the categories of transactions refer to. A file
/// without them can't be used (SPEC 15.7).
fn check_fixed_rows(conn: &Connection) -> Result<(), Failure> {
    let present: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM category_group WHERE id = ?1) \
         AND EXISTS (SELECT 1 FROM category_group WHERE id = ?2) \
         AND EXISTS (SELECT 1 FROM category WHERE id = ?3 AND group_id = ?1)",
        params![INFLOW_GROUP, CREDIT_CARD_PAYMENTS_GROUP, READY_TO_ASSIGN],
        |r| r.get(0),
    )?;
    if !present {
        return Err(
            "the fixed rows, Inflow, Credit Card Payments and Ready to Assign, are missing".into(),
        );
    }
    Ok(())
}

/// The categories with their targets.
fn read_categories(conn: &Connection) -> Result<Table<Category>, Failure> {
    let mut categories: Table<Category> = read_table(conn)?;
    let mut targets =
        conn.prepare("SELECT * FROM category_target ORDER BY category_id, position")?;
    let targets = targets.query_map([], |r| {
        let target = Target {
            goal: Goal {
                kind: r.get("type")?,
                amount: r.get("amount")?,
                by_date: r.get("by_date")?,
            },
            start_month: r.get("start_month")?,
            end_month: r.get("end_month")?,
        };
        Ok((r.get::<_, CategoryId>("category_id")?, target))
    })?;
    for row in targets {
        let (category_id, target) = row?;
        let c = categories
            .get_mut(&category_id)
            .ok_or("a target's category is missing")?;
        c.targets.push(target);
    }
    Ok(categories)
}

/// The transactions with their subtransactions and imports.
fn read_transactions(conn: &Connection) -> Result<Table<Transaction>, Failure> {
    let mut transactions: Table<Transaction> = read_table(conn)?;
    let mut subtransactions =
        conn.prepare("SELECT * FROM subtransaction ORDER BY transaction_id, position")?;
    let subtransactions = subtransactions.query_map([], |r| {
        let s = Subtransaction {
            amount: r.get("amount")?,
            category_id: r.get("category_id")?,
            memo: r.get("memo")?,
        };
        Ok((r.get::<_, TransactionId>("transaction_id")?, s))
    })?;
    for row in subtransactions {
        let (transaction_id, s) = row?;
        let t = transactions
            .get_mut(&transaction_id)
            .ok_or("a subtransaction's transaction is missing")?;
        t.subtransactions.push(s);
    }

    let mut imports = conn.prepare("SELECT * FROM import_file_transactions")?;
    let imports = imports.query_map([], |r| {
        let import = Import {
            data: BankData {
                id: r.get("import_id")?,
                date: r.get("date")?,
                amount: r.get("amount")?,
                payee_name: r.get("payee_name")?,
                memo: r.get("memo")?,
            },
            matched: r.get("matched")?,
        };
        Ok((r.get::<_, TransactionId>("transaction_id")?, import))
    })?;
    for row in imports {
        let (transaction_id, import) = row?;
        let t = transactions
            .get_mut(&transaction_id)
            .ok_or("an import's transaction is missing")?;
        t.import = Some(import);
    }
    Ok(transactions)
}

/// Checks the links between a plan's objects that `SQLite`'s foreign keys
/// can't express, so that a file edited by hand is skipped (SPEC 15.7) rather
/// than served with links that lead nowhere. Links that keys do express
/// are checked by [`check_foreign_keys`]. The pending imports' transaction
/// counts, which the files give, are filled in on the way.
fn check_links(plan: &mut Plan) -> Result<(), String> {
    check_groups(plan)?;
    check_accounts(plan)?;
    check_categories(plan)?;
    check_targets(plan)?;
    check_assignments(plan)?;
    check_transactions(plan)?;
    check_pending_imports(plan)
}

/// `Ok` if `ok`, and otherwise the error naming `problem`.
fn ensure(ok: bool, problem: &str) -> Result<(), String> {
    if ok { Ok(()) } else { Err(problem.to_owned()) }
}

fn check_groups(plan: &Plan) -> Result<(), String> {
    let mut groups = plan.groups.values();
    ensure(
        groups.next().is_some_and(|g| g.internal),
        "the first category group must be Credit Card Payments",
    )?;
    ensure(
        groups.all(|g| !g.internal),
        "only one category group may be internal",
    )
}

/// Only credit accounts have a payment category, and each has one (SPEC 5.5).
fn check_accounts(plan: &Plan) -> Result<(), String> {
    ensure(
        plan.accounts
            .values()
            .all(|a| a.kind.is_credit() == a.payment_category_id.is_some()),
        "a payment category belongs to a credit account, and each credit account has one",
    )
}

fn check_categories(plan: &Plan) -> Result<(), String> {
    for c in plan.categories.values() {
        let group = plan
            .groups
            .get(&c.group_id)
            .ok_or("a category's group is missing")?;
        ensure(
            group.internal == c.payment_account_id.is_some(),
            "Credit Card Payments must hold the payment categories, and only them",
        )?;
    }
    Ok(())
}

/// A category's targets are each valid (SPEC 18.3), and follow one another
/// without applying to the same month, only the last without end (18.4).
fn check_targets(plan: &Plan) -> Result<(), String> {
    for c in plan.categories.values() {
        ensure(
            c.payment_account_id.is_none() || c.targets.is_empty(),
            "a payment category has a target",
        )?;
        for t in &c.targets {
            ensure(
                t.goal.amount > 0 && t.goal.by_date.is_none_or(|d| (1..=31).contains(&d)),
                "a target isn't valid",
            )?;
            ensure(
                t.end_month.is_none_or(|end| t.start_month <= end),
                "a target ends before it starts",
            )?;
        }
        ensure(
            c.targets
                .windows(2)
                .all(|w| w[0].end_month.is_some_and(|end| end < w[1].start_month)),
            "a category's targets overlap",
        )?;
    }
    Ok(())
}

/// Each assignment is to one of the plan's categories, and not Ready to Assign,
/// which no assignment is made to.
fn check_assignments(plan: &Plan) -> Result<(), String> {
    ensure(
        plan.assignments
            .values()
            .all(|a| plan.categories.contains_key(&a.category_id)),
        "an assignment's category is missing",
    )
}

/// Each transfer's halves name each other, and its payee is the transfer payee
/// of the other half's account (SPEC 9.1). A split's parts add up to its
/// amount (SPEC 10.1).
fn check_transactions(plan: &Plan) -> Result<(), String> {
    for t in plan.transactions.values() {
        ensure(
            t.subtransactions.is_empty()
                || t.subtransactions.iter().map(|s| s.amount).sum::<i64>() == t.amount,
            "a split's parts don't add up to its amount",
        )?;
        let Some(other_id) = t.transfer_transaction_id else {
            continue;
        };
        let other = plan
            .transactions
            .get(&other_id)
            .ok_or("a transfer's other half is missing")?;
        ensure(
            other.transfer_transaction_id == Some(t.id),
            "a transfer's halves don't name each other",
        )?;
        ensure(
            plan.accounts
                .get(&other.account_id)
                .is_some_and(|a| t.payee_id == Some(a.transfer_payee_id)),
            "a transfer's payee isn't the other half's account's transfer payee",
        )?;
    }
    Ok(())
}

/// Each pending import holds an OFX file (SPEC 19.1). Its transaction count
/// is what the file's statements hold (SPEC 19.1), which is set here.
fn check_pending_imports(plan: &mut Plan) -> Result<(), String> {
    for pending in plan.pending_imports.values_mut() {
        let statements = ofx::read(&pending.file)
            .map_err(|e| format!("a pending import's file isn't OFX: {e}"))?;
        pending.transaction_count = ofx::transaction_count(&statements);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;

    use super::*;
    use crate::import::fingerprint;
    use crate::model::{AccountType, Assignment, Subtransaction};

    fn assert_rows<T: Keyed + PartialEq + Debug>(read: &Table<T>, written: &Table<T>) {
        // IndexMap's `==` ignores order.
        assert_eq!(
            read.iter().collect::<Vec<_>>(),
            written.iter().collect::<Vec<_>>()
        );
    }

    /// Saves `new` over `old` in one transaction with foreign keys on, as the
    /// server does (SPEC 15.10).
    fn save(conn: &mut Connection, old: Option<&Plan>, new: &Plan) {
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        let tx = conn.transaction().unwrap();
        write_plan(&tx, old, new).unwrap();
        tx.commit().unwrap();
    }

    /// Reads the plan back and checks it's the one written, in every order.
    fn assert_holds(conn: &Connection, written: &Plan) {
        let read = read_plan(conn).unwrap();
        assert_eq!(
            (&read.info, read.created_at),
            (&written.info, written.created_at)
        );
        assert_rows(&read.accounts, &written.accounts);
        assert_rows(&read.payees, &written.payees);
        assert_rows(&read.groups, &written.groups);
        assert_rows(&read.categories, &written.categories);
        assert_rows(&read.transactions, &written.transactions);
        assert_rows(&read.assignments, &written.assignments);
        assert_eq!(read.import_ids, written.import_ids);
        assert_eq!(read.import_options, written.import_options);
        assert_eq!(read.fingerprints, written.fingerprints);
        assert_rows(&read.pending_imports, &written.pending_imports);
    }

    fn add_category(plan: &mut Plan, group_id: GroupId, name: &str) -> CategoryId {
        let id = plan.next_id();
        let category = Category {
            id,
            group_id,
            name: name.to_owned(),
            hidden: false,
            note: None,
            payment_account_id: None,
            targets: Vec::new(),
        };
        plan.categories.insert(id, category);
        id
    }

    fn add_group(plan: &mut Plan, name: &str) -> GroupId {
        let id = plan.next_id();
        plan.groups.insert(
            id,
            Group {
                id,
                name: name.to_owned(),
                hidden: false,
                internal: false,
            },
        );
        id
    }

    fn add_transaction(
        plan: &mut Plan,
        account_id: AccountId,
        subtransactions: Vec<Subtransaction>,
    ) -> TransactionId {
        let id = plan.next_id();
        let category_id = subtransactions.is_empty().then_some(READY_TO_ASSIGN);
        let amount = subtransactions.iter().map(|s| s.amount).sum();
        let t = Transaction {
            date: "2026-10-05".into(),
            amount,
            category_id,
            subtransactions,
            ..Transaction::new(id, account_id)
        };
        plan.transactions.insert(id, t);
        id
    }

    #[test]
    fn saves_write_every_change_in_order() {
        let mut conn = Connection::open_in_memory().unwrap();
        super::super::migrations().to_latest(&mut conn).unwrap();
        let mut plan = Plan::new("Household".into(), "USD".into(), 42);
        let checking = plan.create_account(
            "Checking".into(),
            AccountType::Checking,
            None,
            Some((1000, "2026-10-01".into())),
        );
        plan.create_account(
            "Visa".into(),
            AccountType::CreditCard,
            Some("gold".into()),
            Some((-500, "2026-10-01".into())),
        );
        let bills = add_group(&mut plan, "Bills");
        let everyday = add_group(&mut plan, "Everyday");
        let [a, b, c, d] = ["A", "B", "C", "D"].map(|name| add_category(&mut plan, bills, name));
        let line = |amount, category_id: CategoryId, memo: Option<&str>| Subtransaction {
            amount,
            category_id,
            memo: memo.map(str::to_owned),
        };
        let early = add_transaction(&mut plan, checking, vec![]);
        let split = add_transaction(
            &mut plan,
            checking,
            vec![line(-3, a, Some("x")), line(-4, b, None)],
        );
        let [oct, nov, dec] = ["2026-10", "2026-11", "2026-12"].map(|m| m.parse().unwrap());
        plan.assign(a, oct, 7, "2026-10-01");
        plan.assign(c, oct, 3, "2026-10-02");
        let target = |start_month, by_date| Target {
            goal: Goal {
                kind: TargetType::Refill,
                amount: 5,
                by_date,
            },
            start_month,
            end_month: None,
        };
        plan.categories[&b].set_target(target(oct, Some(31)));
        plan.categories[&b].set_target(target(dec, None));
        plan.categories[&c].set_target(target(nov, None));
        save(&mut conn, None, &plan);
        assert_holds(&conn, &plan);

        let old = plan.clone();
        plan.info.name = "Renamed".into();
        // B then A move to the end of Everyday, after a new category; C goes.
        add_category(&mut plan, everyday, "E");
        for moved in [b, a] {
            let mut category = plan.categories.shift_remove(&moved).unwrap();
            category.group_id = everyday;
            plan.categories.insert(moved, category);
        }
        plan.delete_category(c, Some(d));
        plan.transactions.shift_remove(&early);
        let edited = plan.transactions.get_mut(&split).unwrap();
        edited.subtransactions = vec![line(-1, d, None), line(-2, d, None), line(-4, b, Some("y"))];
        edited.amount = -7;
        add_transaction(&mut plan, checking, vec![]);
        let unused = plan.payee_by_name("Unused");
        plan.assign(a, oct, 0, "2026-10-03");
        plan.assign(d, nov, -2, "2026-10-03");
        plan.categories[&b].end_targets_at(nov);
        save(&mut conn, Some(&old), &plan);
        assert_holds(&conn, &plan);
        assert_eq!(plan.assigned()[&d][&oct], 3);
        assert_eq!(plan.categories[&b].targets.len(), 1);

        // Moving one back works from positions with gaps.
        let old = plan.clone();
        let mut category = plan.categories.shift_remove(&a).unwrap();
        category.group_id = bills;
        plan.categories.insert(a, category);
        plan.payees.shift_remove(&unused);
        save(&mut conn, Some(&old), &plan);
        assert_holds(&conn, &plan);
    }

    const OFX: &str = "OFXHEADER:100\r\nDATA:OFXSGML\r\nVERSION:102\r\nENCODING:USASCII\r\n\
        CHARSET:1252\r\n\r\n<OFX><BANKMSGSRSV1><STMTTRNRS><TRNUID>1<STMTRS><CURDEF>USD\
        <BANKACCTFROM><BANKID>1<ACCTID>2<ACCTTYPE>CHECKING</BANKACCTFROM><BANKTRANLIST>\
        <STMTTRN><TRNTYPE>DEBIT<DTPOSTED>20261005<TRNAMT>-120.00<FITID>202610050001\
        <NAME>CORNER SHOP #42</STMTTRN></BANKTRANLIST></STMTRS></STMTTRNRS></BANKMSGSRSV1></OFX>";

    fn schema_version(conn: &Connection) -> i64 {
        conn.query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap()
    }

    /// Each table's columns and each index, as `SQLite` reads them.
    fn layout(conn: &Connection) -> Vec<String> {
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let mut lines = Vec::new();
        for table in &tables {
            let mut columns = conn
                .prepare(&format!("PRAGMA table_info({table})"))
                .unwrap();
            let rows = columns
                .query_map([], |r| {
                    Ok(format!(
                        "{table}.{}: {} notnull={} default={:?} pk={}",
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, i64>(5)?
                    ))
                })
                .unwrap();
            lines.extend(rows.map(Result::unwrap));
        }
        let mut indexes = conn
            .prepare("SELECT name, tbl_name FROM sqlite_schema WHERE type = 'index' ORDER BY name")
            .unwrap();
        let indexes = indexes
            .query_map([], |r| {
                Ok(format!(
                    "index {} on {}",
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?
                ))
            })
            .unwrap();
        lines.extend(indexes.map(Result::unwrap));
        lines
    }

    /// Going down to version 4 leaves the layout migrations 1 to 4 make, as
    /// SPEC 15.9 needs (going back up restores the rest).
    #[test]
    fn down_to_4_is_the_layout_of_4() {
        let mut fresh = Connection::open_in_memory().unwrap();
        super::super::migrations()
            .to_version(&mut fresh, 4)
            .unwrap();
        let mut down = Connection::open_in_memory().unwrap();
        super::super::migrations().to_latest(&mut down).unwrap();
        super::super::migrations().to_version(&mut down, 4).unwrap();
        assert_eq!(schema_version(&down), 4);
        assert_eq!(layout(&down), layout(&fresh));
    }

    /// A plan with an account of each kind of object: transfers, a split, an
    /// imported transaction matched to a bank transaction, targets,
    /// assignments, a pending import and import options.
    fn plan_of_every_kind() -> Plan {
        let mut plan = Plan::new("Household".into(), "USD".into(), 42);
        let checking = plan.create_account(
            "Checking".into(),
            AccountType::Checking,
            None,
            Some((1_000_000, "2026-10-01".into())),
        );
        let savings = plan.create_account(
            "Savings".into(),
            AccountType::Savings,
            Some("rainy".into()),
            None,
        );
        let visa = plan.create_account("Visa".into(), AccountType::CreditCard, None, None);
        let bills = add_group(&mut plan, "Bills");
        let food = add_category(&mut plan, bills, "Food");
        let rent = add_category(&mut plan, bills, "Rent");
        let october: Month = "2026-10".parse().unwrap();
        plan.assign(food, october, 50_000, "2026-10-02");
        plan.categories[&rent].set_target(Target {
            goal: Goal {
                kind: TargetType::SetAside,
                amount: 900_000,
                by_date: Some(1),
            },
            start_month: october,
            end_month: None,
        });

        // A transfer: each half names the other, and pays the other's transfer payee.
        let savings_payee = plan.accounts[&savings].transfer_payee_id;
        let checking_payee = plan.accounts[&checking].transfer_payee_id;
        let out: TransactionId = plan.next_id();
        let into: TransactionId = plan.next_id();
        plan.transactions.insert(
            out,
            Transaction {
                date: "2026-10-03".into(),
                amount: -200_000,
                payee_id: Some(savings_payee),
                memo: Some("to savings".into()),
                cleared: Cleared::Cleared,
                approved: true,
                flag_color: Some(FlagColor::Red),
                transfer_account_id: Some(savings),
                transfer_transaction_id: Some(into),
                ..Transaction::new(out, checking)
            },
        );
        plan.transactions.insert(
            into,
            Transaction {
                date: "2026-10-03".into(),
                amount: 200_000,
                payee_id: Some(checking_payee),
                transfer_account_id: Some(checking),
                transfer_transaction_id: Some(out),
                ..Transaction::new(into, savings)
            },
        );

        add_split_and_imports(plan, checking, food, rent, visa)
    }

    /// A split, an imported transaction matched to a bank transaction, a
    /// pending import and import options, in `checking` and `visa`.
    fn add_split_and_imports(
        mut plan: Plan,
        checking: AccountId,
        food: CategoryId,
        rent: CategoryId,
        visa: AccountId,
    ) -> Plan {
        add_transaction(
            &mut plan,
            checking,
            vec![
                Subtransaction {
                    amount: -10_000,
                    category_id: food,
                    memo: Some("x".into()),
                },
                Subtransaction {
                    amount: -5_000,
                    category_id: rent,
                    memo: None,
                },
            ],
        );
        let matched = add_transaction(&mut plan, checking, vec![]);
        let matched_data = BankData {
            id: "202610050001".into(),
            date: "2026-10-05".into(),
            amount: -120_000,
            payee_name: Some("CORNER SHOP #42".into()),
            memo: Some("POS".into()),
        };
        let edited = plan.transactions.get_mut(&matched).unwrap();
        edited.amount = -120_000;
        edited.import = Some(Import {
            data: matched_data,
            matched: true,
        });
        plan.import_ids
            .entry(checking)
            .or_default()
            .insert("202610050001".into());

        let file = OFX.as_bytes();
        let id: PendingImportId = plan.next_id();
        plan.add_pending_import(PendingImport {
            id,
            file_name: "bank.ofx".into(),
            account_id: Some(checking),
            received: "2026-10-06".into(),
            sha256: fingerprint(file),
            transaction_count: 1,
            file: file.to_vec(),
        });
        plan.import_options.insert(
            StatementKey {
                kind: StatementType::Bank,
                bank_id: Some("1".into()),
                account_number: "2".into(),
            },
            ImportOptions {
                account_id: checking,
                swap_payee_memo: false,
                invert_amounts: true,
            },
        );
        plan.import_options.insert(
            StatementKey {
                kind: StatementType::CreditCard,
                bank_id: None,
                account_number: "9".into(),
            },
            ImportOptions {
                account_id: visa,
                swap_payee_memo: true,
                invert_amounts: false,
            },
        );
        plan
    }

    /// A plan with every kind of object keeps all of it going down to version
    /// 5 and back up, in either order (SPEC 15.9, 15.14).
    #[test]
    fn version_5_and_back_keep_every_object() {
        let mut conn = Connection::open_in_memory().unwrap();
        super::super::migrations().to_latest(&mut conn).unwrap();
        let plan = plan_of_every_kind();
        save(&mut conn, None, &plan);
        assert_holds(&conn, &plan);

        for _ in 0..2 {
            super::super::migrations().to_version(&mut conn, 5).unwrap();
            assert_eq!(schema_version(&conn), 5);
            super::super::migrations().to_latest(&mut conn).unwrap();
            assert_eq!(schema_version(&conn), 6);
            assert_holds(&conn, &plan);
        }
    }

    /// A link broken by an edit made with foreign keys off is caught on
    /// reading, which names the row that refers to nothing (SPEC 15.7).
    #[test]
    fn a_broken_link_is_caught_when_read() {
        let mut conn = Connection::open_in_memory().unwrap();
        super::super::migrations().to_latest(&mut conn).unwrap();
        let mut plan = Plan::new("Household".into(), "USD".into(), 42);
        let checking = plan.create_account("Checking".into(), AccountType::Checking, None, None);
        save(&mut conn, None, &plan);
        // An edit made with foreign keys off, as the `sqlite3` tool makes it.
        conn.pragma_update(None, "foreign_keys", false).unwrap();
        conn.execute("DELETE FROM account WHERE id = ?1", [checking])
            .unwrap();
        let err = read_plan(&conn).unwrap_err().to_string();
        assert!(err.contains("refers to a row of"), "{err}");
    }

    /// A new plan's first ids are the ones after the fixed rows, and an id
    /// deleted is never handed out again, even after the file is read again
    /// (SPEC 3.5).
    #[test]
    fn a_deleted_id_is_not_handed_out_again() {
        let mut conn = Connection::open_in_memory().unwrap();
        super::super::migrations().to_latest(&mut conn).unwrap();
        let mut plan = Plan::new("Household".into(), "USD".into(), 42);
        let checking = plan.create_account("Checking".into(), AccountType::Checking, None, None);
        let bills = add_group(&mut plan, "Bills");
        assert_eq!(bills.number(), 3);
        let food = add_category(&mut plan, bills, "Food");
        assert_eq!(food.number(), 2);
        save(&mut conn, None, &plan);

        let old = plan.clone();
        plan.delete_category(food, None);
        plan.delete_account(checking);
        save(&mut conn, Some(&old), &plan);

        let mut reread = read_plan(&conn).unwrap();
        assert_eq!(reread.next_id::<CategoryId>().number(), 3);
        assert_eq!(reread.next_id::<AccountId>().number(), 2);
        assert_eq!(reread.next_id::<GroupId>().number(), 4);
    }

    /// Assignments are a table kept by id: their order is the order made.
    #[test]
    fn assignments_are_kept_in_the_order_made() {
        let mut conn = Connection::open_in_memory().unwrap();
        super::super::migrations().to_latest(&mut conn).unwrap();
        let mut plan = Plan::new("Household".into(), "USD".into(), 42);
        let bills = add_group(&mut plan, "Bills");
        let food = add_category(&mut plan, bills, "Food");
        let month: Month = "2026-10".parse().unwrap();
        plan.assign(food, month, 5, "2026-10-01");
        plan.assign(food, month, 9, "2026-10-02");
        save(&mut conn, None, &plan);
        assert_holds(&conn, &plan);
        let first: AssignmentId = *plan.assignments.keys().next().unwrap();
        let entry: &Assignment = &plan.assignments[&first];
        assert_eq!(entry.amount, 5);
    }
}
