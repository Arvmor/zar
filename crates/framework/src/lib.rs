//! Shared runtime logic for the agent-backend framework.
//!
//! One module per concern (see PLAN.md §Repository layout). The adapter binary
//! wires these modules together; nothing here knows about a specific adopter.

#![doc = include_str!("../../../docs/ARCHITECTURE.md")]

pub mod agent;
pub mod config;
pub mod envelope;
pub mod eval;
pub mod httperr;
pub mod idempotency;
pub mod ingress;
pub mod jev;
pub mod llm;
pub mod mcpmgr;
pub mod prompt;
pub mod respond;
pub mod runner;
pub mod telemetry;
