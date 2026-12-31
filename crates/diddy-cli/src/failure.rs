//! Why a command did not work, as programs need it: a code that stays the same, and a sentence.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    /// The command or its input is wrong; the same again fails again.
    InvalidInput,
    NotFound,
    /// Several rooms go by that name; the message lists them.
    Ambiguous,
    NotSignedIn,
    /// `diddy mcp` and `diddy serve` allow this only with `--allow`.
    NotAllowed,
    /// It takes the desktop app, and there is none on this computer.
    NeedsDesktop,
    /// Somebody has to do something at the computer, such as choose the screen.
    NeedsUser,
    /// It took too long. Whether it still happens is not known.
    Timeout,
    /// Diddy ended while it worked on it. Whether it happened is not known.
    Interrupted,
    /// The homeserver or Diddy said no.
    Failed,
}

impl Code {
    /// The exit status of the command line.
    pub fn exit(self) -> u8 {
        match self {
            Self::Failed => 1,
            Self::InvalidInput => 2,
            Self::NotFound | Self::Ambiguous => 3,
            Self::NotSignedIn => 4,
            Self::NeedsDesktop | Self::NeedsUser => 5,
            Self::NotAllowed => 6,
            Self::Timeout | Self::Interrupted => 7,
        }
    }

    pub fn http_status(self) -> u16 {
        match self {
            Self::InvalidInput => 400,
            Self::NotAllowed => 403,
            Self::NotFound => 404,
            Self::Ambiguous | Self::NeedsUser => 409,
            Self::Failed => 502,
            Self::NotSignedIn | Self::NeedsDesktop | Self::Interrupted => 503,
            Self::Timeout => 504,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub code: Code,
    pub message: String,
}

impl Failure {
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(Code::InvalidInput, message)
    }

    pub fn not_signed_in() -> Self {
        Self::new(
            Code::NotSignedIn,
            "Nobody is signed in. A person has to run `diddy login` once (`diddy-cli login` where \
             there is no desktop app).",
        )
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Failure {}

impl From<anyhow::Error> for Failure {
    fn from(err: anyhow::Error) -> Self {
        match err.downcast::<Self>() {
            Ok(failure) => failure,
            Err(err) => Self::new(Code::Failed, format!("{err:#}")),
        }
    }
}

impl From<std::io::Error> for Failure {
    fn from(err: std::io::Error) -> Self {
        Self::new(Code::Failed, err.to_string())
    }
}

pub type Outcome<T = serde_json::Value> = Result<T, Failure>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_keeps_its_code_on_the_way_through_anyhow() {
        let failure = Failure::new(Code::NotFound, "no such room");
        assert_eq!(Failure::from(anyhow::Error::new(failure.clone())), failure);
        let other = Failure::from(anyhow::anyhow!("a").context("b"));
        assert_eq!((other.code, other.message.as_str()), (Code::Failed, "b: a"));
    }

    #[test]
    fn codes_are_written_in_one_way() {
        let failure = Failure::invalid("x");
        let json = serde_json::to_value(&failure).unwrap();
        assert_eq!(json["code"], "invalid_input");
        assert_eq!(serde_json::from_value::<Failure>(json).unwrap(), failure);
    }
}
