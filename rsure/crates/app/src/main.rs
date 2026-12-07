//! The `rsure` binary: mounts every crate's routes, jobs and hooks.
//! Feature crates never edit this file; they are all listed in `for_each_crate!`.

use kernel::AppState;

/// Calls `$m!(crate_name)` for every crate that exposes `routes`, `register_jobs` and `register_hooks`.
macro_rules! for_each_crate {
    ($m:ident) => {
        $m!(ui);
        $m!(analytics);
        $m!(engine_balances);
        $m!(feat_accounts);
        $m!(feat_entries);
        $m!(feat_taxonomy);
        $m!(feat_transfers);
        $m!(feat_settings);
        $m!(feat_dashboard);
        $m!(feat_reports);
        $m!(feat_budgets);
        $m!(feat_recurring);
        $m!(feat_investments);
        $m!(feat_loans);
        $m!(market_data);
    };
}

pub fn router() -> axum::Router<AppState> {
    let mut router = axum::Router::new().merge(kernel::routes());
    macro_rules! mount {
        ($c:ident) => {
            router = router.merge($c::routes());
        };
    }
    for_each_crate!(mount);
    router
}

pub fn registries() -> (kernel::jobs::Registry, kernel::hooks::Hooks) {
    let mut jobs = kernel::jobs::Registry::default();
    let mut hooks = kernel::hooks::Hooks::default();
    macro_rules! register {
        ($c:ident) => {
            $c::register_jobs(&mut jobs);
            $c::register_hooks(&mut hooks);
        };
    }
    for_each_crate!(register);
    (jobs, hooks)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _router = router();
    let _registries = registries();
    anyhow::bail!("the server is not wired up yet (WS-00)")
}
