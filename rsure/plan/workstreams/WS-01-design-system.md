# WS-01: Design system, layout, assets, translation plumbing

| | |
|---|---|
| Wave | 0 (start immediately, in parallel with WS-00) |
| Hard deps | none to start. Use `kernel` stubs and agree the helper signatures with WS-00 in the first days. |
| Owns | `crates/ui/`, `static/css/`, `static/vendor/`, `static/js/controllers/shared/`, `static/js/utils/`, `locales/shared/`, the asset build step |

## Goal

Every page in RSure looks exactly like Sure, because every feature uses the same layouts, components, form macros, icons and CSS from this crate.

## In scope

1. **Asset pipeline.**
   - Copy Sure's `app/assets/tailwind/**` unchanged.
   - Run the Tailwind standalone CLI at build time, scanning `crates/**/templates/**` and `static/js/**`. Use the Tailwind major version Sure uses.
   - Fingerprint and serve the static files with long cache headers, like Sure's `AssetCacheControl`.
   - Fonts: Geist and Geist Mono.
2. **JavaScript loading.**
   - Translate `config/importmap.rb` into a generated import map: Turbo, Stimulus, the D3 modules, floating-ui, @github/hotkey, pickr and the combobox.
   - Generate the map from the `static/js` tree at build time, so features add controllers just by adding files. Nobody edits a shared index.
   - Load Stimulus controllers eagerly from the map, as `stimulus-loading` does.
   - Vendor the exact Turbo and Stimulus versions pinned by `turbo-rails` and `stimulus-rails` in Sure's `Gemfile.lock`.
3. **Combobox.** Sure uses the `hotwire_combobox` gem (JS plus Rails view helpers). Vendor its JS and port the helper markup as a `ui` macro. Category, tag, merchant and security pickers all depend on it.
4. **Icons.** Port the `icon` helper from `lucide-rails` with the same arguments (name, size, color, class). Embed the Lucide SVGs used in templates at build time.
5. **Layouts.**
   - `application`, `auth`, `blank`, `settings`, `wizard`, `print`, `onboardings`, plus the shared head, sidebar navigation, page header, breadcrumbs, footer, confirm dialog and notification tray.
   - The sidebar navigation lists only the v1 sections: Dashboard, Transactions, Budgets, Reports, Bills, Accounts and Settings. No AI chat sidebar.
   - The account list in the sidebar and the sync toast are slots filled at runtime through `kernel::hooks::LayoutSlots`, by WS-10 and WS-12.
6. **Design-system components.** Each becomes an askama template plus a Rust struct with the same options as Sure's ViewComponent:
   - DS: Alert, Button, Buttonish, Link, Card, Dialog, Disclosure, Menu, MenuItem, Pill, Popover, Section, Select, SegmentedControl, Tabs (+ nav and panel), Table (+ column), Toggle, Tooltip, EmptyState, FilledIcon, ProgressRing, Sparkline, SearchInput, SearchResult, DetailRow, ReviewRow, ActionRow, ExpandToggle, Note
   - UI: `UI::PeriodPicker`
   - CategorySelect, TagSelect, MerchantSelect and IconPicker belong to WS-13.
7. **Forms.** Macros matching Sure's `StyledFormBuilder`: text, number, money field (amount + currency), date, select, combobox, checkbox, toggle, color, submit, error display. Keep the same markup so the CSS and `money_field_controller` work.
8. **Shared partials** from `app/views/shared/`: money field, pagination, color avatar and badge, trend change and figure, sparkline, progress circle, ruler, badge, form errors, transaction type tabs, exchange-rate notes and tabs, notifications (alert, notice, CTA, sync toast markup).
9. **Shared helpers.**
   - From `application_helper`, `languages_helper`, `pagination_helper` and `custom_confirm`: money formatting, period labels, `title`, `page_active?`, … Expose them as askama filters and functions.
   - Shared Stimulus controllers are listed under "Copy as-is" below.
10. **Translations.** Copy `config/locales/views/layouts`, `shared` and the component strings into `locales/shared/`. Port Sure's `test/i18n_test.rb` as a check that every key used in templates exists in `en`.
11. **Component gallery.** A dev-only page at `/design` that renders every component in the states Sure's Lookbook previews show (`test/components/previews/`). This is how reviewers compare the UI.

## Out of scope

Privacy and terms pages, the changelog, release highlights, PostHog, the AI sidebar and chat UI, the Sidekiq health banner, and the push-notification and web-push UI.

## Watch out for

- **Keep these identical:** class names, `data-*` attributes and element ids. The copied Stimulus controllers rely on them.
- **Privacy mode and dark mode** are applied by inline scripts in `layouts/_dark_mode_check` and `_privacy_mode_check`. Port them, and keep Sure's content-security-policy approach for inline scripts.
- **Mobile layout:** Sure's layout has distinct mobile navigation. Check both widths.

## Done when

- [ ] `/design` renders every DS component, and each matches Sure's Lookbook preview side by side in light and dark mode.
- [ ] An empty page in the `application` layout matches Sure's layout (sidebar, header, nav) at desktop and mobile widths.
- [ ] Every shared Stimulus controller connects without console errors. Turbo navigation, Turbo frames and an SSE Turbo Stream from `kernel::events` work in the browser.
- [x] The form macros produce the same HTML as `StyledFormBuilder` for each field type, checked by snapshot tests.
- [x] The ported DS component tests and the i18n key check pass.

## Sure source map

<!-- SOURCE-MAP:START -->
_Generated from Sure `main` on 2026-12-07. Sizes are estimates (bytes ÷ 42)._

**Size:** about 6,519 lines of Ruby/ERB to port (115 files), 168 JS/CSS/asset files to copy (2,115 KB), 152 test files to port (about 18,224 lines).

### Port (Ruby / ERB)
- `app/components/`: application_component.rb, design_system_component.rb
- `app/components/DS/`: action_row.rb, alert.html.erb, alert.rb, button.html.erb, button.rb, buttonish.rb, card.html.erb, card.rb, category_select.html.erb, category_select.rb, detail_row.html.erb, detail_row.rb, dialog.html.erb, dialog.rb, disclosure.html.erb, disclosure.rb, empty_state.rb, expand_toggle.html.erb, expand_toggle.rb, filled_icon.html.erb, filled_icon.rb, icon_picker.html.erb, icon_picker.rb, link.html.erb, link.rb, menu.html.erb, menu.rb, menu_item.html.erb, menu_item.rb, merchant_select.html.erb, merchant_select.rb, note.html.erb, note.rb, pill.html.erb, pill.rb, popover.html.erb, popover.rb, progress_ring.html.erb, progress_ring.rb, review_row.html.erb, review_row.rb, search_input.html.erb, search_input.rb, search_result.html.erb, search_result.rb, section.html.erb, section.rb, segmented_control.rb, select.html.erb, select.rb, sparkline.html.erb, sparkline.rb, tab.rb, table.html.erb, table.rb, tabs.html.erb, tabs.rb, tag_select.html.erb, tag_select.rb, toggle.html.erb, toggle.rb, tooltip.html.erb, tooltip.rb
- `app/components/DS/table/`: column.rb
- `app/components/DS/tabs/`: nav.rb, panel.rb
- `app/components/UI/`: period_picker.html.erb, period_picker.rb
- `app/helpers/`: application_helper.rb, custom_confirm.rb, languages_helper.rb, pagination_helper.rb, styled_form_builder.rb
- `app/middleware/`: asset_cache_control.rb
- `app/views/layouts/`: _dark_mode_check.html.erb, application.html.erb, auth.html.erb, blank.html.erb, onboardings.html.erb, print.html.erb, settings.html.erb, wizard.html.erb
- `app/views/layouts/shared/`: _breadcrumbs.html.erb, _confirm_dialog.html.erb, _footer.html.erb, _head.html.erb, _htmldoc.html.erb, _nav_item.html.erb, _notification_tray.html.erb, _page_header.html.erb, _sidebar_resize_handle.html.erb
- `app/views/shared/`: _badge.html.erb, _color_avatar.html.erb, _color_badge.html.erb, _exchange_rate_notes.html.erb, _exchange_rate_tabs.html.erb, _form_errors.html.erb, _logo.html.erb, _money_field.html.erb, _pagination.html.erb, _progress_circle.html.erb, _reorderable_sections.html.erb, _ruler.html.erb, _sparkline.html.erb, _text_tooltip.erb, _transaction_type_tabs.html.erb, _trend_change.html.erb, _trend_figure.html.erb
- `app/views/shared/notifications/`: _alert.html.erb, _cta.html.erb, _notice.html.erb, _sync_toast.html.erb
- `config/`: importmap.rb

### Copy as-is (Stimulus, CSS, assets)
- `app/assets/builds/`: .keep
- `app/assets/fonts/geist/`: Geist-Black.woff2, Geist-Bold.woff2, Geist-ExtraBold.woff2, Geist-ExtraLight.woff2, Geist-Light.woff2, Geist-Medium.woff2, Geist-Regular.woff2, Geist-SemiBold.woff2, Geist-Thin.woff2, Geist[wght].woff2
- `app/assets/fonts/geist_mono/`: GeistMono-Black.woff2, GeistMono-Bold.woff2, GeistMono-Light.woff2, GeistMono-Medium.woff2, GeistMono-Regular.woff2, GeistMono-SemiBold.woff2, GeistMono-Thin.woff2, GeistMono-UltraBlack.woff2, GeistMono-UltraLight.woff2, GeistMono[wght].woff2
- `app/assets/images/`: ai-dark.svg, bg-grid.png, claw-dark.svg, claw.svg, dark-mode-preview.png, discord-icon.svg, github-icon.svg, google-icon.svg, icon-assistant.svg, icon-csv.svg, light-mode-preview.png, logo-color.png, logomark-color.svg, logomark.svg, mint-logo.jpeg, monarch-logo.png, system-mode-preview.png, ynab-logo.png
- `app/assets/tailwind/`: application.css, date-picker-dark-mode.css, geist-font.css, geist-mono-font.css, print-report.css, simonweb_pickr.css, sure-design-system.css
- `app/assets/tailwind/sure-design-system/`: _generated.css, base.css, components.css, prose.css
- `app/components/DS/`: dialog_controller.js, menu_controller.js, popover_controller.js, tabs_controller.js, tooltip_controller.js
- `app/javascript/`: application.js
- `app/javascript/controllers/`: app_layout_controller.js, application.js, auto_open_controller.js, auto_submit_form_controller.js, bar_chart_controller.js, bulk_select_controller.js, checkbox_group_controller.js, checkbox_toggle_controller.js, clickable_row_controller.js, clipboard_controller.js, color_avatar_controller.js, color_badge_controller.js, color_select_controller.js, confirm_dialog_controller.js, deletion_controller.js, donut_chart_controller.js, element_removal_controller.js, expandable_controller.js, form_dropdown_controller.js, history_back_controller.js, hotkey_controller.js, image_fallback_controller.js, index.js, kept_element_controller.js, lazy_load_controller.js, list_filter_controller.js, list_keyboard_navigation_controller.js, loading_button_controller.js, money_field_controller.js, multi_select_controller.js, multi_series_chart_controller.js, notification_tray_controller.js, page_reload_controller.js, password_validator_controller.js, password_visibility_controller.js, persisted_disclosure_controller.js, polling_controller.js, preserve_scroll_controller.js, row_expander_controller.js, scroll_on_connect_controller.js, select_all_controller.js, select_controller.js, selectable_link_controller.js, sidebar_name_marquee_controller.js, sidebar_resize_controller.js, sortable_list_controller.js, sortable_sublist_controller.js, stop_propagation_controller.js, submit_form_controller.js, sync_toast_controller.js, tag_fit_controller.js, text_download_controller.js, theme_controller.js, time_series_chart_controller.js, tooltip_controller.js, turbo_frame_timeout_controller.js, viewport_controller.js
- `app/javascript/services/`: currencies_service.js
- `app/javascript/shims/`: d3-array-default.js, d3-shape-default.js
- `app/javascript/utils/`: chart_tooltip.js, dialog_click_outside.mjs, drag_autoscroll.js, evaluate_amount_expression.js, layout_animating.js, parse_amount_paste.js, parse_locale_float.js, replace_url.js, settled_resize.js, sidebar_resize.js
- `vendor/javascript/`: .keep, @floating-ui--core.js, @floating-ui--dom.js, @floating-ui--utils--dom.js, @floating-ui--utils.js, @github--hotkey.js, @simonwep--pickr.js, d3-array.js, d3-axis.js, d3-brush.js, d3-chord.js, d3-color.js, d3-contour.js, d3-delaunay.js, d3-dispatch.js, d3-drag.js, d3-dsv.js, d3-ease.js, d3-fetch.js, d3-force.js, d3-format.js, d3-geo.js, d3-hierarchy.js, d3-interpolate.js, d3-path.js, d3-polygon.js, d3-quadtree.js, d3-random.js, d3-sankey.js, d3-scale-chromatic.js, d3-scale.js, d3-selection.js, d3-shape.js, d3-time-format.js, d3-time.js, d3-timer.js, d3-transition.js, d3-zoom.js, d3.js, delaunator.js, internmap.js, robust-predicates.js

### Tests to port (behaviour oracle)
- `test/`: application_system_test_case.rb, i18n_test.rb
- `test/architecture/`: csp_inline_script_test.rb
- `test/components/DS/`: action_row_test.rb, card_test.rb, detail_row_test.rb, dialog_test.rb, disclosure_test.rb, empty_state_test.rb, expand_toggle_test.rb, filled_icon_test.rb, icon_picker_test.rb, link_test.rb, menu_item_test.rb, pill_test.rb, popover_test.rb, progress_ring_test.rb, review_row_test.rb, search_result_test.rb, section_test.rb, segmented_control_test.rb, select_test.rb, table_test.rb, tooltip_test.rb
- `test/components/UI/`: period_picker_test.rb
- `test/components/previews/`: action_row_component_preview.rb, alert_component_preview.rb, button_component_preview.rb, design_tokens_preview.rb, detail_row_component_preview.rb, dialog_component_preview.rb, disclosure_component_preview.rb, empty_state_component_preview.rb, filled_icon_component_preview.rb, icon_picker_component_preview.rb, link_component_preview.rb, menu_component_preview.rb, pill_component_preview.rb, progress_ring_component_preview.rb, review_row_component_preview.rb, section_component_preview.rb, segmented_control_component_preview.rb, table_component_preview.rb, tabs_component_preview.rb, toggle_component_preview.rb, tooltip_component_preview.rb
- `test/components/previews/action_row_component_preview/`: picker_actions.html.erb
- `test/components/previews/design_tokens_preview/`: borders.html.erb, controls.html.erb, effects.html.erb, palette.html.erb, surfaces.html.erb, text.html.erb, typography.html.erb
- `test/components/previews/detail_row_component_preview/`: grouped.html.erb
- `test/components/previews/icon_picker_component_preview/`: default.html.erb
- `test/components/previews/table_component_preview/`: inset.html.erb
- `test/components/previews/tabs_component_preview/`: custom.html.erb, default.html.erb
- `test/config/`: importmap_test.rb
- `test/helpers/`: application_helper_test.rb, custom_confirm_test.rb, languages_helper_test.rb, pagination_helper_test.rb, styled_form_builder_test.rb
- `test/integration/`: layout_accessibility_test.rb
- `test/javascript/`: evaluate_amount_expression_test.mjs, parse_amount_paste_test.mjs, parse_locale_float_test.mjs, sankey_align_test.mjs, sankey_subcategories_test.mjs
- `test/javascript/utils/`: cash_flow_chart_data_test.mjs, dialog_click_outside_test.mjs, sankey_comparison_test.mjs, sankey_labels_test.mjs, sankey_preview_analytics_test.mjs, sankey_zoom_test.mjs, sidebar_resize_test.mjs, transactions_filter_url_test.mjs
- `test/lib/`: catalan_pluralization_test.rb, polish_pluralization_test.rb
- `test/middleware/`: asset_cache_control_test.rb
- `test/system/`: account_activity_filter_menu_test.rb, account_activity_test.rb, account_activity_uncategorized_filter_test.rb, account_bulk_reconciliation_test.rb, account_chart_drag_select_test.rb, account_edit_scroll_test.rb, account_manual_order_test.rb, accounts_sync_ui_test.rb, accounts_test.rb, bill_category_select_test.rb, bill_drawer_test.rb, bill_menu_position_test.rb, bills_mobile_test.rb, cash_flow_group_by_test.rb, cash_flow_preview_opt_in_test.rb, cash_flow_sort_test.rb, cash_flow_test.rb, categories_test.rb, category_filter_cascading_test.rb, chart_sidebar_resize_test.rb, chart_touch_test.rb, combobox_dark_theme_test.rb, confirm_dialog_test.rb, convert_to_trade_test.rb, dark_theme_test.rb, dashboard_cashflow_donut_test.rb, dashboard_chart_drag_select_test.rb, dashboard_customize_test.rb, dashboard_investment_summary_test.rb, dashboard_masonry_test.rb, declare_and_pay_bill_test.rb, dialog_back_test.rb, ds_overlay_morph_test.rb, find_my_bills_test.rb, holding_cost_basis_test.rb, holding_drawer_actions_test.rb, loan_overview_test.rb, loan_payoff_chart_test.rb, money_field_calculator_test.rb, money_field_operators_test.rb, money_field_whole_number_test.rb, onboardings_test.rb, period_picker_back_test.rb, portfolios_test.rb, property_test.rb, recurring_transaction_frequency_test.rb, replace_url_back_test.rb, reports_category_trend_test.rb, reports_spending_vs_normal_test.rb, reports_test.rb, settings_test.rb, sidebar_animation_rows_test.rb, sidebar_narrow_test.rb, sidebar_sparklines_test.rb, sidebar_widths_test.rb, sortable_list_autoscroll_test.rb, sortable_list_test.rb, trades_test.rb, transaction_category_select_test.rb, transaction_currency_totals_test.rb, transaction_name_suggestions_test.rb, transaction_quick_category_create_test.rb, transactions_bulk_transfers_test.rb, transactions_form_exchange_rate_test.rb, transactions_test.rb, transfers_test.rb
- `test/system/settings/`: api_keys_test.rb, preferences_test.rb
- `test/views/layouts/shared/`: footer_test.rb, nav_item_view_test.rb

### Translations
- `config/locales/views/application/` (all languages)
- `config/locales/views/components/` (all languages)
- `config/locales/views/shared/` (all languages)
<!-- SOURCE-MAP:END -->

## Verification (2026-12-19)

Checked against `main` at `8e3cfe8a` by reading the code and running the crate's tests on PostgreSQL 19. Boxes above are ticked only where the item holds. Items that need a real Sure database, the Rails reference app or a browser are left open.

- Items 1 to 3 need a browser and the Rails reference app.
- The `/design` gallery now also shows Table, Select, SearchInput, SearchResult, ExpandToggle, PeriodPicker and Dialog. Buttonish is left out on purpose: it is the shared base of Button and Link, which the gallery already shows, and Sure has no preview for it.
- The form-macro snapshots are compared with stored goldens, not with fresh Rails output.
