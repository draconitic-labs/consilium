//! The one door to the app's logic: the lead's `consilium-backend` crate
//! (providers, models, sending, sessions on disk, the Agents view's
//! sessions). Its methods block, so the app calls them off the UI thread.

pub use consilium_backend::*;

/// One queue keeps the last measurements ahead of the matching terminal
/// status even on very short replies. Activity is never a model message.
#[derive(Clone, Debug)]
pub enum WindowEvent {
    Reply(RequestEvent),
    Local(String, LocalActivity),
}
