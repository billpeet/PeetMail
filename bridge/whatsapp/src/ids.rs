//! Who and where, as WhatsApp has it.

use whatsapp_rust::Jid;
use whatsapp_rust::wacore_binary::JidExt;

/// An id without the device it's on; None for what isn't a person or a group.
pub fn bare(jid: &str) -> Option<String> {
    jid.parse::<Jid>().ok().and_then(|j| bare_jid(&j))
}

pub fn bare_jid(jid: &Jid) -> Option<String> {
    (jid.is_pn() || jid.is_lid() || jid.is_group()).then(|| jid.to_non_ad_string())
}

/// A chat PeetMail shows: with a person or in a group. Status updates, channels and broadcast
/// lists aren't.
pub fn is_chat(jid: &Jid) -> bool {
    !jid.is_status_broadcast() && (jid.is_pn() || jid.is_lid() || jid.is_group())
}

/// A time from WhatsApp in milliseconds: some come in seconds.
pub fn ms(t: i64) -> i64 {
    if t > 100_000_000_000 { t } else { t.saturating_mul(1000) }
}

/// Milliseconds since 1970.
pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// For a log: numbers can be somebody's.
pub fn without_numbers(text: &str) -> String {
    let mut out = String::new();
    let mut digits = String::new();
    for c in text.chars().chain(['\0']) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        out.push_str(if digits.len() > 4 { "#" } else { &digits });
        digits.clear();
        if c != '\0' {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_goes_in_a_log_has_no_numbers_of_peoples() {
        assert_eq!(without_numbers("61400000001@s.whatsapp.net: 404 (61400000001)"), "#@s.whatsapp.net: 404 (#)");
        assert_eq!(without_numbers("503"), "503");
    }
}
