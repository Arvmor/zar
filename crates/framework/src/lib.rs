//! Shared runtime logic for the agent-backend framework.
//!
//! One module per concern (see PLAN.md §Repository layout). The adapter binary
//! wires these modules together; nothing here knows about a specific adopter.

#![doc = include_str!("../../../docs/ARCHITECTURE.md")]
