//! Errors of the taxonomy models: Rails-style validation messages for the forms, and the
//! rejections of merges and replacements.

/// One failed validation, shaped like Rails' `errors.add(attribute, message)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    pub attribute: &'static str,
    pub message: &'static str,
}

impl ValidationError {
    pub const fn new(attribute: &'static str, message: &'static str) -> Self {
        Self { attribute, message }
    }

    /// The message Rails shows for this error: the attribute's label followed by the message.
    pub fn full_message(&self) -> String {
        let label = match self.attribute {
            "lucide_icon" => "Lucide icon",
            "parent" => "Parent",
            "color" => "Color",
            "name" => "Name",
            other => other,
        };
        format!("{label} {}", self.message)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum TaxonomyError {
    /// The record failed validation. Displayed as Rails shows `full_messages` joined.
    #[error("Validation failed: {}", .0.iter().map(ValidationError::full_message).collect::<Vec<_>>().join(", "))]
    Invalid(Vec<ValidationError>),
    /// The record does not exist in the family.
    #[error("record not found")]
    NotFound,
    /// The operation is refused, such as a merge into a subcategory.
    #[error("{0}")]
    Rejected(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

impl TaxonomyError {
    /// The messages a form shows for this error, one per validation failure (Rails'
    /// `errors.full_messages`).
    pub fn full_messages(&self) -> Vec<String> {
        match self {
            Self::Invalid(errors) => errors.iter().map(ValidationError::full_message).collect(),
            other => vec![other.to_string()],
        }
    }
}

pub type Result<T, E = TaxonomyError> = std::result::Result<T, E>;
