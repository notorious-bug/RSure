//! The rules pages (Sure's `RulesController` and `RuleGroupsController`): the list with its
//! recent runs, the rule form and its dialogs, the confirmation dialogs, reordering, and the rule
//! groups. Guests are not refused: roles arrive with WS-43 (household).

mod form_views;
mod http;
mod index_views;
mod lookups;

use std::collections::HashMap;

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::models::Role;
use ui::ds::button::Button;
use ui::ds::overlays::{Dialog, DialogHeader};
use ui::html::{Html, escape};
use ui::i18n::{t, t_html, t_with};
use ui::layouts::Page;
use ui::pagination::{Pagination, Pagy};
use uuid::Uuid;

use self::form_views::{FormContext, FormRule};
use self::http::{Body, Fields, Shell, field, not_found, redirect, redirect_with, values};
use self::index_views::{IndexView, RunRow};
use self::lookups::Lookups;
use crate::groups::{self, GroupError};
use crate::layout::{self, ReorderError};
use crate::model::{self, RuleDef, RuleRun, SUPPORTED_RESOURCE_TYPES};
use crate::params::{self, Param};
use crate::save::{self, RuleInput, SaveError, SaveOptions};
use crate::{executors, filters, jobs, matching};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/rules", get(index).post(create))
        .route("/rules/new", get(new))
        .route("/rules/destroy_all", delete(destroy_all))
        .route("/rules/reorder", patch(reorder))
        .route("/rules/confirm_all", get(confirm_all))
        .route("/rules/apply_all", post(apply_all))
        .route("/rules/{id}", patch(update).put(update).delete(destroy))
        .route("/rules/{id}/edit", get(edit))
        .route("/rules/{id}/confirm", get(confirm))
        .route("/rules/{id}/apply", post(apply))
        .route("/rule_groups", post(group_create))
        .route("/rule_groups/new", get(group_new))
        .route(
            "/rule_groups/{id}",
            patch(group_update).put(group_update).delete(group_destroy),
        )
        .route("/rule_groups/{id}/edit", get(group_edit))
        .route("/rule_groups/{id}/reorder", patch(group_reorder))
        .route("/rule_groups/{id}/activation", patch(group_activation))
}

fn guest(current: &CurrentUser) -> bool {
    current.user.role == Role::Guest
}

fn bad_request() -> Response {
    StatusCode::BAD_REQUEST.into_response()
}

fn unprocessable() -> Response {
    StatusCode::UNPROCESSABLE_ENTITY.into_response()
}

fn app_error(error: impl Into<anyhow::Error>) -> kernel::AppError {
    kernel::AppError(error.into())
}

/// The form fields as nested Rails params, and the `rule` map of them (`params.require(:rule)`).
fn rule_params(fields: &Fields) -> Option<Param> {
    params::parse(fields).get("rule").cloned()
}

/// `Safe per page` for the recent runs table, and its `runs_page` parameter.
fn runs_paging(query: &HashMap<String, String>) -> (u32, u32) {
    const OPTIONS: [i64; 5] = [10, 20, 30, 50, 100];
    let page = query
        .get("runs_page")
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|page| *page >= 1)
        .map_or(1, |page| u32::try_from(page).unwrap_or(1));
    let per_page = match query
        .get("per_page")
        .and_then(|value| value.parse::<i64>().ok())
    {
        Some(requested) if requested > 0 => OPTIONS
            .into_iter()
            .min_by_key(|allowed| (allowed - requested).abs())
            .map_or(10, |allowed| u32::try_from(allowed).unwrap_or(10)),
        _ => 10,
    };
    (page, per_page)
}

/// `RulesController#index`.
async fn index(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let family = current.family.id;
    let rules = {
        let mut conn = state.db.acquire().await.map_err(app_error)?;
        model::ordered_rules(&mut conn, family)
            .await
            .map_err(app_error)?
    };
    let groups = model::groups_by_position(&state.db, family)
        .await
        .map_err(app_error)?;
    let group_names: Vec<(Uuid, String)> = {
        let mut sorted = groups.clone();
        sorted.sort_by_key(|group| group.position);
        sorted
            .into_iter()
            .map(|group| (group.id, group.name))
            .collect()
    };
    let items = layout::arrange(groups, rules.clone());
    let rules_count = rules.len();
    let defs = model::load_defs(&state.db, rules)
        .await
        .map_err(app_error)?;
    let lookups = Lookups::load(&state.db, family, &defs)
        .await
        .map_err(app_error)?;
    let defs: HashMap<Uuid, RuleDef> = defs.into_iter().map(|def| (def.rule.id, def)).collect();

    let (page, per_page) = runs_paging(&query);
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM rule_runs rr JOIN rules r ON r.id = rr.rule_id WHERE r.family_id = $1",
    )
    .bind(family)
    .fetch_one(&state.db)
    .await
    .map_err(app_error)?;
    let pagy = Pagy::new(u64::try_from(total).unwrap_or(0), page, per_page);
    let runs: Vec<RuleRun> = sqlx::query_as(
        "SELECT rr.* FROM rule_runs rr JOIN rules r ON r.id = rr.rule_id \
         WHERE r.family_id = $1 ORDER BY rr.executed_at DESC, rr.id LIMIT $2 OFFSET $3",
    )
    .bind(family)
    .bind(i64::from(pagy.limit))
    .bind(i64::from(pagy.page - 1) * i64::from(pagy.limit))
    .fetch_all(&state.db)
    .await
    .map_err(app_error)?;
    let run_rule_ids: Vec<Uuid> = runs.iter().map(|run| run.rule_id).collect();
    let rule_names: HashMap<Uuid, Option<String>> = sqlx::query_as::<_, (Uuid, Option<String>)>(
        "SELECT id, name FROM rules WHERE id = ANY($1)",
    )
    .bind(&run_rule_ids)
    .fetch_all(&state.db)
    .await
    .map_err(app_error)?
    .into_iter()
    .collect();
    let runs: Vec<RunRow> = runs
        .into_iter()
        .map(|run| {
            let rule_name = rule_names.get(&run.rule_id).cloned().flatten();
            RunRow { run, rule_name }
        })
        .collect();
    let pagination = (pagy.last() > 1).then(|| {
        let mut bar = Pagination::new(pagy).path("/rules");
        if let Some(per_page) = query.get("per_page") {
            bar = bar.param("per_page", per_page);
        }
        bar
    });

    let view = IndexView {
        items: &items,
        defs: &defs,
        lookups: &lookups,
        groups: &group_names,
        rules_count,
        params: &query,
        runs: &runs,
        pagination,
        guest: guest(&current),
    };
    let title = t("rules.index.page_title");
    let page = Page {
        page_title: Some(title.clone()),
        page_actions: Some(index_views::index_actions(rules_count > 0, guest(&current))),
        ..Page::new(index_views::index_body(&view)).title(&title)
    };
    Ok(http::page(
        &state,
        &current,
        &headers,
        "/rules",
        Shell::Settings,
        page,
        StatusCode::OK,
    )
    .await)
}

fn dialog(title: &str, body: Html, reload_on_close: bool) -> Html {
    Dialog::new()
        .reload_on_close(reload_on_close)
        .header(DialogHeader::new().title(title))
        .body(body)
        .render()
}

fn back_link() -> String {
    "<a href=\"/rules\">Back to rules</a>".to_string()
}

fn form_dialog(verb: &str, rule: &FormRule, ctx: &FormContext) -> Html {
    let title = match rule.name.as_deref().filter(|name| !name.is_empty()) {
        Some(name) if verb == "Edit" => format!("Edit {} rule \"{name}\"", rule.resource_type),
        _ if verb == "Edit" => format!("Edit {} rule", rule.resource_type),
        _ => format!("New {} rule", rule.resource_type),
    };
    let body = dialog(&title, form_views::form_body(rule, ctx), false);
    Html(format!("{}{}", back_link(), body.0))
}

async fn form_page(
    state: &AppState,
    current: &CurrentUser,
    headers: &HeaderMap,
    path: &str,
    verb: &str,
    rule: &FormRule,
    status: StatusCode,
) -> Result<Response, kernel::AppError> {
    let currency = current
        .family
        .currency
        .clone()
        .unwrap_or_else(|| "USD".to_string());
    let ctx = FormContext::load(&state.db, current.family.id, &currency, rule)
        .await
        .map_err(app_error)?;
    let page = Page::new(form_dialog(verb, rule, &ctx));
    Ok(http::page(
        state,
        current,
        headers,
        path,
        Shell::Application,
        page,
        status,
    )
    .await)
}

/// `RulesController#new`: the form, prefilled from the query (a merchant or name, an action).
async fn new(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let family = current.family.id;
    let mut rule = FormRule {
        resource_type: query
            .get("resource_type")
            .filter(|kind| SUPPORTED_RESOURCE_TYPES.contains(&kind.as_str()))
            .cloned()
            .unwrap_or_else(|| "transaction".to_string()),
        ..FormRule::default()
    };
    let name = query.get("name").filter(|name| !name.is_empty());
    let merchant = match query
        .get("merchant_id")
        .and_then(|id| Uuid::parse_str(id).ok())
    {
        Some(id) => filters::merchants(&state.db, family)
            .await
            .map_err(app_error)?
            .into_iter()
            .find(|(_, merchant)| *merchant == id.to_string()),
        None => None,
    };
    if let Some((_, merchant_id)) = merchant {
        rule.name = name.cloned();
        rule.conditions.push(form_views::FormCondition {
            condition_type: "transaction_merchant".to_string(),
            operator: "=".to_string(),
            value: Some(merchant_id),
            ..Default::default()
        });
    } else if let Some(name) = name {
        rule.name = Some(name.clone());
        rule.conditions.push(form_views::FormCondition {
            condition_type: "transaction_name".to_string(),
            operator: "like".to_string(),
            value: Some(name.clone()),
            ..Default::default()
        });
    }
    if let (Some(action_type), Some(value)) = (
        query.get("action_type"),
        query.get("action_value").filter(|value| !value.is_empty()),
    ) && executors::ACTION_KEYS.contains(&action_type.as_str())
    {
        rule.actions.push(form_views::FormAction {
            id: None,
            action_type: action_type.clone(),
            value: Some(value.clone()),
        });
    }
    form_page(
        &state,
        &current,
        &headers,
        "/rules/new",
        "New",
        &rule,
        StatusCode::OK,
    )
    .await
}

/// Whether a refused save names a field a native select cannot show again (Sure answers with
/// plain text instead of the form).
fn invalid_selector(errors: &[String]) -> bool {
    errors.iter().any(|message| {
        let message = message.to_lowercase();
        message.starts_with("resource type")
            || message.contains("action type")
            || message.contains("condition type")
            || message.contains(" operator ")
    })
}

#[allow(clippy::too_many_arguments)]
async fn render_invalid(
    state: &AppState,
    current: &CurrentUser,
    headers: &HeaderMap,
    path: &str,
    verb: &str,
    stored: Option<&RuleDef>,
    input: &RuleInput,
    errors: Vec<String>,
) -> Result<Response, kernel::AppError> {
    if invalid_selector(&errors) {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            ui::partials::to_sentence(&errors),
        )
            .into_response());
    }
    let rule = FormRule::from_input(stored, input, errors);
    form_page(
        state,
        current,
        headers,
        path,
        verb,
        &rule,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await
}

/// `RulesController#create`: a new rule starts off, and the confirmation dialog offers to run it.
async fn create(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Body(fields): Body,
) -> Result<Response, kernel::AppError> {
    let Some(param) = rule_params(&fields) else {
        return Ok(bad_request());
    };
    let input = RuleInput::from_param(&param);
    let options = SaveOptions {
        check_merchants: true,
    };
    match save::save_rule(&state.db, current.family.id, None, &input, options).await {
        Ok(rule) => Ok(redirect(&format!(
            "/rules/{}/confirm?reload_on_close=true",
            rule.id
        ))),
        Err(SaveError::Invalid(errors)) => {
            render_invalid(
                &state, &current, &headers, "/rules", "New", None, &input, errors,
            )
            .await
        }
        Err(SaveError::NotFound) => Ok(not_found()),
        Err(SaveError::Db(error)) => Err(app_error(error)),
    }
}

async fn find_def(
    state: &AppState,
    current: &CurrentUser,
    id: Uuid,
) -> Result<Option<RuleDef>, kernel::AppError> {
    let Some(rule) = model::find_rule(&state.db, current.family.id, id)
        .await
        .map_err(app_error)?
    else {
        return Ok(None);
    };
    Ok(Some(
        model::load_def(&state.db, rule).await.map_err(app_error)?,
    ))
}

/// `RulesController#edit`.
async fn edit(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let Some(def) = find_def(&state, &current, id).await? else {
        return Ok(not_found());
    };
    let rule = FormRule::from_def(&def);
    form_page(
        &state,
        &current,
        &headers,
        &format!("/rules/{id}/edit"),
        "Edit",
        &rule,
        StatusCode::OK,
    )
    .await
}

/// `RulesController#update`.
async fn update(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Body(fields): Body,
) -> Result<Response, kernel::AppError> {
    let Some(stored) = find_def(&state, &current, id).await? else {
        return Ok(not_found());
    };
    let Some(param) = rule_params(&fields) else {
        return Ok(bad_request());
    };
    let input = RuleInput::from_param(&param);
    let options = SaveOptions {
        check_merchants: true,
    };
    match save::save_rule(&state.db, current.family.id, Some(id), &input, options).await {
        Ok(_) => {
            let flash = Flash::notice(t("rules.update.success"));
            let back = http::back_or(&headers, "/rules");
            if http::accepts_turbo_stream(&headers) {
                // `stream_redirect_back_or_to`: the flash rides on the redirect target.
                let response = http::turbo_stream_redirect(&back);
                let (parts, body) = response.into_parts();
                let flashed = redirect_with(&headers, &state, &back, &flash);
                let (flash_parts, _) = flashed.into_parts();
                let mut response = Response::from_parts(parts, body);
                for (name, value) in &flash_parts.headers {
                    if name == axum::http::header::SET_COOKIE {
                        response.headers_mut().append(name.clone(), value.clone());
                    }
                }
                return Ok(response);
            }
            Ok(redirect_with(&headers, &state, &back, &flash))
        }
        Err(SaveError::Invalid(errors)) => {
            render_invalid(
                &state,
                &current,
                &headers,
                &format!("/rules/{id}"),
                "Edit",
                Some(&stored),
                &input,
                errors,
            )
            .await
        }
        Err(SaveError::NotFound) => Ok(not_found()),
        Err(SaveError::Db(error)) => Err(app_error(error)),
    }
}

/// `RulesController#destroy`.
async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    match save::destroy_rule(&state.db, current.family.id, id).await {
        Ok(()) => Ok(redirect_with(
            &headers,
            &state,
            "/rules",
            &Flash::notice(t("rules.destroy.success")),
        )),
        Err(SaveError::NotFound) => Ok(not_found()),
        Err(error) => Err(app_error(error)),
    }
}

/// `RulesController#destroy_all`: the groups go too, since without rules they would be empty.
async fn destroy_all(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    save::destroy_all(&state.db, current.family.id)
        .await
        .map_err(app_error)?;
    Ok(redirect_with(
        &headers,
        &state,
        "/rules",
        &Flash::notice(t("rules.destroy_all.success")),
    ))
}

/// `RulesController#reorder`: the order of the top-level items (`items`).
async fn reorder(
    State(state): State<AppState>,
    current: CurrentUser,
    Body(fields): Body,
) -> Result<Response, kernel::AppError> {
    let keys: Vec<String> = values(&fields, "items[]")
        .into_iter()
        .map(str::to_string)
        .collect();
    if keys.is_empty()
        && field(&fields, "items").is_none()
        && !fields.iter().any(|(key, _)| key == "items[]")
    {
        return Ok(bad_request());
    }
    match layout::reorder(&state.db, current.family.id, &keys).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT.into_response()),
        Err(ReorderError::Db(error)) => Err(app_error(error)),
        Err(_) => Ok(unprocessable()),
    }
}

/// `RulesController#apply`: switches the rule on and runs it, ignoring attribute locks.
async fn apply(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let Some(rule) = model::find_rule(&state.db, current.family.id, id)
        .await
        .map_err(app_error)?
    else {
        return Ok(not_found());
    };
    let resource = rule.resource_type.clone();
    if !save::set_active(&state.db, rule, true)
        .await
        .map_err(app_error)?
    {
        return Ok(unprocessable());
    }
    jobs::enqueue_rule(&state.db, id, true)
        .await
        .map_err(app_error)?;
    let mut label = resource.replace('_', " ");
    if let Some(first) = label.get(..1) {
        label = format!("{}{}", first.to_uppercase(), &label[1..]);
    }
    let back = http::back_or(&headers, "/rules");
    Ok(redirect_with(
        &headers,
        &state,
        &back,
        &Flash::notice(format!("{label} rule activated")),
    ))
}

/// `RulesController#confirm`: how many transactions the rule applies to, with the rules above.
async fn confirm(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, kernel::AppError> {
    let Some(def) = find_def(&state, &current, id).await? else {
        return Ok(not_found());
    };
    let family = current.family.id;
    let ordered = {
        let mut conn = state.db.acquire().await.map_err(app_error)?;
        model::ordered_rules(&mut conn, family)
            .await
            .map_err(app_error)?
    };
    let above = ordered
        .iter()
        .take_while(|rule| rule.id != id)
        .filter(|rule| rule.active)
        .count();
    let affected = matching::affected_resource_count(&state.db, &def)
        .await
        .map_err(|error| app_error(anyhow::anyhow!(error.to_string())))?;
    let title = match def.rule.name.as_deref().filter(|name| !name.is_empty()) {
        Some(name) => t_with("rules.confirm.title_with_name", &[("name", &name)]),
        None => t("rules.confirm.title"),
    };
    let resource = format!("{}s", def.rule.resource_type);
    let mut body = format!(
        "<p class=\"text-secondary text-sm mb-4\">{}</p>",
        t_html(
            "rules.confirm.apply_notice_html",
            &[("count", &affected), ("resource", &resource)]
        )
        .0
    );
    if above > 0 {
        body.push_str(&format!(
            "<p class=\"text-secondary text-sm mb-4\">{}</p>",
            escape(&t_with(
                "rules.confirm.rules_above_notice",
                &[("count", &above)]
            ))
        ));
    }
    body.push_str(
        &Button::new()
            .text(&t("rules.confirm.confirm_changes"))
            .href(&format!("/rules/{id}/apply"))
            .method("post")
            .full_width()
            .data("turbo_frame", "_top")
            .render()
            .0,
    );
    let reload = query
        .get("reload_on_close")
        .is_some_and(|value| !value.is_empty());
    let page = Page::new(Html(format!(
        "{}{}",
        back_link(),
        dialog(&title, Html(body), reload).0
    )));
    Ok(http::page(
        &state,
        &current,
        &headers,
        &format!("/rules/{id}/confirm"),
        Shell::Application,
        page,
        StatusCode::OK,
    )
    .await)
}

/// `RulesController#confirm_all`.
async fn confirm_all(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    let family = current.family.id;
    let rules = {
        let mut conn = state.db.acquire().await.map_err(app_error)?;
        model::ordered_rules(&mut conn, family)
            .await
            .map_err(app_error)?
    };
    let count = rules.len();
    let defs = model::load_defs(&state.db, rules)
        .await
        .map_err(app_error)?;
    let total = matching::total_affected_resource_count(&state.db, &defs)
        .await
        .map_err(|error| app_error(anyhow::anyhow!(error.to_string())))?;
    let body = format!(
        "<p class=\"text-secondary text-sm mb-4\">{}</p>{}",
        escape(&t_with(
            "rules.apply_all.confirm_message",
            &[("count", &count), ("transactions", &total)]
        )),
        Button::new()
            .text(&t("rules.apply_all.confirm_button"))
            .href("/rules/apply_all")
            .method("post")
            .full_width()
            .data("turbo_frame", "_top")
            .render()
            .0
    );
    let page = Page::new(dialog(
        &t("rules.apply_all.confirm_title"),
        Html(body),
        false,
    ));
    Ok(http::page(
        &state,
        &current,
        &headers,
        "/rules/confirm_all",
        Shell::Application,
        page,
        StatusCode::OK,
    )
    .await)
}

/// `RulesController#apply_all`.
async fn apply_all(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Result<Response, kernel::AppError> {
    jobs::enqueue_apply_all(&state.db, current.family.id)
        .await
        .map_err(app_error)?;
    let back = http::back_or(&headers, "/rules");
    Ok(redirect_with(
        &headers,
        &state,
        &back,
        &Flash::notice(t("rules.apply_all.success")),
    ))
}

// ---------------------------------------------------------------- rule groups

fn group_name(fields: &Fields) -> String {
    field(fields, "rule_group[name]")
        .unwrap_or_default()
        .to_string()
}

fn group_dialog(title: &str, group_id: Option<Uuid>, name: &str) -> Html {
    let form = ui::forms::FormBuilder::new("rule_group");
    let (url, method) = match group_id {
        Some(id) => (format!("/rule_groups/{id}"), "patch"),
        None => ("/rule_groups".to_string(), "post"),
    };
    let attrs = ui::html::Attrs::new()
        .set("class", "space-y-4")
        .data("turbo_frame", "_top");
    let submit_key = if group_id.is_some() {
        "helpers.submit.update"
    } else {
        "helpers.submit.create"
    };
    let body = form.form_with(&url, method, &attrs, |form| {
        let input = form.text_field(
            "name",
            &ui::forms::Field::new()
                .label(&t("rule_groups.form.name_label"))
                .placeholder(&t("rule_groups.form.name_placeholder"))
                .flag("autofocus")
                .required()
                .value(name),
        );
        Html(format!(
            "{}<p class=\"text-xs text-secondary\">{}</p>{}",
            input.0,
            escape(&t("rule_groups.form.hint")),
            form.submit(&t_with(submit_key, &[("model", &"Rule group")]))
                .0
        ))
    });
    Html(format!("{}{}", back_link(), dialog(title, body, false).0))
}

async fn group_new(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
) -> Response {
    let page = Page::new(group_dialog(&t("rule_groups.new.title"), None, ""));
    http::page(
        &state,
        &current,
        &headers,
        "/rule_groups/new",
        Shell::Application,
        page,
        StatusCode::OK,
    )
    .await
}

async fn group_edit(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    let Some(group) = model::find_group(&state.db, current.family.id, id)
        .await
        .map_err(app_error)?
    else {
        return Ok(not_found());
    };
    let title = t_with("rule_groups.edit.title", &[("name", &group.name)]);
    let page = Page::new(group_dialog(&title, Some(id), &group.name));
    Ok(http::page(
        &state,
        &current,
        &headers,
        &format!("/rule_groups/{id}/edit"),
        Shell::Application,
        page,
        StatusCode::OK,
    )
    .await)
}

/// The form targets the whole page, so a refusal goes back to the list with the messages.
fn group_refused(headers: &HeaderMap, state: &AppState, errors: &[String]) -> Response {
    redirect_with(
        headers,
        state,
        "/rules",
        &Flash::alert(ui::partials::to_sentence(errors)),
    )
}

async fn group_create(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Body(fields): Body,
) -> Result<Response, kernel::AppError> {
    if !fields.iter().any(|(key, _)| key.starts_with("rule_group[")) {
        return Ok(bad_request());
    }
    match groups::create(&state.db, current.family.id, &group_name(&fields)).await {
        Ok(_) => Ok(redirect_with(
            &headers,
            &state,
            "/rules",
            &Flash::notice(t("rule_groups.create.success")),
        )),
        Err(GroupError::Invalid(errors)) => Ok(group_refused(&headers, &state, &errors)),
        Err(error) => Err(app_error(error)),
    }
}

async fn group_update(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Body(fields): Body,
) -> Result<Response, kernel::AppError> {
    if !fields.iter().any(|(key, _)| key.starts_with("rule_group[")) {
        return Ok(bad_request());
    }
    match groups::rename(&state.db, current.family.id, id, &group_name(&fields)).await {
        Ok(_) => Ok(redirect_with(
            &headers,
            &state,
            "/rules",
            &Flash::notice(t("rule_groups.update.success")),
        )),
        Err(GroupError::Invalid(errors)) => Ok(group_refused(&headers, &state, &errors)),
        Err(GroupError::NotFound) => Ok(not_found()),
        Err(error) => Err(app_error(error)),
    }
}

async fn group_destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, kernel::AppError> {
    match groups::destroy(&state.db, current.family.id, id).await {
        Ok(()) => Ok(redirect_with(
            &headers,
            &state,
            "/rules",
            &Flash::notice(t("rule_groups.destroy.success")),
        )),
        Err(GroupError::NotFound) => Ok(not_found()),
        Err(error) => Err(app_error(error)),
    }
}

/// `RuleGroupsController#reorder`: the order of the rules inside the group (`rule_ids`).
async fn group_reorder(
    State(state): State<AppState>,
    current: CurrentUser,
    Path(id): Path<Uuid>,
    Body(fields): Body,
) -> Result<Response, kernel::AppError> {
    let family = current.family.id;
    if model::find_group(&state.db, family, id)
        .await
        .map_err(app_error)?
        .is_none()
    {
        return Ok(not_found());
    }
    if !fields
        .iter()
        .any(|(key, _)| key == "rule_ids[]" || key == "rule_ids")
    {
        return Ok(bad_request());
    }
    let ids: Result<Vec<Uuid>, _> = values(&fields, "rule_ids[]")
        .into_iter()
        .map(Uuid::parse_str)
        .collect();
    let Ok(ids) = ids else {
        return Ok(unprocessable());
    };
    match layout::reorder_group(&state.db, family, id, &ids).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT.into_response()),
        Err(ReorderError::Db(error)) => Err(app_error(error)),
        Err(_) => Ok(unprocessable()),
    }
}

/// `RuleGroupsController#activation`: switches every rule of the group on or off.
async fn group_activation(
    State(state): State<AppState>,
    current: CurrentUser,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(query): Query<HashMap<String, String>>,
    Body(fields): Body,
) -> Result<Response, kernel::AppError> {
    let family = current.family.id;
    let Some(group) = model::find_group(&state.db, family, id)
        .await
        .map_err(app_error)?
    else {
        return Ok(not_found());
    };
    let Some(active) = field(&fields, "active").or(query.get("active").map(String::as_str)) else {
        return Ok(bad_request());
    };
    let active = params::boolean(active);
    let unchanged = groups::switch_rules(&state.db, family, id, active)
        .await
        .map_err(app_error)?;
    let flash = if unchanged.is_empty() {
        let key = if active {
            "rule_groups.activation.activated"
        } else {
            "rule_groups.activation.deactivated"
        };
        Flash::notice(t_with(key, &[("name", &group.name)]))
    } else {
        Flash::alert(t_with(
            "rule_groups.activation.partially_switched",
            &[("count", &unchanged.len())],
        ))
    };
    Ok(redirect_with(&headers, &state, "/rules", &flash))
}
