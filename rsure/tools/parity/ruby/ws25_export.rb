require "json"
require "active_support/testing/time_helpers"

family_id, date = ARGV
abort "usage: ws25_export.rb <family_id> <YYYY-MM-DD>" unless family_id && date
family = Family.find(family_id)
today = Date.iso8601(date)

include ActiveSupport::Testing::TimeHelpers
Time.use_zone(family.timezone.presence || "UTC") do
  travel_to(today.in_time_zone.noon) do
    schedules = family.accounts.where(accountable_type: "Loan").includes(:accountable).to_h do |account|
      payments = account.accountable.amortization_schedule&.payments&.map do |payment|
        amounts = [payment.payment, payment.principal, payment.interest, payment.ending_balance]
        { date: payment.date.iso8601, amounts: amounts.map { |money| money.amount.to_d.to_s("F") } }
      end
      [account.id, payments]
    end
    puts JSON.pretty_generate(family_id: family.id, today: today.iso8601, schedules: schedules)
  end
end
