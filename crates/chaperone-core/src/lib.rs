//! Chaperone core: the fail-closed boundary around agent tool calls.
//!
//! Standard library only. Every error path refuses rather than allows.

pub mod json;
pub mod policy;
pub mod receipt;
pub mod scrub;
pub mod sha256;
