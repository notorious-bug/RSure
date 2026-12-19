# WS-25 parity oracle: prints Sure's loan amortisation schedules as JSON.
#
# Run it from the Sure reference app (the repository root), against a copy of Sure's database:
#
#   bin/rails runner /path/to/rsure/tools/parity/ruby/ws25_export.rb <family_id> [YYYY-MM-DD] > sure_ws25.json
#
# The optional date is "today" for the family; it defaults to the family's local date. Pass it when
# comparing, so a loan with no opening anchor dates its start the same way on both sides. Decimals
# are strings, so no float rounding.
#
# The output is read by `parity::checks::ws25` (`read_export` / `compare`).

require "json"
require "bigdecimal/util"

include ActiveSupport::Testing::TimeHelpers

family_id, today_arg = ARGV
abort "usage: ws25_export.rb <family_id> [YYYY-MM-DD]" if family_id.blank?

family = Family.find(family_id)
zone = family.timezone.presence || "UTC"
today = if today_arg.present?
  Date.iso8601(today_arg)
else
  Time.use_zone(zone) { Date.current }
end

def decimal_text(money)
  money.amount.to_d.to_s("F")
end

loans = nil
Time.use_zone(zone) do
  travel_to(today.in_time_zone.noon) do
    loans = family.accounts.where(accountable_type: "Loan").order(:created_at, :id).filter_map do |account|
      schedule = account.accountable.amortization_schedule
      next unless schedule

      payments = schedule.payments.map do |payment|
        {
          "number" => payment.number,
          "date" => payment.date.iso8601,
          "payment" => decimal_text(payment.payment),
          "principal" => decimal_text(payment.principal),
          "interest" => decimal_text(payment.interest),
          "ending_balance" => decimal_text(payment.ending_balance)
        }
      end

      {
        "account_id" => account.id,
        "payoff_date" => schedule.payoff_date&.iso8601,
        "payments" => payments
      }
    end
  end
end

puts JSON.pretty_generate(
  "family_id" => family.id,
  "today" => today.iso8601,
  "loans" => loans
)
