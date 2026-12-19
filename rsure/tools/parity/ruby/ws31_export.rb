# WS-31 parity oracle: parse and persist the bundled IBKR Flex statements with Sure's
# Rails parser and processors, then print their financial output as deterministic JSON.
#
# Run from the Sure app root, using only the disposable test database:
#
#   RAILS_ENV=test bin/rails runner /path/to/rsure/tools/parity/ruby/ws31_export.rb
#
# All synthetic records are written inside a transaction that is rolled back before exit.

require "json"

abort "ws31_export.rb requires RAILS_ENV=test" unless Rails.env.test?

FIXTURE_FILES = %w[
  flex_statement.xml
  flex_statement_funds_bonds.xml
].freeze

def export_account(account, fixture, ibkr_account_id)
  sql = File.read(File.expand_path("../ws31.sql", __dir__))
  result = ActiveRecord::Base.connection.raw_connection.exec_params(sql, [ account.id ])
  data = result.getvalue(0, 0)
  data = JSON.parse(data) if data.is_a?(String)
  data.merge("fixture" => fixture, "account_id" => ibkr_account_id)
end

exports = nil
ActiveRecord::Base.transaction do
  family = Family.create!(name: "WS-31 IBKR parity")
  item = family.ibkr_items.create!(name: "Synthetic Flex", query_id: "synthetic", token: "synthetic")
  parser = IbkrItem::ReportParser
  results = []

  FIXTURE_FILES.each do |fixture|
    xml = Rails.root.join("test/fixtures/files/ibkr", fixture).read
    parser.new(xml).parse.fetch(:accounts).each do |statement|
      ibkr_account = item.ibkr_accounts.build
      ibkr_account.upsert_from_ibkr_statement!(statement)
      account = Account.create_from_ibkr_account(ibkr_account)
      raise "Failed to link IBKR account" unless ibkr_account.ensure_account_provider!(account)

      IbkrAccount::Processor.new(ibkr_account).process
      IbkrAccount::HistoricalBalancesSync.new(ibkr_account).sync!

      results << export_account(account, fixture, statement[:ibkr_account_id])
    end
  end

  exports = results.sort_by { |row| [ row.fetch("fixture"), row.fetch("account_id") ] }
  raise ActiveRecord::Rollback
end

puts JSON.pretty_generate("accounts" => exports)
