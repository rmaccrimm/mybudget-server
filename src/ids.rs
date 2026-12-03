//! The ids of a plan's objects (SPEC 3.5, 4.5).
//!
//! The model holds each id as the whole number it is. Each kind of object has
//! a type of its own, so an account's id can't be given where a payee's is
//! wanted: the same number can name objects of two kinds. The API writes an id
//! as a JSON integer. It reads one from a body as a JSON integer, and from a
//! path or query parameter as its decimal digits. Both readings go through
//! [`Id::parse`], so a change to that format touches this file alone.
//!
//! Ready to Assign is category 1 like any other number (SPEC 7.7). The
//! category lookups that must refuse it (7.1, 11.2, 13.1) do so because the
//! model doesn't hold that row, not because the number is special here.

use std::fmt::Debug;
use std::hash::Hash;

use serde::{Serialize, Serializer};

/// An object's id in its plan (SPEC 3.5), as the model holds it.
pub trait Id: Copy + Eq + Hash + Debug {
    /// The table the kind is kept in, whose `sqlite_sequence` row holds the
    /// number last handed out (SPEC 3.5).
    const TABLE: &'static str;
    /// The first number a plan hands out of this kind. Lower numbers are kept
    /// for the fixed rows of migration 6 (SPEC 7.7).
    const FIRST: i64 = 1;

    fn number(self) -> i64;
    fn from_number(number: i64) -> Self;

    /// The id `text` names, if it's plain decimal digits with no sign or
    /// leading zero, from 1 up (SPEC 3.5). A body reads a JSON integer through
    /// this too, from its number exactly as written. Any other text names no
    /// object of the plan, so it's a 404 in a path and a 400 in a body
    /// (SPEC 3.4).
    fn parse(text: &str) -> Option<Self> {
        let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        if !digits || text.starts_with('0') {
            return None;
        }
        text.parse().ok().filter(|&n| n >= 1).map(Self::from_number)
    }
}

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident, $table:literal $(, first $first:literal)?) => {
        $(#[$doc])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub struct $name(i64);

        impl Id for $name {
            const TABLE: &'static str = $table;
            $(const FIRST: i64 = $first;)?

            fn number(self) -> i64 {
                self.0
            }

            fn from_number(number: i64) -> Self {
                Self(number)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_i64(self.0)
            }
        }
    };
}

id_type!(
    /// An account (SPEC 5).
    AccountId, "account"
);
id_type!(
    /// A payee, transfer payees included (SPEC 6).
    PayeeId, "payee"
);
id_type!(
    /// A category group (SPEC 7.1). Numbers 1 and 2 are the fixed groups, so
    /// the first one a plan hands out is 3.
    GroupId, "category_group", first 3
);
id_type!(
    /// A category (SPEC 7). Number 1 is Ready to Assign, which transactions
    /// are categorized to (SPEC 7.7), so the first category a plan hands out
    /// is 2.
    CategoryId, "category", first 2
);
id_type!(
    /// A transaction, or a transfer's half (SPEC 8, 9).
    TransactionId, "transactions"
);
id_type!(
    /// A change to a category's assigned amount (SPEC 18.2).
    AssignmentId, "assignment_history"
);
id_type!(
    /// A file handed over to be imported later (SPEC 19.1).
    PendingImportId, "pending_file_import"
);

/// Inflow, the group Ready to Assign is in, which no group lists (SPEC 7.7).
pub const INFLOW_GROUP: GroupId = GroupId(1);
/// The internal group, Credit Card Payments, which every plan has first
/// (SPEC 7.1).
pub const CREDIT_CARD_PAYMENTS_GROUP: GroupId = GroupId(2);
/// Ready to Assign (SPEC 7.7), the category of income.
pub const READY_TO_ASSIGN: CategoryId = CategoryId(1);
