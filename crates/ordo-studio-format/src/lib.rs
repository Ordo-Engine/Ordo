//! ordo-studio-format — Studio ↔ engine format conversion layer.
//!
//! The frontend (Studio) speaks a camelCase JSON format with steps as arrays,
//! structured Condition/Expr objects, and editor metadata like positions and groups.
//! The engine (ordo-core) speaks a snake_case format with steps as a HashMap,
//! and conditions as expression strings or pre-compiled `Expr` ASTs.
//!
//! This crate owns all conversion between the two formats so the frontend can
//! send its natural format and the backend handles the rest. It also reads and
//! writes the Ordo rule language ([`text`]), the form people write by hand.

pub mod concepts;
pub mod convert;
pub mod convert_reverse;
pub mod text;
pub mod types;

pub use concepts::{
    materialize_concepts, studio_draft_to_engine_with_concepts, used_concepts, ConceptDataType,
    ConceptDefinition, ConceptError, CONCEPT_PRELUDE_STEP_ID,
};
pub use convert::ConvertError;
pub use convert_reverse::engine_to_studio;
pub use types::*;
