//! Sure's family, user and account access policies.

use uuid::Uuid;

use crate::models::{Role, User};

fn super_admin(user: Option<&User>) -> bool {
    user.is_some_and(|u| u.role == Role::SuperAdmin)
}

/// Every record RSure serves is scoped by family; a user may only act inside their own.
pub fn same_family(user: &User, family_id: Uuid) -> bool {
    user.family_id == family_id
}

/// SQL predicates for Sure's account-sharing scopes.
///
/// The caller must independently restrict the account to the current family and bind
/// the user ID at `user_parameter`. The alias is a SQL identifier, not user input.
/// Predicates use `EXISTS` so multiple shares never duplicate account rows.
pub struct AccountAccess {
    account: String,
    user_parameter: usize,
}

impl AccountAccess {
    /// Creates predicates for an account table alias and a one-based PostgreSQL bind index.
    /// Returns `None` for an invalid identifier or bind index.
    pub fn new(account: &str, user_parameter: usize) -> Option<Self> {
        let mut chars = account.chars();
        let valid_first = chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
        if !valid_first
            || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
            || user_parameter == 0
        {
            return None;
        }
        Some(Self {
            account: format!("\"{account}\""),
            user_parameter,
        })
    }

    fn for_share(&self, condition: &str) -> String {
        let account = &self.account;
        let user = self.user_parameter;
        format!(
            "({account}.owner_id = ${user} OR EXISTS (SELECT 1 FROM account_shares \
             WHERE account_shares.account_id = {account}.id \
             AND account_shares.user_id = ${user}{condition}))"
        )
    }

    /// Accounts owned by or shared with the user.
    pub fn accessible_by(&self) -> String {
        self.for_share("")
    }

    /// Accounts owned by the user or shared with full control.
    pub fn writable_by(&self) -> String {
        self.for_share(" AND account_shares.permission = 'full_control'")
    }

    /// Accounts the user may annotate.
    pub fn annotatable_by(&self) -> String {
        self.for_share(" AND account_shares.permission IN ('full_control', 'read_write')")
    }

    /// Accounts included in the user's financial calculations.
    pub fn included_in_finances_for(&self) -> String {
        self.for_share(" AND account_shares.include_in_finances = TRUE")
    }

    /// Accounts accessible to every active user in the account's family.
    pub fn accessible_by_all_active_members(&self) -> String {
        let account = &self.account;
        format!(
            "NOT EXISTS (SELECT 1 FROM users WHERE users.family_id = {account}.family_id \
             AND users.active = TRUE AND users.id IS DISTINCT FROM {account}.owner_id \
             AND NOT EXISTS (SELECT 1 FROM account_shares \
             WHERE account_shares.account_id = {account}.id \
             AND account_shares.user_id = users.id))"
        )
    }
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
