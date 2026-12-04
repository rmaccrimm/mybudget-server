//! Plan files in the data directory (SPEC 15).
//!
//! Each plan is kept in a `SQLite` file of its own. A connection is opened for
//! each save and closed after it, so nothing holds a file open between
//! requests, a file can be renamed or deleted at any time, and each save sees
//! the file as it is on disk. Plan files use `SQLite`'s rollback journal, which
//! is deleted when a transaction ends, so none is left beside a file between
//! requests (SPEC 15.6). A file that comes with journal files beside it, or in
//! WAL mode, is read without changing it ([`read_plan_file`]) and put right
//! only once the server knows it will serve it ([`prepare`]).

mod names;
mod records;

use rusqlite::{Connection, MAIN_DB, OpenFlags, Transaction, params};
use rusqlite_migration::{HookError, HookResult, M, Migrations};
use serde::Serialize;
use std::collections::HashMap;
use std::error::Error;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::model::{Plan, PlanInfo};
use crate::ofx;
use names::{file_names, safe_name};
use records::{read_plan, write_plan};

/// Every schema version's migration: version `n` is the state after the
/// first `n` (SPEC 15.8). A shipped migration never changes; each change to
/// what a plan file holds adds one.
fn migrations() -> Migrations<'static> {
    Migrations::new(vec![
        M::up(include_str!("../../migrations/01-plans/up.sql"))
            .down(include_str!("../../migrations/01-plans/down.sql")),
        M::up(include_str!("../../migrations/02-imports/up.sql"))
            .down(include_str!("../../migrations/02-imports/down.sql")),
        M::up(include_str!("../../migrations/03-targets/up.sql"))
            .down(include_str!("../../migrations/03-targets/down.sql")),
        M::up(include_str!("../../migrations/04-pending-imports/up.sql"))
            .down(include_str!("../../migrations/04-pending-imports/down.sql")),
        M::up(include_str!("../../migrations/05-checked-links/up.sql"))
            .down_with_hook(
                include_str!("../../migrations/05-checked-links/down.sql"),
                count_pending_transactions,
            )
            // SQLite's own check of the links, so a file whose links don't
            // hold fails to upgrade and is left as it was (SPEC 15.7, 15.8).
            .foreign_key_check(),
        M::up(include_str!("../../migrations/06-integer-ids/up.sql"))
            .down(include_str!("../../migrations/06-integer-ids/down.sql"))
            // As for version 5: a link that names no row fails the upgrade,
            // which leaves the file as it was (SPEC 15.7, 15.8).
            .foreign_key_check(),
    ])
}

/// The schema version this server writes: the number of [`migrations`].
const LATEST: usize = 6;

/// Migration 5's downgrade hook (SPEC 15.9, 19.1). Version 4 keeps each
/// pending import's transaction count, which SQL can't work out from the
/// file, so the count is read here into `pending_transaction_count`, which the
/// migration's down script copies from and drops.
fn count_pending_transactions(tx: &Transaction) -> HookResult {
    tx.execute_batch(
        "CREATE TEMP TABLE pending_transaction_count (
             id                TEXT    NOT NULL PRIMARY KEY,
             transaction_count INTEGER NOT NULL
         ) STRICT;",
    )?;
    let files: Vec<(String, Vec<u8>)> = tx
        .prepare("SELECT id, file FROM pending_file_import")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (id, file) in files {
        // Each file was read when it was upgraded to version 5, so it's OFX.
        // read_plan has checked the file is OFX before a migration runs.
        let statements = ofx::read(&file).map_err(HookError::Hook)?;
        tx.execute(
            "INSERT INTO temp.pending_transaction_count (id, transaction_count) \
             VALUES (?1, ?2)",
            params![id, ofx::transaction_count(&statements)],
        )?;
    }
    Ok(())
}

/// Why a file couldn't be used, or a change couldn't be saved. Only shown on
/// stderr.
pub type Failure = Box<dyn Error + Send + Sync>;

/// Opens an existing file, never creating one.
fn connect(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
}

/// The schema version of a plan file the server knows, from 1 to [`LATEST`]
/// (SPEC 15.8).
fn schema_version(conn: &Connection) -> Result<usize, Failure> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    match usize::try_from(version) {
        Ok(v @ 1..=LATEST) => Ok(v),
        Ok(v) if v > LATEST => {
            Err(format!("its schema version, {v}, is newer than this server's, {LATEST}").into())
        }
        _ => Err(format!("it isn't a plan file: its schema version is {version}").into()),
    }
}

/// The files `SQLite` may keep beside a database.
const JOURNALS: [&str; 3] = ["-journal", "-wal", "-shm"];

/// The path of the journal file `suffix` beside the database `path`.
fn journal(path: &Path, suffix: &str) -> PathBuf {
    let mut journal = path.as_os_str().to_owned();
    journal.push(suffix);
    journal.into()
}

/// The start of the name of everything the server keeps in a directory only
/// while it works there: [`read_plan_file`]'s scratch directories,
/// [`PlanFiles::create`]'s new files, and [`check_writable`]'s probe. These
/// names never end in `.sqlite`, so none is taken for a plan file
/// (SPEC 15.5), and anything left by a server killed while working is removed
/// when a server next starts on the directory.
const TEMPORARY_PREFIX: &str = ".mybudget-tmp-";

/// Makes temporary files and directories named with [`TEMPORARY_PREFIX`].
fn temporary() -> tempfile::Builder<'static, 'static> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(TEMPORARY_PREFIX);
    builder
}

/// Removes whatever [`TEMPORARY_PREFIX`] names in `dir`.
fn remove_temporaries(dir: &Path) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if !name
            .as_encoded_bytes()
            .starts_with(TEMPORARY_PREFIX.as_bytes())
        {
            continue;
        }
        let path = entry.path();
        // Best effort: what's left behind is only clutter.
        let _ = if entry.file_type()?.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
    }
    Ok(())
}

/// Reads the plan in a plan file without changing the file or the journal
/// files beside it, so that a file that's skipped, or can't be upgraded, is
/// left as it was (SPEC 15.7, 15.8).
///
/// Opening a database lets `SQLite` roll back a transaction left in its
/// journal, or move in or reset its WAL, so the plan is read from copies of
/// the file and its journals in a scratch directory, after `ready` has done
/// to the copy what it would do to the file. The copies keep the files'
/// permission bits ([`fs::copy`]), so `ready` fails on the copy as it would
/// on a file the server can't write, such as a read-only one in WAL mode.
///
/// The scratch directory goes beside the file, since the system's temporary
/// directory may not be writable for the server. The data directory always
/// is (SPEC 15.1), but a file being migrated (SPEC 15.9) may be in one that
/// isn't, and there the system's is the only place left to try.
fn read_plan_file(path: &Path, ready: fn(&Path) -> Result<(), Failure>) -> Result<Plan, Failure> {
    // Opening anything else, such as a named pipe, could block.
    if !fs::metadata(path)?.is_file() {
        return Err("it isn't a regular file".into());
    }
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let scratch = temporary()
        .tempdir_in(dir)
        .or_else(|_| temporary().tempdir())?;
    let copy = scratch.path().join("plan.sqlite");
    fs::copy(path, &copy)?;
    for suffix in JOURNALS {
        match fs::copy(journal(path, suffix), journal(&copy, suffix)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    schema_version(&connect(&copy)?)?;
    ready(&copy)?;
    read_plan(&connect(&copy)?)
}

/// Upgrades a file to the latest schema version, in one transaction
/// (SPEC 15.8).
fn upgrade(path: &Path) -> Result<(), Failure> {
    Ok(migrations().to_latest(&mut connect(path)?)?)
}

/// The bytes of a new plan file: an empty database upgraded to the latest
/// schema version (SPEC 15.8). They're made once, when the data directory is
/// opened, so a new file is a copy of them rather than a run of the migrations,
/// and its layout is whatever the migrations make.
fn new_plan_file() -> Vec<u8> {
    let mut conn = Connection::open_in_memory().expect("an in-memory database opens");
    migrations()
        .to_latest(&mut conn)
        .expect("the shipped migrations upgrade an empty database");
    conn.serialize(MAIN_DB)
        .expect("a database can be serialised")
        .to_vec()
}

/// Readies a file the server has read and will serve: upgrades it
/// (SPEC 15.8), then leaves it a complete database on its own, with no
/// journal files beside it (SPEC 15.6).
///
/// Leaving WAL mode moves what the WAL holds into the file and deletes the
/// WAL and its index. Any journal file still there is one `SQLite` ignores: a
/// rollback journal that holds no transaction, as `journal_mode = PERSIST`
/// or `TRUNCATE` leave behind, an empty WAL, or a WAL index without a WAL.
/// Opening the file to upgrade it rolled back any journal that did hold one,
/// so what's left holds nothing the file needs, and is deleted.
fn prepare(path: &Path) -> Result<(), Failure> {
    upgrade(path)?;
    let mode: String =
        connect(path)?.pragma_update_and_check(None, "journal_mode", "DELETE", |r| r.get(0))?;
    if !mode.eq_ignore_ascii_case("delete") {
        return Err(format!("it can't leave journal mode {mode}").into());
    }
    for suffix in JOURNALS {
        if let Err(e) = fs::remove_file(journal(path, suffix))
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
    }
    Ok(())
}

/// Writes the changes from `old` to `new` in one `SQLite` transaction, so the
/// file gets all of them or none (SPEC 15.10). Foreign keys are checked, since
/// a link that doesn't hold is a change that can't be saved; the pragma does
/// nothing once the transaction has begun, so it's set first.
fn write_file(path: &Path, old: Option<&Plan>, new: &Plan) -> Result<(), Failure> {
    let mut conn = connect(path)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    let tx = conn.transaction()?;
    write_plan(&tx, old, new)?;
    Ok(tx.commit()?)
}

/// Whether anything in the directory has the name of `path`, or one the file
/// system treats as the same, other than the file `own` (SPEC 15.2, 15.4).
/// Only metadata is looked at, since opening what's there, such as a named
/// pipe, could block.
fn is_taken(path: &Path, own: Option<&Path>) -> bool {
    let found = match fs::symlink_metadata(path) {
        Err(e) => return e.kind() != io::ErrorKind::NotFound,
        Ok(found) => found,
    };
    let inode = |m: &fs::Metadata| (m.dev(), m.ino());
    own.and_then(|own| fs::symlink_metadata(own).ok())
        .is_none_or(|own| inode(&own) != inode(&found))
}

/// A file the server skipped at startup (SPEC 15.7), as `GET /skipped-files`
/// lists it (SPEC 15.12).
#[derive(Clone, Debug, Serialize)]
pub struct SkippedFile {
    pub file_name: String,
    pub reason: String,
}

/// Records a file the server won't serve, and why: writes a line to stderr
/// naming it (SPEC 15.7) and lists it in `skipped` (SPEC 15.12).
fn skip(skipped: &mut Vec<SkippedFile>, path: &Path, reason: impl std::fmt::Display) {
    let reason = reason.to_string();
    let name = one_line(&path.display().to_string());
    crate::log(format_args!("skipping {name}: {}", one_line(&reason)));
    skipped.push(SkippedFile {
        // Every path here came from a directory entry, which has a name.
        file_name: path
            .file_name()
            .expect("a directory entry has a file name")
            .to_string_lossy()
            .into_owned(),
        reason,
    });
}

/// `text` as it is, except that control characters and Unicode's line and
/// paragraph separators are escaped as Rust writes them, such as `\n`, so
/// they can't break the line (SPEC 15.7).
fn one_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
            line.extend(c.escape_default());
        } else {
            line.push(c);
        }
    }
    line
}

/// Checks the server can create, write and delete files in `dir` (SPEC 15.1).
fn check_writable(dir: &Path) -> io::Result<()> {
    let mut probe = temporary().tempfile_in(dir)?;
    probe.write_all(b"probe")?;
    probe.close()
}

/// The data directory and the file each plan in it is saved in.
pub struct PlanFiles {
    dir: PathBuf,
    /// By plan id.
    paths: HashMap<String, PathBuf>,
    /// Sorted by name (SPEC 15.12).
    skipped: Vec<SkippedFile>,
    /// What a new plan file holds, from [`new_plan_file`].
    template: Vec<u8>,
}

impl PlanFiles {
    /// Opens the data directory, creating it if it doesn't exist (SPEC 15.1),
    /// and reads the plans in it, oldest first (SPEC 15.5). Files the server
    /// can't use are skipped (SPEC 15.7).
    pub fn open(dir: &Path) -> Result<(Self, Vec<Plan>), String> {
        let unusable =
            |e: io::Error| format!("can't use the data directory {}: {e}", dir.display());
        fs::create_dir_all(dir).map_err(unusable)?;
        check_writable(dir).map_err(unusable)?;
        remove_temporaries(dir).map_err(unusable)?;
        let mut paths = Vec::new();
        for entry in fs::read_dir(dir).map_err(unusable)? {
            let path = entry.map_err(unusable)?.path();
            if path.as_os_str().as_encoded_bytes().ends_with(b".sqlite") {
                paths.push(path);
            }
        }
        paths.sort();

        let mut skipped = Vec::new();
        // A file the server would serve were it the only one.
        let mut read = Vec::new();
        for path in paths {
            match read_plan_file(&path, prepare) {
                Ok(plan) => read.push((path, plan)),
                Err(reason) => skip(&mut skipped, &path, reason),
            }
        }

        // Only those files count as holding a plan: one skipped for another
        // reason never causes another to be skipped (SPEC 15.7).
        let mut files_per_plan: HashMap<String, usize> = HashMap::new();
        for (_, plan) in &read {
            *files_per_plan.entry(plan.info.id.clone()).or_default() += 1;
        }
        let mut paths = HashMap::new();
        let mut plans = Vec::new();
        for (path, plan) in read {
            if files_per_plan[&plan.info.id] > 1 {
                skip(
                    &mut skipped,
                    &path,
                    format_args!("another file also holds plan {}", plan.info.id),
                );
                continue;
            }
            // The first change to the file, made once it's known to be
            // served (SPEC 15.7, 15.8).
            match prepare(&path) {
                Ok(()) => {
                    paths.insert(plan.info.id.clone(), path);
                    plans.push(plan);
                }
                Err(reason) => skip(&mut skipped, &path, reason),
            }
        }
        plans.sort_by(|a, b| (a.created_at, &a.info.id).cmp(&(b.created_at, &b.info.id)));
        skipped.sort_by(|a, b| a.file_name.cmp(&b.file_name));
        Ok((
            Self {
                dir: dir.to_owned(),
                paths,
                skipped,
                template: new_plan_file(),
            },
            plans,
        ))
    }

    /// The files skipped when the directory was opened (SPEC 15.12). Fixed
    /// from then on, since the server reads the directory only at startup
    /// (SPEC 15.11).
    pub fn skipped(&self) -> &[SkippedFile] {
        &self.skipped
    }

    /// The path a plan's file gets, never one that something in the
    /// directory has, except the plan's own file `own` (SPEC 15.2, 15.4).
    fn free_path(&self, info: &PlanInfo, own: Option<&Path>) -> Result<PathBuf, Failure> {
        file_names(&info.name, &info.id)
            .into_iter()
            .map(|name| self.dir.join(name))
            .find(|path| !is_taken(path, own))
            .ok_or_else(|| "every name the plan's file could have is taken".into())
    }

    /// Saves a new plan in a file of its own (SPEC 15.2).
    ///
    /// The file is made under a temporary name and only then given its own,
    /// so a server killed while making it leaves no half-made plan file to
    /// be skipped, holding the name, at the next start (SPEC 15.5). Giving it
    /// its name fails rather than overwrite a file that has appeared since.
    /// It starts as a copy of [`new_plan_file`], so no migration runs for it.
    pub fn create(&mut self, plan: &Plan) -> Result<(), Failure> {
        let path = self.free_path(&plan.info, None)?;
        let mut new = temporary()
            // As `File::create` would make it.
            .permissions(fs::Permissions::from_mode(0o666))
            .tempfile_in(&self.dir)?;
        new.write_all(&self.template)?;
        let new = new.into_temp_path();
        write_file(&new, None, plan)?;
        new.persist_noclobber(&path).map_err(|e| e.error)?;
        self.paths.insert(plan.info.id.clone(), path);
        Ok(())
    }

    /// Saves the changes from `old`, the plan as its file holds it, to `new`.
    /// A file whose plan is renamed is renamed to match, unless its safe name
    /// stays the same (SPEC 15.4); if the changes can't be written, it gets
    /// its old name back.
    pub fn save(&mut self, old: &Plan, new: &Plan) -> Result<(), Failure> {
        let path = &self.paths[&new.info.id];
        if safe_name(&old.info.name) == safe_name(&new.info.name) {
            return write_file(path, Some(old), new);
        }
        let renamed = self.free_path(&new.info, Some(path))?;
        fs::rename(path, &renamed)?;
        if let Err(e) = write_file(&renamed, Some(old), new) {
            if let Err(undo) = fs::rename(&renamed, path) {
                crate::log(format_args!(
                    "couldn't rename {} back to {}: {undo}",
                    renamed.display(),
                    path.display()
                ));
            }
            return Err(e);
        }
        self.paths.insert(new.info.id.clone(), renamed);
        Ok(())
    }

    /// Deletes a plan's file (SPEC 15.4).
    pub fn delete(&mut self, plan_id: &str) -> Result<(), Failure> {
        fs::remove_file(&self.paths[plan_id])?;
        self.paths.remove(plan_id);
        Ok(())
    }
}

/// `mybudget-server migrate <file> <version>`: changes a plan file to that
/// schema version, older or newer (SPEC 15.9).
pub fn migrate(file: &Path, version: &str) -> Result<(), String> {
    let target = parse_version(version)
        .ok_or_else(|| format!("the version must be an integer from 1 to {LATEST}"))?;
    migrate_file(file, target).map_err(|e| format!("can't migrate {}: {e}", file.display()))
}

/// A `<version>` argument (SPEC 15.9), if it names one of the versions the
/// server has. It's written in plain decimal digits: no sign, white space or
/// leading zero.
fn parse_version(text: &str) -> Option<usize> {
    if !text.bytes().all(|b| b.is_ascii_digit()) || text.starts_with('0') {
        return None;
    }
    text.parse().ok().filter(|v| (1..=LATEST).contains(v))
}

/// Changes a file the server can read to `target`, in one transaction; any
/// other file is left as it was.
fn migrate_file(file: &Path, target: usize) -> Result<(), Failure> {
    read_plan_file(file, upgrade)?;
    Ok(migrations().to_version(&mut connect(file)?, target)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new file upgraded to the latest version is at `LATEST`, so the
    /// constant names the last migration (SPEC 15.8).
    #[test]
    fn latest_is_the_last_migration() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrations().to_latest(&mut conn).unwrap();
        assert_eq!(schema_version(&conn).unwrap(), LATEST);
    }

    /// The checks refuse what the server never writes, such as a date that
    /// isn't real or a currency in lower case (SPEC 3.8, 3.9, 4.1), and take
    /// what it writes.
    #[test]
    fn checks_refuse_values_the_server_never_writes() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrations().to_latest(&mut conn).unwrap();
        conn.execute_batch(
            "INSERT INTO plan VALUES ('p', 'Household', 'USD', 1); \
             INSERT INTO account (id, name, type, closed, note) \
             VALUES (10, 'Checking', 'checking', 0, NULL);",
        )
        .unwrap();
        for sql in [
            "INSERT INTO plan VALUES ('q', 'Other', 'usd', 1)",
            "INSERT INTO plan VALUES ('q', 'Other', 'US', 1)",
            "INSERT INTO account (id, name, type, closed, note) \
             VALUES (11, 'Savings', 'Checking', 0, NULL)",
            "INSERT INTO account (id, name, type, closed, note) \
             VALUES (11, '', 'checking', 0, NULL)",
            "INSERT INTO transactions (id, account_id, date, amount, cleared, approved) \
             VALUES (1, 10, '2026-02-30', 0, 'uncleared', 0)",
            "INSERT INTO transactions (id, account_id, date, amount, cleared, approved) \
             VALUES (1, 10, '2026-10-05', 0, 'uncleared', 2)",
            "INSERT INTO transactions (id, account_id, date, amount, cleared, approved) \
             VALUES ('t', 10, '2026-10-05', 0, 'uncleared', 0)",
            "INSERT INTO assignment_history (id, category_id, month, date, amount) \
             VALUES (1, 1, '2026-13', '2026-10-01', 0)",
            "INSERT INTO import_file_hash (sha256) VALUES ('ABC')",
        ] {
            assert!(conn.execute(sql, []).is_err(), "accepted: {sql}");
        }
        conn.execute_batch(
            "INSERT INTO transactions (id, account_id, date, amount, cleared, approved) \
             VALUES (1, 10, '2026-10-05', 0, 'uncleared', 0); \
             INSERT INTO assignment_history (id, category_id, month, date, amount) \
             VALUES (1, 1, '2026-10', '2026-10-01', 5);",
        )
        .unwrap();
    }

    /// A version 4 file with a transaction in an account it doesn't have
    /// doesn't upgrade, and stays at version 4 (SPEC 15.7, 15.8).
    #[test]
    fn a_version_4_file_with_a_broken_link_does_not_upgrade() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrations().to_version(&mut conn, 4).unwrap();
        conn.execute_batch(
            "INSERT INTO transactions (id, position, account_id, date, amount, cleared, approved) \
             VALUES ('t', 1, 'no-such-account', '2026-10-01', 0, 'uncleared', 0);",
        )
        .unwrap();
        assert!(migrations().to_latest(&mut conn).is_err());
        assert_eq!(schema_version(&conn).unwrap(), 4);
    }

    /// Every object in a database's `sqlite_master`, with its SQL.
    fn schema(conn: &Connection) -> Vec<(String, String, String, Option<String>)> {
        conn.prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    /// A new plan file has the schema that migrating an empty file to the
    /// latest version gives, and the same schema version, so the copy made for
    /// each new file can't drift from the migrations (SPEC 15.8).
    #[test]
    fn a_new_plan_file_has_the_schema_of_a_migrated_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let (mut files, _) = PlanFiles::open(dir.path()).unwrap();
        let plan = Plan::new("Household".into(), "USD".into(), 1);
        files.create(&plan).unwrap();
        let created = connect(&files.paths[&plan.info.id]).unwrap();

        let empty = dir.path().join("empty.sqlite");
        let mut migrated = Connection::open(&empty).unwrap();
        migrations().to_latest(&mut migrated).unwrap();

        assert_eq!(schema(&created), schema(&migrated));
        assert_eq!(schema_version(&created).unwrap(), LATEST);
        assert_eq!(schema_version(&migrated).unwrap(), LATEST);
    }
}
