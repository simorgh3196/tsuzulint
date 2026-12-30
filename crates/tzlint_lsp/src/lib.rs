//! `tzlint_lsp` — the synchronous JSON-RPC 2.0 Language Server Protocol server for TsuzuLint.
//!
//! The server is intentionally lean (no async runtime): a `Content-Length` framing module, a
//! position/severity mapper, and a pure [`LspServer::handle_message`] dispatcher driven by a
//! buffered stdio loop ([`run_stdio`]). Every document is linted through
//! [`tzlint_core::lint_document`] — the same single dispatch entry used by the CLI — and
//! autofixes use [`tzlint_core::fix`], so CLI and editor diagnostics stay in parity.

pub mod framing;
pub mod position;
pub mod server;

pub use framing::{FrameError, MAX_FRAME_SIZE, encode_frame, parse_next_frame};
pub use position::{Position, PositionEncoding, lsp_position, lsp_range, severity_to_lsp};
pub use server::{LspServer, document_extension_for_uri, run_stdio, run_streams};
