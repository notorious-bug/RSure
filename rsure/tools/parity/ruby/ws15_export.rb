# WS-15 parity oracle: prints Sure's income statement for the last 24 family-local months as JSON.
#
# Run it from the Sure reference app (the repository root), against a copy of Sure's database:
#
#   bin/rails runner /path/to/rsure/tools/parity/ruby/ws15_export.rb <family_id> [YYYY-MM-DD] > sure_ws15.json
#
# The optional date is "today" for the family; it defaults to the family's local date. Pass it
# when comparing, so both sides count the same months. Decimals are strings, so no float rounding.
#
# The output is read by `parity::checks::ws15` (`read_export` / `compare`).

require "json"
require "bigdecimal/util"

family_id, today_arg = ARGV
abort "usage: ws15_export.rb <family_id> [YYYY-MM-DD]" if family_id.blank?

family = Family.find(family_id)
today = if today_arg.present?
  Date.iso8601(today_arg)
else
  Time.use_zone(family.timezone.presence || "UTC") { Date.current }
end

# `IncomeStatement.new(family, accounts: nil, user: nil)`: every family account, as the dashboard
# and reports build it for a single-user family.
statement = IncomeStatement.new(family, accounts: nil, user: nil)

def decimal_text(value)
  value.to_d.to_s("F")
end

def category_key(category)
  return "uncategorized" if category.uncategorized?
  return "other_investments" if category.other_investments?

  category.id
end

# Month k is the family-local month containing `today` shifted back k months, the same window
# RSure computes (`checked_sub_months` on the same date).
months = (0...24).map do |offset|
  anchor = today << offset
  start_date = family.custom_month_start_for(anchor)
  end_date = family.custom_month_end_for(anchor)
  period = Period.custom(start_date: start_date, end_date: end_date)

  totals = statement.totals_for(period)
  expense_period_total = statement.expense_totals(period: period)
  income_period_total = statement.income_totals(period: period)

  categories = {}
  { "expense" => expense_period_total, "income" => income_period_total }.each do |side, period_total|
    period_total.category_totals.each do |category_total|
      key = category_key(category_total.category)
      categories[key] ||= { "expense" => BigDecimal("0"), "income" => BigDecimal("0") }
      categories[key][side] += category_total.total.to_d
    end
  end

  {
    "month" => start_date.strftime("%Y-%m"),
    "start_date" => start_date.iso8601,
    "end_date" => end_date.iso8601,
    "income" => decimal_text(totals.income_money.amount),
    "expense" => decimal_text(totals.expense_money.amount),
    "categories" => categories.transform_values do |sides|
      { "expense" => decimal_text(sides["expense"]), "income" => decimal_text(sides["income"]) }
    end
  }
end

puts JSON.pretty_generate(
  "family_id" => family.id,
  "currency" => family.currency,
  "today" => today.iso8601,
  "months" => months
)
