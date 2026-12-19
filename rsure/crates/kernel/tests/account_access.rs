//! Sure's account-sharing scopes, including permissions and finance inclusion.

use kernel::policy::AccountAccess;
use kernel::test_support;
use uuid::Uuid;

#[test]
fn rejects_unsafe_aliases_and_invalid_bind_positions() {
    for alias in ["", "a b", "a;select", "1a", "a\"b"] {
        assert!(AccountAccess::new(alias, 1).is_none());
    }
    assert!(AccountAccess::new("account_1", 0).is_none());
    assert!(AccountAccess::new("account_1", 2).is_some());
}

#[tokio::test]
async fn sharing_scopes_match_sure() {
    let db = test_support::test_db().await;
    let family = Uuid::new_v4();
    let owner = Uuid::new_v4();
    let viewer = Uuid::new_v4();
    let inactive = Uuid::new_v4();
    sqlx::query("INSERT INTO families (id, created_at, updated_at) VALUES ($1, now(), now())")
        .bind(family)
        .execute(&*db)
        .await
        .unwrap();
    for (id, active) in [(owner, true), (viewer, true), (inactive, false)] {
        sqlx::query("INSERT INTO users (id, family_id, active, created_at, updated_at) VALUES ($1, $2, $3, now(), now())")
            .bind(id).bind(family).bind(active).execute(&*db).await.unwrap();
    }
    let ids = (0..5).map(|_| Uuid::new_v4()).collect::<Vec<_>>();
    for (index, id) in ids.iter().enumerate() {
        sqlx::query("INSERT INTO accounts (id, family_id, owner_id, created_at, updated_at) VALUES ($1, $2, $3, now(), now())")
            .bind(id).bind(family).bind(if index == 0 { viewer } else { owner })
            .execute(&*db).await.unwrap();
    }
    for (index, permission, included) in [
        (1, "full_control", true),
        (2, "read_write", false),
        (3, "read_only", true),
    ] {
        sqlx::query("INSERT INTO account_shares (account_id, user_id, permission, include_in_finances, created_at, updated_at) VALUES ($1, $2, $3, $4, now(), now())")
            .bind(ids[index]).bind(viewer).bind(permission).bind(included)
            .execute(&*db).await.unwrap();
    }
    let access = AccountAccess::new("a", 2).unwrap();
    for (predicate, expected) in [
        (access.accessible_by(), vec![true, true, true, true, false]),
        (access.writable_by(), vec![true, true, false, false, false]),
        (
            access.annotatable_by(),
            vec![true, true, true, false, false],
        ),
        (
            access.included_in_finances_for(),
            vec![true, true, false, true, false],
        ),
    ] {
        let sql =
            format!("SELECT {predicate} FROM accounts a WHERE a.family_id = $1 AND a.id = $3");
        for (index, id) in ids.iter().enumerate() {
            let actual: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(family)
                .bind(viewer)
                .bind(id)
                .fetch_one(&*db)
                .await
                .unwrap();
            assert_eq!(actual, expected[index], "account {index}: {predicate}");
        }
    }
    let sql = format!(
        "SELECT {} FROM accounts a WHERE a.family_id = $1 AND a.id = $2",
        access.accessible_by_all_active_members()
    );
    for (index, id) in ids.iter().enumerate() {
        let actual: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(family)
            .bind(id)
            .fetch_one(&*db)
            .await
            .unwrap();
        assert_eq!(actual, (1..=3).contains(&index), "account {index}");
    }
}
