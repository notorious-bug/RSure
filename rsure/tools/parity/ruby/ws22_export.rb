# WS-22 category amount oracle. Run from Sure's repository root against the copied database:
# bin/rails runner /path/to/rsure/tools/parity/ruby/ws22_export.rb <family_id> <date> > sure_ws22.json

require "json"
require "bigdecimal/util"
require "active_support/testing/time_helpers"

include ActiveSupport::Testing::TimeHelpers

family_id, date_arg = ARGV
abort "usage: ws22_export.rb <family_id> <YYYY-MM-DD>" if family_id.blank? || date_arg.blank?

family = Family.find(family_id)
date = Date.iso8601(date_arg)
Time.zone = family.timezone.presence || "UTC"
travel_to(date.in_time_zone.noon)
budget = family.budgets.where(user_id: nil).where("start_date <= ? AND end_date >= ?", date, date).order(:start_date).first
abort "no household budget contains #{date}" unless budget

categories = budget.budget_categories.includes(:category).map do |line|
  {
    "key" => line.category_id.to_s,
    "name" => line.category.name,
    "budgeted" => line.budgeted_spending.to_d.to_s("F"),
    "actual" => line.actual_spending.to_d.to_s("F"),
    "available" => line.available_to_spend.to_d.to_s("F")
  }
end

uncategorized = budget.uncategorized_budget_category
categories << {
  "key" => "uncategorized",
  "name" => "Uncategorized",
  "budgeted" => uncategorized.budgeted_spending.to_d.to_s("F"),
  "actual" => uncategorized.actual_spending.to_d.to_s("F"),
  "available" => uncategorized.available_to_spend.to_d.to_s("F")
}

puts JSON.pretty_generate(
  "family_id" => family.id,
  "start_date" => budget.start_date.iso8601,
  "end_date" => budget.end_date.iso8601,
  "categories" => categories
)
