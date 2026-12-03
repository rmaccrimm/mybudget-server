//! Files the server skipped at startup (SPEC 15.12).

use axum::{Json, extract::State};

use crate::AppState;
use crate::persistence::SkippedFile;

pub async fn list(State(state): State<AppState>) -> Json<Vec<SkippedFile>> {
    Json(state.store().skipped().to_vec())
}
