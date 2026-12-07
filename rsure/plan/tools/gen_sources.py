"""Build per-workstream Sure source maps and sizes, and inject them into plan files.

usage: python gen_sources.py tree.json assign.json plan_dir
"""
import json, re, sys, os, collections

tree = json.load(open(sys.argv[1]))
assign = json.load(open(sys.argv[2]))
plan_dir = sys.argv[3]
sizes = {e["path"]: e.get("size", 0) for e in tree["tree"] if e["type"] == "blob"}

owner = {}
for bucket, files in assign.items():
    for f in files:
        owner[f] = bucket

OVERRIDES = [
    (r"middleware/asset_cache_control", "WS-01"),
    (r"services/cron_scheduler|validators/database_text_validator", "WS-00"),
    (r"account/(chartable|ledger_flows|syncer|sync_complete_event)", "WS-12"),
    (r"UI/account/balance_reconciliation|accounts/activity_filters|accounts/show/_activity", "WS-11"),
    (r"accounts/show/_statements|transactions/_reconcile_|_reconcile_status_filter", "OUT:deferred"),
    (r"recurring_transactions(_controller|_helper|/)|transactions/_mark_recurring", "WS-23"),
    (r"transactions/_transfer_match", "WS-14"),
    (r"transactions/convert_to_trade", "WS-24"),
    (r"pages/dashboard/_balance_sheet", "WS-20"),
    (r"security/provided|holdings/sync_prices|security_placeholder_settlement", "OUT:integrations"),
    (r"api/v1/|sessions/mobile_sso|pages/_release_notes|google_sheets|onboardings/(trial|tools)|settings/securities|clear_stale_contribution", "OUT:deferred"),
    (r"budget_categor", "WS-22"),
    (r"reports/category_selection", "WS-21"),
    (r"test/models/security/tags_test", "WS-24"),
    (r"exchange_rate/usd_cross", "WS-00"),
    (r"exchange_rate/(importer|provided|balance_refresh)|settings/hostings|settings_hostings|hostings_helper", "WS-30"),
    (r"account/(opening_balance_manager|current_balance_manager|anchorable)", "WS-10"),
    (r"account/(reconciliation_manager|reconcileable)", "WS-11"),
    (r"cash_flows_controller", "WS-20"),
    (r"app/controllers/(sessions|registrations|passwords|current_sessions|users)_controller|app/views/(sessions|registrations|passwords|users)/|test/controllers/(sessions|registrations|passwords|current_sessions|users)_controller|locales/views/(sessions|registrations|passwords|users)/", "WS-16"),
    # (regex on path, new owner)
    (r"app/models/concerns/scoped_search|test/models/concerns/scoped_search|test/support/family_lock_test_helper", "WS-00"),
    (r"app/models/address\.rb|test/models/address_test", "WS-10"),
    (r"test/controllers/cash_flow_preview_test", "WS-20"),
    (r"profile_image_preview_controller", "WS-16"),
    (r"app/javascript/services/currencies_service|test/components/previews/", "WS-01"),
    (r"(app|test)/models/holding/|test/models/holding_test|app/models/holding\.rb", "WS-24"),
    (r"app/models/account/(activity_feed_data|search)\.rb|test/models/account/(activity_feed|search)|components/UI/account/activity_(feed|date)", "WS-11"),
    (r"app/models/account/(health_status|reconciliation_indicator)\.rb", "WS-10"),
    (r"app/models/account/linkable|app/models/account/provider_import_adapter|app/models/account/market_data_importer", "OUT:integrations"),
    (r"apply_(all_|immediate_)?rules_job|categorize_controller\.js|file_upload_controller|_encryption_migration_guide", "OUT:deferred"),
    (r"bank_search_controller|up_entry/", "OUT:integrations"),
]
for f in list(owner):
    for rx, new in OVERRIDES:
        if re.search(rx, f):
            owner[f] = new
            break

by_ws = collections.defaultdict(list)
for f, ws in owner.items():
    by_ws[ws].append(f)

def kind(p):
    if p.startswith("test/"):
        return "test"
    if p.startswith("config/locales/"):
        return "locale"
    if p.endswith((".rb", ".erb", ".jbuilder", ".rake")) or p in ("db/schema.rb",) or p.endswith(".yml"):
        return "port"
    return "reuse"

def group(files):
    g = collections.defaultdict(list)
    for f in sorted(files):
        d, _, name = f.rpartition("/")
        g[d].append(name)
    return g

def fmt(files, limit_dirs=None):
    out = []
    for d, names in sorted(group(files).items()):
        out.append(f"- `{d}/`: " + ", ".join(names))
    return "\n".join(out) if out else "- (none)"

def locale_dirs(files):
    dirs = sorted({f.rsplit("/", 1)[0] for f in files})
    return "\n".join(f"- `{d}/` (all languages)" for d in dirs) if dirs else "- (none)"

summary = {}
for ws, files in by_ws.items():
    k = collections.defaultdict(list)
    for f in files:
        k[kind(f)].append(f)
    summary[ws] = {
        "port_files": len(k["port"]), "port_lines": sum(sizes[f] for f in k["port"]) // 42,
        "reuse_files": len(k["reuse"]), "reuse_kb": sum(sizes[f] for f in k["reuse"]) // 1024,
        "test_files": len(k["test"]), "test_lines": sum(sizes[f] for f in k["test"]) // 42,
        "locale_files": len(k["locale"]),
    }
    if not ws.startswith("WS-"):
        continue
    text = (
        f"_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._\n\n"
        f"**Size:** about {summary[ws]['port_lines']:,} lines of Ruby/ERB to port ({summary[ws]['port_files']} files), "
        f"{summary[ws]['reuse_files']} JS/CSS/asset files to copy ({summary[ws]['reuse_kb']:,} KB), "
        f"{summary[ws]['test_files']} test files to port (about {summary[ws]['test_lines']:,} lines).\n\n"
        f"### Port (Ruby / ERB)\n{fmt(k['port'])}\n\n"
        f"### Copy as-is (Stimulus, CSS, assets)\n{fmt(k['reuse'])}\n\n"
        f"### Tests to port (behaviour oracle)\n{fmt(k['test'])}\n\n"
        f"### Translations\n{locale_dirs(k['locale'])}\n"
    )
    for name in os.listdir(os.path.join(plan_dir, "workstreams")):
        if name.startswith(ws):
            p = os.path.join(plan_dir, "workstreams", name)
            body = open(p, encoding="utf-8").read()
            start, end = "<!-- SOURCE-MAP:START -->", "<!-- SOURCE-MAP:END -->"
            if start in body:
                pre = body.split(start)[0]
                post = body.split(end)[1] if end in body else ""
                body = pre + start + "\n" + text + end + post
                open(p, "w", encoding="utf-8").write(body)

print(f"{'bucket':18s} {'port files':>10s} {'port lines':>10s} {'reuse files':>11s} {'reuse KB':>8s} {'test files':>10s} {'test lines':>10s}")
for ws in sorted(summary):
    s = summary[ws]
    print(f"{ws:18s} {s['port_files']:10d} {s['port_lines']:10,d} {s['reuse_files']:11d} {s['reuse_kb']:8,d} {s['test_files']:10d} {s['test_lines']:10,d}")
json.dump(summary, open(os.path.join(os.path.dirname(sys.argv[2]), "summary.json"), "w"), indent=1)
