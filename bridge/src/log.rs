//! What goes in the container's log: what happened and what went wrong. No names, numbers, ids or
//! text of anybody's.

use std::sync::LazyLock;

use regex::Regex;

pub fn say(text: impl AsRef<str>) {
    eprintln!("{}", scrubbed(text.as_ref()));
}

/// Without ids of people and groups, and without numbers long enough to be a phone's. An error
/// from a library can have them in it.
pub fn scrubbed(text: &str) -> String {
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9A-Fa-f]{8}(-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}|[A-Za-z0-9+/_-]{20,}=*|\+?\d{6,}").expect("a regex"));
    ID.replace_all(text, "<id>").replace(['\n', '\r'], " ")
}

#[cfg(test)]
mod tests {
    use super::scrubbed;

    #[test]
    fn nobody_is_named() {
        assert_eq!(scrubbed("sending to f81d4fae-7dec-11d0-a765-00a0c91e6bf6: +61400000001 twice"), "sending to <id>: <id> twice");
        assert_eq!(scrubbed("group q6urq6urq6urq6urq6urq6urq6urq6urq6urq6urq6s= failed,\ntry 2"), "group <id> failed, try 2");
        assert_eq!(scrubbed("HTTP 503 on port 3001"), "HTTP 503 on port 3001");
    }
}
