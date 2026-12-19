//! Events and slots that crates register through `register_hooks`.

use std::sync::Arc;
use std::sync::Mutex;

use chrono::NaiveDate;
use kernel::AppState;
use kernel::hooks::{
    AccountContext, AccountSynced, AccountTab, EntryChange, EntryChanged, FamilySynced,
    HoldingsRequest, Hooks, LayoutContext,
};
use kernel::models::AccountableType;
use kernel::test_support;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// Hooks never touch the database in these tests, but `AppState` needs a pool.
async fn state() -> (AppState, test_support::TestDb) {
    let db = test_support::test_db().await;
    (test_support::app_state(&db), db)
}

fn entry_changed() -> EntryChanged {
    EntryChanged {
        family_id: Uuid::nil(),
        account_id: Uuid::nil(),
        entry_id: Uuid::nil(),
        change: EntryChange::Created,
        date: NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
    }
}

#[tokio::test]
async fn every_handler_of_an_event_runs_in_registration_order() {
    let (state, _db) = state().await;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut hooks = Hooks::default();
    for name in ["first", "second"] {
        let seen = seen.clone();
        hooks.on_entry_changed(move |_state, event| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push((name, event.change));
                Ok(())
            }
        });
    }

    let errors = hooks.fire_entry_changed(&state, entry_changed()).await;

    assert!(errors.is_empty());
    assert_eq!(
        *seen.lock().unwrap(),
        vec![
            ("first", EntryChange::Created),
            ("second", EntryChange::Created)
        ]
    );
}

#[tokio::test]
async fn a_failing_handler_does_not_stop_the_others_and_its_error_is_returned() {
    let (state, _db) = state().await;
    let ran = Arc::new(Mutex::new(false));
    let mut hooks = Hooks::default();
    hooks.on_family_synced(|_state, _event| async { anyhow::bail!("matcher failed") });
    let flag = ran.clone();
    hooks.on_family_synced(move |_state, _event| {
        let flag = flag.clone();
        async move {
            *flag.lock().unwrap() = true;
            Ok(())
        }
    });

    let errors = hooks
        .fire_family_synced(
            &state,
            FamilySynced {
                family_id: Uuid::nil(),
            },
        )
        .await;

    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].to_string(), "matcher failed");
    assert!(*ran.lock().unwrap());
}

#[tokio::test]
async fn account_synced_handlers_receive_the_event() {
    let (state, _db) = state().await;
    let account = Uuid::new_v4();
    let seen = Arc::new(Mutex::new(None));
    let mut hooks = Hooks::default();
    let sink = seen.clone();
    hooks.on_account_synced(move |_state, event| {
        let sink = sink.clone();
        async move {
            *sink.lock().unwrap() = Some(event.account_id);
            Ok(())
        }
    });

    hooks
        .fire_account_synced(
            &state,
            AccountSynced {
                family_id: Uuid::nil(),
                account_id: account,
                sync_id: Uuid::nil(),
            },
        )
        .await;

    assert_eq!(*seen.lock().unwrap(), Some(account));
}

fn tab(key: &str, order: i32) -> AccountTab {
    let html = format!("<div>{key}</div>");
    AccountTab::new(
        key,
        &format!("accounts.tabs.{key}"),
        order,
        move |_state, _context| {
            let html = html.clone();
            async move { Ok(html) }
        },
    )
}

#[tokio::test]
async fn account_tabs_are_listed_per_accountable_type_in_order() {
    let (state, _db) = state().await;
    let mut hooks = Hooks::default();
    hooks.add_account_tab(
        &[
            AccountableType::Depository,
            AccountableType::CreditCard,
            AccountableType::Investment,
        ],
        tab("activity", 10),
    );
    hooks.add_account_tab(&[AccountableType::Investment], tab("holdings", 5));

    let investment: Vec<&str> = hooks
        .account_tabs(AccountableType::Investment)
        .iter()
        .map(|t| t.key.as_str())
        .collect();
    let depository: Vec<&str> = hooks
        .account_tabs(AccountableType::Depository)
        .iter()
        .map(|t| t.key.as_str())
        .collect();

    assert_eq!(investment, ["holdings", "activity"]);
    assert_eq!(depository, ["activity"]);
    assert!(hooks.account_tabs(AccountableType::Loan).is_empty());
    let html = hooks.account_tabs(AccountableType::Depository)[0]
        .render(
            state,
            AccountContext {
                family_id: Uuid::nil(),
                account_id: Uuid::nil(),
                query: Vec::new(),
                user_id: None,
                session_id: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(html, "<div>activity</div>");
}

#[tokio::test]
async fn layout_slots_render_once_filled_and_are_none_until_then() {
    let (state, _db) = state().await;
    let context = || LayoutContext {
        family_id: Uuid::nil(),
        user_id: Uuid::nil(),
        mobile: false,
    };
    let mut hooks = Hooks::default();
    assert!(
        hooks
            .render_sidebar_accounts(state.clone(), context())
            .await
            .is_none()
    );

    hooks.set_sidebar_accounts(|_state, _context| async { Ok("<ul></ul>".to_string()) });
    hooks.set_sync_toast(|_state, _context| async { Ok("<div>syncing</div>".to_string()) });

    assert_eq!(
        hooks
            .render_sidebar_accounts(state.clone(), context())
            .await
            .unwrap()
            .unwrap(),
        "<ul></ul>"
    );
    assert_eq!(
        hooks
            .render_sync_toast(state, context())
            .await
            .unwrap()
            .unwrap(),
        "<div>syncing</div>"
    );
}

#[test]
#[should_panic(expected = "already filled")]
fn a_layout_slot_cannot_be_filled_twice() {
    let mut hooks = Hooks::default();
    hooks.set_sidebar_accounts(|_state, _context| async { Ok(String::new()) });
    hooks.set_sidebar_accounts(|_state, _context| async { Ok(String::new()) });
}

#[tokio::test]
async fn without_a_holdings_materializer_there_are_no_holdings_values() {
    let (state, _db) = state().await;
    let request = HoldingsRequest {
        family_id: Uuid::nil(),
        account_id: Uuid::nil(),
        window_start: None,
    };
    let mut hooks = Hooks::default();
    assert!(
        hooks
            .materialize_holdings(state.clone(), request.clone())
            .await
            .is_none()
    );

    hooks.set_holdings_materializer(|_state, _request| async {
        let mut values = kernel::hooks::HoldingsValues::default();
        values
            .totals
            .insert(NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(), dec!(1250.50));
        Ok(values)
    });

    let values = hooks
        .materialize_holdings(state, request)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        values.totals[&NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()],
        dec!(1250.50)
    );
}

#[tokio::test]
async fn sync_complete_streams_render_in_registration_order() {
    let (state, _db) = state().await;
    let mut hooks = Hooks::default();
    hooks.add_sync_complete_stream(|_state, _context| async { Ok("a".to_string()) });
    hooks.add_sync_complete_stream(|_state, _context| async { Ok("b".to_string()) });

    let rendered = hooks
        .render_sync_complete_streams(
            &state,
            kernel::hooks::FamilyContext {
                family_id: Uuid::nil(),
            },
        )
        .await;

    let rendered: Vec<String> = rendered.into_iter().map(Result::unwrap).collect();
    assert_eq!(rendered, ["a", "b"]);
}

#[test]
fn the_family_stream_is_named_by_the_family() {
    assert_eq!(
        kernel::events::family_stream(Uuid::nil()),
        "family:00000000-0000-0000-0000-000000000000"
    );
}

#[tokio::test]
async fn profile_sections_render_in_registration_order() {
    use kernel::hooks::ProfileContext;
    let mut hooks = kernel::hooks::Hooks::default();
    hooks.add_profile_section(|_, _| async { Ok("<p>one</p>".to_string()) });
    hooks.add_profile_section(|_, context: ProfileContext| async move {
        Ok(format!("<p>{}</p>", context.user_id))
    });
    let db = kernel::test_support::empty_db().await;
    let state = kernel::test_support::app_state(&db);
    let context = ProfileContext {
        family_id: uuid::Uuid::nil(),
        user_id: uuid::Uuid::nil(),
        base_url: "http://localhost".into(),
    };

    let rendered: Vec<String> = hooks
        .render_profile_sections(&state, &context)
        .await
        .into_iter()
        .map(Result::unwrap)
        .collect();

    assert_eq!(
        rendered,
        ["<p>one</p>", "<p>00000000-0000-0000-0000-000000000000</p>"]
    );
}
