//! `Provider::IbkrFlex`: the Flex Web Service client. The error types and [`StatementSource`] are
//! the contract the importer is written against; the client fills in the rest.

use std::future::Future;

use chrono::NaiveDate;

/// Errors of a Flex request (`Provider::IbkrFlex::Error` and its subclasses).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FlexError {
    /// IBKR refused the token (codes 1012 and 1015): the credentials need attention.
    #[error("{0}")]
    Authentication(String),
    /// The query id or token is missing or the query is misconfigured (code 1014).
    #[error("{0}")]
    Configuration(String),
    /// Any other failure: an IBKR error code, an HTTP error, a network error after retries, or a
    /// statement still being generated after the last poll.
    #[error("{message}")]
    Api {
        message: String,
        status_code: Option<u16>,
        error_code: Option<String>,
    },
}

impl FlexError {
    /// Whether the credentials need the user's attention (`requires_update`).
    pub fn credentials_error(&self) -> bool {
        matches!(self, Self::Authentication(_) | Self::Configuration(_))
    }
}

/// The statement date range a request asks for (`fd`/`td`); IBKR allows at most 365 days.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatementRange {
    pub from: NaiveDate,
    pub to: NaiveDate,
}

/// Where the importer gets a statement's XML: the Flex client in production, a fake in tests.
pub trait StatementSource: Send + Sync {
    /// Downloads one statement. `None` uses the period saved on the Flex query.
    fn download_statement(
        &self,
        range: Option<StatementRange>,
    ) -> impl Future<Output = Result<String, FlexError>> + Send;
}
