//! Months and Ready to Assign (SPEC 11), with credit cards (SPEC 12) and
//! cards in credit, whose lines are cut first (SPEC 20).
//!
//! Uncategorized transactions are the lines of one more user category,
//! Uncategorized, whose `assigned` is always 0 (SPEC 16.2). Figures are kept
//! by [`Key`], which is `None` for it.
//!
//! Everything is sparse: only months with an assignment, a line or income
//! are stored, and the figures for any other month follow from those.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use crate::calendar::Month;
use crate::cut::{CutLines, Parts, cut_lines};
use crate::model::{Assigned, Plan, READY_TO_ASSIGN, Target, Transaction};

/// Whose figures these are: a category's id, or [`UNCATEGORIZED`].
type Key<'a> = Option<&'a str>;

/// Uncategorized (SPEC 16.2), which has no id: its entry's `category_id` is
/// `null` (SPEC 16.3).
const UNCATEGORIZED: Key = None;

/// A category's figures for one month (SPEC 11.3, 16.3).
#[derive(Serialize)]
pub struct Entry {
    pub category_id: Option<String>,
    pub assigned: i64,
    pub activity: i64,
    pub available: i64,
    pub cash_overspending: i64,
    pub credit_overspending: i64,
    /// The target that applies this month, when its due date is and how
    /// much more it asks to assign; all `None` without one (SPEC 18.5).
    pub target: Option<Target>,
    pub due: Option<String>,
    pub underfunded: Option<i64>,
}

/// A month's figures (SPEC 11.6, 11.7).
#[derive(Serialize)]
pub struct MonthView {
    month: Month,
    income: i64,
    cash_advances: i64,
    assigned: i64,
    activity: i64,
    cash_overspending_last_month: i64,
    left_over_from_last_month: i64,
    assigned_in_future: i64,
    ready_to_assign: i64,
    /// The sum of its categories' `underfunded` (SPEC 18.6).
    underfunded: i64,
    uncategorized: Entry,
    categories: Vec<Entry>,
}

/// What a category carries into a month from the month before: its
/// `available` if positive, and 0 if not (SPEC 11.4).
fn carryover(available_before: i64) -> i64 {
    available_before.max(0)
}

/// A category's settled figures for a month in which it has any.
#[derive(Default, Clone, Copy)]
struct Cell {
    assigned: i64,
    activity: i64,
    credit_overspending: i64,
}

impl Cell {
    /// `available` = carryover + `assigned` + `activity` (SPEC 11.4).
    fn available(&self, available_before: i64) -> i64 {
        carryover(available_before) + self.assigned + self.activity
    }

    /// The overspending not spent on credit (SPEC 11.5).
    fn cash_overspending(&self, available: i64) -> i64 {
        (-available).max(0) - self.credit_overspending
    }
}

/// A user category's raw figures for a month, before credit funding is
/// worked out (SPEC 12.2).
#[derive(Default)]
struct Raw {
    assigned: i64,
    /// The sum of its cash parts: its lines in cash accounts, and the cash
    /// parts of its lines in credit accounts (SPEC 20.2).
    cash: i64,
    /// net(K) per credit account, keyed by the account's creation order: the
    /// sum of the credit parts of its lines in K.
    credit: BTreeMap<usize, i64>,
}

/// Adds `amount` to `month`'s entry in `map`.
fn add_to(map: &mut BTreeMap<Month, i64>, month: Month, amount: i64) {
    *map.entry(month).or_insert(0) += amount;
}

/// A month map holding a category's assigned amounts (SPEC 11.2), each put
/// in place by `field`.
fn with_assigned<T: Default>(
    assigned: &Assigned,
    category_id: &str,
    field: impl Fn(&mut T) -> &mut i64,
) -> BTreeMap<Month, T> {
    let mut map: BTreeMap<Month, T> = BTreeMap::new();
    for (&m, &a) in assigned.get(category_id).into_iter().flatten() {
        *field(map.entry(m).or_default()) = a;
    }
    map
}

/// The plan's months, computed from its assignments and lines.
pub struct Budget<'a> {
    plan: &'a Plan,
    /// Per category, the months it has an assignment or activity in.
    cells: HashMap<Key<'a>, BTreeMap<Month, Cell>>,
    /// Income by month (SPEC 11.6).
    income: BTreeMap<Month, i64>,
    /// Cash advances by month (SPEC 12.5).
    cash_advances: BTreeMap<Month, i64>,
}

/// A plan's lines, gathered by category and month (SPEC 11.1, 12.5).
struct Lines<'a> {
    /// Per user category, Uncategorized included, its raw figures by month.
    raw: HashMap<Key<'a>, BTreeMap<Month, Raw>>,
    /// Payment categories' activity, by account index and month.
    payment_activity: HashMap<usize, BTreeMap<Month, i64>>,
    income: BTreeMap<Month, i64>,
    cash_advances: BTreeMap<Month, i64>,
}

impl<'a> Lines<'a> {
    fn gather(plan: &'a Plan, assigned: &Assigned, cut: &CutLines<'a>) -> Self {
        let raw = plan
            .categories
            .values()
            .filter(|c| c.payment_account_id.is_none())
            .map(|c| {
                (
                    Some(c.id.as_str()),
                    with_assigned(assigned, &c.id, |r: &mut Raw| &mut r.assigned),
                )
            })
            .chain([(UNCATEGORIZED, BTreeMap::new())])
            .collect();
        let mut lines = Self {
            raw,
            payment_activity: HashMap::new(),
            income: BTreeMap::new(),
            cash_advances: BTreeMap::new(),
        };
        for t in plan.transactions.values() {
            lines.add(plan, cut, t);
        }
        lines
    }

    fn add(&mut self, plan: &Plan, cut: &CutLines<'a>, t: &'a Transaction) {
        // Accounts are numbered by creation order, the order credit
        // funding follows.
        let (ai, _, account) = plan
            .accounts
            .get_full(&t.account_id)
            .expect("a transaction's account exists");
        let kind = account.kind;
        // Lines (SPEC 11.1): tracking accounts never affect the plan.
        if !kind.on_budget() {
            return;
        }
        let month = Month::of_date(&t.date);
        let parts = cut
            .get(t.id.as_str())
            .expect("an on-budget transaction has its parts (SPEC 20.1)");
        if let Some(other_id) = &t.transfer_account_id
            && kind.is_credit()
        {
            let other = plan
                .accounts
                .get(other_id)
                .expect("a transfer's other account exists")
                .kind;
            if other.is_cash() {
                // The credit part decides (SPEC 20.3, 12.5): a positive one
                // is a payment, a negative one a cash advance.
                let credit = parts[0].credit;
                if credit > 0 {
                    add_to(self.payment_activity.entry(ai).or_default(), month, -credit);
                } else {
                    add_to(&mut self.cash_advances, month, -credit);
                }
            } else if other.is_credit() && t.amount > 0 {
                // Between two cards, counted once from the receiving half
                // (SPEC 20.4): n is how much money in credit the two gained.
                let other_half = t
                    .transfer_transaction_id
                    .as_deref()
                    .expect("a transfer has its other half");
                let n = parts[0].cash + cut[other_half][0].cash;
                if n > 0 {
                    add_to(&mut self.cash_advances, month, n);
                } else if n < 0 {
                    add_to(self.payment_activity.entry(ai).or_default(), month, n);
                }
            }
        }
        let mut line = |category: Key<'a>, part: Parts| {
            if category == Some(READY_TO_ASSIGN) {
                // Only the cash part is income; a credit part changes nothing
                // (SPEC 20.2, 12.6).
                add_to(&mut self.income, month, part.cash);
            } else if let Some(map) = self.raw.get_mut(&category) {
                let r = map.entry(month).or_default();
                r.cash += part.cash;
                if part.credit != 0 {
                    *r.credit.entry(ai).or_insert(0) += part.credit;
                }
            }
        };
        if !t.subtransactions.is_empty() {
            for (s, &part) in t.subtransactions.iter().zip(parts) {
                line(Some(&s.category_id), part);
            }
        } else if t.category_id.is_some() || plan.is_uncategorized(t) {
            line(t.category_id.as_deref(), parts[0]);
        }
    }

    /// Settles each user category month by month, funding its credit
    /// spending from what it holds (SPEC 12.2, 12.3), and passes the
    /// funded amounts and refunds on to the payment categories (12.4).
    fn settle(&mut self) -> HashMap<Key<'a>, BTreeMap<Month, Cell>> {
        let mut cells = HashMap::new();
        for (&key, months) in &self.raw {
            let mut out = BTreeMap::new();
            let mut available = 0i64;
            for (&m, r) in months {
                let spending: i64 = r.credit.values().map(|&n| (-n).max(0)).sum();
                let refunds: i64 = r.credit.values().map(|&n| n.max(0)).sum();
                let funds = carryover(available) + r.assigned + r.cash + refunds;
                let funded = spending.min(funds.max(0));
                let mut left = funded;
                for (&ai, &net) in &r.credit {
                    let take = (-net).max(0).min(left);
                    left -= take;
                    let delta = take - net.max(0);
                    if delta != 0 {
                        add_to(self.payment_activity.entry(ai).or_default(), m, delta);
                    }
                }
                let activity = r.cash + r.credit.values().sum::<i64>();
                let cell = Cell {
                    assigned: r.assigned,
                    activity,
                    credit_overspending: spending - funded,
                };
                available = cell.available(available);
                out.insert(m, cell);
            }
            cells.insert(key, out);
        }
        cells
    }
}

impl<'a> Budget<'a> {
    pub fn new(plan: &'a Plan) -> Self {
        let assigned = plan.assigned();
        let cut = cut_lines(plan);
        let mut lines = Lines::gather(plan, &assigned, &cut);
        let mut cells = lines.settle();

        // Payment categories (SPEC 12.1, 12.4).
        for c in plan.categories.values() {
            let Some(account_id) = &c.payment_account_id else {
                continue;
            };
            let mut map = with_assigned(&assigned, &c.id, |cell: &mut Cell| &mut cell.assigned);
            let ai = plan
                .accounts
                .get_index_of(account_id)
                .expect("a payment category's account exists");
            for (&m, &a) in lines.payment_activity.get(&ai).into_iter().flatten() {
                map.entry(m).or_default().activity += a;
            }
            cells.insert(Some(c.id.as_str()), map);
        }

        Self {
            plan,
            cells,
            income: lines.income,
            cash_advances: lines.cash_advances,
        }
    }

    /// A category's entry for `month` (SPEC 11.3 to 11.5, 12.1 to 12.3).
    pub fn entry(&self, category_id: &str, month: Month) -> Entry {
        self.entry_of(Some(category_id), month)
    }

    fn entry_of(&self, key: Key, month: Month) -> Entry {
        let cells = self.cells.get(&key);
        // Months without figures between those with them just carry
        // `available` over (SPEC 11.4).
        let before = cells
            .into_iter()
            .flat_map(|c| c.range(..month))
            .fold(0, |a, (_, cell)| cell.available(a));
        let cell = cells
            .and_then(|c| c.get(&month))
            .copied()
            .unwrap_or_default();
        let available = cell.available(before);
        // Uncategorized has no target (SPEC 18.5).
        let target = key.and_then(|id| {
            self.plan
                .categories
                .get(id)
                .expect("entries are for the plan's categories")
                .target_in(month)
        });
        Entry {
            category_id: key.map(str::to_owned),
            assigned: cell.assigned,
            activity: cell.activity,
            available,
            cash_overspending: cell.cash_overspending(available),
            credit_overspending: cell.credit_overspending,
            target: target.cloned(),
            due: target.map(|t| month.date_on(t.goal.by_date)),
            underfunded: target.map(|t| t.goal.underfunded(carryover(before), cell.assigned)),
        }
    }

    /// Total cash overspending by month, over every category, Uncategorized
    /// included (SPEC 16.2).
    fn cash_overspending(&self) -> BTreeMap<Month, i64> {
        let mut out = BTreeMap::new();
        for cells in self.cells.values() {
            let mut available = 0i64;
            for (&m, cell) in cells {
                available = cell.available(available);
                let cash = cell.cash_overspending(available);
                if cash != 0 {
                    *out.entry(m).or_insert(0) += cash;
                }
            }
        }
        out
    }

    /// net(M) = income + cash advances - assigned, by month (SPEC 11.7).
    fn net(&self) -> BTreeMap<Month, i64> {
        let mut net = self.income.clone();
        for (&m, &a) in &self.cash_advances {
            *net.entry(m).or_insert(0) += a;
        }
        for cells in self.cells.values() {
            for (&m, cell) in cells {
                *net.entry(m).or_insert(0) -= cell.assigned;
            }
        }
        net
    }

    /// The month's view (SPEC 11.6, 11.7).
    pub fn month(&self, month: Month) -> MonthView {
        let mut assigned = 0i64;
        let mut activity = 0i64;
        let mut underfunded = 0i64;
        let mut categories = Vec::new();
        for c in self
            .plan
            .groups
            .keys()
            .flat_map(|g| self.plan.group_categories(g))
        {
            let e = self.entry(&c.id, month);
            assigned += e.assigned;
            if c.payment_account_id.is_none() {
                activity += e.activity;
            }
            underfunded += e.underfunded.unwrap_or(0);
            categories.push(e);
        }
        // Uncategorized counts in the month's activity (SPEC 16.2).
        let uncategorized = self.entry_of(UNCATEGORIZED, month);
        activity += uncategorized.activity;

        let overspending = self.cash_overspending();
        let net = self.net();
        let last_month = month.prev();
        let cash_overspending_last_month = overspending.get(&last_month).copied().unwrap_or(0);
        let left_over_from_last_month = net.range(..month).map(|(_, n)| n).sum::<i64>()
            - overspending
                .range(..last_month)
                .map(|(_, o)| o)
                .sum::<i64>();
        let net_m = net.get(&month).copied().unwrap_or(0);
        let pool = left_over_from_last_month + net_m - cash_overspending_last_month;

        let mut running = 0i64;
        let mut shortfall = 0i64;
        for (_, n) in net.range(month.next()..) {
            running += n;
            shortfall = shortfall.max(-running);
        }
        let assigned_in_future = if pool < 0 { 0 } else { pool.min(shortfall) };

        MonthView {
            month,
            income: self.income.get(&month).copied().unwrap_or(0),
            cash_advances: self.cash_advances.get(&month).copied().unwrap_or(0),
            assigned,
            activity,
            cash_overspending_last_month,
            left_over_from_last_month,
            assigned_in_future,
            ready_to_assign: pool - assigned_in_future,
            underfunded,
            uncategorized,
            categories,
        }
    }
}
