//! Sure's `config/exchanges.yml`: the display name of each ISO 10383 market identifier (MIC), as
//! `Security.exchange_name_for` reads it. The file's countries are not used.

/// The file's MIC keys and names, in the file's order.
const EXCHANGES: &[(&str, &str)] = &[
    ("XNAS", "NASDAQ"),
    ("XNGS", "NASDAQ"),
    ("XNMS", "NASDAQ"),
    ("XNCM", "NASDAQ"),
    ("XBOS", "NASDAQ BX"),
    ("XPSX", "NASDAQ PSX"),
    ("XNDQ", "NASDAQ Options"),
    ("XNYS", "NYSE"),
    ("ARCX", "NYSE Arca"),
    ("XASE", "NYSE American"),
    ("XCHI", "NYSE Chicago"),
    ("XCIS", "NYSE National"),
    ("AMXO", "NYSE American Options"),
    ("ARCO", "NYSE Arca Options"),
    ("OTCM", "OTC Markets"),
    ("PINX", "OTC Pink"),
    ("OTCQ", "OTCQX"),
    ("OTCB", "OTCQB"),
    ("PSGM", "OTC Grey"),
    ("XCBO", "CBOE"),
    ("XCME", "CME"),
    ("XCBT", "CBOT"),
    ("XNYM", "NYMEX"),
    ("BATS", "CBOE BZX"),
    ("EDGX", "CBOE EDGX"),
    ("IEXG", "IEX"),
    ("MEMX", "MEMX"),
    ("XLON", "London Stock Exchange"),
    ("XLME", "London Metal Exchange"),
    ("XETR", "Xetra"),
    ("XFRA", "Frankfurt"),
    ("XSTU", "Stuttgart"),
    ("XMUN", "Munich"),
    ("XBER", "Berlin"),
    ("XHAM", "Hamburg"),
    ("TGAT", "Tradegate Exchange"),
    ("XDUS", "Düsseldorf"),
    ("XHAN", "Hannover"),
    ("XPAR", "Euronext Paris"),
    ("XAMS", "Euronext Amsterdam"),
    ("XBRU", "Euronext Brussels"),
    ("XLIS", "Euronext Lisbon"),
    ("XDUB", "Euronext Dublin"),
    ("XOSL", "Euronext Oslo"),
    ("XMIL", "Euronext Milan"),
    ("XSWX", "SIX Swiss"),
    ("XVTX", "SIX Swiss"),
    ("XMAD", "BME Madrid"),
    ("XWBO", "Vienna"),
    ("XCSE", "Copenhagen"),
    ("XHEL", "Helsinki"),
    ("XSTO", "Stockholm"),
    ("XICE", "Iceland"),
    ("XPRA", "Prague"),
    ("XWAR", "Warsaw"),
    ("XATH", "Athens"),
    ("XIST", "Istanbul"),
    ("XTSE", "Toronto"),
    ("XTSX", "TSX Venture"),
    ("XCNQ", "CSE"),
    ("NEOE", "NEO"),
    ("XASX", "ASX"),
    ("XNZE", "NZX"),
    ("XTKS", "Tokyo"),
    ("XJPX", "Japan Exchange"),
    ("XOSE", "Osaka"),
    ("XNGO", "Nagoya"),
    ("XSAP", "Sapporo"),
    ("XFKA", "Fukuoka"),
    ("XSHG", "Shanghai"),
    ("XSHE", "Shenzhen"),
    ("XHKG", "Hong Kong"),
    ("XKRX", "Korea Exchange"),
    ("XKOS", "KOSDAQ"),
    ("XTAI", "Taiwan"),
    ("XSES", "Singapore"),
    ("XBKK", "Thailand"),
    ("XIDX", "Indonesia"),
    ("XKLS", "Malaysia"),
    ("XPHS", "Philippines"),
    ("XBOM", "BSE India"),
    ("XNSE", "NSE India"),
    ("XMEX", "Mexico"),
    ("XBUE", "Buenos Aires"),
    ("XBOG", "Colombia"),
    ("XSGO", "Santiago"),
    ("BVMF", "B3 Brazil"),
    ("XLIM", "Lima"),
    ("BNCX", "Binance"),
    ("XTAE", "Tel Aviv"),
    ("XDFM", "Dubai"),
    ("XADS", "Abu Dhabi"),
    ("XSAU", "Saudi (Tadawul)"),
    ("XJSE", "Johannesburg"),
    ("XNSA", "Nigeria"),
    ("XGHA", "Ghana"),
    ("XNAI", "Nairobi"),
    ("XMSW", "Malawi"),
    ("RSEX", "Rwanda"),
    ("XCAI", "Egypt"),
    ("XCAS", "Morocco"),
    ("XDSX", "BVMAC (Central Africa)"),
    ("XLUS", "Lusaka"),
    ("XUGA", "Uganda"),
    ("XZIM", "Zimbabwe"),
    ("XMAU", "Mauritius"),
    ("XSWA", "Eswatini"),
    ("XBVC", "Cape Verde"),
    ("XALG", "Algeria"),
    ("XNAM", "Namibia"),
    ("XBRV", "Ivory Coast"),
    ("XDAR", "Tanzania"),
    ("XBOT", "Botswana"),
    ("MISX", "Moscow Exchange"),
];

/// `Security.exchange_name_for(mic)`: the MIC's display name, or the MIC itself in upper case when
/// the table has none. A blank MIC has no name.
pub fn exchange_name_for(mic: Option<&str>) -> Option<String> {
    let mic = mic
        .map(str::trim)
        .filter(|mic| !mic.is_empty())?
        .to_uppercase();
    let name = EXCHANGES
        .iter()
        .find(|(key, _)| *key == mic)
        .map_or_else(|| mic.clone(), |(_, name)| (*name).to_string());
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::exchange_name_for;

    #[test]
    fn a_known_mic_reads_as_its_name_and_an_unknown_one_as_itself() {
        assert_eq!(exchange_name_for(Some("xnas")).as_deref(), Some("NASDAQ"));
        assert_eq!(exchange_name_for(Some("ZZZZ")).as_deref(), Some("ZZZZ"));
        assert_eq!(exchange_name_for(Some("  ")), None);
        assert_eq!(exchange_name_for(None), None);
    }
}
