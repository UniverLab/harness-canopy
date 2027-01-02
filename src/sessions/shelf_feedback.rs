//! Backward-compatible re-export of the batched owner-review message.
//!
//! The implementation lives in
//! [`crate::sessions::shelf::review::feedback`] per the design plan; this
//! module re-exports it so existing `crate::sessions::shelf_feedback::…`
//! imports keep working.

pub use super::shelf::review::feedback::*;
