#![allow(clippy::bool_assert_comparison)]
#![allow(clippy::bool_to_int_with_if)]
#![allow(clippy::comparison_chain)]
#![allow(clippy::if_same_then_else)]
#![allow(clippy::vec_init_then_push)]
#![allow(clippy::type_complexity)]
#![allow(clippy::needless_lifetimes)]
#![deny(clippy::disallowed_methods)]
#![deny(clippy::disallowed_types)]
#![deny(clippy::print_stderr)]
#![deny(clippy::print_stdout)]

mod code_block_tags;
pub mod configuration;
mod format_range;
mod format_text;
mod generation;
mod html;
mod parser;

#[cfg(test)]
mod bench;

pub use format_range::format_text_range;
pub use format_text::format_text;
pub use format_text::FormatError;

/// Re-exported so that the pool [`format_text`] and [`format_text_range`] take
/// can be made without depending on dprint-core.
pub use dprint_core::formatting::ArenaPool;

#[cfg(feature = "tracing")]
pub use format_text::trace_file;

#[cfg(feature = "wasm")]
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod wasm_plugin;
