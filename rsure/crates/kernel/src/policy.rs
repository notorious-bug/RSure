//! Sure's Pundit policies that apply to a single-household install. Account sharing and SSO
//! provider policies are out of scope (see WS-00).

use uuid::Uuid;

use crate::models::{Role, User};

fn super_admin(user: Option<&User>) -> bool {
    user.is_some_and(|u| u.role == Role::SuperAdmin)
}

/// Every record RSure serves is scoped by family; a user may only act inside their own.
pub fn same_family(user: &User, family_id: Uuid) -> bool {
    user.family_id == family_id
}

/// `FamilyPolicy`.
pub struct FamilyPolicy;

impl FamilyPolicy {
    pub fn destroy(user: Option<&User>) -> bool {
        super_admin(user)
    }
}

/// `UserPolicy`.
pub struct UserPolicy;

impl UserPolicy {
    pub fn index(user: Option<&User>) -> bool {
        super_admin(user)
    }

    pub fn update(user: Option<&User>) -> bool {
        super_admin(user)
    }

    /// Never the acting user themselves.
    pub fn destroy(user: Option<&User>, target: &User) -> bool {
        super_admin(user) && user.is_some_and(|u| u.id != target.id)
    }
}
