//! Importing OFX files (SPEC 17.1, 17.6, 17.7, 17.16). The file comes either
//! in the request or as one of the plan's pending imports (SPEC 19).

use std::collections::HashSet;

use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Serialize;

use crate::AppState;
use crate::error::ApiError;
use crate::fields::{self, Body};
use crate::ids::{AccountId, PendingImportId, TransactionId};
use crate::import::{
    Duplicate, ImportOptions, Outcome, StatementRequest, StatementResult, fingerprint, import_ids,
};
use crate::json::Json as JsonValue;
use crate::model::{BankData, ById, Plan, Transaction};
use crate::ofx::{self, BankTransaction, Statement};

/// A file as 17.1 gives it, read.
pub struct OfxFile {
    /// The bytes it decodes to.
    pub bytes: Vec<u8>,
    /// Its fingerprint (SPEC 19.4).
    pub sha256: String,
    pub statements: Vec<Statement>,
}

/// `file`: an OFX file in base64, with RFC 4648's standard alphabet, `=`
/// padding and no white space (SPEC 17.1), read.
pub fn file(field: &str, v: &JsonValue) -> Result<OfxFile, ApiError> {
    let bytes = STANDARD
        .decode(fields::string(field, v)?)
        .map_err(|e| ApiError::bad_request(format!("{field} isn't base64: {e}")))?;
    let statements =
        ofx::read(&bytes).map_err(|e| ApiError::bad_request(format!("{field} isn't OFX: {e}")))?;
    Ok(OfxFile {
        sha256: fingerprint(&bytes),
        bytes,
        statements,
    })
}

/// What an import or preview reads from its file (SPEC 17.1).
struct Input {
    statements: Vec<Statement>,
    /// The file's fingerprint (SPEC 19.4).
    sha256: String,
    /// The pending import the file is, which an import deletes (SPEC 19.3).
    pending_import_id: Option<PendingImportId>,
}

/// The file 17.1 names: `file`, or the file of one of the plan's pending
/// imports, and exactly one of them.
fn read_input(plan: &Plan, body: &Body) -> Result<Input, ApiError> {
    match (
        body.optional("file", file)?,
        body.optional("pending_import_id", fields::id::<PendingImportId>)?,
    ) {
        (Some(file), None) => Ok(Input {
            statements: file.statements,
            sha256: file.sha256,
            pending_import_id: None,
        }),
        (None, Some(id)) => {
            let pending = plan.pending_imports.referenced("pending_import_id", id)?;
            // It was read as OFX when it was added (SPEC 19.1).
            let statements = ofx::read(&pending.file)
                .expect("a pending import's file was read as OFX when it was added");
            Ok(Input {
                statements,
                sha256: pending.sha256.clone(),
                pending_import_id: Some(id),
            })
        }
        _ => Err(ApiError::bad_request(
            "give either file or pending_import_id, exactly one of them",
        )),
    }
}

// ---------------------------------------------------------------------------
// Statements

/// An entry of `statements`: `null` to skip a statement, or how to import it
/// (SPEC 17.7).
fn statement_request(
    plan: &Plan,
    field: &str,
    v: &JsonValue,
) -> Result<Option<StatementRequest>, ApiError> {
    if *v == JsonValue::Null {
        return Ok(None);
    }
    let entry = Body::object(field, v)?;
    let account_id = entry.required("account_id", fields::id::<AccountId>)?;
    plan.accounts.referenced("account_id", account_id)?;
    Ok(Some(StatementRequest {
        options: ImportOptions {
            account_id,
            swap_payee_memo: entry
                .optional("swap_payee_memo", fields::boolean)?
                .unwrap_or(false),
            invert_amounts: entry
                .optional("invert_amounts", fields::boolean)?
                .unwrap_or(false),
        },
        not_duplicates: entry
            .optional("not_duplicates", |f, v| fields::array(f, v, fields::string))?
            .map(HashSet::from_iter)
            .unwrap_or_default(),
    }))
}

/// `statements` (SPEC 17.7, 17.16): one entry for each of the file's
/// statements.
fn statement_requests(
    plan: &Plan,
    field: &str,
    v: &JsonValue,
) -> Result<Vec<Option<StatementRequest>>, ApiError> {
    fields::array(field, v, |f, v| statement_request(plan, f, v))
}

/// Checks there is one entry for each of the file's statements (SPEC 17.7,
/// 17.16).
fn check_entries(
    requests: &[Option<StatementRequest>],
    statements: &[Statement],
) -> Result<(), ApiError> {
    if requests.len() == statements.len() {
        return Ok(());
    }
    Err(ApiError::bad_request(format!(
        "statements must have one entry for each of the file's {} statements",
        statements.len()
    )))
}

// ---------------------------------------------------------------------------
// Preview

#[derive(Serialize)]
struct Preview<'a> {
    statements: Vec<StatementPreview<'a>>,
}

/// A statement as SPEC 17.6 shows it.
#[derive(Serialize)]
struct StatementPreview<'a> {
    #[serde(flatten)]
    statement: &'a Statement,
    account_id: Option<AccountId>,
    swap_payee_memo: bool,
    invert_amounts: bool,
    transactions: Vec<TransactionPreview<'a>>,
}

#[derive(Serialize)]
struct TransactionPreview<'a> {
    import_id: String,
    #[serde(flatten)]
    transaction: &'a BankTransaction,
    outcome: Option<OutcomePreview>,
}

/// What importing a bank transaction would do (SPEC 17.16).
#[derive(Serialize)]
struct OutcomePreview {
    status: &'static str,
    transaction_id: Option<TransactionId>,
}

impl OutcomePreview {
    fn of(outcome: &Outcome) -> Self {
        let (status, transaction_id) = match outcome {
            Outcome::Imported(_) => ("new", None),
            Outcome::Matched(id) => ("matched", Some(*id)),
            Outcome::Duplicate(duplicate) => ("duplicate", duplicate.transaction_id),
            Outcome::BeforeStart(_) => ("before_start", None),
        };
        Self {
            status,
            transaction_id,
        }
    }
}

impl<'a> StatementPreview<'a> {
    /// `result` is what importing the statement would do, when the preview
    /// was given `statements` (SPEC 17.16), and `None` otherwise.
    fn new(plan: &'a Plan, statement: &'a Statement, result: Option<&StatementResult>) -> Self {
        let remembered = plan.remembered(statement);
        Self {
            statement,
            account_id: remembered.map(|o| o.account_id),
            swap_payee_memo: remembered.is_some_and(|o| o.swap_payee_memo),
            invert_amounts: remembered.is_some_and(|o| o.invert_amounts),
            transactions: import_ids(statement)
                .into_iter()
                .zip(&statement.transactions)
                .enumerate()
                .map(|(i, (import_id, transaction))| TransactionPreview {
                    import_id,
                    transaction,
                    outcome: result.map(|r| OutcomePreview::of(&r.outcomes[i])),
                })
                .collect(),
        }
    }
}

pub async fn preview(
    State(state): State<AppState>,
    Path(plan_id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let store = state.store();
    let plan = store.plan(&plan_id)?;
    let body = Body::parse(&body)?;
    let input = read_input(plan, &body)?;
    // Without `statements` there's no dry run, so there are no outcomes
    // (SPEC 17.16).
    let results: Vec<Option<StatementResult>> =
        match body.optional("statements", |f, v| statement_requests(plan, f, v))? {
            Some(requests) => {
                check_entries(&requests, &input.statements)?;
                plan.dry_run(&input.statements, requests)
            }
            None => input.statements.iter().map(|_| None).collect(),
        };
    let preview = Preview {
        statements: input
            .statements
            .iter()
            .zip(&results)
            .map(|(statement, result)| StatementPreview::new(plan, statement, result.as_ref()))
            .collect(),
    };
    // Serialized here, while the plan it borrows from is locked.
    Ok(Json(preview).into_response())
}

// ---------------------------------------------------------------------------
// Import

#[derive(Serialize)]
struct Imported {
    statements: Vec<Option<StatementImported>>,
}

/// What importing a statement did (SPEC 17.7).
#[derive(Serialize)]
struct StatementImported {
    account_id: AccountId,
    imported: Vec<Transaction>,
    matched: Vec<Transaction>,
    duplicates: Vec<Duplicate>,
    before_start: Vec<BankData>,
}

impl StatementImported {
    /// The transactions it created and matched, as they are after the whole
    /// import (SPEC 17.7).
    fn new(plan: &Plan, result: StatementResult) -> Self {
        let mut imported = Vec::new();
        let mut matched = Vec::new();
        let mut duplicates = Vec::new();
        let mut before_start = Vec::new();
        for outcome in result.outcomes {
            match outcome {
                Outcome::Imported(id) => imported.push(plan.transactions[&id].clone()),
                Outcome::Matched(id) => matched.push(plan.transactions[&id].clone()),
                Outcome::Duplicate(duplicate) => duplicates.push(duplicate),
                Outcome::BeforeStart(data) => before_start.push(data),
            }
        }
        Self {
            account_id: result.account_id,
            imported,
            matched,
            duplicates,
            before_start,
        }
    }
}

pub async fn import(
    State(state): State<AppState>,
    Path(plan_id): Path<String>,
    body: Bytes,
) -> Result<impl IntoResponse, ApiError> {
    let mut store = state.store();
    let plan = store.plan(&plan_id)?;
    let body = Body::parse(&body)?;
    let Input {
        statements,
        sha256,
        pending_import_id,
    } = read_input(plan, &body)?;
    let requests = body.required("statements", |f, v| statement_requests(plan, f, v))?;
    check_entries(&requests, &statements)?;

    // Everything is checked: from here on only the save can fail
    // (SPEC 3.11, 15.10).
    let imported = store.change_plan(&plan_id, |plan| {
        let results = plan.import(&statements, requests);
        // Every import that succeeds records its file (SPEC 19.4), and a
        // pending import given is deleted (SPEC 19.3).
        plan.fingerprints.insert(sha256);
        if let Some(id) = pending_import_id {
            plan.pending_imports.shift_remove(&id);
        }
        let plan: &Plan = plan;
        Imported {
            statements: results
                .into_iter()
                .map(|result| result.map(|r| StatementImported::new(plan, r)))
                .collect(),
        }
    })?;
    Ok(Json(imported))
}
