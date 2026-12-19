//! `number_to_percentage` follows the locale's separator, delimiter and format, as Rails' does.

use kernel::i18n::{self, number_to_percentage};
use rust_decimal_macros::dec;

#[tokio::test]
async fn uses_the_current_locales_separator_and_delimiter() {
    i18n::ensure_loaded();
    for (locale, expected) in [
        ("en", "12.5%"),
        ("de", "12,5%"),
        ("fr", "12,5%"),
        ("pt-BR", "12,5%"),
    ] {
        let text = i18n::scope(locale, async { number_to_percentage(dec!(12.5), 1, false) }).await;
        assert_eq!(expected, text, "{locale}");
    }
    let text = i18n::scope("pt-BR", async {
        number_to_percentage(dec!(1234.5), 1, false)
    })
    .await;
    assert_eq!("1.234,5%", text);
}

#[tokio::test]
async fn rounds_half_away_from_zero_and_pads_or_strips_zeros() {
    i18n::ensure_loaded();
    i18n::scope("en", async {
        assert_eq!("13%", number_to_percentage(dec!(12.5), 0, false));
        assert_eq!("-13%", number_to_percentage(dec!(-12.5), 0, false));
        assert_eq!("12.0%", number_to_percentage(dec!(12), 1, false));
        assert_eq!("12%", number_to_percentage(dec!(12), 1, true));
        assert_eq!("12.35%", number_to_percentage(dec!(12.345), 2, false));
        assert_eq!("0.0%", number_to_percentage(dec!(0), 1, false));
    })
    .await;
}
