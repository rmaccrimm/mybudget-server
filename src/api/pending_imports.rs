//! Pending imports (SPEC 19): files a client hands over to be imported later.

use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};

use crate::AppState;
use crate::api::imports;
use crate::error::ApiError;
use crate::fields::{self, Body};
use crate::json::Json as JsonValue;
use crate::model::{ById, PendingImport, new_id};
use crate::ofx::Statement;

/// Longest file name, in Unicode scalar values (SPEC 19.1).
const MAX_FILE_NAME: usize = 255;

pub async fn list(
    State(state): State<AppState>,
    Path(plan_id): Path<String>,
) -> Result<Response, ApiError> {
    let store = state.store();
    let plan = store.plan(&plan_id)?;
    Ok(Json(plan.pending_imports.values().collect::<Vec<_>>()).into_response())
}

pub async fn get(
    State(state): State<AppState>,
    Path((plan_id, pending_id)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let store = state.store();
    let plan = store.plan(&plan_id)?;
    Ok(Json(plan.pending_imports.by_id(&pending_id)?).into_response())
}

pub async fn create(
    State(state): State<AppState>,
    Path(plan_id): Path<String>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let mut store = state.store();
    let plan = store.plan(&plan_id)?;
    let body = Body::parse(&body)?;
    let file = body.required("file", imports::file)?;
    let file_name = body.required("file_name", file_name)?;
    let account_id = body.nullable("account_id", fields::string)?.or_null();
    if let Some(id) = &account_id {
        plan.accounts.referenced("account_id", id)?;
    }
    // A file the plan has had is refused, and nothing is added (SPEC 19.1).
    if plan.fingerprints.contains(&file.sha256) {
        return Err(ApiError::conflict("this plan has already had this file"));
    }

    let pending = PendingImport {
        id: new_id(),
        file_name,
        account_id,
        received: state.today().to_owned(),
        transaction_count: transaction_count(&file.statements),
        sha256: file.sha256,
        file: file.bytes,
    };
    let id = pending.id.clone();
    store.change_plan(&plan_id, |plan| plan.add_pending_import(pending))?;
    // Answered with what the plan now holds (SPEC 19.1). The change is saved,
    // so from here on nothing can fail (SPEC 3.11).
    let added = store
        .plan(&plan_id)
        .expect("the plan was just changed")
        .pending_imports
        .get(&id)
        .expect("the pending import was just added");
    Ok((StatusCode::CREATED, Json(added)).into_response())
}

/// `DELETE`: dismisses a pending import, changing nothing else (SPEC 19.3).
/// Its fingerprint stays one the plan has had (SPEC 19.4).
pub async fn dismiss(
    State(state): State<AppState>,
    Path((plan_id, pending_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, ApiError> {
    let mut store = state.store();
    store.plan(&plan_id)?.pending_imports.by_id(&pending_id)?;
    store.change_plan(&plan_id, |plan| {
        plan.pending_imports.shift_remove(&pending_id)
    })?;
    Ok(StatusCode::NO_CONTENT)
}

/// A file name of 1 to 255 characters, stored as given (SPEC 19.1). Unlike a
/// name (SPEC 3.9), it may be all white space.
fn file_name(field: &str, v: &JsonValue) -> Result<String, ApiError> {
    let name = fields::string(field, v)?;
    if (1..=MAX_FILE_NAME).contains(&name.chars().count()) {
        return Ok(name);
    }
    Err(ApiError::bad_request(format!(
        "{field} must have 1 to {MAX_FILE_NAME} characters"
    )))
}

/// The `STMTTRN`s in all a file's statements (SPEC 19.1).
fn transaction_count(statements: &[Statement]) -> i64 {
    let count: usize = statements.iter().map(|s| s.transactions.len()).sum();
    i64::try_from(count)
        .expect("a file of at most 16 MiB has fewer transactions than an i64 counts")
}
