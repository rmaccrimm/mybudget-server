//! The data the server keeps, and its JSON views.
//!
//! Every collection is a [`Table`]: an `IndexMap` from id to object, in list
//! order. `shift_remove` keeps that order when something is deleted. Ids are
//! held as numbers (see [`crate::ids`]), and each kind hands its own out in
//! turn ([`Plan::next_id`]), so an object's id and the order of its table
//! agree: a table kept by id lists its objects in the order they were made.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::calendar::Month;
use crate::error::ApiError;
use crate::ids::{
    AccountId, AssignmentId, CREDIT_CARD_PAYMENTS_GROUP, CategoryId, GroupId, Id, PayeeId,
    PendingImportId, READY_TO_ASSIGN, TransactionId,
};
use crate::import::{ImportOptions, StatementKey};

/// The payee of starting balance transactions (SPEC 5.3).
pub const STARTING_BALANCE_PAYEE: &str = "Starting Balance";
/// The payee of reconciliation adjustments (SPEC 14.2).
pub const RECONCILIATION_PAYEE: &str = "Reconciliation Balance Adjustment";
/// The internal group's name (SPEC 7.1).
pub const CREDIT_CARD_PAYMENTS: &str = "Credit Card Payments";

pub fn transfer_payee_name(account_name: &str) -> String {
    format!("Transfer : {account_name}")
}

/// A new plan's id: a random version 4 UUID in lowercase with hyphens, so ids
/// made by different servers don't collide (SPEC 3.5).
pub fn new_plan_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// An object that is kept by its id.
pub trait Keyed {
    type Key: Id;
    fn key(&self) -> Self::Key;
}

/// Objects by id, in list order.
pub type Table<T> = IndexMap<<T as Keyed>::Key, T>;

/// The next number each kind of object gets, by the table the kind is kept in
/// (SPEC 3.5). Missing kinds start at [`Id::FIRST`].
pub type NextNumbers = HashMap<String, i64>;

/// The index in `table` where an object goes to be at `place` among the
/// objects `is_peer` accepts (SPEC 7.9, 7.10): before the peer at `place`,
/// or after the last peer when there is none at `place` (`place` is `None`,
/// or past the peers), or at the end when there are no peers. The object
/// itself must already be out of `table`.
fn place_index<T: Keyed>(
    table: &Table<T>,
    place: Option<usize>,
    is_peer: impl Fn(&T) -> bool,
) -> usize {
    let peers: Vec<usize> = table
        .values()
        .enumerate()
        .filter(|(_, t)| is_peer(t))
        .map(|(index, _)| index)
        .collect();
    match place.and_then(|p| peers.get(p)) {
        Some(&index) => index,
        None => peers.last().map_or(table.len(), |&last| last + 1),
    }
}

/// Looking up an object named in the path, which is 404 if it doesn't exist
/// (SPEC 3.4).
pub trait ById<T: Keyed> {
    fn by_id(&self, id: T::Key) -> Result<&T, ApiError>;
    /// Looking up an object a body field names, which is 400 if it doesn't
    /// exist (SPEC 3.4).
    fn referenced(&self, field: &str, id: T::Key) -> Result<&T, ApiError>;
}

impl<T: Keyed> ById<T> for Table<T> {
    fn by_id(&self, id: T::Key) -> Result<&T, ApiError> {
        self.get(&id).ok_or_else(ApiError::not_found)
    }

    fn referenced(&self, field: &str, id: T::Key) -> Result<&T, ApiError> {
        self.get(&id).ok_or_else(|| {
            ApiError::bad_request(format!("{field} doesn't name anything in the plan"))
        })
    }
}

// ---------------------------------------------------------------------------
// Entities

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AccountType {
    Checking,
    Savings,
    Cash,
    CreditCard,
    LineOfCredit,
    OtherAsset,
    OtherLiability,
}

impl AccountType {
    pub fn is_credit(self) -> bool {
        matches!(self, Self::CreditCard | Self::LineOfCredit)
    }

    /// Checking, savings and cash accounts. Income counts only in these
    /// (SPEC 11.6); in a credit account `ready_to_assign` doesn't touch the
    /// plan (SPEC 12.6).
    pub fn is_cash(self) -> bool {
        matches!(self, Self::Checking | Self::Savings | Self::Cash)
    }

    pub fn on_budget(self) -> bool {
        !matches!(self, Self::OtherAsset | Self::OtherLiability)
    }
}

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct Account {
    pub id: AccountId,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: AccountType,
    pub closed: bool,
    pub note: Option<String>,
    pub transfer_payee_id: PayeeId,
    pub payment_category_id: Option<CategoryId>,
}

impl Keyed for Account {
    type Key = AccountId;
    fn key(&self) -> AccountId {
        self.id
    }
}

/// An account's balances (SPEC 5.4).
#[derive(Default, Serialize)]
pub struct Balances {
    pub balance: i64,
    pub cleared_balance: i64,
    pub uncleared_balance: i64,
}

/// An account as the API shows it (SPEC 5.1).
#[derive(Serialize)]
pub struct AccountView {
    #[serde(flatten)]
    account: Account,
    on_budget: bool,
    #[serde(flatten)]
    balances: Balances,
}

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct Payee {
    pub id: PayeeId,
    pub name: String,
    pub transfer_account_id: Option<AccountId>,
}

impl Payee {
    pub fn is_transfer(&self) -> bool {
        self.transfer_account_id.is_some()
    }
}

impl Keyed for Payee {
    type Key = PayeeId;
    fn key(&self) -> PayeeId {
        self.id
    }
}

/// A category group. Its categories are the ones whose `group_id` names it.
#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub hidden: bool,
    pub internal: bool,
}

impl Keyed for Group {
    type Key = GroupId;
    fn key(&self) -> GroupId {
        self.id
    }
}

/// A group as the API shows it, with its categories (SPEC 7.1).
#[derive(Serialize)]
pub struct GroupView {
    #[serde(flatten)]
    group: Group,
    categories: Vec<CategoryView>,
}

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct Category {
    pub id: CategoryId,
    pub group_id: GroupId,
    pub name: String,
    pub hidden: bool,
    pub note: Option<String>,
    pub payment_account_id: Option<AccountId>,
    /// Every target it has had and still keeps, by `start_month`, none of
    /// them applying to the same month (SPEC 18.4).
    #[serde(skip)]
    pub targets: Vec<Target>,
}

impl Keyed for Category {
    type Key = CategoryId;
    fn key(&self) -> CategoryId {
        self.id
    }
}

/// A category as the API shows it, with its current target (SPEC 18.3).
#[derive(Serialize)]
pub struct CategoryView {
    #[serde(flatten)]
    category: Category,
    target: Option<Target>,
}

impl Category {
    pub fn view(&self) -> CategoryView {
        CategoryView {
            category: self.clone(),
            target: self.current_target().cloned(),
        }
    }

    /// The target without end, if there is one (SPEC 18.4).
    pub fn current_target(&self) -> Option<&Target> {
        self.targets.last().filter(|t| t.end_month.is_none())
    }

    /// The target that applies in `month` (SPEC 18.4, 18.5).
    pub fn target_in(&self, month: Month) -> Option<&Target> {
        self.targets.iter().find(|t| t.applies_in(month))
    }

    /// Sets a new target from its `start_month` on (SPEC 18.4), unless the
    /// current target already asks for the same since then or earlier.
    pub fn set_target(&mut self, target: Target) {
        if self
            .current_target()
            .is_some_and(|t| t.goal == target.goal && t.start_month <= target.start_month)
        {
            return;
        }
        self.end_targets_at(target.start_month);
        self.targets.push(target);
    }

    /// Leaves no target in `month` or later: those that start then or later
    /// are removed, and the one that applies then ends the month before
    /// (SPEC 18.4).
    pub fn end_targets_at(&mut self, month: Month) {
        self.targets.retain(|t| t.start_month < month);
        if let Some(t) = self.targets.last_mut().filter(|t| t.applies_in(month)) {
            t.end_month = Some(month.prev());
        }
    }
}

/// How a target counts what a category needs (SPEC 18.3, 18.5).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetType {
    /// Assign `amount` every month.
    SetAside,
    /// Fill the category up to `amount` every month.
    Refill,
}

/// What a target asks for each month it applies to (SPEC 18.3). Setting a
/// target that asks for what the current one does changes nothing (18.4).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
pub struct Goal {
    #[serde(rename = "type")]
    pub kind: TargetType,
    /// Greater than 0.
    pub amount: i64,
    /// The day of the month it's due, from 1 to 31, or `None` for the
    /// month's last day.
    pub by_date: Option<u8>,
}

impl Goal {
    /// How much more to assign in a month, given what the category carried
    /// in (SPEC 11.4) and what's assigned (SPEC 18.5).
    pub fn underfunded(&self, carryover: i64, assigned: i64) -> i64 {
        let counted = match self.kind {
            TargetType::SetAside => assigned,
            TargetType::Refill => carryover + assigned,
        };
        (self.amount - counted).max(0)
    }
}

/// A category's target over the months it applies to (SPEC 18.4).
#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct Target {
    #[serde(flatten)]
    pub goal: Goal,
    pub start_month: Month,
    /// The last month it applies to, or `None` if it has no end. Only the
    /// API's four fields are shown (SPEC 18.3).
    #[serde(skip)]
    pub end_month: Option<Month>,
}

impl Target {
    fn applies_in(&self, month: Month) -> bool {
        self.start_month <= month && self.end_month.is_none_or(|end| month <= end)
    }
}

/// A change to a category's `assigned` for a month (SPEC 18.2). The API
/// shows only its `date` and `amount`.
#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct Assignment {
    /// Only for keeping it in a plan file.
    #[serde(skip)]
    pub id: AssignmentId,
    #[serde(skip)]
    pub category_id: CategoryId,
    #[serde(skip)]
    pub month: Month,
    /// The date it was made.
    pub date: String,
    /// What it adds to `assigned`, positive or negative.
    pub amount: i64,
}

impl Keyed for Assignment {
    type Key = AssignmentId;
    fn key(&self) -> AssignmentId {
        self.id
    }
}

#[allow(clippy::enum_variant_names)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cleared {
    #[default]
    Uncleared,
    Cleared,
    Reconciled,
}

impl Cleared {
    /// A new transaction's default: money in a wallet clears at once
    /// (SPEC 8.1).
    pub fn default_for(kind: AccountType) -> Self {
        if kind == AccountType::Cash {
            Self::Cleared
        } else {
            Self::Uncleared
        }
    }
}

/// Flag colours (SPEC 8.1).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlagColor {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
}

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct Subtransaction {
    pub amount: i64,
    pub category_id: CategoryId,
    pub memo: Option<String>,
}

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct Transaction {
    pub id: TransactionId,
    pub account_id: AccountId,
    pub date: String,
    pub amount: i64,
    pub payee_id: Option<PayeeId>,
    pub category_id: Option<CategoryId>,
    pub memo: Option<String>,
    pub cleared: Cleared,
    pub approved: bool,
    pub flag_color: Option<FlagColor>,
    /// For a transfer, the other half's account and id (SPEC 9.1).
    pub transfer_account_id: Option<AccountId>,
    pub transfer_transaction_id: Option<TransactionId>,
    /// In the order given; empty unless it's a split (SPEC 10).
    pub subtransactions: Vec<Subtransaction>,
    /// The bank transaction it was imported from or matched to (SPEC 17.9).
    pub import: Option<Import>,
}

impl Transaction {
    /// A transaction with no date, amount or links: the fields a caller sets
    /// are the ones it has.
    pub fn new(id: TransactionId, account_id: AccountId) -> Self {
        Self {
            id,
            account_id,
            date: String::new(),
            amount: 0,
            payee_id: None,
            category_id: None,
            memo: None,
            cleared: Cleared::Uncleared,
            approved: false,
            flag_color: None,
            transfer_account_id: None,
            transfer_transaction_id: None,
            subtransactions: Vec::new(),
            import: None,
        }
    }

    /// Whether the transaction or one of its subtransactions has the
    /// category (SPEC 8.5, 13.2).
    pub fn has_category(&self, category_id: CategoryId) -> bool {
        self.category_id == Some(category_id)
            || self
                .subtransactions
                .iter()
                .any(|s| s.category_id == category_id)
    }

    /// Moves the transaction and its subtransactions from category `from`
    /// to `to`, changing nothing else (SPEC 13.3).
    fn recategorize(&mut self, from: CategoryId, to: CategoryId) {
        if self.category_id == Some(from) {
            self.category_id = Some(to);
        }
        for s in self
            .subtransactions
            .iter_mut()
            .filter(|s| s.category_id == from)
        {
            s.category_id = to;
        }
    }
}

impl Keyed for Transaction {
    type Key = TransactionId;
    fn key(&self) -> TransactionId {
        self.id
    }
}

/// A bank transaction's data, after its statement's options (SPEC 17.8).
#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct BankData {
    /// Its import id.
    pub id: String,
    pub date: String,
    pub amount: i64,
    pub payee_name: Option<String>,
    pub memo: Option<String>,
}

/// A transaction's `import` (SPEC 17.9).
#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct Import {
    #[serde(flatten)]
    pub data: BankData,
    /// Whether it was matched to a transaction already in the account
    /// (SPEC 17.10), rather than created from the bank's (SPEC 17.11).
    pub matched: bool,
}

/// A file handed over to be imported later (SPEC 19.1). Its file is kept for
/// previews and imports, but isn't shown.
#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct PendingImport {
    pub id: PendingImportId,
    pub file_name: String,
    /// The account the file was meant for, if any (SPEC 19.5).
    pub account_id: Option<AccountId>,
    /// The date it was added (SPEC 18.1).
    pub received: String,
    /// The file's fingerprint (SPEC 19.4).
    pub sha256: String,
    /// The `STMTTRN`s in all its statements (SPEC 17.4).
    pub transaction_count: i64,
    #[serde(skip)]
    pub file: Vec<u8>,
}

impl Keyed for PendingImport {
    type Key = PendingImportId;
    fn key(&self) -> PendingImportId {
        self.id
    }
}

// ---------------------------------------------------------------------------
// Plans

/// What the API shows of a plan (SPEC 4.1).
#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct PlanInfo {
    pub id: String,
    pub name: String,
    pub currency_code: String,
}

/// Each category's assigned amounts by month (SPEC 11.2); a month missing
/// from a category's map has 0 assigned.
pub type Assigned = HashMap<CategoryId, BTreeMap<Month, i64>>;

#[derive(Clone, Debug)]
pub struct Plan {
    pub info: PlanInfo,
    /// When the plan was created, in microseconds since the Unix epoch.
    /// Plans are listed in this order (SPEC 4.2, 15.5).
    pub created_at: i64,
    pub accounts: Table<Account>,
    /// Transfer payees included.
    pub payees: Table<Payee>,
    /// The internal Credit Card Payments group first, then the plan's own
    /// groups in their order (SPEC 7.1, 7.10).
    pub groups: Table<Group>,
    /// Every group's categories, each group's in its order (SPEC 7.1, 7.9).
    /// A group's categories keep their relative order here, so listing the
    /// categories of each group in turn lists them in its order.
    pub categories: Table<Category>,
    pub transactions: Table<Transaction>,
    /// Every category's assignments, in the order they were made (SPEC 18.2).
    pub assignments: Table<Assignment>,
    /// The import ids each account has had (SPEC 17.9).
    pub import_ids: HashMap<AccountId, BTreeSet<String>>,
    /// What the last import of each statement used (SPEC 17.13).
    pub import_options: HashMap<StatementKey, ImportOptions>,
    /// The files handed over to be imported later, oldest first (SPEC 19.1).
    pub pending_imports: Table<PendingImport>,
    /// The fingerprint of every file the plan has had (SPEC 19.4).
    pub fingerprints: BTreeSet<String>,
    /// The number each kind of object gets next (SPEC 3.5).
    pub next_numbers: NextNumbers,
}

impl Plan {
    pub fn new(name: String, currency_code: String, created_at: i64) -> Self {
        // Credit Card Payments is one of the fixed rows every plan file has
        // from its version 6 migration (SPEC 7.1, 15.14), so it isn't made here.
        let internal = Group {
            id: CREDIT_CARD_PAYMENTS_GROUP,
            name: CREDIT_CARD_PAYMENTS.into(),
            hidden: false,
            internal: true,
        };
        Self {
            info: PlanInfo {
                id: new_plan_id(),
                name,
                currency_code,
            },
            created_at,
            accounts: Table::new(),
            payees: Table::new(),
            groups: Table::from([(internal.id, internal)]),
            categories: Table::new(),
            transactions: Table::new(),
            assignments: Table::new(),
            import_ids: HashMap::new(),
            import_options: HashMap::new(),
            pending_imports: Table::new(),
            fingerprints: BTreeSet::new(),
            next_numbers: NextNumbers::new(),
        }
    }

    /// A new id of kind `I`, the number after the last one the plan handed
    /// out of that kind (SPEC 3.5). Ids are handed out in the order objects are
    /// added to their table, so the table's order is the order of the ids.
    pub fn next_id<I: Id>(&mut self) -> I {
        let next = self
            .next_numbers
            .entry(I::TABLE.to_owned())
            .or_insert(I::FIRST);
        let id = I::from_number(*next);
        *next += 1;
        id
    }

    // --- accounts ---------------------------------------------------------

    /// An account's balances (SPEC 5.4).
    pub fn balances(&self, account_id: AccountId) -> Balances {
        let mut b = Balances::default();
        for t in self
            .transactions
            .values()
            .filter(|t| t.account_id == account_id)
        {
            b.balance += t.amount;
            match t.cleared {
                Cleared::Cleared | Cleared::Reconciled => b.cleared_balance += t.amount,
                Cleared::Uncleared => b.uncleared_balance += t.amount,
            }
        }
        b
    }

    pub fn account_view(&self, account_id: AccountId) -> AccountView {
        let account = self
            .accounts
            .get(&account_id)
            .expect("the caller found the account");
        AccountView {
            account: account.clone(),
            on_budget: account.kind.on_budget(),
            balances: self.balances(account_id),
        }
    }

    /// Creates an account with its transfer payee, its payment category if
    /// it's a credit account, and its starting balance transaction if
    /// `starting` is a non-zero amount and its date, in that order (SPEC 5.5).
    /// Returns the account's id.
    pub fn create_account(
        &mut self,
        name: String,
        kind: AccountType,
        note: Option<String>,
        starting: Option<(i64, String)>,
    ) -> AccountId {
        let account_id: AccountId = self.next_id();
        let transfer_payee_id: PayeeId = self.next_id();
        self.payees.insert(
            transfer_payee_id,
            Payee {
                id: transfer_payee_id,
                name: transfer_payee_name(&name),
                transfer_account_id: Some(account_id),
            },
        );
        let payment_category_id = kind.is_credit().then(|| {
            let id: CategoryId = self.next_id();
            let category = Category {
                id,
                group_id: CREDIT_CARD_PAYMENTS_GROUP,
                name: name.clone(),
                hidden: false,
                note: None,
                payment_account_id: Some(account_id),
                targets: Vec::new(),
            };
            self.categories.insert(id, category);
            id
        });
        self.accounts.insert(
            account_id,
            Account {
                id: account_id,
                name,
                kind,
                closed: false,
                note,
                transfer_payee_id,
                payment_category_id,
            },
        );
        if let Some((amount, date)) = starting.filter(|(amount, _)| *amount != 0) {
            self.add_balance_transaction(
                account_id,
                kind,
                date,
                amount,
                STARTING_BALANCE_PAYEE,
                Cleared::Cleared,
            );
        }
        account_id
    }

    /// Adds a transaction the server makes to set an account's balance: a
    /// starting balance (SPEC 5.3) or a reconciliation adjustment
    /// (SPEC 14.2). Its payee is found or created by name (SPEC 6.5), its
    /// memo is `null`, it's approved with no flag, and its category is
    /// `ready_to_assign` in an on-budget account and none in a tracking one.
    /// Returns its id.
    fn add_balance_transaction(
        &mut self,
        account_id: AccountId,
        kind: AccountType,
        date: String,
        amount: i64,
        payee_name: &str,
        cleared: Cleared,
    ) -> TransactionId {
        let payee_id = self.payee_by_name(payee_name);
        let id: TransactionId = self.next_id();
        let transaction = Transaction {
            date,
            amount,
            payee_id: Some(payee_id),
            category_id: kind.on_budget().then_some(READY_TO_ASSIGN),
            cleared,
            approved: true,
            ..Transaction::new(id, account_id)
        };
        self.transactions.insert(id, transaction);
        id
    }

    /// Renames an account, its transfer payee and its payment category
    /// (SPEC 5.7).
    pub fn rename_account(&mut self, account_id: AccountId, name: String) {
        let account = self
            .accounts
            .get_mut(&account_id)
            .expect("the caller found the account");
        let payee = self
            .payees
            .get_mut(&account.transfer_payee_id)
            .expect("an account's transfer payee exists");
        payee.name = transfer_payee_name(&name);
        if let Some(category_id) = account.payment_category_id {
            let category = self
                .categories
                .get_mut(&category_id)
                .expect("an account's payment category exists");
            category.name.clone_from(&name);
        }
        account.name = name;
    }

    /// Reconciles an account (SPEC 14.2, 14.3): adds an adjustment of
    /// `adjustment` milliunits dated `date` unless it's 0, then marks every
    /// cleared transaction in the account reconciled. The caller checks the
    /// adjustment is an amount (SPEC 3.7). Returns the adjustment's id.
    pub fn reconcile(
        &mut self,
        account_id: AccountId,
        adjustment: i64,
        date: String,
    ) -> Option<TransactionId> {
        let kind = self
            .accounts
            .get(&account_id)
            .expect("the caller found the account")
            .kind;
        let adjustment_id = (adjustment != 0).then(|| {
            self.add_balance_transaction(
                account_id,
                kind,
                date,
                adjustment,
                RECONCILIATION_PAYEE,
                Cleared::Reconciled,
            )
        });
        for t in self
            .transactions
            .values_mut()
            .filter(|t| t.account_id == account_id && t.cleared == Cleared::Cleared)
        {
            t.cleared = Cleared::Reconciled;
        }
        adjustment_id
    }

    pub fn account_has_transactions(&self, account_id: AccountId) -> bool {
        self.transactions
            .values()
            .any(|t| t.account_id == account_id)
    }

    /// Deletes an account, its transfer payee and its payment category
    /// (SPEC 5.9), and what imports kept about it (SPEC 17.6, 17.9). The
    /// caller checks it has no transactions.
    pub fn delete_account(&mut self, account_id: AccountId) {
        let account = self
            .accounts
            .shift_remove(&account_id)
            .expect("the caller found the account");
        self.payees.shift_remove(&account.transfer_payee_id);
        self.import_ids.remove(&account_id);
        self.import_options
            .retain(|_, options| options.account_id != account_id);
        // Pending imports that named the account keep their files, without one
        // (SPEC 19.5).
        for pending in self.pending_imports.values_mut() {
            if pending.account_id == Some(account_id) {
                pending.account_id = None;
            }
        }
        if let Some(category_id) = account.payment_category_id {
            self.assignments.retain(|_, a| a.category_id != category_id);
            self.categories.shift_remove(&category_id);
        }
    }

    // --- pending imports --------------------------------------------------

    /// Adds a pending import (SPEC 19.1). The fingerprint of its file is one
    /// the plan has now had (SPEC 19.4). The caller checks the plan hasn't
    /// had it.
    pub fn add_pending_import(&mut self, pending: PendingImport) {
        self.fingerprints.insert(pending.sha256.clone());
        self.pending_imports.insert(pending.id, pending);
    }

    // --- payees -----------------------------------------------------------

    /// The payee, not a transfer payee, named exactly `name`.
    pub fn find_payee_by_name(&self, name: &str) -> Option<&Payee> {
        self.payees
            .values()
            .find(|p| !p.is_transfer() && p.name == name)
    }

    /// Finds the payee, not a transfer payee, named exactly `name`, creating
    /// it if there is none (SPEC 6.5). Returns its id.
    pub fn payee_by_name(&mut self, name: &str) -> PayeeId {
        if let Some(p) = self.find_payee_by_name(name) {
            return p.id;
        }
        let id: PayeeId = self.next_id();
        self.payees.insert(
            id,
            Payee {
                id,
                name: name.to_owned(),
                transfer_account_id: None,
            },
        );
        id
    }

    pub fn payee_in_use(&self, payee_id: PayeeId) -> bool {
        self.transactions
            .values()
            .any(|t| t.payee_id == Some(payee_id))
    }

    // --- categories -------------------------------------------------------

    /// A group's categories, in the group's order (SPEC 7.1).
    pub fn group_categories(&self, group_id: GroupId) -> impl Iterator<Item = &Category> {
        self.categories
            .values()
            .filter(move |c| c.group_id == group_id)
    }

    /// Puts a category in its group, at `place` among the group's other
    /// categories, or at the group's end when `place` is `None` (SPEC 7.6,
    /// 7.9). The caller has checked the place. The category's group is the
    /// one it has now, so a move to another group sets `group_id` first.
    pub fn place_category(&mut self, category: Category, place: Option<usize>) {
        self.categories.shift_remove(&category.id);
        let group_id = category.group_id;
        let index = place_index(&self.categories, place, |c| c.group_id == group_id);
        self.categories.shift_insert(index, category.id, category);
    }

    /// Puts an own group at `place` among the plan's other own groups (SPEC
    /// 7.10). The caller has checked the place, and that the group isn't
    /// the internal one.
    pub fn place_group(&mut self, group: Group, place: Option<usize>) {
        self.groups.shift_remove(&group.id);
        let index = place_index(&self.groups, place, |g| !g.internal);
        self.groups.shift_insert(index, group.id, group);
    }

    pub fn group_view(&self, group: &Group) -> GroupView {
        GroupView {
            group: group.clone(),
            categories: self
                .group_categories(group.id)
                .map(Category::view)
                .collect(),
        }
    }

    // --- assignments --------------------------------------------------------

    /// A category's assignments for a month, in the order they were made
    /// (SPEC 18.2).
    pub fn assignments_in(
        &self,
        category_id: CategoryId,
        month: Month,
    ) -> impl Iterator<Item = &Assignment> {
        self.assignments
            .values()
            .filter(move |a| a.category_id == category_id && a.month == month)
    }

    /// Every category's `assigned` by month: the sum of its assignments
    /// (SPEC 18.2).
    pub fn assigned(&self) -> Assigned {
        let mut assigned = Assigned::new();
        for a in self.assignments.values() {
            *assigned
                .entry(a.category_id)
                .or_default()
                .entry(a.month)
                .or_insert(0) += a.amount;
        }
        assigned
    }

    /// Sets a category's `assigned` for a month (SPEC 11.2) by making an
    /// assignment dated `today` of the difference, unless there is none
    /// (SPEC 18.2).
    pub fn assign(&mut self, category_id: CategoryId, month: Month, assigned: i64, today: &str) {
        let before: i64 = self
            .assignments_in(category_id, month)
            .map(|a| a.amount)
            .sum();
        if assigned == before {
            return;
        }
        let assignment = Assignment {
            id: self.next_id(),
            category_id,
            month,
            date: today.to_owned(),
            amount: assigned - before,
        };
        self.assignments.insert(assignment.id, assignment);
    }

    /// Whether a transaction is uncategorized (SPEC 16.1): in an on-budget
    /// account, without a category, and neither a split nor a transfer
    /// between two on-budget accounts.
    pub fn is_uncategorized(&self, t: &Transaction) -> bool {
        let on_budget = |account_id: AccountId| {
            self.accounts
                .get(&account_id)
                .expect("a transaction's accounts exist")
                .kind
                .on_budget()
        };
        on_budget(t.account_id)
            && t.category_id.is_none()
            && t.subtransactions.is_empty()
            && !t.transfer_account_id.is_some_and(on_budget)
    }

    pub fn category_in_use(&self, category_id: CategoryId) -> bool {
        self.transactions
            .values()
            .any(|t| t.has_category(category_id))
    }

    /// Deletes a transaction. Its account forgets its import id, unless
    /// another transaction in the account still has it, so a later import
    /// creates that bank transaction again (SPEC 17.9).
    pub fn remove_transaction(&mut self, transaction_id: TransactionId) {
        let Some(removed) = self.transactions.shift_remove(&transaction_id) else {
            return;
        };
        let Some(import) = removed.import else {
            return;
        };
        let import_id = &import.data.id;
        let still_held = self.transactions.values().any(|t| {
            t.account_id == removed.account_id
                && t.import.as_ref().is_some_and(|i| i.data.id == *import_id)
        });
        if !still_held && let Some(ids) = self.import_ids.get_mut(&removed.account_id) {
            ids.remove(import_id);
        }
    }

    /// Deletes a user category with its targets (SPEC 13.3, 18.7). With
    /// `reassign_to`, its transactions, subtransactions and assignments move
    /// to that category, which adds its `assigned` to that category's month
    /// by month; assignments keep their place in the order they were made.
    /// Without it, its assignments are dropped; the caller checks it isn't
    /// in use.
    pub fn delete_category(&mut self, category_id: CategoryId, reassign_to: Option<CategoryId>) {
        self.categories
            .shift_remove(&category_id)
            .expect("the caller found the category");
        let Some(to) = reassign_to else {
            debug_assert!(!self.category_in_use(category_id));
            self.assignments.retain(|_, a| a.category_id != category_id);
            return;
        };
        for t in self.transactions.values_mut() {
            t.recategorize(category_id, to);
        }
        for a in self
            .assignments
            .values_mut()
            .filter(|a| a.category_id == category_id)
        {
            a.category_id = to;
        }
    }
}
