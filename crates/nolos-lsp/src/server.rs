//! The server loop (ADR-0055): one thread, full-text sync, a trailing debounce before each
//! check, and the whole package re-checked by the same function as `nolos check`.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use lsp_types::notification::{
    DidChangeTextDocument, DidChangeWatchedFiles, DidCloseTextDocument, DidOpenTextDocument,
    LogMessage, Notification as _, PublishDiagnostics,
};
use lsp_types::request::{GotoDefinition, HoverRequest, Request as _};
use lsp_types::{
    GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverContents, HoverParams,
    HoverProviderCapability, InitializeParams, InitializeResult, Location, LogMessageParams,
    MarkupContent, MarkupKind, MessageType, OneOf, PositionEncodingKind, PublishDiagnosticsParams,
    ServerCapabilities, ServerInfo, TextDocumentSyncCapability, TextDocumentSyncKind, Url,
};
use nolos_currency::CurrencyTable;
use nolos_driver::{check_package, discover_file, is_config, PackageCheck, PackageError};
use nolos_span::SourceMap;
use serde::Deserialize;

use crate::analysis::{self, Place};
use crate::builtin;
use crate::convert;
use crate::lines::{self, Encoding};

/// How the server behaves.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    /// How long after the last change a check starts (ADR-0055: about 150 ms).
    pub debounce: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            debounce: Duration::from_millis(150),
        }
    }
}

/// Runs the server on `connection` until the client shuts it down or hangs up.
pub fn run(connection: &Connection, options: Options) -> Result<(), String> {
    let (id, params) = connection.initialize_start().map_err(|e| e.to_string())?;
    let params: InitializeParams = serde_json::from_value(params).map_err(|e| e.to_string())?;
    let utf8 = params
        .capabilities
        .general
        .as_ref()
        .and_then(|g| g.position_encodings.as_ref())
        .is_some_and(|e| e.contains(&PositionEncodingKind::UTF8));
    let enc = if utf8 {
        Encoding::Utf8
    } else {
        Encoding::Utf16
    };
    #[allow(deprecated)]
    let roots: Vec<PathBuf> = match &params.workspace_folders {
        Some(folders) => folders
            .iter()
            .filter_map(|f| f.uri.to_file_path().ok())
            .collect(),
        None => params
            .root_uri
            .iter()
            .filter_map(|u| u.to_file_path().ok())
            .collect(),
    };
    let result = InitializeResult {
        capabilities: ServerCapabilities {
            position_encoding: Some(if utf8 {
                PositionEncodingKind::UTF8
            } else {
                PositionEncodingKind::UTF16
            }),
            text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
            hover_provider: Some(HoverProviderCapability::Simple(true)),
            definition_provider: Some(OneOf::Left(true)),
            ..ServerCapabilities::default()
        },
        server_info: Some(ServerInfo {
            name: "nolos".to_owned(),
            version: Some(env!("CARGO_PKG_VERSION").to_owned()),
        }),
    };
    let result = serde_json::to_value(result).map_err(|e| e.to_string())?;
    connection
        .initialize_finish(id, result)
        .map_err(|e| e.to_string())?;
    let mut server = Server {
        conn: connection,
        enc,
        roots,
        debounce: options.debounce,
        open: HashMap::new(),
        due: None,
        dirty: Vec::new(),
        dirty_rails: Vec::new(),
        packages: Vec::new(),
        currencies: CurrencyTable::iso(),
    };
    server.main_loop()
}

struct Server<'c> {
    conn: &'c Connection,
    enc: Encoding,
    /// The workspace folders, where `rails/<file>` is looked for (L3).
    roots: Vec<PathBuf>,
    debounce: Duration,
    /// The text of each open document, by path.
    open: HashMap<PathBuf, String>,
    /// When the pending check starts, if one is pending.
    due: Option<Instant>,
    /// Changed `.nolos` files and `nolos.toml`s: their packages are checked when due.
    dirty: Vec<PathBuf>,
    /// Changed `.rail.nolos` files: loaded on their own when due (L4).
    dirty_rails: Vec<PathBuf>,
    /// The last check of each package.
    packages: Vec<Checked>,
    currencies: CurrencyTable,
}

/// A package's last check, and the documents it published diagnostics for.
struct Checked {
    /// Which package: see [`key`].
    key: PathBuf,
    check: PackageCheck,
    published: Vec<Url>,
}

#[derive(Deserialize)]
struct SourceParams {
    uri: Url,
}

impl Server<'_> {
    fn main_loop(&mut self) -> Result<(), String> {
        loop {
            let msg = match self.due {
                Some(due) => {
                    let wait = due.saturating_duration_since(Instant::now());
                    match self.conn.receiver.recv_timeout(wait) {
                        Ok(m) => Some(m),
                        Err(e) if e.is_timeout() => None,
                        Err(_) => return Ok(()),
                    }
                }
                None => match self.conn.receiver.recv() {
                    Ok(m) => Some(m),
                    Err(_) => return Ok(()),
                },
            };
            match msg {
                None => {}
                Some(Message::Request(req)) => {
                    if self.conn.handle_shutdown(&req).map_err(|e| e.to_string())? {
                        return Ok(());
                    }
                    let response = self.request(req);
                    self.send(Message::Response(response))?;
                }
                Some(Message::Notification(n)) => {
                    if n.method == "exit" {
                        return Ok(());
                    }
                    self.notification(n);
                }
                Some(Message::Response(_)) => {}
            }
            if self.due.is_some_and(|d| Instant::now() >= d) {
                self.flush()?;
            }
        }
    }

    fn send(&self, msg: Message) -> Result<(), String> {
        self.conn.sender.send(msg).map_err(|e| e.to_string())
    }

    fn notify<N: lsp_types::notification::Notification>(&self, params: N::Params) {
        let _ = self.send(Message::Notification(Notification::new(
            N::METHOD.to_owned(),
            params,
        )));
    }

    fn log(&self, typ: MessageType, message: String) {
        self.notify::<LogMessage>(LogMessageParams { typ, message });
    }

    fn schedule(&mut self) {
        self.due = Some(Instant::now() + self.debounce);
    }

    /// Records a change to `path`.
    fn touched(&mut self, path: PathBuf) {
        if is_embedded_prelude(&path) {
            return;
        }
        if is_rail(&path) {
            if !self.dirty_rails.contains(&path) {
                self.dirty_rails.push(path);
            }
        } else if is_source(&path) && !self.dirty.contains(&path) {
            self.dirty.push(path);
        }
        self.schedule();
    }

    fn notification(&mut self, n: Notification) {
        match n.method.as_str() {
            DidOpenTextDocument::METHOD => {
                if let Ok(p) = serde_json::from_value::<
                    <DidOpenTextDocument as lsp_types::notification::Notification>::Params,
                >(n.params)
                {
                    if let Ok(path) = p.text_document.uri.to_file_path() {
                        self.open.insert(path.clone(), p.text_document.text);
                        self.touched(path);
                    }
                }
            }
            DidChangeTextDocument::METHOD => {
                if let Ok(p) = serde_json::from_value::<
                    <DidChangeTextDocument as lsp_types::notification::Notification>::Params,
                >(n.params)
                {
                    let Ok(path) = p.text_document.uri.to_file_path() else {
                        return;
                    };
                    // Full sync: the last change is the whole text.
                    if let Some(change) = p.content_changes.into_iter().last() {
                        self.open.insert(path.clone(), change.text);
                        self.touched(path);
                    }
                }
            }
            DidCloseTextDocument::METHOD => {
                if let Ok(p) = serde_json::from_value::<
                    <DidCloseTextDocument as lsp_types::notification::Notification>::Params,
                >(n.params)
                {
                    if let Ok(path) = p.text_document.uri.to_file_path() {
                        self.open.remove(&path);
                        self.touched(path);
                    }
                }
            }
            DidChangeWatchedFiles::METHOD => {
                if let Ok(p) = serde_json::from_value::<
                    <DidChangeWatchedFiles as lsp_types::notification::Notification>::Params,
                >(n.params)
                {
                    for change in p.changes {
                        if let Ok(path) = change.uri.to_file_path() {
                            if !self.open.contains_key(&path) {
                                self.touched(path);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Runs the pending checks now.
    fn flush(&mut self) -> Result<(), String> {
        self.due = None;
        let mut roots: Vec<PathBuf> = Vec::new();
        for path in std::mem::take(&mut self.dirty_rails) {
            // A package's own adapter file (`nolos.toml` `[rails] adapters`, ADR-0062) is part
            // of its package: checking the package publishes its diagnostics. Any other adapter
            // file is loaded on its own (ADR-0055 L4).
            if let Ok(package) = discover_file(&path) {
                if package.config.is_some() {
                    if !roots.contains(&key(&package)) {
                        roots.push(key(&package));
                        self.check(&package)?;
                    }
                    if self
                        .packages
                        .iter()
                        .any(|c| c.key == key(&package) && c.check.file_id(&path).is_some())
                    {
                        continue;
                    }
                }
            }
            self.publish_rail(&path)?;
        }
        for path in std::mem::take(&mut self.dirty) {
            let Ok(package) = discover_file(&path) else {
                continue;
            };
            if !roots.contains(&key(&package)) {
                roots.push(key(&package));
                self.check(&package)?;
            }
        }
        Ok(())
    }

    /// Checks `package` with the open documents' text, and publishes every file's diagnostics.
    fn check(&mut self, package: &nolos_driver::PackageFiles) -> Result<(), String> {
        let open = &self.open;
        let read = |p: &Path| -> io::Result<String> {
            match overlay(open, p) {
                Some(text) => Ok(text.clone()),
                None => fs::read_to_string(p),
            }
        };
        let check = match check_package(package, &read, &self.currencies) {
            Ok(check) => check,
            Err(PackageError::Read(message)) => {
                self.log(MessageType::ERROR, message);
                return Ok(());
            }
            Err(PackageError::Ice(ice)) => {
                self.log(MessageType::ERROR, ice.to_string());
                return Ok(());
            }
        };
        let uri_of = |id| check.path(id).and_then(|p| Url::from_file_path(p).ok());
        let mut by_file: BTreeMap<String, (Url, Vec<lsp_types::Diagnostic>)> = BTreeMap::new();
        for (path, _) in &check.files {
            if let Ok(uri) = Url::from_file_path(path) {
                by_file.insert(uri.to_string(), (uri, Vec::new()));
            }
        }
        for d in check.all() {
            if let Some(uri) = uri_of(d.primary.span.file) {
                let entry = by_file
                    .entry(uri.to_string())
                    .or_insert_with(|| (uri, Vec::new()));
                entry
                    .1
                    .push(convert::diagnostic(d, &check.sources, self.enc, &uri_of));
            }
        }
        let index = self.packages.iter().position(|c| c.key == key(package));
        let stale: Vec<Url> = index
            .map(|i| self.packages[i].published.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|u| !by_file.contains_key(u.as_str()))
            .collect();
        for uri in stale {
            self.publish(uri, Vec::new());
        }
        let published: Vec<Url> = by_file.values().map(|(u, _)| u.clone()).collect();
        for (_, (uri, diagnostics)) in by_file {
            self.publish(uri, diagnostics);
        }
        let entry = Checked {
            key: key(package),
            check,
            published,
        };
        match index {
            Some(i) => self.packages[i] = entry,
            None => self.packages.push(entry),
        }
        Ok(())
    }

    fn publish(&self, uri: Url, diagnostics: Vec<lsp_types::Diagnostic>) {
        self.notify::<PublishDiagnostics>(PublishDiagnosticsParams {
            uri,
            diagnostics,
            version: None,
        });
    }

    /// Loads an open adapter file on its own and publishes the loader's diagnostics; they are
    /// never part of a package check (ADR-0055 L4).
    fn publish_rail(&self, path: &Path) -> Result<(), String> {
        let Ok(uri) = Url::from_file_path(path) else {
            return Ok(());
        };
        let Some(text) = self.open.get(path) else {
            self.publish(uri, Vec::new());
            return Ok(());
        };
        let mut sources = SourceMap::new();
        let id = sources
            .add(path.display().to_string(), text.clone())
            .map_err(|e| e.to_string())?;
        let diagnostics = match nolos_rails::load(id, text) {
            Ok(_) => Vec::new(),
            Err(ds) => {
                let same = |f| (f == id).then(|| uri.clone());
                ds.iter()
                    .map(|d| convert::diagnostic(d, &sources, self.enc, &same))
                    .collect()
            }
        };
        self.publish(uri, diagnostics);
        Ok(())
    }

    fn request(&mut self, req: Request) -> Response {
        let id = req.id.clone();
        let result = match req.method.as_str() {
            HoverRequest::METHOD => serde_json::from_value::<HoverParams>(req.params)
                .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                .and_then(|p| self.hover(&p))
                .and_then(|h| to_json(&h)),
            GotoDefinition::METHOD => serde_json::from_value::<GotoDefinitionParams>(req.params)
                .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                .and_then(|p| self.definition(&p))
                .and_then(|d| to_json(&d)),
            m @ (builtin::RAIL_SOURCE | builtin::PRELUDE_SOURCE) => {
                serde_json::from_value::<SourceParams>(req.params)
                    .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                    .and_then(|p| {
                        builtin::virtual_text(m, &p.uri).ok_or((
                            ErrorCode::InvalidParams,
                            format!("`{}` is not a built-in document", p.uri),
                        ))
                    })
                    .and_then(|t| to_json(&t))
            }
            other => Err((
                ErrorCode::MethodNotFound,
                format!("`{other}` is not supported"),
            )),
        };
        match result {
            Ok(value) => Response::new_ok(id, value),
            Err((code, message)) => Response::new_err(id, code as i32, message),
        }
    }

    /// The check that covers `path`, checking its package now if pending changes or no check
    /// cover it yet.
    fn checked_for(&mut self, path: &Path) -> Result<Option<&Checked>, (ErrorCode, String)> {
        if is_embedded_prelude(path) {
            return Ok(None);
        }
        if self.due.is_some() {
            self.flush().map_err(|e| (ErrorCode::InternalError, e))?;
        }
        if !self
            .packages
            .iter()
            .any(|c| c.check.file_id(path).is_some())
        {
            if let Ok(package) = discover_file(path) {
                self.check(&package)
                    .map_err(|e| (ErrorCode::InternalError, e))?;
            }
        }
        Ok(self
            .packages
            .iter()
            .find(|c| c.check.file_id(path).is_some()))
    }

    fn hover(&mut self, p: &HoverParams) -> Result<Option<Hover>, (ErrorCode, String)> {
        let pos = &p.text_document_position_params;
        let Ok(path) = pos.text_document.uri.to_file_path() else {
            return Ok(None);
        };
        let enc = self.enc;
        let Some(c) = self.checked_for(&path)? else {
            return Ok(None);
        };
        let Some(file) = c.check.file_id(&path) else {
            return Ok(None);
        };
        let text = c.check.sources.get(file).map_or("", |f| f.text());
        let offset = lines::offset(text, pos.position, enc);
        let Some((target, span)) = analysis::target_at(&c.check, file, offset) else {
            return Ok(None);
        };
        Ok(
            analysis::hover(&c.check, &target, offset).map(|value| Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value,
                }),
                range: Some(lines::range(text, span.start, span.end, enc)),
            }),
        )
    }

    fn definition(
        &mut self,
        p: &GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>, (ErrorCode, String)> {
        let pos = &p.text_document_position_params;
        let Ok(path) = pos.text_document.uri.to_file_path() else {
            return Ok(None);
        };
        let enc = self.enc;
        let roots = self.roots.clone();
        let open = self.open.clone();
        let Some(c) = self.checked_for(&path)? else {
            return Ok(None);
        };
        let Some(file) = c.check.file_id(&path) else {
            return Ok(None);
        };
        let text = c.check.sources.get(file).map_or("", |f| f.text());
        let offset = lines::offset(text, pos.position, enc);
        let Some((target, _)) = analysis::target_at(&c.check, file, offset) else {
            return Ok(None);
        };
        let location = match analysis::definition(&c.check, &target) {
            Some(Place::Span(span)) => c.check.path(span.file).and_then(|path| {
                let uri = Url::from_file_path(path).ok()?;
                Some(Location::new(
                    uri,
                    convert::range(&c.check.sources, span, enc),
                ))
            }),
            Some(Place::Rail {
                file,
                keyword,
                name,
            }) => {
                let read = |p: &Path| {
                    overlay(&open, p)
                        .cloned()
                        .or_else(|| fs::read_to_string(p).ok())
                };
                builtin::rail_document(&roots, file, &read).and_then(|(uri, text)| {
                    let (s, e) = builtin::declaration(&text, keyword, &name)?;
                    Some(Location::new(uri, lines::range(&text, s, e, enc)))
                })
            }
            Some(Place::Prelude(name)) => builtin::prelude_document().and_then(|(uri, text)| {
                let (s, e) = builtin::declaration(&text, "sig", name)?;
                Some(Location::new(uri, lines::range(&text, s, e, enc)))
            }),
            None => None,
        };
        Ok(location.map(GotoDefinitionResponse::Scalar))
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<serde_json::Value, (ErrorCode, String)> {
    serde_json::to_value(value).map_err(|e| (ErrorCode::InternalError, e.to_string()))
}

/// The open document at `path`, also when the client named it by another spelling of the path.
fn overlay<'a>(open: &'a HashMap<PathBuf, String>, path: &Path) -> Option<&'a String> {
    if let Some(text) = open.get(path) {
        return Some(text);
    }
    let canonical = path.canonicalize().ok()?;
    open.iter()
        .find(|(k, _)| k.canonicalize().ok().as_ref() == Some(&canonical))
        .map(|(_, v)| v)
}

/// What identifies a package among the server's checks (ADR-0063): the directory of its
/// `nolos.toml`, or, for a file with none above it, the file itself.
fn key(package: &nolos_driver::PackageFiles) -> PathBuf {
    if package.config.is_some() {
        return package.root.clone();
    }
    package
        .modules
        .first()
        .map(|(_, f)| f)
        .or(package.signature_files.first())
        .cloned()
        .unwrap_or_else(|| package.root.clone())
}

/// The compiler's embedded prelude under `crates/` (`crates/**/prelude/`): not a user package,
/// so the editor never checks it (ADR-0063). Go-to-definition shows it as `nolos-prelude:`.
fn is_embedded_prelude(path: &Path) -> bool {
    let parts: Vec<_> = path.components().map(|c| c.as_os_str()).collect();
    parts
        .iter()
        .position(|c| *c == "crates")
        .is_some_and(|i| parts[i + 1..].iter().rev().skip(1).any(|c| *c == "prelude"))
}

/// A `.rail.nolos` adapter file.
fn is_rail(path: &Path) -> bool {
    path.to_string_lossy().ends_with(".rail.nolos")
}

/// A file whose change needs its package re-checked: a module or `nolos.toml`.
fn is_source(path: &Path) -> bool {
    is_config(path) || path.extension().is_some_and(|e| e == "nolos")
}
