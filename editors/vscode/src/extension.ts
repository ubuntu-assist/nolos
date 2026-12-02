// The Nolos extension (ADR-0055): the grammars do the highlighting; everything else comes from
// `nolos lsp` — live diagnostics for `.nolos`, `.rail.nolos` and `nolos.toml`, hover and
// go-to-definition. A built-in adapter or the prelude opens as a read-only virtual document
// (`nolos-rail:/<file>`, `nolos-prelude:/prelude.sig.nolos`) whose text the server sends on
// `nolos/railSource` and `nolos/preludeSource`.

import * as vscode from "vscode";
import {
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
} from "vscode-languageclient/node";

let client: LanguageClient | undefined;

/** The server's request for each read-only scheme. */
export const SOURCES: Record<string, string> = {
  "nolos-rail": "nolos/railSource",
  "nolos-prelude": "nolos/preludeSource",
};

export async function activate(context: vscode.ExtensionContext): Promise<void> {
  const command = vscode.workspace
    .getConfiguration("nolos")
    .get<string>("server.path", "nolos");
  const serverOptions: ServerOptions = { command, args: ["lsp"] };
  const clientOptions: LanguageClientOptions = {
    documentSelector: [
      { scheme: "file", language: "nolos" },
      { scheme: "file", language: "nolos-rail" },
      { scheme: "file", pattern: "**/nolos.toml" },
    ],
    synchronize: {
      fileEvents: vscode.workspace.createFileSystemWatcher("**/{*.nolos,nolos.toml}"),
    },
  };
  const lc = new LanguageClient("nolos", "Nolos", serverOptions, clientOptions);
  client = lc;
  for (const [scheme, method] of Object.entries(SOURCES)) {
    const provider: vscode.TextDocumentContentProvider = {
      provideTextDocumentContent: (uri) =>
        lc.sendRequest<string>(method, { uri: uri.toString() }),
    };
    context.subscriptions.push(
      vscode.workspace.registerTextDocumentContentProvider(scheme, provider),
    );
  }
  await lc.start();
}

export async function deactivate(): Promise<void> {
  await client?.stop();
}
