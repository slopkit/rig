//! What can go wrong between a program and the runtime.

use std::fmt;
use std::time::Duration;

use serde_json::Value;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The runtime cannot be reached, or did not answer in time.
    Connect(String),
    /// The connection ended early.
    Broken(String),
    /// No answer to this ACP method within the time given.
    NoAnswer { method: String, limit: Duration },
    /// An HTTP status that is no success, with the runtime's words.
    Status { status: u16, body: String },
    /// The runtime answered an ACP request with an error.
    Rpc {
        code: i64,
        message: String,
        /// What the message leaves out.
        detail: Option<String>,
    },
    /// The answer is larger than this many bytes.
    TooLarge(u64),
    /// The answer is not what the runtime's API promises.
    Unreadable(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect(why) => write!(f, "cannot connect to the runtime: {why}"),
            Self::Broken(why) => write!(f, "the connection to the runtime broke: {why}"),
            Self::NoAnswer { method, limit } => {
                write!(f, "{method} got no answer within {limit:?}")
            }
            Self::Status { status: 401, .. } => write!(f, "the runtime refused the token"),
            Self::Status { status, body } => {
                write!(f, "the runtime answered {status}: {}", body.trim())
            }
            Self::Rpc {
                message,
                detail: Some(detail),
                ..
            } => write!(f, "{message}: {detail}"),
            Self::Rpc { message, .. } => write!(f, "{message}"),
            Self::TooLarge(limit) => {
                write!(f, "the runtime answered more than {limit} bytes")
            }
            Self::Unreadable(why) => write!(f, "the runtime's answer is not readable: {why}"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    pub(crate) fn connect(error: reqwest::Error) -> Self {
        Self::Connect(words(error))
    }

    pub(crate) fn broken(error: reqwest::Error) -> Self {
        Self::Broken(words(error))
    }
}

/// The error with its causes: reqwest's own text leaves out why. The URL goes,
/// the program knows it.
fn words(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut cause = std::error::Error::source(&error);
    while let Some(e) = cause {
        let why = e.to_string();
        if !text.contains(&why) {
            text.push_str(": ");
            text.push_str(&why);
        }
        cause = e.source();
    }
    text
}

/// The `result` of a JSON-RPC answer, or its error.
pub(crate) fn outcome(mut answer: Value) -> Result<Value> {
    let error = &answer["error"];
    if error.is_null() {
        return Ok(answer["result"].take());
    }
    let message = error["message"].as_str().unwrap_or("no reason given");
    Err(Error::Rpc {
        code: error["code"].as_i64().unwrap_or_default(),
        message: message.to_string(),
        detail: error["data"]
            .as_str()
            .filter(|detail| !message.contains(detail))
            .map(str::to_string),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_error_keeps_a_detail_its_message_lacks() {
        let error = |message: &str, data: &str| {
            let answer = json!({"error": {"code": 1, "message": message, "data": data}});
            outcome(answer).unwrap_err().to_string()
        };
        assert_eq!(
            error("Internal error", "no home"),
            "Internal error: no home"
        );
        assert_eq!(
            error("unknown session x", "unknown session x"),
            "unknown session x"
        );
    }
}
