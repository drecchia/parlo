//! What an instance costs beside its memories and tables, read from the file
//! before it is compiled.
//!
//! Wasmtime keeps an entry per global and per function in every core instance
//! and reports none of it to the limiter, while a file of a few megabytes can
//! hold a million. And it writes out what nested components instantiate, so
//! that a file of 1 KB, in which each of ten levels makes ten of the one
//! below, would be compiled for hours.

use wasmparser::{ComponentInstance, Instance, Parser, Payload};
use wasmtime::{Result, ensure};

/// Core instances, memories and tables one plugin instance may have, each.
pub(super) const INSTANCES: usize = 64;
/// Instances of nested components it may make. Compilers make a handful.
const NESTED: usize = 1000;
/// At least what one entry takes: a global has 16 bytes, a function 32.
const ENTRY: usize = 32;

/// What the parser is inside of.
enum Inside {
    /// With what one instance of it makes, down to the last level.
    Component(Makes),
    /// With its entries.
    Module(usize),
}

#[derive(Clone, Copy, Default)]
struct Makes {
    core: usize,
    nested: usize,
}

/// Bytes one instance of the component `wasm` takes at most.
pub(super) fn weigh(wasm: &[u8]) -> Result<usize> {
    let mut inside = vec![Inside::Component(Makes::default())];
    // Of any component so far. Which one an index means is not worth finding
    // out, and it can only be one of these.
    let mut most = Makes::default();
    let (mut largest_module, mut functions, mut whole) = (0usize, 0usize, Makes::default());
    for payload in Parser::new(0).parse_all(wasm) {
        match (payload?, inside.last_mut()) {
            (Payload::ModuleSection { .. }, _) => inside.push(Inside::Module(0)),
            (Payload::ComponentSection { .. }, _) => {
                inside.push(Inside::Component(Makes::default()));
            }
            (Payload::End(_), _) => match inside.pop() {
                Some(Inside::Module(entries)) => largest_module = largest_module.max(entries),
                Some(Inside::Component(makes)) => {
                    most.core = most.core.max(makes.core);
                    most.nested = most.nested.max(makes.nested);
                    // The last one is the plugin itself.
                    whole = makes;
                }
                None => {}
            },
            (Payload::InstanceSection(section), Some(Inside::Component(makes))) => {
                for instance in section {
                    if matches!(instance?, Instance::Instantiate { .. }) {
                        makes.core = makes.core.saturating_add(1);
                    }
                }
            }
            (Payload::ComponentInstanceSection(section), Some(Inside::Component(makes))) => {
                for instance in section {
                    if matches!(instance?, ComponentInstance::Instantiate { .. }) {
                        makes.core = makes.core.saturating_add(most.core);
                        makes.nested = makes.nested.saturating_add(most.nested).saturating_add(1);
                    }
                }
            }
            (Payload::ComponentCanonicalSection(section), _) => {
                functions += section.count() as usize;
            }
            (Payload::ImportSection(section), Some(Inside::Module(entries))) => {
                *entries += section.into_imports().count();
            }
            (Payload::FunctionSection(section), Some(Inside::Module(entries))) => {
                *entries += section.count() as usize;
            }
            (Payload::GlobalSection(section), Some(Inside::Module(entries))) => {
                *entries += section.count() as usize;
            }
            _ => {}
        }
    }
    ensure!(whole.nested <= NESTED, "it nests too many components");
    let entries = largest_module
        .saturating_mul(whole.core.min(INSTANCES))
        .saturating_add(functions);
    Ok(entries.saturating_mul(ENTRY))
}
