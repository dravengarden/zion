//! Bounded JSON API; clients authenticate independently of agent credentials.

mod dispatch;
mod transport;

pub use dispatch::Application;
pub use transport::{Client, HeaderMap, serve};
