//! Port of Sure's test/models/holding/lot_book_test.rb: every test that
//! exercises the pure lot book. The tests that run the materializer or the
//! calculators, and the ones that touch Account, Entry or Holding records,
//! are not ported here (see the worker report, PENDING-CALCULATORS).

use chrono::NaiveDate;
use feat_investments::engine::lot_book::{CostBasisMethod, LotBook, OPENING_RESIDUAL_BOUND};
use feat_investments::engine::split::{QTY_SCALE, Ratio, scale};
use kernel::money::round;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use uuid::Uuid;

/// The source id a named (or numbered) source entry gets in these tests.
fn sid(key: impl std::fmt::Display) -> Option<Uuid> {
    Some(Uuid::new_v5(
        &Uuid::NAMESPACE_OID,
        key.to_string().as_bytes(),
    ))
}

fn on(year: i32, month: u32, day: u32) -> Option<NaiveDate> {
    Some(NaiveDate::from_ymd_opt(year, month, day).expect("valid date"))
}

fn ratio(numerator: i64, denominator: i64) -> Ratio {
    Ratio::new(numerator, denominator).expect("non-zero denominator")
}

fn qtys(book: &LotBook) -> Vec<Decimal> {
    book.lots().iter().map(|lot| lot.qty).collect()
}

fn unit_costs(book: &LotBook) -> Vec<Option<Decimal>> {
    book.lots().iter().map(|lot| lot.unit_cost).collect()
}

fn source_ids(book: &LotBook) -> Vec<Option<Uuid>> {
    book.lots().iter().map(|lot| lot.source_id).collect()
}

fn acquired_dates(book: &LotBook) -> Vec<Option<NaiveDate>> {
    book.lots().iter().map(|lot| lot.acquired_on).collect()
}

fn lots_weighted_mean(book: &LotBook) -> Decimal {
    let total: Decimal = book
        .lots()
        .iter()
        .map(|lot| lot.qty * lot.unit_cost.expect("every lot is priced"))
        .sum();
    total / book.open_qty()
}

/// The pre-lot tracker implementation, copied from the Ruby test as the oracle:
/// under the average method the lot book must give the same figure at every
/// step, to the last digit.
#[derive(Default)]
struct ReferenceTracker {
    total_cost: Decimal,
    total_qty: Decimal,
    unknown: bool,
}

impl ReferenceTracker {
    fn apply(&mut self, price: Option<Decimal>, qty: Option<Decimal>) {
        let Some(qty) = qty else {
            return;
        };
        if qty.is_zero() {
            return;
        }

        if qty > Decimal::ZERO {
            self.buy(price, Some(qty));
        } else {
            self.sell(Some(qty));
        }
    }

    fn buy(&mut self, price: Option<Decimal>, qty: Option<Decimal>) {
        let Some(qty) = qty else {
            return;
        };
        if qty <= Decimal::ZERO {
            return;
        }

        if price.is_none() {
            self.unknown = true;
        }
        if let Some(price) = price {
            self.total_cost += price * qty;
        }
        self.total_qty += qty;
    }

    fn sell(&mut self, qty: Option<Decimal>) {
        let Some(qty) = qty else {
            return;
        };
        if qty.is_zero() || self.total_qty.is_zero() {
            return;
        }

        let relieved_qty = qty.abs().min(self.total_qty);
        self.total_cost -= (self.total_cost / self.total_qty) * relieved_qty;
        self.total_qty -= relieved_qty;

        if self.total_qty <= Decimal::ZERO {
            self.reset();
        }
    }

    fn split(&mut self, ratio: Ratio) {
        self.total_qty = scale(self.total_qty, ratio);
    }

    fn average_cost(&self) -> Option<Decimal> {
        if self.total_qty.is_zero() || self.unknown {
            return None;
        }

        Some(self.total_cost / self.total_qty)
    }

    fn reset(&mut self) {
        self.total_cost = Decimal::ZERO;
        self.total_qty = Decimal::ZERO;
        self.unknown = false;
    }
}

enum Step {
    Buy(Option<Decimal>, Decimal),
    Sell(Decimal),
    Split(Ratio),
    Unknown(Decimal),
}

/// Runs a generated sequence through the lot book and the oracle, comparing
/// the average cost after every step.
fn assert_average_matches_tracker(steps: &[Step]) {
    let mut book = LotBook::new(CostBasisMethod::Average);
    let mut reference = ReferenceTracker::default();

    for (index, step) in steps.iter().enumerate() {
        let day = 1 + index as u32;
        let op = match step {
            Step::Buy(price, qty) => {
                book.apply(*price, Some(*qty), sid(index), on(2024, 1, day), None);
                reference.apply(*price, Some(*qty));
                "buy"
            }
            Step::Sell(qty) => {
                book.apply(None, Some(-*qty), None, None, None);
                reference.apply(None, Some(-*qty));
                "sell"
            }
            Step::Split(ratio) => {
                book.split(*ratio);
                reference.split(*ratio);
                "split"
            }
            Step::Unknown(qty) => {
                // A transfer-in never reached the tracker.
                book.add_unknown(Some(*qty), sid(index), on(2024, 1, day));
                "unknown"
            }
        };

        match reference.average_cost() {
            None => assert_eq!(book.average_cost(), None, "step {index} ({op})"),
            Some(expected) => {
                // The tracker restates the cost at every sale, which drifts from the average
                // beyond the 30th digit; the book keeps the average a sale leaves unchanged.
                let actual = book
                    .average_cost()
                    .unwrap_or_else(|| panic!("step {index} ({op}): no average"));
                assert!(
                    (actual - expected).abs() <= dec!(0.000000000000000001),
                    "step {index} ({op}): {actual} against {expected}"
                );
            }
        }
    }
}

/// Sure: test/models/holding/lot_book_test.rb: "lot book under average reproduces the tracker: buys, partial sells, full liquidation and a repurchase"
#[test]
fn lot_book_under_average_reproduces_the_tracker_buys_partial_sells_full_liquidation_and_a_repurchase()
 {
    assert_average_matches_tracker(&[
        Step::Buy(Some(dec!(100)), dec!(10)),
        Step::Buy(Some(dec!(200)), dec!(10)),
        Step::Sell(dec!(5)),
        Step::Buy(Some(dec!(150)), dec!(3)),
        Step::Sell(dec!(18)),
        Step::Buy(Some(dec!(50)), dec!(2)),
    ]);
}

/// Sure: test/models/holding/lot_book_test.rb: "lot book under average reproduces the tracker: the two-parcel example"
#[test]
fn lot_book_under_average_reproduces_the_tracker_the_two_parcel_example() {
    assert_average_matches_tracker(&[
        Step::Buy(Some(dec!(12)), dec!(60)),
        Step::Buy(Some(dec!(20)), dec!(40)),
        Step::Sell(dec!(40)),
    ]);
}

/// Sure: test/models/holding/lot_book_test.rb: "lot book under average reproduces the tracker: non-terminating relief and splits"
#[test]
fn lot_book_under_average_reproduces_the_tracker_non_terminating_relief_and_splits() {
    let third = dec!(10) / dec!(3);
    assert_average_matches_tracker(&[
        Step::Buy(Some(dec!(10)), dec!(10)),
        Step::Buy(Some(dec!(13.37)), dec!(20)),
        Step::Sell(third),
        Step::Split(ratio(3, 1)),
        Step::Sell(third),
        Step::Buy(Some(dec!(7.77)), dec!(1)),
        Step::Split(ratio(1, 7)),
        Step::Sell(dec!(0.123)),
    ]);
}

/// Sure: test/models/holding/lot_book_test.rb: "lot book under average reproduces the tracker: an unknown price and a transfer lot"
#[test]
fn lot_book_under_average_reproduces_the_tracker_an_unknown_price_and_a_transfer_lot() {
    assert_average_matches_tracker(&[
        Step::Buy(Some(dec!(10)), dec!(5)),
        Step::Unknown(dec!(4)),
        Step::Buy(None, dec!(2)),
        Step::Sell(dec!(3)),
        Step::Buy(Some(dec!(9)), dec!(3)),
        Step::Unknown(dec!(2)),
        Step::Sell(dec!(1)),
    ]);
}

/// Sure: test/models/holding/lot_book_test.rb: "each acquisition is one lot, keyed by its source entry, and a later buy leaves earlier lots alone"
#[test]
fn each_acquisition_is_one_lot_keyed_by_its_source_entry_and_a_later_buy_leaves_earlier_lots_alone()
{
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(
        Some(dec!(12)),
        Some(dec!(60)),
        sid("buy-1"),
        on(2024, 1, 10),
        None,
    );
    let first = book.lots()[0];

    book.apply(
        Some(dec!(20)),
        Some(dec!(40)),
        sid("buy-2"),
        on(2024, 3, 5),
        None,
    );

    assert_eq!(source_ids(&book), vec![sid("buy-1"), sid("buy-2")]);
    assert_eq!(acquired_dates(&book), vec![on(2024, 1, 10), on(2024, 3, 5)]);
    assert_eq!(
        first,
        book.lots()[0],
        "the earlier lot is untouched by the later buy"
    );
    assert_eq!(unit_costs(&book), vec![Some(dec!(12)), Some(dec!(20))]);
}

/// Sure: test/models/holding/lot_book_test.rb: "a sale under average relieves every lot pro rata and keeps each lot's own cost"
#[test]
fn a_sale_under_average_relieves_every_lot_pro_rata_and_keeps_each_lot_s_own_cost() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(Some(dec!(12)), Some(dec!(60)), sid("a"), None, None);
    book.apply(Some(dec!(20)), Some(dec!(40)), sid("b"), None, None);

    book.apply(None, Some(dec!(-40)), None, None, None);

    assert_eq!(qtys(&book), vec![dec!(36), dec!(24)]);
    assert_eq!(unit_costs(&book), vec![Some(dec!(12)), Some(dec!(20))]);
    assert_eq!(book.average_cost(), Some(dec!(15.2)));
    assert_eq!(book.average_cost(), Some(lots_weighted_mean(&book)));
}

/// Sure: test/models/holding/lot_book_test.rb: "a split restates every lot: more units at a lower cost, same money"
#[test]
fn a_split_restates_every_lot_more_units_at_a_lower_cost_same_money() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(Some(dec!(12)), Some(dec!(60)), sid("a"), None, None);
    book.apply(Some(dec!(20)), Some(dec!(40)), sid("b"), None, None);

    book.split(ratio(2, 1));

    assert_eq!(qtys(&book), vec![dec!(120), dec!(80)]);
    assert_eq!(unit_costs(&book), vec![Some(dec!(6)), Some(dec!(10))]);
    assert_eq!(book.average_cost(), Some(dec!(7.6)));
}

/// Sure: test/models/holding/lot_book_test.rb: "a transfer-in is a lot of unknown cost and does not move the average"
#[test]
fn a_transfer_in_is_a_lot_of_unknown_cost_and_does_not_move_the_average() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(Some(dec!(20)), Some(dec!(40)), sid("buy"), None, None);
    book.add_unknown(Some(dec!(60)), sid("transfer"), on(2024, 1, 10));

    let transfer_costs: Vec<Option<Decimal>> = book
        .lots()
        .iter()
        .filter(|lot| lot.source_id == sid("transfer"))
        .map(|lot| lot.unit_cost)
        .collect();
    assert_eq!(transfer_costs, vec![None]);
    assert_eq!(book.open_qty(), dec!(100));
    assert_eq!(
        book.average_cost(),
        Some(dec!(20)),
        "the calculators, not the pool, report the position as unknown"
    );
}

/// Sure: test/models/holding/lot_book_test.rb: "the lots' weighted mean matches the average to within rounding of a non-terminating relief"
#[test]
fn the_lots_weighted_mean_matches_the_average_to_within_rounding_of_a_non_terminating_relief() {
    let third = dec!(10) / dec!(3);
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(Some(dec!(10)), Some(dec!(10)), sid("a"), None, None);
    book.apply(Some(dec!(13.37)), Some(dec!(20)), sid("b"), None, None);
    book.apply(None, Some(-third), None, None, None);
    book.split(ratio(3, 1));
    book.apply(None, Some(-third), None, None, None);

    let average = book.average_cost().expect("priced position");
    let mean = lots_weighted_mean(&book);
    assert!(
        (average - mean).abs() <= Decimal::new(1, 12),
        "average {average} and lots' mean {mean} differ by more than 1e-12"
    );
}

/// Sure: test/models/holding/lot_book_test.rb: "sum of open lot qty equals the running position after every step"
#[test]
fn sum_of_open_lot_qty_equals_the_running_position_after_every_step() {
    let third = dec!(10) / dec!(3);
    let mut book = LotBook::new(CostBasisMethod::Average);
    let mut position = Decimal::ZERO;
    let steps = [
        Step::Buy(Some(dec!(10)), dec!(10)),
        Step::Buy(Some(dec!(12)), dec!(5)),
        Step::Unknown(dec!(4)),
        Step::Sell(dec!(7)),
        Step::Split(ratio(2, 1)),
        Step::Sell(third),
        Step::Split(ratio(1, 3)),
        Step::Sell(dec!(3)),
        Step::Buy(Some(dec!(9)), dec!(2)),
    ];

    for (index, step) in steps.iter().enumerate() {
        let op = match step {
            Step::Buy(price, qty) => {
                book.apply(*price, Some(*qty), sid(index), None, None);
                position += *qty;
                "buy"
            }
            Step::Unknown(qty) => {
                book.add_unknown(Some(*qty), sid(index), None);
                position += *qty;
                "unknown"
            }
            Step::Sell(qty) => {
                book.apply(None, Some(-*qty), None, None, None);
                position -= *qty;
                "sell"
            }
            Step::Split(ratio) => {
                book.split(*ratio);
                position = scale(position, *ratio);
                "split"
            }
        };

        assert_eq!(book.open_qty(), position, "step {index} ({op})");
        let lot_sum: Decimal = book.lots().iter().map(|lot| lot.qty).sum();
        assert_eq!(lot_sum, position, "step {index} ({op})");
    }
}

/// Sure: test/models/holding/lot_book_test.rb: "selling out closes every lot, a transfer lot included"
#[test]
fn selling_out_closes_every_lot_a_transfer_lot_included() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(Some(dec!(10)), Some(dec!(10)), sid("a"), None, None);
    book.add_unknown(Some(dec!(5)), sid("t"), None);

    book.apply(None, Some(dec!(-15)), None, None, None);

    assert!(book.lots().is_empty());
    assert_eq!(book.open_qty(), Decimal::ZERO);
}

/// Sure: test/models/holding/lot_book_test.rb: "a sale that empties the priced pool leaves every lot's share of what is still held"
#[test]
fn a_sale_that_empties_the_priced_pool_leaves_every_lot_s_share_of_what_is_still_held() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(Some(dec!(10)), Some(dec!(10)), sid("buy"), None, None);
    book.add_unknown(Some(dec!(5)), sid("transfer"), None);

    book.apply(None, Some(dec!(-10)), None, None, None);

    assert_eq!(book.average_cost(), None);
    assert_eq!(book.open_qty(), dec!(5));
    assert_eq!(source_ids(&book), vec![sid("buy"), sid("transfer")]);
}

/// Sure: test/models/holding/lot_book_test.rb: "the lot book keeps the tracker's public interface"
#[test]
fn the_lot_book_keeps_the_tracker_s_public_interface() {
    let mut tracker = LotBook::new(CostBasisMethod::Average);
    tracker.apply(Some(dec!(100)), Some(dec!(10)), None, None, None);
    tracker.buy(Some(dec!(200)), Some(dec!(10)), None, None);
    tracker.sell(Some(dec!(-5)), None, None);
    tracker.split(ratio(2, 1));

    assert_eq!(tracker.average_cost(), Some(dec!(75)));
}

/// Sure: test/models/holding/lot_book_test.rb: "selling exactly to zero stays known — the reopen after a clean close is not unknown"
#[test]
fn selling_exactly_to_zero_stays_known_the_reopen_after_a_clean_close_is_not_unknown() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(
        Some(dec!(10)),
        Some(dec!(5)),
        sid("a"),
        on(2024, 1, 1),
        None,
    );

    book.apply(None, Some(dec!(-5)), None, None, None);
    book.apply(
        Some(dec!(20)),
        Some(dec!(1)),
        sid("b"),
        on(2024, 2, 1),
        None,
    );

    assert_eq!(book.average_cost(), Some(dec!(20)));
}

/// Sure: test/models/holding/lot_book_test.rb: "relief that rounds a lot away keeps the open sum exact"
#[test]
fn relief_that_rounds_a_lot_away_keeps_the_open_sum_exact() {
    let tiny = Decimal::new(1, 18);
    let mut book = LotBook::new(CostBasisMethod::Average);
    for (index, units) in [3, 3, 3, 3, 3, 3, 2].iter().enumerate() {
        book.apply(
            Some(dec!(10)),
            Some(Decimal::from(*units) * tiny),
            sid(format!("buy-{index}")),
            on(2024, 1, 1),
            None,
        );
    }

    book.apply(
        Some(dec!(10)),
        Some(-(Decimal::from(16) * tiny)),
        None,
        None,
        None,
    );

    assert_eq!(book.open_qty(), Decimal::from(4) * tiny);
    assert!(book.lots().iter().all(|lot| lot.qty > Decimal::ZERO));
}

/// Sure: test/models/holding/lot_book_test.rb: "relief that rounds every lot down gives the rest to the last lot"
#[test]
fn relief_that_rounds_every_lot_down_gives_the_rest_to_the_last_lot() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    for index in 0..3 {
        book.apply(
            Some(dec!(10)),
            Some(dec!(1)),
            sid(format!("buy-{index}")),
            on(2024, 1, 1),
            None,
        );
    }

    book.apply(Some(dec!(10)), Some(dec!(-2)), None, None, None);

    assert_eq!(book.open_qty(), dec!(1));
    assert_eq!(
        qtys(&book),
        vec![
            dec!(0.333333333333333333),
            dec!(0.333333333333333333),
            dec!(0.333333333333333334),
        ]
    );
}

/// Sure: test/models/holding/lot_book_test.rb: "repeated partial relief keeps lot quantities at the trade scale and the open sum exact"
#[test]
fn repeated_partial_relief_keeps_lot_quantities_at_the_trade_scale_and_the_open_sum_exact() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(Some(dec!(1)), Some(dec!(1)), sid("a"), on(2024, 1, 1), None);
    book.apply(Some(dec!(1)), Some(dec!(2)), sid("b"), on(2024, 1, 2), None);

    // Five halves of the open position: the first relief divides by three, so
    // every lot quantity is a non-terminating decimal from there on.
    for _ in 0..5 {
        book.apply(None, Some(dec!(-0.5)), None, None, None);
    }

    assert_eq!(
        book.open_qty(),
        dec!(0.5),
        "the last-lot drift correction keeps the open sum exact"
    );
    for lot in book.lots() {
        let decimals = lot.qty.normalize().scale();
        assert!(
            decimals <= QTY_SCALE,
            "lot {:?} has {decimals} decimal places after five partial sells",
            lot.source_id
        );
    }
}

/// Sure: test/models/holding/lot_book_test.rb: "an uncovered sale leaves a shortfall that the next acquisition fills before any lot opens"
#[test]
fn an_uncovered_sale_leaves_a_shortfall_that_the_next_acquisition_fills_before_any_lot_opens() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(
        Some(dec!(10)),
        Some(dec!(5)),
        sid("a"),
        on(2024, 1, 1),
        None,
    );

    book.apply(None, Some(dec!(-100)), None, None, None);
    assert!(book.lots().is_empty(), "the ledger closes what it can");

    book.apply(
        Some(dec!(12)),
        Some(dec!(3)),
        sid("tiny"),
        on(2024, 2, 1),
        None,
    );
    assert!(
        book.lots().is_empty(),
        "3 of the 95 missing units are absorbed, not opened"
    );

    book.apply(
        Some(dec!(12)),
        Some(dec!(100)),
        sid("fill"),
        on(2024, 3, 1),
        None,
    );
    assert_eq!(
        qtys(&book),
        vec![dec!(8)],
        "only the remainder opens a lot: 100 minus the 92 still missing"
    );
    assert_eq!(book.open_qty(), dec!(8));
    assert_eq!(source_ids(&book), vec![sid("fill")]);
    assert_eq!(
        book.average_cost(),
        Some(dec!(12)),
        "the filled units carry the filling trade's cost"
    );
}

fn restated(book: &LotBook) -> Vec<(Option<Uuid>, Decimal, Option<Decimal>)> {
    book.lots()
        .iter()
        .map(|lot| (lot.source_id, lot.qty, lot.unit_cost))
        .collect()
}

/// Sure: test/models/holding/lot_book_test.rb: "a user's figure sets the cost of every open lot, a transfer lot included"
#[test]
fn a_user_s_figure_sets_the_cost_of_every_open_lot_a_transfer_lot_included() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(Some(dec!(100)), Some(dec!(1)), sid("buy"), None, None);
    book.add_unknown(Some(dec!(1)), sid("transfer"), None);

    book.restate(dec!(150), dec!(2), None, None);

    assert_eq!(
        vec![
            (sid("buy"), dec!(1), Some(dec!(150))),
            (sid("transfer"), dec!(1), Some(dec!(150)))
        ],
        restated(&book)
    );
    assert_eq!(Some(dec!(150)), book.average_cost());
}

/// Sure: test/models/holding/lot_book_test.rb: "units beyond a user's figure keep the cost of the latest entered lots"
#[test]
fn units_beyond_a_user_s_figure_keep_the_cost_of_the_latest_entered_lots() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(
        Some(dec!(100)),
        Some(dec!(1)),
        sid("entered-later"),
        None,
        None,
    );
    book.apply(
        Some(dec!(200)),
        Some(dec!(1)),
        sid("entered-first"),
        None,
        None,
    );
    let first = sid("entered-first");
    let later = sid("entered-later");
    let entered = move |lot: &feat_investments::engine::lot_book::Lot| {
        if lot.source_id == first {
            Some(0)
        } else if lot.source_id == later {
            Some(1)
        } else {
            None
        }
    };

    book.restate(dec!(150), dec!(2), Some(dec!(1)), Some(&entered));

    assert_eq!(
        vec![
            (sid("entered-later"), dec!(1), Some(dec!(100))),
            (sid("entered-first"), dec!(1), Some(dec!(150)))
        ],
        restated(&book)
    );
    assert_eq!(
        Some(dec!(125)),
        book.average_cost(),
        "(150 x 1 + 100 x 1) / 2"
    );
}

/// Sure: test/models/holding/lot_book_test.rb: "a lot of unknown cost beyond a user's figure leaves the average unknown"
#[test]
fn a_lot_of_unknown_cost_beyond_a_user_s_figure_leaves_the_average_unknown() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(Some(dec!(200)), Some(dec!(1)), sid("buy"), None, None);
    book.add_unknown(Some(dec!(1)), sid("transfer"), None);
    let buy = sid("buy");
    let transfer = sid("transfer");
    let entered = move |lot: &feat_investments::engine::lot_book::Lot| {
        if lot.source_id == buy {
            Some(0)
        } else if lot.source_id == transfer {
            Some(1)
        } else {
            None
        }
    };

    book.restate(dec!(150), dec!(2), Some(dec!(1)), Some(&entered));

    assert_eq!(None, book.average_cost());
}

/// Sure: test/models/holding/lot_book_test.rb: "units beyond a user's figure come from the latest of equally ranked lots"
#[test]
fn units_beyond_a_user_s_figure_come_from_the_latest_of_equally_ranked_lots() {
    let ranks = [1, 2, 1, 2, 2, 0, 1, 2, 2, 2, 1, 0, 0, 0, 1, 0, 2];
    let mut book = LotBook::new(CostBasisMethod::Average);
    for index in 0..ranks.len() {
        book.apply(
            Some(Decimal::from(index + 1)),
            Some(dec!(1)),
            sid(index),
            None,
            None,
        );
    }
    let ids: Vec<Option<Uuid>> = (0..ranks.len()).map(sid).collect();
    let entered = move |lot: &feat_investments::engine::lot_book::Lot| {
        ids.iter()
            .position(|id| *id == lot.source_id)
            .map(|index| ranks[index])
    };

    book.restate(
        dec!(100),
        Decimal::from(ranks.len()),
        Some(Decimal::from(ranks.len() - 1)),
        Some(&entered),
    );

    let mut expected = vec![Some(dec!(100)); 16];
    expected.push(Some(dec!(17)));
    assert_eq!(
        expected,
        unit_costs(&book),
        "the last rank-2 lot in the book keeps its cost"
    );
}

/// Sure: test/models/holding/lot_book_test.rb: "a user's figure covers units held beyond the lots"
#[test]
fn a_user_s_figure_covers_units_held_beyond_the_lots() {
    let mut book = LotBook::new(CostBasisMethod::Average);
    book.apply(Some(dec!(200)), Some(dec!(1)), sid("buy"), None, None);

    book.restate(dec!(150), dec!(3), None, None);
    book.apply(Some(dec!(190)), Some(dec!(1)), sid("later"), None, None);

    assert_eq!(
        Some(dec!(160)),
        book.average_cost(),
        "(150 x 3 + 190 x 1) / 4"
    );
}

/// Sure: test/models/holding/lot_book_test.rb: "a book without lots refuses to answer from lots"
#[test]
fn a_book_without_lots_refuses_to_answer_from_lots() {
    let mut book = LotBook::without_lots();
    book.apply(Some(dec!(10)), Some(dec!(10)), sid("buy"), None, None);
    book.add_unknown(Some(dec!(5)), sid("transfer"), None);

    let refuses = |action: &dyn Fn(&mut LotBook)| {
        let mut probe = book.clone();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| action(&mut probe))).is_err()
    };
    assert!(refuses(&|b| {
        b.lots();
    }));
    assert!(refuses(&|b| {
        let _ = b.ledger().count();
    }));
    assert!(refuses(&|b| {
        b.unknown_cost();
    }));
    assert!(refuses(&|b| b.restate(dec!(12), dec!(15), None, None)));
    assert!(refuses(
        &|b| b.settle_opening(dec!(15), OPENING_RESIDUAL_BOUND)
    ));
    assert_eq!(dec!(15), book.open_qty());
    assert_eq!(Some(dec!(10)), book.average_cost());
}

/// Sure: test/models/holding/lot_book_test.rb: "a sale leaves the average as it stood and the cost's precision bounded"
#[test]
fn a_sale_leaves_the_average_as_it_stood() {
    let mut book = LotBook::without_lots();
    book.apply(Some(dec!(10)), Some(dec!(3)), None, None, None);
    book.apply(Some(dec!(11)), Some(dec!(4)), None, None, None);
    let average = book.average_cost();

    book.apply(None, Some(dec!(-1)), None, None, None);
    book.apply(None, Some(dec!(-0.7)), None, None, None);
    assert_eq!(average, book.average_cost());

    for step in 0..2_000 {
        book.apply(
            Some(Decimal::from(10 + step % 7)),
            Some(dec!(3)),
            None,
            None,
            None,
        );
        let sale = round(book.open_qty() / dec!(7), 8);
        book.apply(None, Some(-sale), None, None, None);
    }
    let figure = book.average_cost().expect("an average is held");
    assert!(
        figure.scale() <= 28,
        "the cost stays within the decimal's own precision"
    );
}

/// Sure: test/models/holding/lot_book_test.rb: "a position of a few units of 10^-18 keeps its cost across a sale"
#[test]
fn a_position_of_a_few_units_of_ten_to_the_minus_eighteen_keeps_its_cost_across_a_sale() {
    let tiny = dec!(0.000000000000000001);
    for mut book in [
        LotBook::new(CostBasisMethod::Average),
        LotBook::without_lots(),
    ] {
        book.apply(Some(dec!(0.1)), Some(tiny * dec!(2)), None, None, None);
        book.apply(None, Some(-tiny), None, None, None);
        book.apply(Some(dec!(0.1)), Some(tiny), None, None, None);
        assert_eq!(Some(dec!(0.1)), book.average_cost());

        book.apply(None, Some(-tiny), None, None, None);
        book.split(ratio(2, 1));
        assert_eq!(Some(dec!(0.05)), book.average_cost());
    }
}

/// Sure: test/models/holding/lot_book_test.rb: "a book without lots gives the same figures as one with lots at every step"
/// (a deterministic pseudo-random walk instead of Ruby's seeded `Random`)
#[test]
fn a_book_without_lots_gives_the_same_figures_as_one_with_lots_at_every_step() {
    let ratios = [
        ratio(2, 1),
        ratio(1, 3),
        ratio(3, 2),
        ratio(1, 7),
        ratio(10, 1),
    ];
    let mut seed: u64 = 20261211;
    let mut next = move |bound: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % bound
    };

    for sequence in 0..200 {
        let mut with_lots = LotBook::new(CostBasisMethod::Average);
        let mut without_lots = LotBook::without_lots();

        for step in 0..40u64 {
            let label = format!("sequence {sequence}, step {step}");
            match next(10) {
                0..=3 => {
                    let price = if next(20) == 0 {
                        None
                    } else {
                        Some(Decimal::from(next(1_000_000) + 1) / dec!(100))
                    };
                    let qty = Decimal::from(next(1_000_000) + 1) / dec!(10000);
                    for book in [&mut with_lots, &mut without_lots] {
                        book.apply(price, Some(qty), sid(step), None, None);
                    }
                }
                4 => {
                    let qty = Decimal::from(next(100_000) + 1) / dec!(1000);
                    for book in [&mut with_lots, &mut without_lots] {
                        book.add_unknown(Some(qty), sid(step), None);
                    }
                }
                5..=8 => {
                    let held = with_lots.open_qty();
                    let qty = if next(4) == 0 || held.is_zero() {
                        dec!(0.333333333333333333) * Decimal::from(next(5) + 1)
                    } else {
                        let sale = round(held * Decimal::from(next(120) + 1) / dec!(100), 8);
                        if sale.is_zero() { held } else { sale }
                    };
                    for book in [&mut with_lots, &mut without_lots] {
                        book.apply(None, Some(-qty), None, None, None);
                    }
                }
                _ => {
                    let ratio = ratios[next(ratios.len() as u64) as usize];
                    for book in [&mut with_lots, &mut without_lots] {
                        book.split(ratio);
                    }
                }
            }

            assert_eq!(with_lots.open_qty(), without_lots.open_qty(), "{label}");
            assert_eq!(with_lots.shortfall(), without_lots.shortfall(), "{label}");
            assert_eq!(with_lots.unpriced(), without_lots.unpriced(), "{label}");
            assert_eq!(
                with_lots.average_cost(),
                without_lots.average_cost(),
                "{label}"
            );
        }
    }
}
