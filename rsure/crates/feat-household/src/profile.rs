//! The household section of the profile page (Sure's `settings/profiles/show`): the family's
//! members and pending invitations, with removal and the invite buttons, and
//! `DELETE /settings/profile`, which removes a member.

use axum::Router;
use axum::extract::{Query, State};
use axum::response::Response;
use axum::routing::delete;
use axum_extra::extract::cookie::SignedCookieJar;
use kernel::AppState;
use kernel::auth::CurrentUser;
use kernel::auth::flash::Flash;
use kernel::hooks::ProfileContext;
use kernel::models::{Family, Invitation, Role, User};
use ui::ds::button::Button;
use ui::ds::pill::Pill;
use ui::helpers::CustomConfirm;
use ui::html::{Html, escape};
use ui::i18n::{t, t_with};
use ui::icons::Icon;
use uuid::Uuid;

use crate::http::{Fields, PROFILE, admin, now, redirect_with};
use crate::service::{self, RemoveMemberError, role_label};

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route(PROFILE, delete(destroy))
}

/// `DELETE /settings/profile?user_id=`: an admin removes another member of the family.
async fn destroy(
    State(state): State<AppState>,
    current: CurrentUser,
    jar: SignedCookieJar,
    Query(query): Query<Fields>,
) -> Result<Response, kernel::AppError> {
    if !admin(&current) {
        return Ok(redirect_with(
            jar,
            PROFILE,
            &Flash::alert(t("settings.profiles.destroy.not_authorized")),
        ));
    }
    let Some(user_id) = query.get("user_id").and_then(|id| Uuid::parse_str(id).ok()) else {
        return Ok(axum::response::IntoResponse::into_response(
            axum::http::StatusCode::NOT_FOUND,
        ));
    };
    if user_id == current.user.id {
        // The family's own admin check comes first in Sure, then the lookup in the family.
        return Ok(redirect_with(
            jar,
            PROFILE,
            &Flash::alert(t("settings.profiles.destroy.cannot_remove_self")),
        ));
    }
    let flash = match service::remove_member(&state, current.family.id, user_id).await? {
        Ok(true) => Flash::notice(t("settings.profiles.destroy.member_removed")),
        Ok(false) | Err(RemoveMemberError::LastSuperAdmin) => {
            Flash::alert(t("settings.profiles.destroy.member_removal_failed"))
        }
        Err(RemoveMemberError::OwnsOtherFamilyData) => {
            Flash::alert(t("settings.profiles.destroy.member_owns_other_family_data"))
        }
        Err(RemoveMemberError::NotFound) => {
            return Ok(axum::response::IntoResponse::into_response(
                axum::http::StatusCode::NOT_FOUND,
            ));
        }
    };
    Ok(redirect_with(jar, PROFILE, &flash))
}

/// The section's HTML for the signed-in user, as the profile page slot renders it.
pub(crate) async fn section(state: AppState, context: ProfileContext) -> anyhow::Result<String> {
    let Some(family) = Family::find(&state.db, context.family_id).await? else {
        return Ok(String::new());
    };
    let Some(viewer) = User::find(&state.db, context.family_id, context.user_id).await? else {
        return Ok(String::new());
    };
    // `unless Current.user.ui_layout_intro?`: guests see no household.
    if viewer.ui_layout == Some(kernel::models::UiLayout::Intro) {
        return Ok(String::new());
    }
    let members: Vec<User> =
        sqlx::query_as("SELECT * FROM users WHERE family_id = $1 ORDER BY created_at, id")
            .bind(context.family_id)
            .fetch_all(&state.db)
            .await?;
    let invitations = Invitation::pending_for_family(&state.db, context.family_id, now()).await?;
    let links = LinkBase::new(&context.base_url);
    Ok(render(&family, &viewer, &members, &invitations, &links).0)
}

fn pill(label: &str) -> String {
    Pill::new()
        .label(label)
        .tone("gray")
        .marker(false)
        .size("sm")
        .render()
        .0
}

/// `CustomConfirm.for_resource_deletion(name, high_severity: true)`: Sure shows the name as it is
/// stored, so an email address is not title-cased.
fn confirm_for_deletion(name: &str) -> serde_json::Value {
    let resource: &[(&str, &dyn std::fmt::Display)] = &[("resource", &name)];
    CustomConfirm::new()
        .destructive(true)
        .title(&t_with(
            "shared.custom_confirm.resource_deletion_title",
            resource,
        ))
        .body(&t_with(
            "shared.custom_confirm.resource_deletion_body",
            resource,
        ))
        .btn_text(&t_with(
            "shared.custom_confirm.resource_deletion_btn_text",
            resource,
        ))
        .to_data_attribute()
}

fn remove_button(href: &str, name: &str) -> String {
    Button::new()
        .variant("icon")
        .icon("x")
        .href(href)
        .method("delete")
        .confirm(&confirm_for_deletion(name).to_string())
        .render()
        .0
}

/// Where the invitation links an admin copies point: the host the mail settings name
/// (`APP_DOMAIN`), else the host of this request.
struct LinkBase<'a>(&'a str);

impl<'a> LinkBase<'a> {
    fn new(request_base: &'a str) -> Self {
        Self(request_base)
    }

    fn url(&self, path: &str) -> String {
        match kernel::mail::settings() {
            Some(settings) => settings.url(path),
            None => format!("{}{path}", self.0),
        }
    }
}

fn render(
    family: &Family,
    viewer: &User,
    members: &[User],
    invitations: &[Invitation],
    links: &LinkBase<'_>,
) -> Html {
    let viewer_is_admin = matches!(viewer.role, Role::Admin | Role::SuperAdmin);
    let group = family.moniker == "Group";
    let title = t(if group {
        "settings.profiles.show.group_title"
    } else {
        "settings.profiles.show.household_title"
    });
    let subtitle = t_with(
        "settings.profiles.show.household_subtitle",
        &[
            ("moniker_plural", &if group { "groups" } else { "families" }),
            ("moniker", &family.moniker.to_lowercase()),
        ],
    );

    let mut rows = String::new();
    for user in members {
        let removal = if viewer_is_admin && user.id != viewer.id {
            format!(
                "<div class=\"ml-auto\">{}</div>",
                remove_button(
                    &format!("{PROFILE}?user_id={}", user.id),
                    &user.display_name()
                )
            )
        } else {
            String::new()
        };
        rows.push_str(&format!(
            "<div class=\"flex gap-2 mt-2 items-center bg-container p-4 shadow-border-xs rounded-lg\">\
             <div class=\"w-9 h-9 shrink-0\">{avatar}</div>\
             <p class=\"text-primary font-medium text-sm\">{name}</p>{role}{removal}</div>",
            avatar = avatar(&user.initials()),
            name = escape(&user.display_name()),
            role = pill(&role_label(user.role.as_str())),
        ));
    }
    for invitation in invitations {
        rows.push_str(&invitation_row(invitation, viewer_is_admin, links));
    }
    let invite_links = if viewer_is_admin {
        let link = |href: &str, icon: &str, text: &str| {
            format!(
                "<a class=\"bg-container-inset flex items-center justify-center gap-2 text-secondary mt-1 hover:bg-container-inset-hover rounded-lg px-4 py-2 w-full text-center\" \
                 data-turbo-frame=\"modal\" href=\"{href}\">{icon}{text}</a>",
                icon = Icon::new(icon).render().0,
                text = escape(text),
            )
        };
        format!(
            "{}{}",
            link(
                "/invitations/new",
                "plus",
                &t("settings.profiles.show.invite_member")
            ),
            link(
                "/invitations/bulk",
                "users",
                &t("settings.profiles.show.invite_multiple")
            ),
        )
    } else {
        String::new()
    };
    Html(format!(
        "<section class=\"bg-container shadow-border-xs rounded-xl p-4 space-y-4\">\
         <div><h2 class=\"text-lg font-medium text-primary\">{title}</h2>\
         <p class=\"text-secondary text-sm mt-1\">{subtitle}</p></div>\
         <div class=\"space-y-4\"><div class=\"space-y-4\">\
         <div class=\"@container bg-container-inset rounded-xl p-1\">\
         <div class=\"px-4 py-2\"><p class=\"uppercase text-xs text-secondary font-medium\">{family_name} &middot; {count}</p></div>\
         {rows}{invite_links}</div></div></div></section>",
        title = escape(&title),
        subtitle = escape(&subtitle),
        family_name = escape(family.name.as_deref().unwrap_or_default()),
        count = members.len(),
    ))
}

/// `settings/_user_avatar.html.erb` without a profile image.
fn avatar(initials: &str) -> String {
    format!(
        "<div class=\"w-full h-full bg-surface-inset hover:bg-surface-inset-hover text-secondary rounded-full flex items-center justify-center text-lg uppercase relative\">{}</div>",
        escape(initials)
    )
}

/// A pending invitation: its address, a "Pending" pill and, for an admin, the link to copy and the
/// button that removes it.
fn invitation_row(invitation: &Invitation, viewer_is_admin: bool, links: &LinkBase<'_>) -> String {
    let email = invitation.email();
    let initial = email
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    // RSure is always self-hosted, so an admin always sees the link.
    let show_link = viewer_is_admin;
    let row_class = if show_link {
        "flex flex-col @2xl:flex-row @2xl:items-center"
    } else {
        "flex items-center"
    };
    let accept_path = links.url(&format!("/invitations/{}/accept", invitation.token()));
    let admin_part = if viewer_is_admin {
        let link = if show_link {
            format!(
                "<div class=\"flex items-center gap-2 min-w-0 flex-1\" data-controller=\"clipboard\">\
                 <p class=\"text-secondary text-sm shrink-0\">{label}</p>\
                 <span data-clipboard-target=\"source\" class=\"hidden\">{path}</span>\
                 <input type=\"text\" readonly autocomplete=\"off\" value=\"{path}\" \
                 class=\"text-sm bg-surface-inset px-2 py-1 rounded border border-secondary min-w-0 flex-1 @2xl:flex-none @2xl:w-72\">\
                 <button data-action=\"clipboard#copy\" class=\"text-secondary hover:text-primary shrink-0\">\
                 <span data-clipboard-target=\"iconDefault\">{copy}</span>\
                 <span class=\"hidden\" data-clipboard-target=\"iconSuccess\">{check}</span></button></div>",
                label = escape(&t("settings.profiles.show.invitation_link")),
                path = escape(&accept_path),
                copy = Icon::new("copy").render().0,
                check = Icon::new("check").render().0,
            )
        } else {
            String::new()
        };
        format!(
            "<div class=\"flex items-center justify-end gap-4\">{link}{}</div>",
            remove_button(&format!("/invitations/{}", invitation.id), email)
        )
    } else {
        String::new()
    };
    format!(
        "<div id=\"invitation_{id}\" class=\"{row_class} gap-2 justify-between mt-2 bg-container p-4 shadow-border-xs rounded-lg\">\
         <div class=\"flex gap-2 items-center min-w-0\"><div class=\"w-9 h-9 shrink-0\">\
         <div class=\"text-inverse w-full h-full bg-surface-inset rounded-full flex items-center justify-center text-lg uppercase\">{initial}</div></div>\
         <div class=\"flex items-center gap-2 min-w-0\"><p class=\"text-primary font-medium text-sm truncate\">{email}</p>{pending}</div></div>\
         {admin_part}</div>",
        id = invitation.id,
        initial = escape(&initial),
        email = escape(email),
        pending = pill(&t("settings.profiles.show.pending")),
    )
}
