//! Pending imports (SPEC 19), and the file each import or preview reads
//! (SPEC 17.1), with the preview's outcomes (SPEC 17.16).

mod common;

use common::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// A server with a plan and a Checking account, on 2026-11-05 (SPEC 18.1).
struct Fx {
    s: Server,
    p: String,
    checking: String,
}

impl Fx {
    fn new() -> Self {
        let s = start_with(|c| {
            c.env("MYBUDGET_TODAY", "2026-11-05");
        });
        let p = new_plan(&s);
        let body = json!({"name": "Checking", "type": "checking",
                          "starting_balance": 2_500_000, "starting_date": "2026-10-01"});
        let checking = id(&expect(
            post(&s, &format!("/plans/{p}/accounts"), &body.to_string()),
            201,
        ));
        Self { s, p, checking }
    }

    fn path(&self, rest: &str) -> String {
        format!("/plans/{}/{rest}", self.p)
    }

    fn read(&self, rest: &str) -> Resp {
        get(&self.s, &self.path(rest))
    }

    fn write(&self, rest: &str, body: &Value) -> Resp {
        post(&self.s, &self.path(rest), &body.to_string())
    }

    /// Adds `file` as a pending import named October.ofx.
    fn add(&self, file: &str, account: Option<&str>) -> Resp {
        self.write(
            "pending-imports",
            &json!({"file": encode(file.as_bytes()), "file_name": "October.ofx",
                    "account_id": account}),
        )
    }
}

fn pending_ids(listed: &Value) -> Vec<&str> {
    listed
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap())
        .collect()
}

#[test]
fn a_pending_import_is_added_listed_previewed_and_imported() {
    let f = Fx::new();
    let added = expect(f.add(FILE, Some(&f.checking)), 201);
    let digest = Sha256::digest(FILE.as_bytes());
    assert_eq!(added["file_name"], "October.ofx");
    assert_eq!(added["account_id"], f.checking.as_str());
    assert_eq!(added["received"], "2026-11-05");
    assert_eq!(added["sha256"], format!("{digest:x}"));
    assert_eq!(added["transaction_count"], 3);
    let pending = id(&added);

    assert_eq!(expect(f.read("pending-imports"), 200), json!([added]));
    assert_eq!(
        expect(f.read(&format!("pending-imports/{pending}")), 200),
        added
    );

    // Previewed by its id, it reads the same file (SPEC 17.1).
    let statements = json!([{"account_id": f.checking}]);
    let by_id = expect(
        f.write(
            "imports/preview",
            &json!({"pending_import_id": pending, "statements": statements}),
        ),
        200,
    );
    let by_file = expect(
        f.write(
            "imports/preview",
            &json!({"file": encode(FILE.as_bytes()), "statements": statements}),
        ),
        200,
    );
    assert_eq!(by_id, by_file);

    // Importing it deletes it (SPEC 19.3).
    let imported = expect(
        f.write(
            "imports",
            &json!({"pending_import_id": pending, "statements": statements}),
        ),
        200,
    );
    assert_eq!(
        imported["statements"][0]["imported"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(expect(f.read("pending-imports"), 200), json!([]));

    // Its fingerprint stays had (SPEC 19.4), so the file can't be added again.
    err(&f.add(FILE, None), 409);
}

#[test]
fn the_file_comes_in_one_field_or_the_other() {
    let f = Fx::new();
    let pending = id(&expect(f.add(FILE, None), 201));
    let statements = json!([{"account_id": f.checking}]);
    let file = encode(FILE.as_bytes());
    let bodies = [
        json!({"statements": statements}),
        json!({"file": file, "pending_import_id": pending, "statements": statements}),
        json!({"file": null, "statements": statements}),
        json!({"pending_import_id": null, "file": file, "statements": statements}),
        json!({"pending_import_id": "no-such-import", "statements": statements}),
    ];
    for body in &bodies {
        err(&f.write("imports/preview", body), 400);
        err(&f.write("imports", body), 400);
    }
    // Nothing was imported, so the pending import is still there.
    assert_eq!(
        pending_ids(&expect(f.read("pending-imports"), 200)),
        [pending.as_str()]
    );
}

#[test]
fn pending_imports_are_listed_oldest_first_and_dismissed_alone() {
    let f = Fx::new();
    let first = id(&expect(f.add(FILE, None), 201));
    let second = id(&expect(f.add(&FILE.replace("ACME", "ACMX"), None), 201));
    assert_eq!(
        pending_ids(&expect(f.read("pending-imports"), 200)),
        [first.as_str(), second.as_str()]
    );

    let dismissed = delete(&f.s, &f.path(&format!("pending-imports/{first}")));
    assert_eq!(dismissed.status, 204);
    assert!(dismissed.body.is_empty());
    assert_eq!(
        pending_ids(&expect(f.read("pending-imports"), 200)),
        [second.as_str()]
    );
    err(&f.read(&format!("pending-imports/{first}")), 404);
    err(
        &delete(&f.s, &f.path(&format!("pending-imports/{first}"))),
        404,
    );
    // A dismissed file stays had (SPEC 19.4).
    err(&f.add(FILE, None), 409);
}

#[test]
fn a_bad_pending_import_is_refused_and_nothing_is_added() {
    let f = Fx::new();
    err(&f.add("not OFX", None), 400);
    err(&f.add(FILE, Some("no-such-account")), 400);
    let encoded = encode(FILE.as_bytes());
    for name in [String::new(), "x".repeat(256)] {
        let body = json!({"file": encoded, "file_name": name});
        err(&f.write("pending-imports", &body), 400);
    }
    err(&f.write("pending-imports", &json!({"file": encoded})), 400);
    assert_eq!(expect(f.read("pending-imports"), 200), json!([]));
}

#[test]
fn deleting_an_account_clears_the_pending_imports_that_named_it() {
    let f = Fx::new();
    // An account with no transactions can be deleted (SPEC 5.9).
    let old = id(&expect(
        f.write("accounts", &json!({"name": "Old", "type": "checking"})),
        201,
    ));
    let pending = id(&expect(f.add(FILE, Some(&old)), 201));
    let deleted = delete(&f.s, &f.path(&format!("accounts/{old}")));
    assert_eq!(deleted.status, 204, "{}", deleted.body);
    let listed = expect(f.read(&format!("pending-imports/{pending}")), 200);
    assert_eq!(listed["account_id"], Value::Null);
}

/// The outcome of each of the first statement's transactions in a preview.
fn outcomes(preview: &Value) -> Vec<Value> {
    preview["statements"][0]["transactions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["outcome"].clone())
        .collect()
}

#[test]
fn a_preview_given_statements_says_what_the_import_would_do() {
    let f = Fx::new();
    let shop = expect(
        f.write(
            "transactions",
            &json!({"account_id": f.checking, "date": "2026-10-04", "amount": -120_000,
                    "payee_name": "Corner Shop", "memo": "weekly shop"}),
        ),
        201,
    );
    let statements = json!([{"account_id": f.checking}]);
    let body = json!({"file": encode(FILE.as_bytes()), "statements": statements});

    let preview = expect(f.write("imports/preview", &body), 200);
    assert_eq!(
        outcomes(&preview),
        [
            json!({"status": "matched", "transaction_id": shop["id"]}),
            json!({"status": "new", "transaction_id": null}),
            json!({"status": "new", "transaction_id": null}),
        ]
    );

    // The preview changed nothing: the import matches and creates as it says.
    let imported = expect(f.write("imports", &body), 200);
    let entry = &imported["statements"][0];
    assert_eq!(entry["matched"][0]["id"], shop["id"]);
    assert_eq!(entry["imported"].as_array().unwrap().len(), 2);

    let again = expect(f.write("imports/preview", &body), 200);
    assert_eq!(
        outcomes(&again),
        [
            json!({"status": "duplicate", "transaction_id": shop["id"]}),
            json!({"status": "duplicate", "transaction_id": entry["imported"][0]["id"]}),
            json!({"status": "duplicate", "transaction_id": entry["imported"][1]["id"]}),
        ]
    );
}

#[test]
fn a_match_uses_the_amount_the_options_give() {
    let f = Fx::new();
    let shop = expect(
        f.write(
            "transactions",
            &json!({"account_id": f.checking, "date": "2026-10-04", "amount": -120_000,
                    "payee_name": "Corner Shop"}),
        ),
        201,
    );
    // The bank writes the purchase as +120.00, so only the flipped amount
    // matches the plan's -120.00 (SPEC 17.8, 17.10).
    let file = encode(FILE.replace("-120.00", "120.00").as_bytes());
    let body = |invert: bool| json!({"file": file, "statements": [{"account_id": f.checking, "invert_amounts": invert}]});
    let flipped = expect(f.write("imports/preview", &body(true)), 200);
    assert_eq!(
        outcomes(&flipped)[0],
        json!({"status": "matched", "transaction_id": shop["id"]})
    );
    let plain = expect(f.write("imports/preview", &body(false)), 200);
    assert_eq!(
        outcomes(&plain)[0],
        json!({"status": "new", "transaction_id": null})
    );

    // The import does what the preview said, with the flipped amount.
    let imported = expect(f.write("imports", &body(true)), 200);
    let matched = &imported["statements"][0]["matched"][0];
    assert_eq!(matched["id"], shop["id"]);
    assert_eq!(matched["amount"], -120_000);
    assert_eq!(matched["import"]["amount"], -120_000);
}

#[test]
fn a_duplicate_of_a_transaction_the_import_creates_has_no_transaction_id() {
    let f = Fx::new();
    // The power bill's FITID is now the payroll's, so the import's second check
    // finds the payroll transaction it creates, which the preview can't name.
    let file = FILE.replace("202610200001", "202610150001");
    let body = json!({"file": encode(file.as_bytes()),
                      "statements": [{"account_id": f.checking}]});
    let preview = expect(f.write("imports/preview", &body), 200);
    assert_eq!(
        outcomes(&preview)[1],
        json!({"status": "new", "transaction_id": null})
    );
    assert_eq!(
        outcomes(&preview)[2],
        json!({"status": "duplicate", "transaction_id": null})
    );
}

#[test]
fn outcomes_are_null_without_statements_or_for_skipped_ones() {
    let f = Fx::new();
    let file = encode(FILE.as_bytes());
    let without = expect(f.write("imports/preview", &json!({"file": file})), 200);
    assert_eq!(outcomes(&without), [Value::Null, Value::Null, Value::Null]);

    let skipped = expect(
        f.write(
            "imports/preview",
            &json!({"file": file, "statements": [null]}),
        ),
        200,
    );
    assert_eq!(outcomes(&skipped), [Value::Null, Value::Null, Value::Null]);

    // Checked whenever it's present: the length and the account (SPEC 3.6, 17.16).
    err(
        &f.write(
            "imports/preview",
            &json!({"file": file, "statements": [null, null]}),
        ),
        400,
    );
    err(
        &f.write(
            "imports/preview",
            &json!({"file": file, "statements": [{"account_id": "no-such-account"}]}),
        ),
        400,
    );
}

#[test]
fn fingerprints_outlive_the_account_and_transactions_they_came_with() {
    let dir = tempfile::tempdir().unwrap();
    let s = start_on(dir.path());
    let p = new_plan(&s);
    let body = json!({"name": "Checking", "type": "checking",
                      "starting_balance": 2_500_000, "starting_date": "2026-10-01"});
    let checking = id(&expect(
        post(&s, &format!("/plans/{p}/accounts"), &body.to_string()),
        201,
    ));
    let import = json!({"file": encode(FILE.as_bytes()), "statements": [{"account_id": checking}]});
    expect(
        post(&s, &format!("/plans/{p}/imports"), &import.to_string()),
        200,
    );
    // An account can be deleted once none of its transactions remain (SPEC 5.9).
    for t in expect(get(&s, &format!("/plans/{p}/transactions")), 200)
        .as_array()
        .unwrap()
    {
        let path = format!("/plans/{p}/transactions/{}", id(t));
        assert_eq!(delete(&s, &path).status, 204);
    }
    let path = format!("/plans/{p}/accounts/{checking}");
    assert_eq!(delete(&s, &path).status, 204);
    drop(s);

    // Still refused after a restart (SPEC 19.4, 15.5).
    let s = start_on(dir.path());
    let add = json!({"file": encode(FILE.as_bytes()), "file_name": "October.ofx"});
    err(
        &post(&s, &format!("/plans/{p}/pending-imports"), &add.to_string()),
        409,
    );
}

#[test]
fn pending_imports_and_fingerprints_persist_and_migrate_to_version_3() {
    let dir = tempfile::tempdir().unwrap();
    let s = start_on(dir.path());
    let p = new_plan(&s);
    let plan_path = format!("/plans/{p}/pending-imports");
    let body = json!({"file": encode(FILE.as_bytes()), "file_name": "October.ofx"});
    let pending = id(&expect(post(&s, &plan_path, &body.to_string()), 201));
    let listed = expect(get(&s, &plan_path), 200);
    drop(s);

    let s = start_on(dir.path());
    assert_eq!(expect(get(&s, &plan_path), 200), listed);
    assert_eq!(pending_ids(&listed), [pending.as_str()]);
    drop(s);

    // Migrating to version 3 drops pending imports and fingerprints (SPEC 19.6).
    let file = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "sqlite"))
        .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mybudget-server"))
        .args(["migrate".as_ref(), file.as_os_str(), "3".as_ref()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let s = start_on(dir.path());
    assert_eq!(expect(get(&s, &plan_path), 200), json!([]));
    // Its fingerprint was dropped with it, so the file can be added again.
    expect(post(&s, &plan_path, &body.to_string()), 201);
}
