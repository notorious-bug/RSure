//! Sure's `Periodable` concern: the [`Period`] a request asks for, as an extractor.
//!
//! Which period wins is [`Period::from_params`]; this adds the request's parameters, the signed-in
//! user and family, and saving a valid `period` parameter as the user's default.

use axum::extract::FromRequestParts;
use axum::http::request::Parts;

use crate::AppState;
use crate::auth::{CurrentUser, Rejection};
use crate::models::Family;
use crate::period::{Period, PeriodContext, PeriodParams};

/// `@period`.
#[derive(Debug, Clone)]
pub struct RequestPeriod(pub Period);

impl FromRequestParts<AppState> for RequestPeriod {
    type Rejection = Rejection;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Rejection> {
        let current = CurrentUser::from_request_parts(parts, state).await?;
        let params = crate::localize::query_params(&parts.uri);
        let param = |name: &str| params.get(name).map(String::as_str);
        let wants_all_time = param("period").or(Some(current.user.default_period.as_str()))
            == Some("all_time")
            && param("start_date").is_none();

        let today = current.family.local_date(chrono::Utc::now());
        let mut context = PeriodContext {
            today,
            month_start_day: u32::try_from(current.family.month_start_day).unwrap_or(1),
            ..Default::default()
        };
        if wants_all_time {
            context.earliest_activity_date =
                Family::earliest_activity_date(&state.db, current.family.id).await?;
            context.oldest_entry_date =
                Some(Family::oldest_entry_date(&state.db, current.family.id, today).await?);
        }
        let selection = Period::from_params(
            &PeriodParams {
                start_date: param("start_date"),
                end_date: param("end_date"),
                period: param("period"),
                default_period: Some(current.user.default_period.as_str()),
            },
            &context,
        );
        if let Some(key) = selection.persist_default.as_deref() {
            crate::models::User::set_default_period(&state.db, current.user.id, key).await?;
        }
        Ok(Self(selection.period))
    }
}
