//! What the user sees. No text of the message is in it but the address of a
//! link, which [`crate::links`] made harmless to show.

use parlo_plugin_types::{Label, Menu, MenuItem, Node, Span, Tone};

use crate::links::Trick;
use crate::signs::{Level, Money, Sign, Trap, Warning};

pub const SAFE: &str = "safe";
pub const TRUST: &str = "trust";
pub const WARN_AGAIN: &str = "warn-again";
/// Followed by the id of the chat.
pub const OPEN: &str = "open:";

/// `other`: the chat of the contact whose name this sender uses.
pub fn band(warning: &Warning, other: Option<&str>) -> Node {
    let (title, tone) = match warning.level {
        Level::High => ("High risk: signs of a scam", Tone::Danger),
        Level::Attention => ("Attention: signs of a scam", Tone::Warning),
    };
    let title = Node::Text {
        spans: vec![span(title.into(), tone, true)],
        markup: None,
        tip: Some("Only you see this. No link was opened.".into()),
        icon: None,
        small: false,
    };
    let mut children = vec![title];
    children.extend(
        warning
            .signs
            .iter()
            .map(|sign| Node::text(vec![span(reason(sign), Tone::Neutral, false)])),
    );
    let mut buttons = vec![button(
        "It is safe",
        SAFE,
        "Takes this warning away. A new number it speaks of counts no more in this chat.",
    )];
    if !warning.trust.is_empty() {
        buttons.push(button(
            "Do not warn about this again",
            TRUST,
            "Takes this warning away, and gives no more for these signs from this sender. The menu of the chat brings them back.",
        ));
    }
    if let Some(chat) = other {
        buttons.push(button(
            "Look for the old chat",
            &format!("{OPEN}{chat}"),
            "Leads to the chat of the contact with that name, to ask there.",
        ));
    }
    children.push(Node::Stack {
        row: true,
        align: None,
        children: buttons,
    });
    Node::Stack {
        row: false,
        align: None,
        children,
    }
}

fn span(text: Label, tone: Tone, strong: bool) -> Span {
    Span {
        text,
        tone,
        strong,
        background: None,
        strike: false,
    }
}

fn button(label: &str, action: &str, tip: &str) -> Node {
    Node::Button {
        label: label.into(),
        action: action.to_owned(),
        tone: Tone::Neutral,
        tip: Some(tip.into()),
        icon: None,
        if_changed: false,
        menu_only: false,
    }
}

fn reason(sign: &Sign) -> Label {
    let found = match sign {
        Sign::Code => {
            return "Asks for a code or a password. Tell it to nobody: it is how accounts are taken.".into();
        }
        Sign::NewNumber { earlier: false } => {
            return "Says that they changed numbers. Ask on the old number before you act.".into();
        }
        Sign::NewNumber { earlier: true } => {
            return "Said in this chat that they changed numbers. Ask on the old number before you act.".into();
        }
        Sign::Name => {
            return "Uses the name of somebody you have in another chat. Ask there before you act."
                .into();
        }
        Sign::Relative => {
            return "Speaks as a relative, and is not in your contacts. Call the one you know."
                .into();
        }
        Sign::Money(Money::Favour) => {
            return "Asks you for money. Call the person before you pay.".into();
        }
        Sign::Money(Money::Charge) => {
            return "Wants a payment. Check who gets it before you pay.".into();
        }
        Sign::Bait => {
            return "Speaks of a block, a debt, a held parcel or a prize. Ask the company itself, not here.".into();
        }
        Sign::Hurry => {
            return "Presses you, threatens, or wants you to tell nobody. Take your time.".into();
        }
        Sign::Trap(trap) => {
            return match trap {
                Trap::Poses => "Speaks as Parlo or as this plugin. Neither writes messages.",
                Trap::Card => "Somebody is to collect your bank card. No bank does that.",
                Trap::Remote => "Wants a program that lets others control your device. Do not install it.",
                Trap::PaysBack => "Promises more money back than you pay. Do not pay.",
                Trap::Likes => "Promises money a day for likes or views. It ends with you paying.",
                Trap::Data => "Wants you to confirm your data after an alert. Ask the company itself, not here.",
            }
            .into();
        }
        Sign::Link(found) => found,
    };
    let address = || ("address", found.address.as_str().into());
    match found.trick {
        Trick::Deceives => Label::with(
            "Shows one address and opens another: {address}",
            [address()],
        ),
        Trick::Disguised => Label::with(
            "Has letters that pass for others in an address: {address}",
            [address()],
        ),
        Trick::Imitates(brand) => Label::with(
            "An address looks like one of {brand}, and is not one I know: {address}",
            [address(), ("brand", brand.into())],
        ),
        Trick::Number => Label::with(
            "An address is a number in place of a name: {address}",
            [address()],
        ),
        Trick::Shortened => Label::with("A short link hides where it goes: {address}", [address()]),
    }
}

/// Of a chat where a sender is trusted for something.
pub fn menu() -> Menu {
    Menu {
        items: vec![MenuItem::action(
            "Warn about signs of a scam again".into(),
            WARN_AGAIN,
        )],
    }
}

/// A click on it opens the chat.
pub fn found(name: &str) -> Label {
    Label::with(
        "Click here to open the chat with {name}",
        [("name", name.into())],
    )
}

pub fn not_found() -> Label {
    "That chat is not here any more".into()
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use serde_json::{Value, json};

    use super::*;
    use crate::links::Found;
    use crate::signs::Kind;

    /// The source strings in a tree: its labels, and the keys of those that are
    /// filled in.
    fn texts(of: &Value, found: &mut BTreeSet<String>) {
        let Value::Object(fields) = of else {
            for item in of.as_array().into_iter().flatten() {
                texts(item, found);
            }
            return;
        };
        for (name, value) in fields {
            match value.as_str() {
                Some(text) if matches!(name.as_str(), "text" | "label" | "tip" | "key") => {
                    found.insert(text.to_owned());
                }
                _ if name != "args" => texts(value, found),
                _ => {}
            }
        }
    }

    #[test]
    fn every_text_is_translated_and_none_is_left_over() {
        let link = |trick| {
            Sign::Link(Found {
                trick,
                address: "a.example".into(),
            })
        };
        let signs = vec![
            Sign::Code,
            Sign::NewNumber { earlier: false },
            Sign::NewNumber { earlier: true },
            Sign::Name,
            Sign::Relative,
            Sign::Money(Money::Charge),
            Sign::Money(Money::Favour),
            link(Trick::Deceives),
            link(Trick::Disguised),
            link(Trick::Imitates("Nubank")),
            link(Trick::Number),
            link(Trick::Shortened),
            Sign::Trap(Trap::Poses),
            Sign::Trap(Trap::Card),
            Sign::Trap(Trap::Remote),
            Sign::Trap(Trap::PaysBack),
            Sign::Trap(Trap::Likes),
            Sign::Trap(Trap::Data),
            Sign::Bait,
            Sign::Hurry,
        ];
        let bands = [Level::Attention, Level::High].map(|level| {
            let signs = signs.clone();
            let trust = vec![Kind::Favour];
            band(
                &Warning {
                    level,
                    signs,
                    trust,
                },
                Some("1"),
            )
        });
        let mut used = BTreeSet::new();
        let notices = json!([{ "text": found("Ana") }, { "text": not_found() }]);
        for tree in [json!(bands), json!(menu()), notices] {
            texts(&tree, &mut used);
        }
        let manifest = include_str!("../../parlo-plugin.toml");
        for line in manifest.lines() {
            if let Some((name, text)) = line.split_once(" = ")
                && matches!(name, "name" | "description" | "label")
            {
                used.insert(text.trim_matches('"').to_owned());
            }
        }
        let translated: BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../i18n/pt-BR.json")).unwrap();
        let translated: BTreeSet<String> = translated.into_keys().collect();
        assert_eq!(used, translated);
    }
}
