//! Credit cards in credit (SPEC 20.1): each line in a credit account is cut
//! where the account's running balance crosses 0, so the part above 0 counts
//! as cash. This is done once for the whole plan, before sections 11 and 12
//! work month by month.

use std::collections::HashMap;

use crate::ids::{AccountId, TransactionId};
use crate::model::{AccountType, Plan, Transaction};

/// A line's two parts (SPEC 20.1), which add up to its amount. A line in a
/// cash account is all cash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parts {
    pub cash: i64,
    pub credit: i64,
}

/// The parts of every transaction in an on-budget account, by transaction id:
/// one entry for a transaction, and one per subtransaction in order for a
/// split (SPEC 10.3). Tracking accounts' transactions have none.
pub type CutLines = HashMap<TransactionId, Vec<Parts>>;

/// Cuts the lines of every credit account (SPEC 20.1). Transactions are taken
/// by date, and within a date in the order they were made (SPEC 8.5), so the
/// running balances follow the order the plan's lines are listed in.
pub fn cut_lines(plan: &Plan) -> CutLines {
    // A stable sort keeps a date's transactions in the order they were made.
    let mut by_date: Vec<&Transaction> = plan.transactions.values().collect();
    by_date.sort_by(|a, b| a.date.cmp(&b.date));

    let mut balances: HashMap<AccountId, i64> = HashMap::new();
    let mut lines = CutLines::new();
    for t in by_date {
        let kind = plan
            .accounts
            .get(&t.account_id)
            .expect("a transaction's account exists")
            .kind;
        if !kind.on_budget() {
            continue;
        }
        let balance = balances.entry(t.account_id).or_insert(0);
        let parts = if t.subtransactions.is_empty() {
            vec![cut(kind, balance, t.amount)]
        } else {
            t.subtransactions
                .iter()
                .map(|s| cut(kind, balance, s.amount))
                .collect()
        };
        lines.insert(t.id, parts);
    }
    lines
}

/// Cuts a line of `amount` in an account of `kind` whose running balance is
/// `balance` (SPEC 20.1), and moves the balance by it. The part of a move from
/// `b` to `b + a` above 0 is `max(0, b + a) - max(0, b)`, the cash part; the
/// rest is the credit part.
fn cut(kind: AccountType, balance: &mut i64, amount: i64) -> Parts {
    if !kind.is_credit() {
        return Parts {
            cash: amount,
            credit: 0,
        };
    }
    let before = *balance;
    *balance += amount;
    let cash = (before + amount).max(0) - before.max(0);
    Parts {
        cash,
        credit: amount - cash,
    }
}
