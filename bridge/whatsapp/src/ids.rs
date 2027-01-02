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

/// For a log: no numbers, which can be somebody's, and no ids of messages.
pub fn without_numbers(text: &str) -> String {
    let mut out = String::new();
    let mut word = String::new();
    for c in text.chars().chain(['\0']) {
        if c.is_ascii_alphanumeric() {
            word.push(c);
            continue;
        }
        let digits = word.chars().filter(char::is_ascii_digit).count();
        let longest = word.split(|c: char| !c.is_ascii_digit()).map(str::len).max().unwrap_or(0);
        out.push_str(if longest > 4 || (word.len() >= 12 && digits > 0) { "#" } else { &word });
        word.clear();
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
    fn what_goes_in_a_log_names_nobody_and_no_message() {
        assert_eq!(without_numbers("61400000001@s.whatsapp.net: 404 (61400000001)"), "#@s.whatsapp.net: 404 (#)");
        assert_eq!(without_numbers("[msg:3EB0A1B2C3D4E5F60718] try 2 of sha256, AC1F"), "[msg:#] try 2 of sha256, AC1F");
        assert_eq!(without_numbers("503"), "503");
    }
}
