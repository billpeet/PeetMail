//! What can be done with your mail, whoever asks: PeetMail's window through its commands, and
//! later agents through `peetmail-cli` (docs/AGENT-ACCESS.md). Each of these does the whole of
//! it: the change, its undo step, the outbox, and telling the window.

pub mod compose;
pub mod triage;

use crate::error::{AppError, Result};

/// A time still to come, from RFC 3339.
pub fn future_time(s: &str) -> Result<chrono::DateTime<chrono::Utc>> {
    let t = chrono::DateTime::parse_from_rfc3339(s).map_err(|_| AppError::Other(format!("\"{s}\" isn't a time")))?.with_timezone(&chrono::Utc);
    if t <= chrono::Utc::now() {
        return Err(AppError::Other("that time has already passed".into()));
    }
    Ok(t)
}
