//! How a message reads in the text a tool gets: the line Ctrl+C copies, which
//! Parlo makes, with locations and contacts spelled out.

use parlo_plugin_types::Message;

use crate::external_tools::{ToolMessage, readable, shared_of};

/// The transcript of these messages, and each of them beside its line. They
/// were read with `copy`. Transcriptions are added by the caller, who has
/// them.
pub fn tool_payload(messages: &[Message]) -> (String, Vec<ToolMessage>) {
    let listed: Vec<ToolMessage> = messages.iter().map(tool_message).collect();
    let lines: Vec<&str> = listed.iter().map(|message| message.text.as_str()).collect();
    (lines.join("\n"), listed)
}

fn tool_message(message: &Message) -> ToolMessage {
    let mut copied = message.copy.clone().unwrap_or_default();
    if let Some(words) = readable(&message.content) {
        copied.marker = Some(words);
        // The marker says it all.
        copied.body.clear();
    }
    let (location, contact) = shared_of(&message.content);
    ToolMessage {
        id: message.message.id.clone(),
        timestamp: message.details.at.div_euclid(1000),
        from_me: message.from_me,
        sender: message.sender.clone(),
        text: copied.line(),
        location,
        contact,
        transcription: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn message(id: &str, content: Value, copy: Value) -> Message {
        serde_json::from_value(json!({
            "ref": {"account": "1", "chat": "1@s.whatsapp.net", "id": id},
            "at": 1_700_000_000_999_i64, "sender": "1@s.whatsapp.net", "sender-name": "Ada",
            "from-me": false, "content": content, "copy": copy,
        }))
        .unwrap()
    }

    #[test]
    fn a_tool_gets_locations_and_contacts_spelled_out_and_structured() {
        let copy = |marker: &str| json!({"header": "[10:00, 1/2/2026] Ada: ", "marker": marker, "body": "", "reactions": ""});
        let (text, messages) = tool_payload(&[
            message(
                "place",
                json!({"kind": "location", "latitude": -23.5, "longitude": -46.25, "name": "Padaria"}),
                copy("[location]"),
            ),
            message(
                "live",
                json!({"kind": "live-location", "latitude": 1.5, "longitude": 2.5, "accuracy-m": 12, "ended": false}),
                copy("[live location]"),
            ),
            message(
                "card",
                json!({"kind": "contact", "name": "Ada", "vcard": "BEGIN:VCARD\nFN:Ada\nTEL:+1 555 010 1234\nEND:VCARD"}),
                copy("[contact: Ada]"),
            ),
        ]);
        assert_eq!(
            text,
            "[10:00, 1/2/2026] Ada: [location: Padaria (-23.5, -46.25) https://maps.google.com/?q=-23.5,-46.25]\n\
             [10:00, 1/2/2026] Ada: [live location, accuracy 12 m (1.5, 2.5) https://maps.google.com/?q=1.5,2.5]\n\
             [10:00, 1/2/2026] Ada: [contact: Ada, +1 555 010 1234]"
        );
        let ids: Vec<&str> = messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["place", "live", "card"]);
        let place = messages[0].location.as_ref().unwrap();
        assert!(!place.live);
        assert_eq!(place.name.as_deref(), Some("Padaria"));
        let live = messages[1].location.as_ref().unwrap();
        assert!(live.live);
        assert_eq!(live.accuracy_m, Some(12));
        let contact = messages[2].contact.as_ref().unwrap();
        assert_eq!(contact.phones, ["+1 555 010 1234"]);
        assert_eq!(messages[2].text, text.lines().nth(2).unwrap());
    }

    #[test]
    fn a_line_keeps_the_quote_the_caption_and_the_reactions() {
        let (text, messages) = tool_payload(&[message(
            "m",
            json!({"kind": "image", "caption": "look"}),
            json!({"header": "[10:00, 1/2/2026] Ada: ", "quote": "(replying to Bea: \"when?\")",
                "marker": "[photo]", "body": "look", "reactions": " (❤️ Bea)"}),
        )]);
        assert_eq!(
            text,
            "[10:00, 1/2/2026] Ada: (replying to Bea: \"when?\") [photo] look (❤️ Bea)"
        );
        // A tool counts in seconds.
        assert_eq!(messages[0].timestamp, 1_700_000_000);
    }
}
