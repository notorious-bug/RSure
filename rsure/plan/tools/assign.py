"""Assign every Sure source/test file to a rewrite workstream (or to out-of-scope)."""
import json, re, sys, collections

tree = json.load(open(sys.argv[1]))
mode = sys.argv[2] if len(sys.argv) > 2 else "summary"

AREAS = ("app/", "lib/", "test/", "config/locales/", "config/currencies.yml", "config/exchanges.yml",
         "db/schema.rb", "vendor/javascript/", "config/importmap.rb")

PROVIDERS = (r"plaid|simplefin|lunchflow|enable_banking|coinbase|binance|kraken|snaptrade|sophtron|mercury|"
             r"wise|ibkr|trade_republic|trading212|questrade|akahu|brex|coinspot|coinstats|fio_|fio/|indexa|"
             r"monobank|redbark|sharesight|truelayer|onchain|financekit|up_item|up_account|tinkoff|yahoo|"
             r"alpha_vantage|twelve_data|tiingo|eodhd|frankfurter|synth|mansa|mfapi|moex|realie|rentcast|"
             r"chimnie|terrascout|etherscan|blockscout|mempool|solana|jupiter|polkadot|cosmos|routescan|evm_")

OUT = [
    ("AI", r"(^|/|_)(ai|assistant|chat|chats|messages?|llm|evals?|vector_store|insights?|tool_calls?|mcp|"
           r"bayes|weekly_cleanup|langfuse|openai|anthropic)(_|/|\.|s_|$)|smart_fill|smart_configuration|ai_review|"
           r"(recurring_transaction/suggestion|category_suggestion|ai_suggestion)|auto_categoriz|auto_merchant|enhance|classifiers?/|classifier_|settings/classifier|"
           r"data_enrichment|enrichable|similar_merchant|label_normalizer|eval_data|user_message|ai_settings|"
           r"category_provenance|worker_ai|clear_ai|ai_feature|requires_ai|chat_reservation|ai_prompt|app/prompts/|bills/ai_|_ai_"),
    ("integrations", r"provider|" + PROVIDERS + r"|sync_schedule|pending_duplicate|logo_fetch|account_logo|"
           r"logo_backfill|market_data|price/importer|import_windows|health_check|_connectable|"
           r"syncable_interface|bills_feed_|exchange_rate_balance_refresh|security/(resolver|merger|plan_restriction|warsaw)|"
           r"card_authorization_hold|ignorable_provider|iso_numeric|ssl_configurable|base_url_allowlist|"
           r"http_transport|rate_limitable|sync_stats|process_linked_account|follow_up_sync|sync_all_providers|"
           r"sync_hourly|sync_scheduled_items|property_valuation|avm_|identity_block|webhooks?"),
    ("deferred", r"goal|(^|/|_)imports?(/|_|\.|$)|import_|_import|qif|export|archived_export|data_importer|"
           r"(^|/)rules?(/|_|\.|$)|rule_|ruleable|split|attachment|crypto|invitation|invite_code|account_shar|"
           r"budget_share|api/|oauth|doorkeeper|oidc|(^|/|_)sso|webauthn|passkey|mfa|impersonat|admin|subscription|"
           r"stripe|(^|/)plans?(_|/|\.)|push|pwa|(^|/)mobile|mobile_(device|sso)|notification_deliver|lookbook|demo|release_highlight|"
           r"feedback|debug|account_statement|pdf|document|security_audit|usage|sidekiq|background_job|"
           r"page_cache|changelog|email_confirmation|password_reset|mailer|invitable|impersonatable|"
           r"family_reset|financial_data_reset|user_purge|destroy_job|inactive_family|session_cleaner|"
           r"data_cleaner|probe_job|shadow_job|tool_job|rebuild_report|warm_reports|data_cache_clear|"
           r"categorizes|transactions/categorize|grouper|preview_gate|connector_authoriz|codespaces|"
           r"web_usage|configuration_health|measurement|network_address|tax_treat|posthog|"
           r"sharing|guides|"
           r"terms|privacy|intro|redis_configuration|app_version|scope_badges|langs|"
           r"preview_gat"),
]

WS = [
    ("WS-00", r"db/schema\.rb|config/(currencies|exchanges)\.yml|^lib/money|models/(family|user|session|current|setting|"
              r"sync|exchange_rate|exchange_rate_pair|period|series|trend|application_record)(\.rb|_test\.rb)|"
              r"models/concerns/(monetizable|currency_normalizable|syncable|destroyable_later|encryptable)|"
              r"controllers/application_controller|controllers/concerns/(authentication|localize|periodable|"
              r"store_location|safe_return_path|notifiable|breadcrumbable|filter_clearable|orderable|"
              r"stream_extensions|self_hostable|auto_sync|restore_layout_preferences|safe_pagination|"
              r"feature_guardable|onboardable|scoped_search)|policies/|test/policies/|lib/(uuid_format|feature_flags)|test/lib/(uuid_format|feature_flags)|month_start_day|(sessions|registrations|passwords|current_sessions|users)(_controller|/)|"
              r"jobs/application_job|test/test_helper|test/support/(sql_query_capture)|test/lib/money|test/(models|controllers)/(family|user|session|period|series|"
              r"trend|exchange_rate|sync|registration|password|current_session|users?)_|locales/(models|defaults|"
              r"views/(sessions|registrations|passwords|users))"),
    ("WS-01", r"i18n_test|pluralization|application_system_test_case|layout_accessibility|csp_inline|components/(DS/|UI/period_picker|application_component|design_system_component)|test/components/DS|"
              r"views/layouts/|views/shared/|app/assets/|app/javascript/(application\.js|shims/|utils/(chart_tooltip|"
              r"dialog_click_outside|drag_autoscroll|layout_animating|parse_amount_paste|parse_locale_float|"
              r"replace_url|settled_resize|sidebar_resize|evaluate_amount_expression))|vendor/javascript/|"
              r"config/importmap|helpers/(application_helper|styled_form_builder|custom_confirm|languages_helper|"
              r"pagination_helper)|controllers/(app_layout|auto_open|auto_submit_form|checkbox_toggle|checkbox_group|"
              r"clipboard|color_avatar|color_badge|color_select|confirm_dialog|element_removal|expandable|"
              r"form_dropdown|history_back|hotkey|image_fallback|kept_element|lazy_load|list_filter|"
              r"list_keyboard_navigation|loading_button|money_field|multi_select|page_reload|persisted_disclosure|"
              r"polling|preserve_scroll|privacy_mode|row_expander|scroll_on_connect|select|select_all|"
              r"selectable_link|sidebar_name_marquee|sidebar_resize|sortable_list|sortable_sublist|"
              r"stop_propagation|submit_form|theme|tooltip|turbo_frame_timeout|viewport|notification_tray|"
              r"mobile_cell_interaction|clickable_row|bulk_select|deletion|time_series_chart|bar_chart|"
              r"donut_chart|multi_series_chart|tag_fit|password_validator|password_visibility|text_download|"
              r"sync_toast)_controller|controllers/(index|application)\.js|test/javascript/|helpers/test|"
              r"locales/views/(layouts|shared|application|components|ds)|test/(helpers/application|system/)"),
    ("WS-10", r"account_order|accounts_new_localization|tax_treat|views/properties/address|(models|test/models)/(account|accountable_sparkline|depository|credit_card|property|vehicle|other_asset|"
              r"other_liability|balance_sheet/account_group)(\.rb|_test\.rb|/)|models/concerns/accountable|"
              r"account(s|able_sparklines|_order)?(_controller|/|_helper|_test)|depositories|credit_cards?|"
              r"properties|vehicles|other_assets|other_liabilities|components/UI/account|account_type_selector|"
              r"account_sort_mode|stale_account_action|accountable_resource|account_authorizable|"
              r"locales/views/(accounts|depositories|credit_cards|properties|vehicles|other_assets|other_liabilities)"),
    ("WS-11", r"currency_totals|name_suggestion|(models|test/models)/(entry|entryable|entry_search|transaction|valuation)(\.rb|_test\.rb|/)|"
              r"(transactions|valuations|entries|transaction_categories)(_controller|/|_helper|_test)|"
              r"entryable_resource|transaction_(form|type_tabs|name_preview)|activity_label_quick_edit|"
              r"transactions_filter_url|category_filter_controller|locales/views/(transactions|valuations|entries)"),
    ("WS-12", r"syncs_controller|sync_all_job|syncable_test|entry_reconciliation|mixed_currency|balance_test_helper|ledger_testing_helper|(models|test/models)/(balance|holding)/|models/balance(\.rb|_test)|models/account/|"
              r"test/models/account/|jobs/(sync_job|sync_cleaner|balances_only|entry_scheduled_sync)|"
              r"balance_sheet|test/models/balance_sheet|sync_complete_event|syncer"),
    ("WS-13", r"family_merchant_association|category_cache_version|(models|test/models)/(category|tag|tagging|merchant|family_merchant|family_merchant_association)(\.rb|_test\.rb|/)|"
              r"(categories|category|tags|tag|merchants|family_merchants)(_controller|/|_helper|_test)|"
              r"category_(badge_select|quick_create|select)|tag_select|merchant_select|color_icon_picker|"
              r"utils/category_create|DS/(category_select|tag_select|merchant_select|icon_picker)|"
              r"locales/views/(categories|tags|merchants|family_merchants|category|tag)"),
    ("WS-14", r"(models|test/models)/(transfer|rejected_transfer)(\.rb|_test\.rb|/)|"
              r"(transfers|transfer_matches|auto_matches)(_controller|/|_helper|_test)|transfer_(form|match)|"
              r"auto_match|transferable|jobs/auto_match_transfers|locales/views/(transfers|transfer_matches|auto_matches)"),
    ("WS-15", r"legacy_income_statement|portfolio_flow_test_helper|(models|test/models)/(income_statement|investment_statement|investment_flow_statement|"
              r"income_statement)(\.rb|_test\.rb|/)|cash_flows(_controller|/|_test)|spending_comparison|"
              r"portfolio/(flow_classifier|xirr)"),
    ("WS-16", r"onboardings?(_controller|/|_test)|settings/(profiles|preferences|appearances|hostings|securities)|"
              r"settings_controller|settings_helper|views/settings/(_section|_settings_nav|_settings_search|_user_avatar|"
              r"profiles|preferences|appearances|hostings|securities)|settings_(scroll|search)|currency_preferences|"
              r"onboarding_controller|exchange_rates?(_controller|/)|currencies(_controller|/)|exchange_rate_form|"
              r"locales/views/(settings|onboardings|exchange_rates)|sessions_helper"),
    ("WS-20", r"pages(_controller|/|_test)|views/pages/dashboard|dashboard_|net_worth_chart|sankey|cash_flow_controller|"
              r"cashflow_expand|spending_chart|spending_treemap|utils/cash_flow_chart_data|accountable_sparkline|"
              r"locales/views/pages"),
    ("WS-21", r"reports?(_controller|/|_helper|_test|_section)|locales/views/reports"),
    ("WS-22", r"budget_available_cash|personal_budget|budget_rollover|(models|test/models)/budget(\.rb|_test|_category|/)|budget_categor|budgets(_controller|/|_helper|_test)|"
              r"budget_(filter|form|move)|budget_ownership|locales/views/(budgets|budget_categories)"),
    ("WS-23", r"bills_feeds|recurr|bills?(_controller|/|_helper|_test|s_controller)|frequency_fields|recurring_feature_guard|"
              r"jobs/(identify_recurring|generate_recurring|backfill_recurring)|locales/views/(bills|recurring)"),
    ("WS-24", r"investment_activity|trade_conversion|(models|test/models)/(holding|holding_lot|holding_lot_disposal|trade|security|investment|portfolio)(\.rb|_test\.rb|/)|"
              r"(holdings|holding_lots|trades|securities|investments|portfolios)(_controller|/|_helper|_test)|"
              r"trade_form|cost_basis|holding_security_remap|convert_to_trade|security_placeholder|"
              r"locales/views/(holdings|trades|securities|investments|portfolios)"),
    ("WS-25", r"loan_insurance|loan_progress|(models|test/models)/loan(\.rb|_test|/)|loans(_controller|/|_helper|_test)|loan_(payoff_chart|rate_changes)|"
              r"locales/views/loans"),
]

def classify(p):
    for name, rx in OUT:
        if re.search(rx, p, re.I):
            return "OUT:" + name
    for name, rx in WS:
        if re.search(rx, p):
            return name
    return "UNASSIGNED"

blobs = [e for e in tree["tree"] if e["type"] == "blob" and e["path"].startswith(AREAS)]
blobs = [e for e in blobs if not e["path"].startswith("test/fixtures/") and not e["path"].startswith("test/vcr_cassettes/")]
res = collections.defaultdict(list)
for e in blobs:
    res[classify(e["path"])].append(e)

def is_test(p): return p.startswith("test/")
def is_locale(p): return p.startswith("config/locales/")

if mode == "summary":
    print(f"{'bucket':18s} {'src files':>9s} {'src lines':>10s} {'test files':>10s} {'test lines':>10s}")
    for k in sorted(res):
        src = [e for e in res[k] if not is_test(e["path"]) and not is_locale(e["path"])]
        tst = [e for e in res[k] if is_test(e["path"])]
        print(f"{k:18s} {len(src):9d} {sum(e['size'] for e in src)//42:10,d} {len(tst):10d} {sum(e['size'] for e in tst)//42:10,d}")
elif mode == "unassigned":
    for e in sorted(res["UNASSIGNED"], key=lambda e: e["path"]):
        if not is_locale(e["path"]):
            print(e["path"])
elif mode == "json":
    out = {}
    for k, es in res.items():
        out[k] = sorted(e["path"] for e in es)
    json.dump(out, open(sys.argv[3], "w"), indent=1)
    print("written", sys.argv[3])
