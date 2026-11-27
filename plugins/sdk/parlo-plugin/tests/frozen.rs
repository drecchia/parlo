//! What `parlo:plugin` published stays as it was: plugins that nobody builds
//! again import it. A later patch may add functions.

use std::collections::BTreeMap;

use wit_parser::{Function, Resolve, Type, TypeDefKind, WorldItem};

const NOW: &str = include_str!("../../wit/plugin.wit");
/// Each version as it was published. A patch that adds something joins them.
const PUBLISHED: &[&str] = &[include_str!("frozen/plugin-0.1.0.wit")];

/// `major.minor` of the package, and its functions by name, each with its
/// signature: those a plugin imports, and those it exports.
fn read(wit: &str) -> (String, BTreeMap<String, String>) {
    let mut resolve = Resolve::default();
    let package = resolve.push_str("plugin.wit", wit).unwrap();
    let version = resolve.packages[package].name.version.as_ref().unwrap();
    let track = format!("{}.{}", version.major, version.minor);
    let world = &resolve.worlds[resolve.packages[package].worlds["plugin"]];
    let mut functions = BTreeMap::new();
    for item in world.imports.values() {
        // The drafts are packages of their own.
        if let WorldItem::Interface { id, .. } = item
            && let interface = &resolve.interfaces[*id]
            && interface.package == Some(package)
        {
            let of = interface.name.as_deref().unwrap();
            for function in interface.functions.values() {
                let name = format!("{of}.{}", function.name);
                functions.insert(name, signature(&resolve, function));
            }
        }
    }
    for item in world.exports.values() {
        let WorldItem::Function(function) = item else {
            panic!("the world exports functions alone");
        };
        functions.insert(function.name.clone(), signature(&resolve, function));
    }
    (track, functions)
}

fn signature(resolve: &Resolve, function: &Function) -> String {
    let params = function.params.iter();
    let params: Vec<_> = params
        .map(|param| format!("{}: {}", param.name, written(resolve, Some(&param.ty))))
        .collect();
    let result = written(resolve, function.result.as_ref());
    format!("{:?} ({}) -> {result}", function.kind, params.join(", "))
}

fn written(resolve: &Resolve, ty: Option<&Type>) -> String {
    let id = match ty {
        None => return "_".to_owned(),
        Some(Type::Id(id)) => *id,
        Some(simple) => return format!("{simple:?}"),
    };
    match &resolve.types[id].kind {
        TypeDefKind::Type(of) => written(resolve, Some(of)),
        TypeDefKind::Result(result) => format!(
            "result<{}, {}>",
            written(resolve, result.ok.as_ref()),
            written(resolve, result.err.as_ref())
        ),
        other => format!("{UNREAD}{}", other.as_str()),
    }
}

/// Marks a type that [`written`] does not tell from others of its kind.
const UNREAD: &str = "some ";

/// What a plugin built for `published` does not find in `now`.
fn missing(published: &str, now: &str) -> Vec<String> {
    let (track, published) = read(published);
    let (track_now, now) = read(now);
    let mut missing = Vec::new();
    if track != track_now {
        missing.push(format!("{track} became {track_now}"));
    }
    for (name, was) in published {
        assert!(
            !was.contains(UNREAD),
            "`written` has to tell {name} in full"
        );
        match now.get(&name) {
            Some(is) if *is == was => {}
            Some(is) => missing.push(format!("{name}: {was} became {is}")),
            None => missing.push(format!("{name} is gone")),
        }
    }
    missing
}

#[test]
fn what_was_published_is_there_unchanged() {
    for published in PUBLISHED {
        assert_eq!(missing(published, NOW), [""; 0]);
    }
}

#[test]
fn a_change_or_a_loss_is_found_and_an_addition_is_not() {
    let [published, ..] = PUBLISHED else {
        panic!("nothing was published");
    };
    let with = |old: &str, new: &str| {
        let now = published.replacen(old, new, 1);
        assert_ne!(now, *published, "{old}");
        missing(published, &now)
    };
    let set = "set: async func(request: string) -> result<string, string>;";
    for (name, new) in [
        ("ui.set", ""),
        ("ui.set", &set.replace("async ", "") as &str),
        ("ui.set", &set.replace("(request", "(tree")),
        (
            "ui.set",
            &set.replace("(request: string", "(request: list<u8>"),
        ),
        ("ui.set", &set.replace("(", "(anchor: string, ")),
        ("ui.set", &set.replace("<string, string>", "<string>")),
    ] {
        let missing = with(set, new);
        assert!(
            missing.len() == 1 && missing[0].starts_with(name),
            "{missing:?}"
        );
    }
    assert_eq!(with("    import ui;\n", ""), ["ui.set is gone"]);
    assert_eq!(with("dispatch: async", "dispatch: ").len(), 1);
    assert_eq!(with("@0.1.0", "@0.2.0"), ["0.1 became 0.2"]);

    let more = format!("{set}\n    fresh: func(of: stream<u8>);");
    assert_eq!(with(set, &more), [""; 0]);
    let interface = "interface fresh { more: func(); }\n\nworld plugin {\n    import fresh;";
    assert_eq!(with("world plugin {", interface), [""; 0]);
    assert_eq!(with("@0.1.0", "@0.1.1"), [""; 0]);
}
