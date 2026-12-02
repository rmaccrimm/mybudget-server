//! Credit cards with a positive balance (SPEC 20), checked on the examples
//! the section gives and on a transfer between two cards.

mod common;

use common::*;
use serde_json::{Value, json};

struct Fx {
    s: Server,
    p: String,
}

impl Fx {
    fn new() -> Self {
        let s = start();
        let p = new_plan(&s);
        Fx { s, p }
    }

    fn path(&self, rest: &str) -> String {
        format!("/plans/{}/{rest}", self.p)
    }

    fn account(&self, name: &str, kind: &str, starting: i64) -> Value {
        let body = json!({"name": name, "type": kind, "starting_balance": starting, "starting_date": "2026-10-01"});
        expect(
            post(&self.s, &self.path("accounts"), &body.to_string()),
            201,
        )
    }

    fn category(&self, name: &str) -> String {
        let g = id(&expect(
            post(&self.s, &self.path("category_groups"), r#"{"name": "G"}"#),
            201,
        ));
        let body = json!({"group_id": g, "name": name});
        id(&expect(
            post(&self.s, &self.path("categories"), &body.to_string()),
            201,
        ))
    }

    fn assign(&self, month: &str, cat: &str, amount: i64) {
        expect(
            patch(
                &self.s,
                &self.path(&format!("months/{month}/categories/{cat}")),
                &format!(r#"{{"assigned": {amount}}}"#),
            ),
            200,
        );
    }

    fn txn(&self, body: Value) -> Value {
        expect(
            post(&self.s, &self.path("transactions"), &body.to_string()),
            201,
        )
    }

    fn month(&self, month: &str) -> Value {
        expect(get(&self.s, &self.path(&format!("months/{month}"))), 200)
    }
}

/// The month entry of the category `cat` in `month` (SPEC 11.6).
fn entry<'a>(month: &'a Value, cat: &str) -> &'a Value {
    month["categories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["category_id"] == cat)
        .unwrap()
}

/// The example of SPEC 20.5, month by month.
#[test]
fn section_20_5_example() {
    let f = Fx::new();
    let checking = f.account("Checking", "checking", 1_000_000);
    let visa = f.account("Visa", "creditCard", 0);
    let visa_id = id(&visa);
    let pay = visa["payment_category_id"].as_str().unwrap().to_owned();
    let groceries = f.category("Groceries");
    f.assign("2026-10", &groceries, 200_000);

    // Visa spends 100.00 on Groceries: it's at -100.00 and all of it is funded.
    f.txn(
        json!({"account_id": visa_id, "date": "2026-10-05", "amount": -100_000,
                 "category_id": groceries}),
    );
    // Checking pays Visa 150.00: 100.00 is a payment, and 50.00 is money in credit.
    f.txn(
        json!({"account_id": id(&checking), "date": "2026-10-20", "amount": -150_000,
                 "payee_id": visa["transfer_payee_id"]}),
    );
    // A statement credit of 25.00 that takes Visa to 75.00 is income.
    f.txn(
        json!({"account_id": visa_id, "date": "2026-10-25", "amount": 25_000,
                 "payee_name": "Bank", "category_id": "ready_to_assign"}),
    );

    let oct = f.month("2026-10");
    assert_eq!(oct["income"], 1_025_000);
    assert_eq!(oct["assigned"], 200_000);
    assert_eq!(oct["activity"], -100_000);
    assert_eq!(oct["ready_to_assign"], 825_000);
    assert_eq!(entry(&oct, &pay)["available"], 0);

    // Visa spends 120.00 in November: -75.00 cash and -45.00 credit.
    f.txn(
        json!({"account_id": visa_id, "date": "2026-11-03", "amount": -120_000,
                 "category_id": groceries}),
    );
    let nov = f.month("2026-11");
    assert_eq!(nov["cash_overspending_last_month"], 0);
    assert_eq!(nov["ready_to_assign"], 825_000);
    assert_eq!(entry(&nov, &pay)["activity"], 25_000);
    assert_eq!(entry(&nov, &pay)["available"], 25_000);
    let g = entry(&nov, &groceries);
    assert_eq!(g["available"], -20_000);
    assert_eq!(g["credit_overspending"], 20_000);
    assert_eq!(g["cash_overspending"], 0);
}

/// SPEC 20.4: money moved from a card at 0 into another is a cash advance,
/// and so is income for Ready to Assign.
#[test]
fn section_20_4_new_debt_moved_into_a_card_is_a_cash_advance() {
    let f = Fx::new();
    let a = f.account("A", "creditCard", 0);
    let b = f.account("B", "creditCard", 0);
    f.txn(
        json!({"account_id": id(&a), "date": "2026-10-02", "amount": -30_000,
                 "payee_id": b["transfer_payee_id"]}),
    );
    let oct = f.month("2026-10");
    assert_eq!(oct["cash_advances"], 30_000);
    assert_eq!(oct["ready_to_assign"], 30_000);
}

/// SPEC 20.4: money in credit that moves to another card pays its debt, and
/// comes off that card's payment category, while Ready to Assign is unchanged.
#[test]
fn section_20_4_money_in_credit_pays_another_card() {
    let f = Fx::new();
    let a = f.account("A", "creditCard", 50_000);
    let b = f.account("B", "creditCard", -100_000);
    f.txn(
        json!({"account_id": id(&a), "date": "2026-10-02", "amount": -30_000,
                 "payee_id": b["transfer_payee_id"]}),
    );
    let oct = f.month("2026-10");
    // A's starting 50.00 is income; the transfer changes nothing else.
    assert_eq!(oct["income"], 50_000);
    assert_eq!(oct["cash_advances"], 0);
    assert_eq!(oct["ready_to_assign"], 50_000);
    let pay_b = b["payment_category_id"].as_str().unwrap();
    assert_eq!(entry(&oct, pay_b)["activity"], -30_000);
    assert_eq!(entry(&oct, pay_b)["available"], -30_000);
}
