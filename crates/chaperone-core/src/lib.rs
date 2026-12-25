//! Chaperone core: the fail-closed boundary around agent tool calls.
//!
//! Standard library only. Every error path refuses rather than allows.

pub mod approval;
pub mod breaker;
pub mod card;
pub mod json;
pub mod policy;
pub mod proxy;
pub mod receipt;
pub mod scrub;
pub mod sha256;
pub mod value;
