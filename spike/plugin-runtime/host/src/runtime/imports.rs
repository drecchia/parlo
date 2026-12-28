//! Lets a plugin start on a host older or newer than the one it was built
//! for.
//!
//! `Linker::define_unknown_imports_as_traps` alone is not enough. It takes
//! interface names whole, version included, so on a 0.1.0 host it would stub
//! all of a plugin's `host@0.1.1`, functions the host has included. So first
//! define what the host has under each name [`wanted`] returns, then call
//! [`trap_the_rest`].

use wasmtime::component::types::ComponentItem;
use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Result};

/// The names under which `component` imports `interface` (`"pkg:name/iface"`)
/// in the version line `major.minor`.
pub fn wanted(
    engine: &Engine,
    component: &Component,
    interface: &str,
    line: (u64, u64),
) -> Vec<String> {
    component
        .component_type()
        .imports(engine)
        .filter(|(_, import)| matches!(import.ty, ComponentItem::ComponentInstance(_)))
        .filter_map(|(name, _)| {
            let version = name.strip_prefix(interface)?.strip_prefix('@')?;
            in_line(version, line).then(|| name.to_owned())
        })
        .collect()
}

fn in_line(version: &str, (major, minor): (u64, u64)) -> bool {
    // A pre-release promises nothing about the versions after it.
    if version.contains(['-', '+']) {
        return false;
    }
    let mut parts = version.split('.').map(str::parse::<u64>);
    parts.next() == Some(Ok(major))
        && parts.next() == Some(Ok(minor))
        && matches!(parts.next(), Some(Ok(_)))
        && parts.next().is_none()
}

/// Every import nobody defined traps when called. The plugin asks
/// `host.has(name)` first.
pub fn trap_the_rest<T: 'static>(linker: &mut Linker<T>, component: &Component) -> Result<()> {
    linker.define_unknown_imports_as_traps(component)
}

#[cfg(test)]
mod tests {
    use super::in_line;

    #[test]
    fn only_versions_that_keep_the_contract_match() {
        assert!(in_line("0.1.0", (0, 1)));
        assert!(in_line("0.1.17", (0, 1)));
        for other in [
            "0.2.0",
            "1.1.0",
            "0.1",
            "0.1.0-rc.1",
            "0.1.0.0",
            "0.1.x",
            "",
        ] {
            assert!(!in_line(other, (0, 1)), "{other}");
        }
    }
}
