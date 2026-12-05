//! LCC call numbers and the compiled unified-taxonomy matcher. Shared by
//! `subject-projection` and the build script that bundles its taxonomy.

#[cfg(feature = "matcher")]
pub mod bisac_reference;
#[cfg(feature = "matcher")]
pub mod lcc;
#[cfg(feature = "matcher")]
pub mod range_storage;
#[cfg(feature = "matcher")]
pub mod runtime_index;
#[cfg(feature = "matcher")]
pub mod selector_format;
#[cfg(feature = "matcher")]
pub mod taxonomy_reader;

mod lcc_prefix;
pub use lcc_prefix::{LccPrefix, parse_lcc_prefix};

#[cfg(feature = "matcher")]
pub fn compact_whitespace(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}
