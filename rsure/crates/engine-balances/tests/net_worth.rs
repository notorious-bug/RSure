//! Port of Sure's `net_worth_breakdown_series_builder_test.rb` and `net_worth_velocity_test.rb`.
//! The builder's cache-key tests are not ported: nothing is cached here.

mod support;

use chrono::NaiveDate;
use engine_balances::net_worth::{
    NetWorthVelocity, breakdown_series, days_per_month, monthly_pace,
};
use kernel::period::{Direction, Period};
use rust_decimal::Decimal;
use support::*;
use uuid::Uuid;

fn ymd(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

async fn balance_dec(w: &World, account: Uuid, date: NaiveDate, amount: &str) {
    let id = balance_row(w, account, date, 0).await;
    sqlx::query(
        "UPDATE balances SET balance = $2, cash_balance = $2, start_cash_balance = $2 WHERE id = $1",
    )
    .bind(id)
    .bind(dd(amount))
    .execute(&*w.db)
    .await
    .unwrap();
}

struct Setup {
    w: World,
    asset: Uuid,
    liability: Uuid,
}

async fn setup() -> Setup {
    let w = world().await;
    let asset = w.bare_account("Depository", "USD").await;
    let liability = w.bare_account("CreditCard", "USD").await;
    Setup {
        w,
        asset,
        liability,
    }
}

#[tokio::test]
async fn builds_monthly_points_with_a_group_breakdown_that_sums_to_net_worth() {
    let s = setup().await;
    let period = Period::custom(ymd(2026, 4, 15), ymd(2026, 7, 15)).unwrap();
    balance_row(&s.w, s.asset, period.start_date(), 5000).await;
    balance_row(&s.w, s.asset, period.end_date(), 6000).await;
    balance_row(&s.w, s.liability, period.start_date(), 1000).await;
    balance_row(&s.w, s.liability, period.end_date(), 1500).await;

    let series = breakdown_series(&s.w.db, s.w.family_id, None, &period)
        .await
        .unwrap();

    assert_eq!(series.values.len(), 4);
    assert_eq!(series.values[0].date, period.start_date());
    assert_eq!(series.values[3].date, period.end_date());
    let last = &series.values[3];
    assert_eq!(last.assets.amount(), d(6000));
    assert_eq!(last.liabilities.amount(), d(1500));
    assert_eq!(last.value.amount(), d(4500));
    for point in &series.values {
        assert_eq!(
            point.value.amount(),
            point.assets.amount() - point.liabilities.amount()
        );
    }
    assert_eq!(series.values[0].trend.value().amount(), d(0));
    for pair in series.values.windows(2) {
        assert_eq!(
            pair[1].trend.value().amount(),
            pair[1].value.amount() - pair[0].value.amount()
        );
    }
}

#[tokio::test]
async fn group_names_come_from_the_accounts_locale_files() {
    kernel::i18n::ensure_loaded();

    let german = kernel::i18n::scope("de", async {
        engine_balances::net_worth::group_name("CreditCard")
    })
    .await;

    assert_eq!(german, "Kreditkarten");
    assert_eq!(
        engine_balances::net_worth::group_name("OtherLiability"),
        kernel::i18n::t_in("en", "accounts.types_plural.other_liability")
    );
}

#[tokio::test]
async fn includes_group_metadata_and_excludes_groups_with_no_balances() {
    let s = setup().await;
    let period = Period::custom(ymd(2026, 6, 15), ymd(2026, 7, 15)).unwrap();
    balance_row(&s.w, s.asset, period.end_date(), 5000).await;
    balance_row(&s.w, s.liability, period.end_date(), 1000).await;
    s.w.bare_account("Investment", "USD").await;

    let series = breakdown_series(&s.w.db, s.w.family_id, None, &period)
        .await
        .unwrap();

    let groups = &series.values.last().unwrap().groups;
    let classes: Vec<&str> = groups.iter().map(|g| g.classification.as_str()).collect();
    assert_eq!(classes, ["asset", "liability"]);
    assert_eq!(groups[0].name, "Cash");
    assert_eq!(groups[1].name, "Credit Cards");
    assert!(groups.iter().all(|g| !g.color.is_empty()));
}

#[tokio::test]
async fn does_not_serialize_a_sub_unit_residue_the_chart_would_plot_as_a_move() {
    let s = setup().await;
    let period = Period::custom(ymd(2026, 6, 15), ymd(2026, 7, 15)).unwrap();
    balance_dec(&s.w, s.asset, period.start_date(), "0.0001").await;
    balance_dec(&s.w, s.asset, period.end_date(), "0.0002").await;

    let series = breakdown_series(&s.w.db, s.w.family_id, None, &period)
        .await
        .unwrap();

    assert!(series.values.len() >= 2);
    for point in &series.values {
        assert_eq!(point.value.amount(), d(0));
        assert_eq!(point.trend.direction(), Direction::Flat);
        assert!(point.trend.percent().is_finite());
    }
}

#[tokio::test]
async fn serializes_a_null_trend_percentage_when_the_displayed_value_increases_from_zero() {
    let s = setup().await;
    let period = Period::custom(ymd(2026, 6, 15), ymd(2026, 7, 15)).unwrap();
    balance_dec(&s.w, s.asset, period.start_date(), "0.0001").await;
    balance_dec(&s.w, s.asset, period.end_date(), "1").await;

    let series = breakdown_series(&s.w.db, s.w.family_id, None, &period)
        .await
        .unwrap();
    let json = series.as_json();

    assert_eq!(series.values[0].value.amount(), d(0));
    assert_eq!(series.values.last().unwrap().value.amount(), d(1));
    let last = json["values"].as_array().unwrap().last().unwrap();
    assert!(last["trend"]["percent"].is_null());
}

// ---- NetWorthVelocity ----

fn month() -> Decimal {
    days_per_month()
}

struct Velocity {
    w: World,
    account: Uuid,
    period: Period,
    prior: Period,
}

async fn velocity_setup() -> Velocity {
    let w = world().await;
    let account = w.bare_account("Depository", "USD").await;
    Velocity {
        w,
        account,
        period: Period::custom(today() - chrono::Duration::days(29), today()).unwrap(),
        prior: Period::custom(
            today() - chrono::Duration::days(59),
            today() - chrono::Duration::days(30),
        )
        .unwrap(),
    }
}

impl Velocity {
    fn level(&self, date: NaiveDate, prior_gain: f64, current_gain: f64) -> i64 {
        let progress = |from: NaiveDate| ((date - from).num_days().clamp(0, 29)) as f64 / 29.0;
        (10_000.0
            + prior_gain * progress(self.prior.start_date())
            + current_gain * progress(self.period.start_date())) as i64
    }

    /// One balance per day from `from` to `to`, and an opening anchor on `history_from`.
    async fn track(
        &self,
        history_from: NaiveDate,
        from: Option<NaiveDate>,
        to: Option<NaiveDate>,
        value: impl Fn(NaiveDate) -> i64,
    ) {
        self.w
            .entry(
                self.account,
                "USD",
                &opening_anchor(history_from, value(history_from)),
            )
            .await;
        self.balances(
            self.account,
            from.unwrap_or(history_from),
            to.unwrap_or(today()),
            &value,
        )
        .await;
    }

    async fn balances(
        &self,
        account: Uuid,
        from: NaiveDate,
        to: NaiveDate,
        value: &impl Fn(NaiveDate) -> i64,
    ) {
        let mut date = from;
        while date <= to {
            balance_row(&self.w, account, date, value(date)).await;
            date += chrono::Duration::days(1);
        }
    }

    fn velocity(&self) -> NetWorthVelocity {
        NetWorthVelocity::new(self.w.family_id, None, self.period.clone())
    }

    async fn pace(&self) -> (Option<Decimal>, Option<Decimal>) {
        let v = self.velocity();
        (
            v.velocity(&self.w.db).await.unwrap().map(|m| m.amount()),
            v.momentum(&self.w.db).await.unwrap().map(|m| m.amount()),
        )
    }

    fn lvl(&self, prior_gain: f64, current_gain: f64) -> impl Fn(NaiveDate) -> i64 + '_ {
        move |date| self.level(date, prior_gain, current_gain)
    }
}

fn near(actual: Decimal, expected: f64, delta: f64) {
    let actual = f64::try_from(actual).unwrap();
    assert!(
        (actual - expected).abs() <= delta,
        "{actual} is not within {delta} of {expected}"
    );
}

fn month_f() -> f64 {
    f64::try_from(month()).unwrap()
}

#[test]
fn the_pace_is_the_change_between_the_first_and_last_points_per_month() {
    let points = [(ymd(2026, 1, 1), d(10_000)), (ymd(2026, 1, 30), d(12_900))];

    near(
        monthly_pace(&points).unwrap(),
        2_900.0 / 29.0 * month_f(),
        0.01,
    );
    assert_eq!(monthly_pace(&[(ymd(2026, 1, 1), d(1))]), None);
    assert_eq!(
        monthly_pace(&[(ymd(2026, 1, 1), d(1)), (ymd(2026, 1, 1), d(5))]),
        None
    );
}

#[tokio::test]
async fn a_flat_series_has_zero_velocity() {
    let v = velocity_setup().await;
    v.track(v.prior.start_date(), None, None, |_| 10_000).await;

    assert_eq!(v.pace().await.0, Some(d(0)));
}

#[tokio::test]
async fn velocity_is_the_change_over_the_period_per_month() {
    let v = velocity_setup().await;
    let start = v.period.start_date();
    v.track(v.prior.start_date(), None, None, |date| {
        if date <= start {
            10_000
        } else {
            10_000 + (date - start).num_days() * 100
        }
    })
    .await;

    near(v.pace().await.0.unwrap(), 2_900.0 / 29.0 * month_f(), 0.01);
}

#[tokio::test]
async fn a_falling_series_has_negative_velocity() {
    let v = velocity_setup().await;
    let start = v.period.start_date();
    v.track(v.prior.start_date(), None, None, |date| {
        20_000 - (date - start).num_days().max(0) * 50
    })
    .await;

    assert!(v.pace().await.0.unwrap() < d(0));
}

#[tokio::test]
async fn momentum_is_positive_when_growth_speeds_up() {
    let v = velocity_setup().await;
    v.track(v.prior.start_date(), None, None, v.lvl(1_000.0, 3_000.0))
        .await;

    assert!(v.pace().await.1.unwrap() > d(0));
}

#[tokio::test]
async fn momentum_flips_sign_when_growth_slows() {
    let v = velocity_setup().await;
    v.track(v.prior.start_date(), None, None, v.lvl(3_000.0, 1_000.0))
        .await;

    let (velocity, momentum) = v.pace().await;
    assert!(velocity.unwrap() > d(0), "net worth is still growing");
    assert!(momentum.unwrap() < d(0), "but more slowly than before");
}

#[tokio::test]
async fn momentum_is_zero_when_the_pace_holds() {
    let v = velocity_setup().await;
    v.track(v.prior.start_date(), None, None, v.lvl(2_000.0, 2_000.0))
        .await;

    near(v.pace().await.1.unwrap(), 0.0, 0.5);
}

#[tokio::test]
async fn momentum_is_the_difference_between_this_periods_velocity_and_the_prior_periods() {
    let v = velocity_setup().await;
    v.track(v.prior.start_date(), None, None, v.lvl(1_000.0, 3_000.0))
        .await;

    near(v.pace().await.1.unwrap(), 2_000.0 / 29.0 * month_f(), 0.5);
}

#[tokio::test]
async fn the_prior_period_is_the_same_length_ending_the_day_before_this_one_starts() {
    let v = velocity_setup().await;

    let prior = v.velocity().prior_period();

    assert_eq!(prior.start_date(), v.prior.start_date());
    assert_eq!(prior.end_date(), v.prior.end_date());
    assert_eq!(prior.days(), v.period.days());
}

#[tokio::test]
async fn there_is_no_velocity_when_the_family_has_no_history() {
    let v = velocity_setup().await;

    assert_eq!(v.pace().await, (None, None));
}

#[tokio::test]
async fn momentum_is_withheld_when_history_starts_inside_the_prior_period() {
    let v = velocity_setup().await;
    v.track(
        v.prior.start_date() + chrono::Duration::days(5),
        None,
        None,
        v.lvl(1_000.0, 3_000.0),
    )
    .await;

    let (velocity, momentum) = v.pace().await;
    assert!(velocity.is_some());
    assert_eq!(momentum, None);
}

#[tokio::test]
async fn momentum_is_available_when_history_starts_exactly_where_the_prior_period_does() {
    let v = velocity_setup().await;
    v.track(v.prior.start_date(), None, None, v.lvl(1_000.0, 3_000.0))
        .await;

    assert!(v.pace().await.1.is_some());
}

#[tokio::test]
async fn velocity_is_withheld_when_history_starts_inside_the_period() {
    let v = velocity_setup().await;
    v.track(
        v.period.start_date() + chrono::Duration::days(3),
        None,
        None,
        v.lvl(0.0, 3_000.0),
    )
    .await;

    assert_eq!(v.pace().await, (None, None));
}

#[tokio::test]
async fn velocity_is_withheld_when_any_accounts_history_starts_inside_the_period() {
    let v = velocity_setup().await;
    v.track(v.prior.start_date(), None, None, v.lvl(1_000.0, 3_000.0))
        .await;
    let newcomer = v.w.bare_account("Depository", "USD").await;
    v.w.entry(
        newcomer,
        "USD",
        &opening_anchor(v.period.start_date() + chrono::Duration::days(3), 5_000),
    )
    .await;

    assert_eq!(v.pace().await, (None, None));
}

#[tokio::test]
async fn an_account_with_no_entries_does_not_hold_the_figures_back() {
    let v = velocity_setup().await;
    v.track(v.prior.start_date(), None, None, v.lvl(1_000.0, 3_000.0))
        .await;
    v.w.bare_account("Depository", "USD").await;

    let (velocity, momentum) = v.pace().await;
    assert!(velocity.is_some());
    assert!(momentum.is_some());
}

#[tokio::test]
async fn velocity_is_withheld_when_an_account_with_only_balances_starts_inside_the_period() {
    let v = velocity_setup().await;
    v.track(v.prior.start_date(), None, None, v.lvl(1_000.0, 3_000.0))
        .await;
    let newcomer = v.w.bare_account("Depository", "USD").await;
    v.balances(
        newcomer,
        v.period.start_date() + chrono::Duration::days(3),
        today(),
        &|_| 5_000,
    )
    .await;

    assert_eq!(v.pace().await, (None, None));
}

#[tokio::test]
async fn an_account_opened_after_the_prior_period_does_not_withhold_momentum() {
    let v = velocity_setup().await;
    v.track(v.prior.start_date(), None, None, v.lvl(1_000.0, 3_000.0))
        .await;
    let newcomer = v.w.bare_account("Depository", "USD").await;
    v.w.entry(
        newcomer,
        "USD",
        &opening_anchor(v.period.start_date(), 5_000),
    )
    .await;
    v.balances(newcomer, v.period.start_date(), today(), &|_| 5_000)
        .await;

    let (velocity, momentum) = v.pace().await;
    assert!(velocity.is_some());
    assert!(momentum.is_some());
}

#[tokio::test]
async fn an_account_opened_after_a_past_period_does_not_withhold_its_figures() {
    let v = velocity_setup().await;
    let earlier = today() - chrono::Duration::days(200);
    v.track(earlier - chrono::Duration::days(120), None, None, |_| 1_000)
        .await;
    let newcomer = v.w.bare_account("Depository", "USD").await;
    v.w.entry(
        newcomer,
        "USD",
        &opening_anchor(today() - chrono::Duration::days(10), 5_000),
    )
    .await;
    let period = Period::custom(earlier - chrono::Duration::days(29), earlier).unwrap();

    let result = NetWorthVelocity::new(v.w.family_id, None, period);

    assert!(result.velocity(&v.w.db).await.unwrap().is_some());
    assert!(result.momentum(&v.w.db).await.unwrap().is_some());
}

#[tokio::test]
async fn a_pending_transaction_dated_before_the_history_does_not_count_as_history() {
    let v = velocity_setup().await;
    v.track(
        v.period.start_date() + chrono::Duration::days(3),
        None,
        None,
        v.lvl(0.0, 3_000.0),
    )
    .await;
    let pending =
        v.w.entry(
            v.account,
            "USD",
            &txn(v.prior.start_date() - chrono::Duration::days(5), 10),
        )
        .await;
    v.w.mark_pending(pending, "simplefin").await;

    assert_eq!(v.pace().await.0, None);
}

#[tokio::test]
async fn a_single_day_period_has_no_velocity() {
    let v = velocity_setup().await;
    v.track(v.prior.start_date(), None, None, |_| 10_000).await;
    let one_day = Period::custom(today(), today()).unwrap();

    let result = NetWorthVelocity::new(v.w.family_id, None, one_day);

    assert_eq!(result.velocity(&v.w.db).await.unwrap(), None);
}

#[tokio::test]
async fn reads_the_period_it_is_given_not_todays_date() {
    let v = velocity_setup().await;
    let earlier = today() - chrono::Duration::days(200);
    let anchor = earlier - chrono::Duration::days(60);
    v.track(earlier - chrono::Duration::days(120), None, None, |date| {
        1_000 + (date - anchor).num_days().max(0) * 10
    })
    .await;
    let period = Period::custom(earlier - chrono::Duration::days(29), earlier).unwrap();

    let result = NetWorthVelocity::new(v.w.family_id, None, period.clone());

    assert_eq!(
        result.prior_period().start_date(),
        period.start_date() - chrono::Duration::days(period.days())
    );
    assert!(result.velocity(&v.w.db).await.unwrap().is_some());
    assert!(result.momentum(&v.w.db).await.unwrap().is_some());
}
