//! `jam`: ListenBrainz and Chosic recommendations into a playlist document.
//!
//! Library code lives here so the binary stays thin and every rule below is
//! testable without a network: the credential document and its account
//! selection, the normalized playlist document, the ListenBrainz and Chosic
//! clients, and the sinks.

pub mod chosic;
pub mod cli;
pub mod config;
pub mod credentials;
pub mod discover;
pub mod document;
pub mod http;
pub mod lb;
pub mod qobuz;
pub mod run;
pub mod sink;
pub mod state;
pub mod sync;
