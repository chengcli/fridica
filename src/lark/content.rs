//! Message content is untrusted data. Resource references carry a chat and
//! message ID; downloads revalidate both against Lark before requesting bytes.
use serde_json::{json, Value};

pub(crate) fn key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn attachment(chat: &str, message: &str, kind: &str, value: &Value) -> Option<Value> {
    let image = kind == "image";
    let key = value[if image { "image_key" } else { "file_key" }].as_str()?;
    if !self::key(key) {
        return None;
    }
    let name =
        value["file_name"]
            .as_str()
            .unwrap_or(if image { "image.png" } else { "attachment" });
    Some(
        json!({"id":format!("lark-resource:{chat}:{message}:{kind}:{key}"),
        "url":format!("lark-resource:{chat}:{message}:{kind}:{key}"),
        "name":name,"mimetype":if image { "image/png" } else { "application/octet-stream" },
        "size":value["file_size"].as_u64().unwrap_or(0)}),
    )
}

pub(crate) fn decode(
    kind: &str,
    value: &Value,
    chat: &str,
    message: &str,
) -> Option<(String, Vec<Value>)> {
    let mut files = vec![];
    let text = match kind {
        "text" => value["text"].as_str()?.to_owned(),
        "file" | "audio" | "media" | "image" => {
            let resource = if kind == "image" { "image" } else { "file" };
            let file = attachment(chat, message, resource, value)?;
            let text = format!("[Attachment: {}]", file["name"].as_str()?);
            files.push(file);
            text
        }
        "post" => {
            let value = if value["content"].is_array() {
                value
            } else {
                value
                    .get("en_us")
                    .or_else(|| value.get("zh_cn"))
                    .or_else(|| {
                        value
                            .as_object()?
                            .values()
                            .find(|v| v["content"].is_array())
                    })?
            };
            let mut text = value["title"].as_str().unwrap_or_default().to_owned();
            for row in value["content"].as_array()? {
                text.push('\n');
                for item in row.as_array()? {
                    match item["tag"].as_str().unwrap_or_default() {
                        "text" | "code_block" | "md" => {
                            text.push_str(item["text"].as_str().unwrap_or_default())
                        }
                        "a" => {
                            text.push_str(item["text"].as_str().unwrap_or_default());
                            text.push(' ');
                            text.push_str(item["href"].as_str().unwrap_or_default());
                        }
                        "at" => {
                            if let Some(user) =
                                item["user_id"].as_str().filter(|u| super::id(u, "ou_"))
                            {
                                text.push_str(&format!("<@{user}>"));
                            }
                        }
                        "img" => {
                            if let Some(file) = attachment(chat, message, "image", item) {
                                files.push(file);
                                text.push_str("[Image]");
                            }
                        }
                        _ => text.push_str("[Unsupported rich-text element]"),
                    }
                }
            }
            text
        }
        _ => return None,
    };
    Some((text, files))
}
