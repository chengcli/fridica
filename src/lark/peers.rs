//! A small, human-readable status footer carries peer turn/status information.
//! Identity and thread are derived from the authenticated event, never the text.
use super::Settings;
use regex::{Captures, Regex};
use serde_json::{json, Value};
use std::sync::LazyLock;
const PREFIX: &str = "\n\nFridica status: ";
fn state(status: &str, kind: &str) -> bool {
    matches!(status, "complete" | "waiting" | "blocked")
        && matches!(kind, "reply" | "report" | "debrief_root")
}
pub(super) fn decode(
    settings: &Settings,
    sender: &str,
    chat: &str,
    root: &str,
    text: &mut String,
) -> Value {
    let mut meta = json!({"owner":sender,"v":2,"kind":"reply","status":"","turn":0,"worker":""});
    if let Some(peer) = settings.peers.iter().find(|p| p.open_id == sender) {
        meta["session"] = json!(format!("{}:{chat}:{root}", peer.app_id));
    }
    if let Some((body, footer)) = text.rsplit_once(PREFIX) {
        if footer.len() <= 128 {
            if let Some((status, rest)) = footer.split_once(" | turn: ") {
                if let Some((turn, kind)) = rest.split_once(" | type: ") {
                    if let Ok(turn) = turn.parse::<u64>() {
                        if turn <= 10000 && state(status, kind) {
                            meta["status"] = json!(status);
                            meta["turn"] = json!(turn);
                            meta["kind"] = json!(kind);
                            *text = body.to_owned();
                        }
                    }
                }
            }
        }
    }
    meta
}
/// Lark text turns `<at user_id=…>` into a live notification; `all` notifies the
/// whole chat. Replies often quote users, so in every mode each `<at` opener,
/// literal or entity-encoded, is defused first. Only internal `<@ou_…>` markers
/// for configured peers then become real mentions; other markers read `@ou_…`.
/// Other `<`, `>` and `&` stay as typed, so ordinary text renders unchanged.
fn mentions(settings: &Settings, text: &str) -> String {
    static OPENER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(?:<|&lt;?|&#0*60;?|&#x0*3c;?)(\s*at\b)").unwrap());
    static MARKER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<@(ou_[A-Za-z0-9_]+)>").unwrap());
    let defused = OPENER.replace_all(text, "\u{FF1C}$1");
    MARKER
        .replace_all(&defused, |c: &Captures| {
            if settings.peers.iter().any(|p| p.open_id == c[1]) {
                format!("<at user_id=\"{}\">bot</at>", &c[1])
            } else {
                format!("@{}", &c[1])
            }
        })
        .into_owned()
}
pub(super) fn encode(settings: &Settings, text: &str, meta: Option<&Value>) -> String {
    let mut rendered = mentions(settings, text);
    if settings.peers.is_empty() {
        return rendered;
    }
    if let Some(meta) = meta.filter(|m| m["owner"] == settings.bot_open_id) {
        if let (Some(status), Some(kind), Some(turn)) = (
            meta["status"].as_str(),
            meta["kind"].as_str(),
            meta["turn"].as_u64(),
        ) {
            if turn <= 10000 && state(status, kind) {
                rendered.push_str(&format!("{PREFIX}{status} | turn: {turn} | type: {kind}"));
            }
        }
    }
    rendered
}

#[cfg(test)]
mod tests {
    use super::*;
    fn settings(peers: Value) -> Settings {
        serde_json::from_value(
            json!({"app_id":"cli_app","bot_open_id":"ou_bot","chats":["oc_room"],"peers":peers}),
        )
        .unwrap()
    }
    #[test]
    fn single_bot_mode_defuses_quoted_mention_markup() {
        let solo = settings(json!([]));
        let meta = json!({"owner":"ou_bot","status":"waiting","kind":"reply","turn":1});
        for quoted in [
            r#"<at user_id="all">all</at>"#,
            r#"< AT user_id="all"></at>"#,
            r#"&lt;at user_id="all"&gt;"#,
            r#"&#60;at user_id="ou_human">"#,
            r#"&#x3C;at user_id="all">"#,
        ] {
            let wire = encode(&solo, &format!("User wrote: {quoted}"), Some(&meta));
            let lower = wire.to_lowercase();
            assert!(!lower.contains("<at") && !lower.contains("< at"), "{wire}");
            assert!(!lower.contains("&lt;at") && !lower.contains("&#"), "{wire}");
            assert!(!wire.contains("Fridica status:"), "{wire}");
        }
        assert_eq!(encode(&solo, "ask <@ou_human>", None), "ask @ou_human");
        let code = "if a < b && c > d { Vec<String>::new() } // R&D -> done";
        assert_eq!(encode(&solo, code, None), code);
    }
    #[test]
    fn peer_mode_restores_only_configured_peers() {
        let team = settings(json!([{"app_id":"cli_peer","open_id":"ou_peer"}]));
        let wire = encode(
            &team,
            r#"<@ou_peer> and <@ou_other> <at user_id="all"></at> a<b"#,
            None,
        );
        assert_eq!(
            wire,
            "<at user_id=\"ou_peer\">bot</at> and @ou_other \u{FF1C}at user_id=\"all\"></at> a<b"
        );
    }
}
