//! Run modes. picro implements model listing, the interactive UI, print, JSON,
//! RPC, and HTTP mode.

pub mod control;
pub mod files;
pub mod http;
pub mod interactive;
pub mod json;
pub mod list_models;
pub mod model_ops;
pub mod print;
pub mod records;
pub mod resume;
pub mod rpc;
pub mod session_ops;
pub mod setup;
