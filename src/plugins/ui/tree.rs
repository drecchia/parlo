//! Reads and checks what a plugin wants drawn, off the interface thread.
//!
//! What comes out is typed and within the limits, so a frame only walks it. A
//! refusal is an error for the plugin; the caller then sets nothing, and the
//! tree already kept stays on screen.

use std::sync::Arc;

use serde::Deserialize;
use serde_json::Value;

use super::super::types::{self, Error, Label, MenuItem, Node, When, code};
use super::Anchor;
use crate::markup;

/// The JSON of a message's or a chat's tree, and the labels one draws once
/// they are translated and filled in.
pub const MAX_BYTES: usize = 32 * 1024;
/// Components in a tree, or items in a menu.
pub const MAX_NODES: usize = 64;
/// Components inside one another, the outermost counted.
pub const MAX_DEPTH: usize = 8;
/// Addresses in a tree's marked-up texts: each is a control on screen and a
/// row of the message's menu.
pub const MAX_LINKS: usize = 64;

/// Drawn as nothing at all, not even a frame.
pub const EMPTY: &str = r#"{"type":"Stack","children":[]}"#;

/// A checked band. A component this version does not know is left in as
/// [`Node::Unsupported`].
#[derive(Debug, PartialEq)]
pub struct Tree {
    root: Node,
}

/// A checked menu.
#[derive(Debug, PartialEq)]
pub struct Menu {
    items: Vec<MenuItem>,
}

/// What an anchor holds, by its shape.
#[derive(Clone, Debug, PartialEq)]
pub enum Drawing {
    Band(Arc<Tree>),
    Menu(Arc<Menu>),
}

/// Reads what a plugin set at `anchor`.
pub fn parse(anchor: Anchor, json: &str) -> Result<Drawing, Error> {
    if anchor.is_menu() {
        Menu::parse(json).map(|menu| Drawing::Menu(Arc::new(menu)))
    } else {
        Tree::parse(json).map(|tree| Drawing::Band(Arc::new(tree)))
    }
}

impl Tree {
    pub fn parse(json: &str) -> Result<Self, Error> {
        check_size(json)?;
        let root: Node = serde_json::from_str(json).map_err(|error| unreadable("tree", &error))?;
        check(&root, 1, &mut 0)?;
        let tree = Self { root };
        let mut links = 0;
        tree.visit(&mut |node| {
            if let Node::Text {
                markup: Some(text), ..
            } = node
            {
                links += markup::link_ranges(text).len();
            }
        });
        if links > MAX_LINKS {
            return Err(too_large(format!(
                "a tree holds at most {MAX_LINKS} links, this one has {links}"
            )));
        }
        Ok(tree)
    }

    pub fn root(&self) -> &Node {
        &self.root
    }

    /// Whether nothing of it would be on screen.
    pub fn is_blank(&self) -> bool {
        fn blank(node: &Node) -> bool {
            match node {
                Node::Stack { children, .. } => children.iter().all(blank),
                Node::Button { menu_only, .. } => *menu_only,
                _ => false,
            }
        }
        blank(&self.root)
    }

    /// Its texts that are drawn word for word, a whole component each. What
    /// the plugin's `i18n/` can replace is not, nor what is folded away.
    pub fn readable(&self) -> Vec<String> {
        fn collect(node: &Node, found: &mut Vec<String>) {
            match node {
                Node::Stack { children, .. } => {
                    children.iter().for_each(|child| collect(child, found));
                }
                Node::Text {
                    markup: Some(text), ..
                } => found.push(text.clone()),
                Node::Text { spans, .. } => {
                    let words = spans.iter().map(|span| match &span.text {
                        Label::Verbatim { verbatim } => Some(verbatim.as_str()),
                        _ => None,
                    });
                    found.extend(words.collect::<Option<String>>());
                }
                _ => {}
            }
        }
        let mut found = Vec::new();
        collect(&self.root, &mut found);
        found
    }

    /// Hands `visit` every component, in draw order.
    pub fn visit<'a>(&'a self, visit: &mut dyn FnMut(&'a Node)) {
        fn walk<'a>(node: &'a Node, visit: &mut dyn FnMut(&'a Node)) {
            visit(node);
            if let Node::Stack { children, .. } | Node::Collapsible { children, .. } = node {
                for child in children {
                    walk(child, visit);
                }
            }
        }
        walk(&self.root, visit);
    }
}

impl Menu {
    pub fn parse(json: &str) -> Result<Self, Error> {
        #[derive(Deserialize)]
        struct Items {
            items: Vec<Value>,
        }
        check_size(json)?;
        let Items { items } =
            serde_json::from_str(json).map_err(|error| unreadable("menu", &error))?;
        if items.len() > MAX_NODES {
            return Err(too_large(format!(
                "a menu holds at most {MAX_NODES} items, this one has {}",
                items.len()
            )));
        }
        let items = items
            .iter()
            .enumerate()
            .map(|(index, item)| menu_item(index + 1, item, 1))
            .collect::<Result<_, _>>()?;
        Ok(Self { items })
    }

    pub fn items(&self) -> &[MenuItem] {
        &self.items
    }
}

/// One item, read by itself so that the error names it: the two shapes an
/// item can have otherwise end in "did not match any variant".
/// Menus inside one another, the outermost counted.
const MENUS_DEEP: usize = 2;

fn menu_item(number: usize, value: &Value, depth: usize) -> Result<MenuItem, Error> {
    let item = MenuItem::deserialize(value).map_err(|_| {
        if let Some(when) = value.get("when")
            && let Err(error) = When::deserialize(when)
        {
            return unreadable(&format!("condition of item {number}"), &error);
        }
        invalid(format!(
            "item {number} needs a label and an action, or a setting"
        ))
    })?;
    match &item {
        MenuItem::Action { label, .. } if is_blank(label) => {
            Err(invalid(format!("item {number} has an empty label")))
        }
        MenuItem::Submenu { items, .. } => {
            if depth > MENUS_DEEP {
                return Err(invalid(format!(
                    "item {number}: menus are at most {MENUS_DEEP} deep"
                )));
            }
            if items.len() > MAX_NODES {
                return Err(too_large(format!(
                    "a menu holds at most {MAX_NODES} items, item {number} has {}",
                    items.len()
                )));
            }
            let inside = value.get("items").and_then(Value::as_array);
            for inner in inside.into_iter().flatten() {
                menu_item(number, inner, depth + 1)?;
            }
            Ok(item)
        }
        MenuItem::Input { label, .. } | MenuItem::Heading { heading: label } if is_blank(label) => {
            Err(invalid(format!("item {number} has an empty label")))
        }
        _ => Ok(item),
    }
}

fn check_size(json: &str) -> Result<(), Error> {
    if json.len() > MAX_BYTES {
        return Err(too_large(format!(
            "a tree is at most {MAX_BYTES} bytes, this one has {}",
            json.len()
        )));
    }
    Ok(())
}

fn check(node: &Node, depth: usize, count: &mut usize) -> Result<(), Error> {
    *count += 1;
    if *count > MAX_NODES {
        return Err(too_large(format!(
            "a tree holds at most {MAX_NODES} components"
        )));
    }
    if depth > MAX_DEPTH {
        return Err(too_large(format!(
            "components nest at most {MAX_DEPTH} deep"
        )));
    }
    match node {
        Node::Collapsible { label, .. } | Node::Input { label, .. } if is_blank(label) => {
            Err(invalid("an Input and a Collapsible need a label"))
        }
        Node::Input { name, .. } if name.is_empty() => Err(invalid("an Input needs a name")),
        Node::Stack { children, .. } | Node::Collapsible { children, .. } => children
            .iter()
            .try_for_each(|child| check(child, depth + 1, count)),
        Node::Text { spans, markup, .. } => match (spans.is_empty(), markup) {
            (false, Some(_)) => Err(invalid("a Text has spans or markup, not both")),
            (true, None) => Err(invalid("a Text needs spans or markup")),
            _ => Ok(()),
        },
        // Drawn as a turning icon, which says nothing by itself.
        Node::Progress { label } if is_blank(label) => Err(invalid("a Progress needs a label")),
        Node::Button { label, .. } if is_blank(label) => Err(invalid("a Button needs a label")),
        Node::Progress { .. }
        | Node::Button { .. }
        | Node::Setting { .. }
        | Node::Input { .. }
        | Node::Unsupported => Ok(()),
    }
}

fn is_blank(label: &Label) -> bool {
    match label {
        Label::Text(text) => text.trim().is_empty(),
        Label::Key { key, .. } => key.trim().is_empty(),
        Label::Verbatim { verbatim } => verbatim.trim().is_empty(),
    }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(types::code::INVALID_PARAMS, message)
}

fn too_large(message: impl Into<String>) -> Error {
    Error::new(code::TOO_LARGE, message)
}

fn unreadable(what: &str, error: &serde_json::Error) -> Error {
    invalid(format!("{what}: {}", without_values(&error.to_string())))
}

/// serde quotes the string it did not expect, and a tree's strings are
/// message text, which must not travel to a log inside an error.
fn without_values(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut characters = message.chars();
    while let Some(character) = characters.next() {
        out.push(character);
        if character != '"' {
            continue;
        }
        out.push('…');
        while let Some(quoted) = characters.next() {
            match quoted {
                '\\' => {
                    characters.next();
                }
                '"' => {
                    out.push('"');
                    break;
                }
                _ => {}
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tree(value: Value) -> Result<Tree, Error> {
        Tree::parse(&value.to_string())
    }

    fn refusal(value: Value) -> String {
        tree(value).expect_err("a refusal").code
    }

    fn nested(depth: usize) -> Value {
        (1..depth).fold(
            json!({"type": "Text", "markup": "in"}),
            |inner, _| json!({"type": "Stack", "children": [inner]}),
        )
    }

    fn wide(nodes: usize) -> Value {
        let leaf = json!({"type": "Text", "markup": "x"});
        json!({"type": "Stack", "children": vec![leaf; nodes - 1]})
    }

    #[test]
    fn a_tree_passes_up_to_each_limit_and_not_beyond() {
        assert!(tree(wide(MAX_NODES)).is_ok());
        assert_eq!(refusal(wide(MAX_NODES + 1)), code::TOO_LARGE);
        assert!(tree(nested(MAX_DEPTH)).is_ok());
        assert_eq!(refusal(nested(MAX_DEPTH + 1)), code::TOO_LARGE);

        let text = |length: usize| {
            let frame = json!({"type": "Text", "markup": ""}).to_string().len();
            json!({"type": "Text", "markup": "a".repeat(length - frame)})
        };
        assert!(tree(text(MAX_BYTES)).is_ok());
        assert_eq!(refusal(text(MAX_BYTES + 1)), code::TOO_LARGE);
    }

    #[test]
    fn a_tree_of_nothing_but_links_is_refused() {
        let text = |links: usize| json!({"type": "Text", "markup": "www.a.com ".repeat(links)});
        assert!(tree(text(MAX_LINKS)).is_ok());
        assert_eq!(refusal(text(MAX_LINKS + 1)), code::TOO_LARGE);
        let two = json!({"type": "Stack", "children": [text(MAX_LINKS), text(1)]});
        assert_eq!(refusal(two), code::TOO_LARGE);
    }

    /// Nesting far past the limit ends in an error, not in the thread's stack.
    #[test]
    fn nesting_without_end_is_refused() {
        let json = "{\"type\":\"Stack\",\"children\":[".repeat(1_000);
        assert_eq!(
            Tree::parse(&json).expect_err("a refusal").code,
            code::INVALID_PARAMS
        );
        assert!(tree(nested(60)).is_err());
    }

    #[test]
    fn a_text_is_spans_or_markup() {
        let both = json!({"type": "Text", "markup": "a", "spans": [{"text": "b"}]});
        for bad in [both, json!({"type": "Text"})] {
            assert_eq!(refusal(bad), code::INVALID_PARAMS);
        }
        assert!(tree(json!({"type": "Text", "spans": [{"text": "b"}]})).is_ok());
    }

    #[test]
    fn what_is_drawn_as_an_icon_or_a_control_has_a_name() {
        for bad in [
            json!({"type": "Progress", "label": " "}),
            json!({"type": "Progress"}),
            json!({"type": "Button", "label": "", "action": "go"}),
            json!({"type": "Button", "label": {"key": ""}, "action": "go"}),
        ] {
            assert_eq!(refusal(bad), code::INVALID_PARAMS);
        }
        for bad in [
            json!({"items": [{"icon": "captions", "action": "go"}]}),
            json!({"items": [{"icon": "captions", "label": " ", "action": "go"}]}),
        ] {
            assert!(Menu::parse(&bad.to_string()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_component_from_a_newer_parlo_stays_as_a_placeholder() {
        let tree = tree(json!({"type": "Stack", "gap": 3, "children": [
            {"type": "Hologram", "label": ""},
            {"type": "Text", "markup": "kept"}
        ]}))
        .unwrap();
        let mut seen = Vec::new();
        tree.visit(&mut |node| seen.push(node));
        assert_eq!(seen[1], &Node::Unsupported);
        assert!(matches!(seen[2], Node::Text { .. }));
    }

    #[test]
    fn what_is_not_a_tree_is_refused() {
        for bad in ["", "[]", "{", r#"{"type":"Stack"}"#, r#"{"children":[]}"#] {
            assert_eq!(
                Tree::parse(bad).expect_err("a refusal").code,
                code::INVALID_PARAMS,
                "{bad}"
            );
        }
    }

    #[test]
    fn a_menu_is_limited_and_says_which_item_is_wrong() {
        let item = json!({"label": "Transcribe", "action": "go"});
        let menu = |items: Vec<Value>| Menu::parse(&json!({"items": items}).to_string());
        assert_eq!(
            menu(vec![item.clone(); MAX_NODES]).unwrap().items().len(),
            MAX_NODES
        );
        assert_eq!(
            menu(vec![item.clone(); MAX_NODES + 1]).unwrap_err().code,
            code::TOO_LARGE
        );
        let unknown = json!({"label": "Rain", "action": "go", "when": {"weather": "rain"}});
        let error = menu(vec![item.clone(), unknown]).unwrap_err();
        assert!(
            error.message.contains("item 2") && error.message.contains("weather"),
            "{error}"
        );
        assert!(
            menu(vec![item, json!({"label": "No action"})])
                .unwrap_err()
                .message
                .contains("item 2")
        );
    }

    #[test]
    fn an_error_does_not_repeat_the_text_of_the_tree() {
        for bad in [
            json!({"type": "Stack", "children": "meet at \"nine\", Ada"}),
            json!({"type": "Text", "spans": "meet at nine, Ada"}),
        ] {
            let error = tree(bad).unwrap_err();
            assert!(!error.message.contains("nine"), "{error}");
            assert!(!error.message.contains("Ada"), "{error}");
        }
    }

    #[test]
    fn the_anchor_decides_what_is_read() {
        let band = json!({"type": "Text", "markup": "a"}).to_string();
        let menu = json!({"items": [{"setting": "auto"}]}).to_string();
        assert!(matches!(
            parse(Anchor::MessageBand, &band),
            Ok(Drawing::Band(_))
        ));
        assert!(matches!(
            parse(Anchor::ChatMenu, &menu),
            Ok(Drawing::Menu(_))
        ));
        assert!(parse(Anchor::MessageMenu, &band).is_err());
        assert!(parse(Anchor::MessageBand, &menu).is_err());
    }
}
