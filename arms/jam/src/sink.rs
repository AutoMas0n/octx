//! Delivery: the document, out.
//!
//! A sink receives a playlist document and does not care which source produced
//! it. The `json` sink is the no-network inspector.

use anyhow::{Context, Result};
use std::io::Write;

use crate::document::PlaylistDocument;

/// Write a playlist document to stdout.
pub fn write_playlist(document: &PlaylistDocument) -> Result<()> {
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    serde_json::to_writer_pretty(&mut out, document)
        .context("could not write the playlist document")?;
    writeln!(out).context("could not finish writing the document")?;
    out.flush().context("could not flush the document")?;
    Ok(())
}
