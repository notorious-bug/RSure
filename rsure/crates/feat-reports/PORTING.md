# Reports porting notes

## API mapping

| Sure | RSure |
| --- | --- |
| Reports::CategorySelection | calculations::CategorySelection |
| Reports::CategoryTrend | calculations::CategoryTrend and bucket_periods |
| ReportsController summary and trends | calculations::SummaryMetrics and analytics::income_statement |
| ReportsController breakdown and biggest expenses | report_transactions::ReportTransactions |
| ReportsController CSV | report_transactions::export_rows and export |
| ReportsController periods and preferences | report_period and preferences |
| ReportsController investment section | investments |
| ReportsController index, picker and print | routes and views |

## Test mapping

The table records all 175 tests from the four Sure files. A Rust test may cover several Sure cases, and a related test covers the behavior exercised at a different layer. Single-user scope retains family isolation. Member-specific account sharing, report body caching, and Google Sheets instructions are outside this port.

| Sure test | Coverage |
| --- | --- |
| **test/controllers/reports_controller_test.rb** | |
| renders sections in the order and collapse state stored under the reports keys | `reports_controller::renders_sections_in_the_order_and_collapse_state_stored_under_the_reports_keys` |
| the section list posts to the reports endpoint under the reports keys | `reports_controller::section_list_posts_to_the_reports_endpoint_under_the_reports_keys` |
| the reports preferences endpoint stores order and collapse under the reports keys | `app::reports_preferences_export::the_reports_preferences_endpoint_stores_order_and_collapse_under_the_reports_keys` |
| a scalar section order is not stored and the page still renders | `app::reports_preferences_export::scalar_order_and_collapse_do_not_overwrite_preferences_and_non_object_bodies_are_refused` |
| a scalar collapsed set is not stored | `app::reports_preferences_export::scalar_order_and_collapse_do_not_overwrite_preferences_and_non_object_bodies_are_refused` |
| a preferences body that is not an object is refused and writes nothing | `app::reports_preferences_export::scalar_order_and_collapse_do_not_overwrite_preferences_and_non_object_bodies_are_refused` |
| a foreign-account disposal is listed in family currency, not re-labelled | `investments::tests::a_disposal_carried_in_a_third_currency_is_converted_not_passed_through_at_parity` and `app::reports_preferences_export::unconverted_gains_show_missing_rates_then_convert_per_holding_and_sale` |
| a disposal carried in a third currency is converted, not passed through at parity | `investments::tests::a_disposal_carried_in_a_third_currency_is_converted_not_passed_through_at_parity` |
| a disposal with no rate into family currency is left out and the card says so | `investments::tests::investment_card_eligibility_and_missing_family_rates` and `app::reports_preferences_export::unconverted_gains_show_missing_rates_then_convert_per_holding_and_sale` |
| a sale with no rate between its own currencies is counted as left out | `investments::tests::a_disposal_carried_in_a_third_currency_is_converted_not_passed_through_at_parity` and `app::reports_preferences_export::sale_proceeds_require_the_exact_rate_into_the_positions_currency` |
| a holding with no rate into family currency is left out of unrealised gains | `investments::tests::investment_card_eligibility_and_missing_family_rates` and `app::reports_preferences_export::unconverted_gains_show_missing_rates_then_convert_per_holding_and_sale` |
| a holding's gain line is converted, or shows no data without a rate | `investments::tests::investment_card_eligibility_and_missing_family_rates` and `app::reports_preferences_export::unconverted_gains_show_missing_rates_then_convert_per_holding_and_sale` |
| the card preloads the rates its disposals need | Rails Active Record preload assertion. Rust fetches the rate pairs in bulk. |
| the card preloads the lot disposals its fifo sales read | Rails Active Record preload assertion. Rust joins the lot disposals in the sales query. |
| index renders successfully | Related `reports_controller::each_report_period_renders_screen_print_and_picker` |
| index sections keep data-section-key next to the sortable id | Related `views::index_sections_keep_data_section_key_next_to_sortable_id` |
| spending vs normal is a preview section | Related `reports_controller::preview_sections_require_the_current_members_preview_preference` |
| the spending baseline starts at the first transaction in the user's own finances | Member-specific account sharing is outside single-user scope. |
| index provides the download toasts the desktop app shows | `reports_controller::index_provides_the_download_toasts_the_desktop_app_shows` |
| index with monthly period | Related `reports_controller::each_report_period_renders_screen_print_and_picker` |
| index with quarterly period | Related `reports_controller::each_report_period_renders_screen_print_and_picker` |
| index with ytd period | Related `reports_controller::each_report_period_renders_screen_print_and_picker` |
| index with custom period and date range | Related `report_period::reversed_dates_are_swapped_and_previous_range_has_equal_length` |
| a body warmed outside a request is what the page serves | Excluded — report body caching is outside WS-21 |
| a built body is kept for as many days as the page cache setting says | Excluded — report body caching is outside WS-21 |
| after the data changes, the old build is served while a rebuild is queued | Excluded — report body caching is outside WS-21 |
| a stale build is not rebuilt again within the cooldown | Excluded — report body caching is outside WS-21 |
| refresh rebuilds the report straight away and drops itself from the URL | Excluded — report body caching is outside WS-21 |
| refresh shows a report too big to keep as built, without building it again | Excluded — report body caching is outside WS-21 |
| a default period keeps its cached build from one day to the next | Excluded — report body caching is outside WS-21 |
| arranging the sections reorders the cached report rather than rebuilding it | Excluded — report body caching is outside WS-21 |
| warming several members builds each one's report from their own accounts | Excluded — report body caching is outside WS-21 |
| losing access to an account is never answered with a report built before | Excluded — report body caching is outside WS-21 |
| each sort and filter of the breakdown is its own cached report | Excluded — report body caching is outside WS-21 |
| a background rebuild repeats the page's sort and filters | Excluded — report body caching is outside WS-21 |
| a report warmed in the background is in the member's own language | Excluded — report body caching is outside WS-21 |
| a stale build in the language the page asked for is rebuilt in that language | Excluded — report body caching is outside WS-21 |
| the plain Reports page is served from the build warmed for this month | Excluded — report body caching is outside WS-21 |
| a blank period is this month's report, so the plain page can be served from it | Excluded — report body caching is outside WS-21 |
| changing whether investment contributions count as spending builds the report again | Excluded — report body caching is outside WS-21 |
| changing the family currency builds the report again | Excluded — report body caching is outside WS-21 |
| assigning a tag marks the cached report stale | Excluded — report body caching is outside WS-21 |
| a new month's report is built, not served from last month's | Excluded — report body caching is outside WS-21 |
| year to date keeps its build from one day to the next, though it ends today | Excluded — report body caching is outside WS-21 |
| editing a holding's cost basis marks the cached report stale | Excluded — report body caching is outside WS-21 |
| each member gets their own cached body | Excluded — report body caching is outside WS-21 |
| all time runs from the member's first transaction or trade to today | `reports_controller::all_time_runs_from_the_first_transaction_or_trade_to_today` |
| all time doesn't start at activity in an account the member can't see | Excluded — member sharing or impersonation is outside single-user scope |
| all time ignores scheduled entries after today | `reports_controller::all_time_ignores_scheduled_entries_after_today` |
| all time has no previous period to compare with | Related `reports_controller::index_swaps_reversed_custom_dates_and_omits_all_time_previous_comparison` |
| index with last 6 months period | Related `reports_controller::each_report_period_renders_screen_print_and_picker` |
| last 12 months uses a twelve month window | Related `report_period::report_period_presets_match_sure_calendar_boundaries` |
| last 12 months navigation shifts by twelve months | `reports_controller::last_12_months_navigation_shifts_by_twelve_months` |
| last 12 months next link clamps at the latest window | `reports_controller::last_12_months_next_link_clamps_at_the_latest_window` |
| last 6 months default start date is consistent with navigation | `reports_controller::last_6_months_default_start_date_is_consistent_with_navigation` |
| index shows empty state when no transactions | `views::index_shows_empty_state_when_no_transactions` |
| index shows the share of this month's allocation already spent | Related `reports_controller::index_shows_the_share_of_this_months_budget_allocation_already_spent` |
| the share of the household budget spent counts only the accounts the member can see | Excluded — member sharing or impersonation is outside single-user scope |
| index shows nothing used when this month has no budget | Related `reports_controller::loading_the_current_month_without_a_budget_is_read_only` |
| building this month's report creates no budget or budget line | Related `reports_controller::loading_the_current_month_without_a_budget_is_read_only` |
| this month's body warmed twice is built once | Excluded — report body caching is outside WS-21 |
| index calculates summary metrics correctly | Related `report_transactions::summary_compares_periods_and_scopes_tags` |
| index builds trends data | Related `reports_controller::each_report_period_renders_screen_print_and_picker` |
| monthly breakdown month names link to that month's report with the selected tags | `reports_controller::monthly_breakdown_month_names_link_to_that_months_report_with_selected_tags` |
| index handles invalid date parameters gracefully | `reports_controller::index_handles_invalid_date_parameters_gracefully` |
| index swaps dates when end_date is before start_date | Related `report_period::reversed_dates_are_swapped_and_previous_range_has_equal_length` |
| spending patterns returns data when expense transactions exist | `reports_controller::spending_patterns_returns_data_when_expense_transactions_exist` |
| index avoids residual category lazy loads | Rails Active Record association assertion. Rust fetches categories explicitly. |
| export transactions with API key authentication | `app::reports_preferences_export::export_transactions_with_api_key_authentication_does_not_inherit_the_web_session` |
| export transactions with API key does not inherit web session impersonation | Excluded — member sharing or impersonation is outside single-user scope |
| export transactions with API key rejects deactivated user | `app::reports_preferences_export::export_transactions_rejects_invalid_expired_revoked_and_deactivated_keys` |
| export transactions with invalid API key | `app::reports_preferences_export::export_transactions_rejects_invalid_expired_revoked_and_deactivated_keys` |
| export transactions without API key uses session auth | `app::reports_preferences_export::export_transactions_without_api_key_uses_session_auth_and_swaps_reversed_dates` |
| export transactions excludes tax-advantaged account transactions | `app::reports_preferences_export::export_transactions_keeps_only_the_selected_tags_and_excludes_tax_advantaged_accounts` |
| export transactions swaps dates when end_date is before start_date | `app::reports_preferences_export::export_transactions_without_api_key_uses_session_auth_and_swaps_reversed_dates` |
| index groups transactions by parent and subcategories | Related `report_transactions::breakdown_groups_categories_and_separates_income_from_expenses` |
| index lets keyboard users scroll the breakdown table | `reports_controller::index_lets_keyboard_users_scroll_the_breakdown_table` |
| index lets keyboard users scroll the trends and net worth tables | `reports_controller::index_lets_keyboard_users_scroll_the_trends_and_net_worth_tables` |
| index links income and expense categories to filtered transactions | `views::index_links_income_and_expense_categories_to_filtered_transactions` |
| index uncategorized category link stays on the stable filter value while the displayed text is localized | `reports_controller::uncategorized_link_uses_stable_filter_value_when_its_label_is_localized` |
| index excludes tax-advantaged account transactions from activity breakdown | Related `report_transactions::filters_and_missing_rates_apply_to_breakdown_and_export` |
| activity breakdown leaves trades out of income and expenses | Related `report_transactions::breakdown_keeps_income_and_fee_trades_but_excludes_movements` |
| activity breakdown keeps manually entered dividends, interest and fees | Related `report_transactions::breakdown_keeps_income_and_fee_trades_but_excludes_movements` |
| activity breakdown keeps a trade relabelled as a dividend | Related `report_transactions::breakdown_keeps_income_and_fee_trades_but_excludes_movements` |
| activity breakdown leaves out trades with other labels or none | Related `report_transactions::breakdown_keeps_income_and_fee_trades_but_excludes_movements` |
| activity breakdown leaves out qty-0 trades labelled as movements | Related `report_transactions::breakdown_keeps_income_and_fee_trades_but_excludes_movements` |
| the activity breakdown leaves out an expense in a currency with no rate | Related `report_transactions::filters_and_missing_rates_apply_to_breakdown_and_export` |
| the breakdown and export leave out zero-amount transactions | `report_transactions::the_breakdown_and_export_leave_out_zero_amount_transactions` |
| the export leaves out an expense in a currency with no rate | Related `report_transactions::filters_and_missing_rates_apply_to_breakdown_and_export` |
| the activity breakdown converts at a stored rate older than five days | Related `report_transactions::biggest_expenses_uses_old_stored_rates_and_skips_missing_rates` |
| monthly period navigation shows previous month link | `reports_controller::monthly_period_navigation_shows_previous_month_link` |
| monthly period navigation disables next arrow on current month | `reports_controller::monthly_period_navigation_disables_next_arrow_on_current_month` |
| monthly period navigation shows next month link on past month | `reports_controller::monthly_period_navigation_shows_next_month_link_on_past_month` |
| period arrows carry their keyboard shortcuts | `reports_controller::period_arrows_carry_their_keyboard_shortcuts` |
| last 6 months next window extends to current month end when crossing boundary | `reports_controller::last_6_months_next_window_extends_to_current_month_end_when_crossing_boundary` |
| quarterly period navigation shows previous and next quarter links | `reports_controller::quarterly_period_navigation_shows_previous_and_next_quarter_links` |
| custom period hides period display | `reports_controller::custom_period_hides_period_display` |
| monthly period shows previous period navigation | `reports_controller::monthly_period_navigation_shows_previous_month_link` |
| ytd period navigation shows previous year link | `reports_controller::ytd_period_navigation_shows_previous_year_link` |
| the category filter lists the category's transactions and leaves trades out | Related `report_transactions::parent_category_filter_includes_children_and_excludes_trades` |
| ytd period navigation disables next arrow on current year | `reports_controller::ytd_period_navigation_disables_next_arrow_on_current_year` |
| a transfer out is not listed among the period's sales | `investments::tests::investment_card_eligibility_and_missing_family_rates` |
| transactions export escapes formula-triggering category names | Related `export::export_escapes_formula_triggering_category_names` |
| transactions export quotes every cell so a separator inside a category name cannot split it | Related `export::monthly_csv_keeps_category_and_total_columns_money_labels_and_blank_separators` |
| the investment card shows a disposal from a closed account when it is the only investment account | `investments::tests::investment_card_eligibility_and_missing_family_rates` |
| the investment card still shows for an open investment account in a period with no disposals | `investments::tests::investment_card_eligibility_and_missing_family_rates` |
| the investment card stays hidden with no investment accounts and no disposals | `investments::tests::investment_card_eligibility_and_missing_family_rates` |
| the investment card stays hidden when the closed account's disposal is outside the period | `investments::tests::investment_card_eligibility_and_missing_family_rates` |
| a transfer out of a closed account does not show the investment card | `investments::tests::investment_card_eligibility_and_missing_family_rates` |
| another member's closed account with a disposal does not show the investment card | Excluded — member sharing or impersonation is outside single-user scope |
| the investment card does not list another member's unshared disposal | Excluded — member sharing or impersonation is outside single-user scope |
| the investment card does not list another member's unshared disposal beside an open account | Excluded — member sharing or impersonation is outside single-user scope |
| the investment card lists a disposal from a member's account shared into the user's finances | Excluded — member sharing or impersonation is outside single-user scope |
| an excluded disposal from a closed account does not show the investment card | `investments::tests::investment_card_eligibility_and_missing_family_rates` |
| the investment card does not list an excluded disposal | `investments::tests::investment_card_eligibility_and_missing_family_rates` |
| activity breakdown draws one trend line per selected category | Related `category_trend::json_carries_currency_granularity_and_one_value_per_bucket` |
| a selected parent trend includes its subcategory spending | Related `category_trend::parent_includes_child_but_child_does_not_include_parent` |
| year granularity sums the months in each year | Related `category_trend::year_granularity_sums_calendar_years` |
| year granularity keeps a one-year period visible as a single point | `category_trend::year_granularity_keeps_a_single_partial_year_visible` |
| a category from another family never reaches the trend chart | Related `category_selection::foreign_and_blank_values_are_ignored` |
| uncategorized can be selected for the trend | Related `category_selection::uncategorized_is_a_distinct_group` |
| no trend chart renders without a category selection | `reports_controller::no_trend_chart_renders_without_a_category_selection` |
| the trend chart stays hidden without preview access | Related `reports_controller::preview_sections_require_the_current_members_preview_preference` |
| a refund lowers its category in the same bucket | Related `category_trend::refunds_net_in_their_own_month` |
| the trend leaves out an entry in a currency with no rate | Related `category_trend::entry_without_exchange_rate_is_left_out` |
| the category trend uses the selected tags | Related `category_trend::tags_limit_series` |
| the category trend header shows the active tags | `reports_controller::category_trend_header_shows_the_active_tags` |
| the category trend Apply keeps the tag filter | `reports_controller::category_trend_apply_keeps_the_tag_filter` |
| the tag filter Apply keeps the trend selection and granularity | `reports_controller::tag_filter_apply_keeps_the_trend_selection_and_granularity` |
| period links keep the trend selection and granularity | `reports_controller::period_links_keep_the_trend_selection_and_granularity` |
| period links keep an explicit month on a long range | Related `reports_controller::period_links_keep_the_family_tags_and_explicit_trend_granularity` |
| period links keep an explicit year on a long range | `reports_controller::period_links_keep_the_trend_selection_and_granularity` |
| the custom date form omits an automatic granularity | `reports_controller::custom_date_form_omits_an_automatic_granularity` |
| the custom date form keeps an explicit granularity | `reports_controller::custom_date_form_keeps_an_explicit_granularity` |
| the trend chart lists its values in a data table | `reports_controller::trend_chart_lists_its_values_in_a_data_table` |
| the amount sort link keeps the trend selection and granularity | `reports_controller::amount_sort_link_keeps_the_trend_selection_and_granularity` |
| google sheets instructions link to the API keys page | Excluded — Google Sheets instructions are outside WS-21 |
| google sheets instructions give an export URL with the selected tags | Excluded — Google Sheets instructions are outside WS-21 |
| the tag filter limits the summary, trends and breakdown to transactions with any of the tags | Related `report_transactions::summary_compares_periods_and_scopes_tags` |
| without a tag filter every transaction is counted | Related `report_transactions::summary_compares_periods_and_scopes_tags` |
| the tag filter leaves trades out of the breakdown | `report_transactions::tag_filter_leaves_trades_out_of_the_breakdown` |
| tag ids that are not the family's are ignored | Related `reports_controller::period_links_keep_the_family_tags_and_explicit_trend_granularity` |
| the tag filter lists the family's tags and checks the selected ones | `reports_controller::tag_filter_lists_the_familys_tags_and_checks_the_selected_ones` |
| period controls keep the tag filter | Related `reports_controller::period_links_keep_the_family_tags_and_explicit_trend_granularity` |
| breakdown rows link to transactions filtered by category and the selected tags | `reports_controller::breakdown_rows_link_to_transactions_filtered_by_category_and_selected_tags` |
| export transactions keeps only the selected tags | `app::reports_preferences_export::export_transactions_keeps_only_the_selected_tags_and_excludes_tax_advantaged_accounts` |
| biggest expenses lists the period's largest expenses first and marks one-time ones | Related `report_transactions::biggest_expenses_keep_one_time_and_sign_agnostic_payments` |
| biggest expenses leaves out trades | Related `report_transactions::breakdown_keeps_income_and_fee_trades_but_excludes_movements` |
| biggest expenses follows the count investing as spending setting | Related `report_transactions::biggest_expenses_follow_investment_contribution_preference` |
| biggest expenses keeps negative loan payments and contributions as expenses | Related `report_transactions::biggest_expenses_follow_investment_contribution_preference` |
| biggest expenses ranks a foreign-currency expense by its converted amount | Related `report_transactions::biggest_expenses_uses_old_stored_rates_and_skips_missing_rates` |
| biggest expenses shows as many rows as the user chose | Related `report_transactions::biggest_expenses_respects_tags_limits_and_empty_periods` |
| biggest expenses applies the tag filter | Related `report_transactions::biggest_expenses_respects_tags_limits_and_empty_periods` |
| biggest expenses is hidden when the period has no expenses | Related `report_transactions::biggest_expenses_respects_tags_limits_and_empty_periods` |
| the printed report lists the biggest expenses | Related `report_transactions::biggest_expenses_respects_tags_limits_and_empty_periods` |
| the reports preferences endpoint stores an offered biggest expenses limit only | `app::reports_preferences_export::the_reports_preferences_endpoint_stores_an_offered_biggest_expenses_limit_only` |
| **test/helpers/reports_helper_spending_test.rb** | |
| labels a parent's own spending when it sits beside subcategories | Related `section_views::labels_a_parents_own_spending_beside_subcategories` |
| a category drawn as a single box isn't described as its own parent | Related `section_views::a_single_box_isnt_described_as_its_own_parent` |
| describes the change with an interpolated percent, and skips one under 1 | Related `section_views::describes_change_with_an_interpolated_percent_and_skips_changes_below_one` |
| **test/models/reports/category_selection_test.rb** | |
| a blank selection is inactive | Related `category_selection::blank_selection_is_inactive` |
| accepts a single id as a string | `request::tests::accepts_a_single_trend_category_id_as_a_string` |
| a parent selection checks its subcategories | Related `category_selection::parent_checks_children_and_deduplicates_group` |
| a child inherits checked state from its selected parent | Related `category_selection::parent_checks_unselected_child` |
| a selected child without its parent stays its own line | Related `category_selection::child_alone_and_uncategorized_remain_selected` |
| the uncategorized sentinel is kept and never treated as an id | Related `category_selection::uncategorized_is_a_distinct_group` |
| ids from another family are ignored | Related `category_selection::foreign_and_blank_values_are_ignored` |
| malformed params are ignored | `request::tests::malformed_trend_category_params_are_ignored` |
| **test/models/reports/category_trend_test.rb** | |
| nets a refund in the month it lands in | Related `category_trend::refunds_net_in_their_own_month` |
| a refund without a purchase in the bucket plots below zero | Related `category_trend::refund_without_purchase_is_negative` |
| tag ids limit the series to tagged transactions | Related `category_trend::tags_limit_series` |
| a parent series includes its subcategories, and a child alone does not | Related `category_trend::parent_includes_child_but_child_does_not_include_parent` |
| a custom range counts only the days inside it | Related `category_trend::custom_range_excludes_days_outside_the_range` |
| year granularity sums the months in each calendar year | Related `category_trend::year_granularity_sums_calendar_years` |
| an entry in a currency with no rate is left out | Related `category_trend::entry_without_exchange_rate_is_left_out` |
| as_json carries the currency, granularity and one value per bucket | Related `category_trend::json_carries_currency_granularity_and_one_value_per_bucket` |

## Behavior notes

- The index displays budget progress in the summary card and reads the saved budget without creating records. The current Sure index does not invoke its separate budget-per-category partial.
- Category trend selection changes the chart and its accessible table. Transaction and tag filters keep their own scopes.
- CSV quotes each cell and sanitizes formula-triggering category names. Trades, zero authorizations, and records missing required exchange rates stay out of the CSV.
- One-time transactions remain eligible for biggest expenses. Negative loan payments and investment contributions use their absolute converted amount. Equal converted amounts preserve Sure's preference for domestic candidates. The reference database does not guarantee tie order among equal domestic rows.
- A zero change with a nonzero prior displays tenths on screen. A zero prior displays an integer zero. Print omits zero-change notes and one-row monthly trends.

## Verification

The Podman PostgreSQL environment passed these feature checks.

- `cargo test -p feat-reports` passed 103 tests, including route, data, accessibility, and snapshot assertions.
- `cargo clippy -p feat-reports --all-targets --all-features -- -D warnings` passed.

Application-level HTTP coverage exercises export authentication, preferences, and investment FX. The WS-21 live comparator checks the report screen, print view and CSV across the five required periods.
