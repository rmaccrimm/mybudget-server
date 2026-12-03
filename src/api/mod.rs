//! Request handlers, one module per resource. Each takes the store's lock,
//! finds the path's objects first (404), then checks the body (400), then
//! conflicts (409), and only then changes anything (SPEC 3.4, 3.11), through
//! the store, which saves the change before making it (SPEC 15.10).

pub mod accounts;
pub mod categories;
pub mod imports;
pub mod months;
pub mod payees;
pub mod pending_imports;
pub mod plans;
pub mod skipped_files;
pub mod transactions;

use crate::error::ApiError;
use crate::ids::Id;

/// An id in a path (SPEC 3.5, 4.5). Text that isn't written as an id of its
/// kind names nothing in the plan, so it's a 404 like one that's missing.
pub fn path_id<I: Id>(text: &str) -> Result<I, ApiError> {
    I::parse(text).ok_or_else(ApiError::not_found)
}

/// An id in a query parameter (SPEC 3.5): one that isn't written as an id of
/// its kind is a 400.
pub fn query_id<I: Id>(key: &str, text: &str) -> Result<I, ApiError> {
    I::parse(text).ok_or_else(|| ApiError::bad_request(format!("{key} must be an id")))
}
