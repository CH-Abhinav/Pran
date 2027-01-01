const vscode = require("vscode");
const { spawn } = require("child_process");

let lspProc = null;
let diagCollection = null;
let rxBuf = Buffer.alloc(0);

function sendLsp(obj) {
  if (!lspProc || lspProc.killed) return;
  const body = Buffer.from(JSON.stringify(obj), "utf8");
  const header = Buffer.from(`Content-Length: ${body.length}\r\n\r\n`, "ascii");
  lspProc.stdin.write(Buffer.concat([header, body]));
}

function handleLspMessage(msg) {
  if (msg.method === "textDocument/publishDiagnostics" && msg.params) {
    const uri = vscode.Uri.parse(msg.params.uri);
    const diags = (msg.params.diagnostics || []).map((d) => {
      const s = d.range.start;
      const e = d.range.end;
      const range = new vscode.Range(s.line, s.character, e.line, Math.max(e.character, s.character + 1));
      const vd = new vscode.Diagnostic(range, d.message, vscode.DiagnosticSeverity.Error);
      vd.code = d.code;
      vd.source = d.source || "pran";
      return vd;
    });
    diagCollection.set(uri, diags);
  }
}

function startLsp(context) {
  const cfg = vscode.workspace.getConfiguration("pran");
  const bin = cfg.get("lsp.path", "pran");
  try {
    lspProc = spawn(bin, ["lsp"], { stdio: ["pipe", "pipe", "ignore"] });
  } catch (_err) {
    return;
  }
  lspProc.on("error", () => { lspProc = null; });
  lspProc.stdout.on("data", (chunk) => {
    rxBuf = Buffer.concat([rxBuf, chunk]);
    while (true) {
      const sep = rxBuf.indexOf("\r\n\r\n");
      if (sep === -1) break;
      const header = rxBuf.slice(0, sep).toString("ascii");
      const m = /Content-Length:\s*(\d+)/i.exec(header);
      if (!m) { rxBuf = rxBuf.slice(sep + 4); continue; }
      const len = parseInt(m[1], 10);
      if (rxBuf.length < sep + 4 + len) break;
      const body = rxBuf.slice(sep + 4, sep + 4 + len).toString("utf8");
      rxBuf = rxBuf.slice(sep + 4 + len);
      try { handleLspMessage(JSON.parse(body)); } catch (_e) {}
    }
  });
  sendLsp({ jsonrpc: "2.0", id: 1, method: "initialize", params: { capabilities: {} } });
  sendLsp({ jsonrpc: "2.0", method: "initialized", params: {} });

  const syncDoc = (doc, method) => {
    if (doc.languageId !== "pran") return;
    sendLsp({
      jsonrpc: "2.0",
      method,
      params:
        method === "textDocument/didChange"
          ? { textDocument: { uri: doc.uri.toString(), version: doc.version }, contentChanges: [{ text: doc.getText() }] }
          : { textDocument: { uri: doc.uri.toString(), languageId: "pran", version: doc.version, text: doc.getText() } },
    });
  };
  vscode.workspace.textDocuments.forEach((doc) => syncDoc(doc, "textDocument/didOpen"));
  context.subscriptions.push(
    vscode.workspace.onDidOpenTextDocument((doc) => syncDoc(doc, "textDocument/didOpen")),
    vscode.workspace.onDidChangeTextDocument((e) => syncDoc(e.document, "textDocument/didChange")),
    vscode.workspace.onDidSaveTextDocument((doc) => syncDoc(doc, "textDocument/didSave"))
  );
}

function activate(context) {
  diagCollection = vscode.languages.createDiagnosticCollection("pran");
  context.subscriptions.push(diagCollection);
  startLsp(context);
}

function deactivate() {
  if (lspProc && !lspProc.killed) {
    sendLsp({ jsonrpc: "2.0", id: 99, method: "shutdown" });
    sendLsp({ jsonrpc: "2.0", method: "exit" });
    lspProc.kill();
  }
}

module.exports = { activate, deactivate };
