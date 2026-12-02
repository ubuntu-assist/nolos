//! Uses what `nolos-lsp` uses of the protocol libraries, so the probe compiles their code paths.

fn main() {
    let (server, _client) = lsp_server::Connection::memory();
    let caps = lsp_types::ServerCapabilities {
        position_encoding: Some(lsp_types::PositionEncodingKind::UTF8),
        ..lsp_types::ServerCapabilities::default()
    };
    let _ = serde_json::to_value(caps);
    let _ = lsp_types::Url::parse("nolos-rail:/gsma_mm_v1_2.rail.nolos");
    drop(server);
}
