//! Shared domain types and validation rules.

pub mod model;
pub mod validate;

pub use model::{Item, ItemId};
pub use validate::{validate_name, ValidationError};
