//! The order of groups and their categories (SPEC 7.1, 7.4 to 7.6, 7.9,
//! 7.10, 11.6, 15.5).

mod common;

use common::*;
use serde_json::{Value, json};

/// Each group's name and its categories' names, in the order of the listing.
fn layout(s: &Server, plan: &str) -> Vec<(String, Vec<String>)> {
    expect(get(s, &format!("/plans/{plan}/categories")), 200)
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            let cats = g["categories"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["name"].as_str().unwrap().to_string())
                .collect();
            (g["name"].as_str().unwrap().to_string(), cats)
        })
        .collect()
}

fn pairs(items: &[(&str, &[&str])]) -> Vec<(String, Vec<String>)> {
    items
        .iter()
        .map(|(g, cats)| {
            (
                (*g).to_string(),
                cats.iter().map(|c| (*c).to_string()).collect(),
            )
        })
        .collect()
}

/// A plan with Bills (Rent, Power, Water) and Housing (Mortgage), in that
/// order. Returns the plan, Bills' and Housing's ids, and the categories'
/// ids in the order of the names given.
struct Fixture {
    plan: String,
    bills: String,
    housing: String,
    rent: String,
    power: String,
    water: String,
    mortgage: String,
}

fn fixture(s: &Server) -> Fixture {
    let plan = new_plan(s);
    let groups = format!("/plans/{plan}/category_groups");
    let bills = id(&expect(post(s, &groups, r#"{"name": "Bills"}"#), 201));
    let housing = id(&expect(post(s, &groups, r#"{"name": "Housing"}"#), 201));
    let cat = |group: &str, name: &str| {
        let body = format!(r#"{{"group_id": "{group}", "name": "{name}"}}"#);
        id(&expect(
            post(s, &format!("/plans/{plan}/categories"), &body),
            201,
        ))
    };
    let rent = cat(&bills, "Rent");
    let power = cat(&bills, "Power");
    let water = cat(&bills, "Water");
    let mortgage = cat(&housing, "Mortgage");
    Fixture {
        plan,
        bills,
        housing,
        rent,
        power,
        water,
        mortgage,
    }
}

fn move_category(s: &Server, f: &Fixture, category: &str, body: &str) -> Value {
    expect(
        patch(s, &format!("/plans/{}/categories/{category}", f.plan), body),
        200,
    )
}

#[test]
fn categories_move_within_and_between_groups() {
    let s = start();
    let f = fixture(&s);
    assert_eq!(
        layout(&s, &f.plan),
        pairs(&[
            ("Credit Card Payments", &[]),
            ("Bills", &["Rent", "Power", "Water"]),
            ("Housing", &["Mortgage"]),
        ])
    );

    // Water to the front of Bills (SPEC 7.9).
    let water = move_category(&s, &f, &f.water, r#"{"position": 0}"#);
    assert_eq!(water["group_id"], json!(f.bills));
    assert!(water.get("position").is_none());

    // Rent to the front of Housing, which leaves Bills with Power after
    // Water (SPEC 7.6, 7.9).
    move_category(
        &s,
        &f,
        &f.rent,
        &format!(r#"{{"group_id": "{}", "position": 0}}"#, f.housing),
    );
    assert_eq!(
        layout(&s, &f.plan),
        pairs(&[
            ("Credit Card Payments", &[]),
            ("Bills", &["Water", "Power"]),
            ("Housing", &["Rent", "Mortgage"]),
        ])
    );

    // Without a position, a move lands at the end of the group.
    move_category(
        &s,
        &f,
        &f.water,
        &format!(r#"{{"group_id": "{}"}}"#, f.housing),
    );
    assert_eq!(
        layout(&s, &f.plan),
        pairs(&[
            ("Credit Card Payments", &[]),
            ("Bills", &["Power"]),
            ("Housing", &["Rent", "Mortgage", "Water"]),
        ])
    );
}

#[test]
fn a_place_past_the_others_is_refused_and_changes_nothing() {
    let s = start();
    let f = fixture(&s);
    // Power's group has two other categories, so its place is 0, 1 or 2.
    err(
        &patch(
            &s,
            &format!("/plans/{}/categories/{}", f.plan, f.power),
            r#"{"position": 3}"#,
        ),
        400,
    );
    for body in [
        r#"{"position": null}"#,
        r#"{"position": 1.0}"#,
        r#"{"position": 1e0}"#,
        r#"{"position": -1}"#,
        r#"{"position": "1"}"#,
    ] {
        err(
            &patch(
                &s,
                &format!("/plans/{}/categories/{}", f.plan, f.power),
                body,
            ),
            400,
        );
    }
    // A refused patch changes none of its fields.
    err(
        &patch(
            &s,
            &format!("/plans/{}/categories/{}", f.plan, f.rent),
            &format!(
                r#"{{"name": "Rent 2", "group_id": "{}", "position": 2}}"#,
                f.housing
            ),
        ),
        400,
    );
    assert_eq!(
        layout(&s, &f.plan),
        pairs(&[
            ("Credit Card Payments", &[]),
            ("Bills", &["Rent", "Power", "Water"]),
            ("Housing", &["Mortgage"]),
        ])
    );

    // -0 is the first place, and the last place is the number of others.
    move_category(&s, &f, &f.rent, r#"{"position": -0}"#);
    move_category(&s, &f, &f.rent, r#"{"position": 2}"#);
    assert_eq!(
        layout(&s, &f.plan)[1].1,
        vec!["Power".to_string(), "Water".to_string(), "Rent".to_string()]
    );
}

#[test]
fn groups_move_among_the_plans_own_groups() {
    let s = start();
    let f = fixture(&s);
    let groups = format!("/plans/{}/category_groups", f.plan);
    let fun = id(&expect(post(&s, &groups, r#"{"name": "Fun"}"#), 201));

    // Fun to the place right after Credit Card Payments (SPEC 7.10).
    let moved = expect(
        patch(&s, &format!("{groups}/{fun}"), r#"{"position": 0}"#),
        200,
    );
    assert_eq!(moved["name"], json!("Fun"));
    assert_eq!(moved["categories"], json!([]));
    assert_eq!(
        layout(&s, &f.plan)
            .iter()
            .map(|(g, _)| g.as_str())
            .collect::<Vec<_>>(),
        ["Credit Card Payments", "Fun", "Bills", "Housing"]
    );

    // Bills moves to the end, keeping its categories in their order.
    expect(
        patch(&s, &format!("{groups}/{}", f.bills), r#"{"position": 2}"#),
        200,
    );
    assert_eq!(
        layout(&s, &f.plan),
        pairs(&[
            ("Credit Card Payments", &[]),
            ("Fun", &[]),
            ("Housing", &["Mortgage"]),
            ("Bills", &["Rent", "Power", "Water"]),
        ])
    );

    // A place past the other own groups is refused, and so is any position
    // for the internal group.
    err(
        &patch(&s, &format!("{groups}/{}", f.bills), r#"{"position": 3}"#),
        400,
    );
    let ccp = layout_ids_first(&s, &f.plan);
    err(
        &patch(&s, &format!("{groups}/{ccp}"), r#"{"position": 0}"#),
        400,
    );
}

/// The id of the first group, the internal one.
fn layout_ids_first(s: &Server, plan: &str) -> String {
    let groups = expect(get(s, &format!("/plans/{plan}/categories")), 200);
    groups[0]["id"].as_str().unwrap().to_string()
}

#[test]
fn a_new_group_goes_last_and_a_new_category_joins_its_group_end() {
    let s = start();
    let f = fixture(&s);
    let groups = format!("/plans/{}/category_groups", f.plan);
    expect(
        patch(&s, &format!("{groups}/{}", f.housing), r#"{"position": 0}"#),
        200,
    );
    expect(post(&s, &groups, r#"{"name": "Last"}"#), 201);
    expect(
        post(
            &s,
            &format!("/plans/{}/categories", f.plan),
            &format!(r#"{{"group_id": "{}", "name": "Pets"}}"#, f.bills),
        ),
        201,
    );
    assert_eq!(
        layout(&s, &f.plan),
        pairs(&[
            ("Credit Card Payments", &[]),
            ("Housing", &["Mortgage"]),
            ("Bills", &["Rent", "Power", "Water", "Pets"]),
            ("Last", &[]),
        ])
    );
}

#[test]
fn a_month_lists_its_categories_group_by_group() {
    let s = start();
    let f = fixture(&s);
    // Tickets joins Bills after Mortgage, so the plan's list has Bills'
    // categories on both sides of Mortgage; the month follows the groups.
    let tickets = id(&expect(
        post(
            &s,
            &format!("/plans/{}/categories", f.plan),
            &format!(r#"{{"group_id": "{}", "name": "Tickets"}}"#, f.bills),
        ),
        201,
    ));
    let month = expect(get(&s, &format!("/plans/{}/months/2026-10", f.plan)), 200);
    let listed: Vec<&str> = month["categories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["category_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        listed,
        [&f.rent, &f.power, &f.water, &tickets, &f.mortgage].map(String::as_str)
    );
}

#[test]
fn orders_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let plan;
    let before;
    {
        let s = start_on(dir.path());
        let f = fixture(&s);
        plan = f.plan.clone();
        move_category(&s, &f, &f.water, r#"{"position": 0}"#);
        move_category(
            &s,
            &f,
            &f.rent,
            &format!(r#"{{"group_id": "{}", "position": 0}}"#, f.housing),
        );
        let groups = format!("/plans/{}/category_groups", f.plan);
        let fun = id(&expect(post(&s, &groups, r#"{"name": "Fun"}"#), 201));
        expect(
            patch(&s, &format!("{groups}/{fun}"), r#"{"position": 0}"#),
            200,
        );
        before = layout(&s, &f.plan);
        // The server is killed here, so only what was saved is left.
    }
    let s = start_on(dir.path());
    assert_eq!(layout(&s, &plan), before);
}
