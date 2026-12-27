#[derive(Debug)]
pub enum AppError {
    NotAnError,
    /// The phone has every byte, but it never closed the transfer as it does when all is well.
    Unconfirmed,
    /// The file is not what was offered any more. Holds its name.
    FileChanged(String),
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAnError => write!(f, "not an error"),
            Self::Unconfirmed => write!(f, "the phone did not confirm the end"),
            Self::FileChanged(name) => write!(f, "{name} changed during the send"),
        }
    }
}
