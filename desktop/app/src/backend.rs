//! The one door to the app's logic: the lead's `consilium-backend` crate
//! (providers, models, sending, sessions on disk, the Agents view's
//! sessions). Its methods block, so the app calls them off the UI thread.

pub use consilium_backend::*;
