use core::fmt;

/// A generation failure that identifies the locked input element at fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenError {
    pub file: String,
    pub line: usize,
    pub element: String,
    pub message: String,
}

impl GenError {
    pub fn new(file: &str, line: usize, element: &str, message: impl fmt::Display) -> Self {
        Self {
            file: file.to_owned(),
            line,
            element: element.to_owned(),
            message: message.to_string(),
        }
    }
}

impl fmt::Display for GenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}: <{}>: {}",
            self.file, self.line, self.element, self.message
        )
    }
}

impl std::error::Error for GenError {}

impl From<String> for GenError {
    fn from(message: String) -> Self {
        Self {
            file: "<generation>".to_owned(),
            line: 0,
            element: "schema".to_owned(),
            message,
        }
    }
}

pub type GenResult<T> = Result<T, GenError>;
