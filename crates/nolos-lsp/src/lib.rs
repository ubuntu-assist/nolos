//! Language server for Nolos (`nolos lsp`, ADR-0055).
//!
//! Built on `lsp-server` and `lsp-types`: one thread, no async runtime. It offers:
//!
//! - **Diagnostics**, identical to `nolos check`: each change to a `.nolos` file or
//!   `nolos.toml` re-checks its whole package with [`nolos_driver::check_package`] (the open
//!   documents' unsaved text, the disk for the rest) after a trailing debounce of about 150 ms,
//!   and publishes every file's diagnostics. An open `.rail.nolos` file gets the adapter
//!   loader's diagnostics, on its own: adapters are built in, so an edited one never changes a
//!   package check (L4).
//! - **Hover**: the type of the expression, local or item under the cursor, and for a hold or
//!   collection its typestate there (`Reserved`, `Pending`, … or e.g. `Reserved or Pending`).
//! - **Go-to-definition** for locals, items, prelude types, adapters and rail operations. A
//!   built-in adapter opens from the workspace's `rails/<file>` when there is one, else as the
//!   read-only `nolos-rail:/<file>` served by the `nolos/railSource` request (L3); the prelude
//!   is `nolos-prelude:/prelude.sig.nolos`, served by `nolos/preludeSource`.
//!
//! See `docs/04-compiler-architecture.md` §2.

#![deny(unsafe_code)]

mod analysis;
mod builtin;
mod convert;
mod lines;
mod server;

pub use builtin::{PRELUDE_SCHEME, PRELUDE_SOURCE, RAIL_SCHEME, RAIL_SOURCE};
pub use server::{run, Options};

/// Runs the server on stdin and stdout until the client shuts it down.
pub fn stdio() -> Result<(), String> {
    let (connection, threads) = lsp_server::Connection::stdio();
    run(&connection, Options::default())?;
    drop(connection);
    threads.join().map_err(|e| e.to_string())
}
