use super::*;
use tempfile::TempDir;

fn context(root: &Path) -> ToolContext {
    ToolContext {
        root: root.to_path_buf(),
        project_root: root.to_path_buf(),
        sandbox_root: root.join(".sandbox"),
        secret_roots: Vec::new(),
        network_allowed: false,
        home: root.join("home"),
        restrict_home: false,
        read_jail: false,
        git_branch: None,
        remote: None,
        session_id: None,
        agent_id: None,
        task_id: None,
        process_supervisor: None,
        test_cache: None,
    }
}

fn write_fake_server(root: &Path) -> PathBuf {
    let path = root.join("fake_lsp.py");
    std::fs::write(&path, FAKE_SERVER).unwrap();
    path
}

async fn fake_connection(root: &Path, mode: &str) -> (LspConnection, ServerKey, PathBuf) {
    write_fake_server(root);
    let context = context(root);
    let root = root.canonicalize().unwrap();
    let key = ServerKey {
        root: root.clone(),
        language: "rust".into(),
    };
    let language = language_for_path(Path::new("a.rs")).unwrap();
    let server = start_server_with(&context, &key, language, "python3", &["fake_lsp.py", mode])
        .await
        .unwrap();
    registry()
        .lock()
        .unwrap()
        .insert(key.clone(), server.clone());
    (LspConnection { server }, key, root.join("src/lib.rs"))
}

const FAKE_SERVER: &str = r#"#!/usr/bin/env python3
import json, os, sys, time
mode = sys.argv[1] if len(sys.argv) > 1 else "full"
marker = sys.argv[2] if len(sys.argv) > 2 else ""
root_uri = None

def read_message():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        line = line.decode().strip()
        if not line:
            break
        if line.lower().startswith("content-length:"):
            length = int(line.split(":", 1)[1].strip())
    if length is None:
        return None
    return json.loads(sys.stdin.buffer.read(length))

def send(value):
    body = json.dumps(value).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode() + body)
    sys.stdout.buffer.flush()

def error(message, ident, code=-32601):
    send({"jsonrpc": "2.0", "id": ident, "error": {"code": code, "message": message}})

def uri_for(name):
    return (root_uri or "") + "/" + name

def range_obj(line, char, end_line, end_char):
    return {"start": {"line": line, "character": char}, "end": {"line": end_line, "character": end_char}}

opened = {}
while True:
    message = read_message()
    if message is None:
        break
    method = message.get("method")
    params = message.get("params") or {}
    ident = message.get("id")
    if method == "initialize":
        root_uri = params.get("rootUri") or (params.get("workspaceFolders") or [{}])[0].get("uri")
        caps = {
            "definitionProvider": True,
            "referencesProvider": mode != "definition_only",
            "hoverProvider": True,
            "documentSymbolProvider": True,
            "workspaceSymbolProvider": mode not in ("no_workspace", "unsupported"),
            "diagnosticProvider": {"interFileDependencies": True, "workspaceDiagnostics": False} if mode in ("full", "diagnostics") else False,
            "positionEncoding": "utf-8" if mode == "utf8" else "utf-16",
        }
        send({"jsonrpc": "2.0", "id": ident, "result": {"capabilities": caps, "serverInfo": {"name": "fake-lsp", "version": "1.2.3"}}})
    elif method == "textDocument/didOpen":
        doc = params["textDocument"]
        opened[doc["uri"]] = doc.get("version", 1)
        if mode == "publish":
            send({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {
                "uri": doc["uri"], "version": doc.get("version", 1),
                "diagnostics": [
                    {"range": range_obj(1, 0, 1, 4), "severity": 1, "message": "published error", "source": "fake", "code": "P1"},
                    {"range": range_obj(1, 0, 1, 4), "severity": 1, "message": "published error", "source": "fake", "code": "P1"},
                ]}})
    elif method == "textDocument/didChange":
        doc = params["textDocument"]
        opened[doc["uri"]] = doc.get("version", 1)
    elif method == "workspace/symbol":
        if mode in ("no_workspace", "unsupported", "workspace_error"):
            error("workspace/symbol not supported", ident)
        elif mode == "timeout":
            time.sleep(30)
        elif mode == "cancel_marker":
            # Wait for the client's best-effort $/cancelRequest and record it.
            while True:
                cancelled = read_message()
                if cancelled is None:
                    break
                if cancelled.get("method") == "$/cancelRequest":
                    if marker:
                        open(marker, "w").write(str((cancelled.get("params") or {}).get("id")))
                    break
        elif mode == "crash":
            sys.exit(3)
        elif mode == "crash_once":
            if marker and not os.path.exists(marker):
                open(marker, "w").write("crashed")
                sys.exit(4)
            send({"jsonrpc": "2.0", "id": ident, "result": [
                {"name": "widget", "kind": 12, "location": {"uri": uri_for("src/lib.rs"), "range": range_obj(1, 3, 1, 9)}},
                {"name": "widget_builder", "kind": 12, "location": {"uri": uri_for("src/lib.rs"), "range": range_obj(2, 0, 2, 10)}},
            ]})
        elif mode == "utf8":
            send({"jsonrpc": "2.0", "id": ident, "result": [
                {"name": "widget", "kind": 12, "location": {"uri": uri_for("src/unicode.rs"), "range": range_obj(0, 11, 0, 17)}},
            ]})
        else:
            send({"jsonrpc": "2.0", "id": ident, "result": [
                {"name": "widget", "kind": 12, "containerName": "demo", "location": {"uri": uri_for("src/lib.rs"), "range": range_obj(1, 3, 1, 9)}},
                {"name": "widget", "kind": 12, "containerName": "demo", "location": {"uri": uri_for("src/lib.rs"), "range": range_obj(1, 3, 1, 9)}},
                {"name": "outside", "kind": 12, "location": {"uri": "file:///etc/passwd", "range": range_obj(0, 0, 0, 1)}},
                {"name": "widget_builder", "kind": 12, "location": {"uri": uri_for("src/lib.rs"), "range": range_obj(2, 0, 2, 10)}},
            ] + [
                {"name": f"widget_{i}", "kind": 12, "location": {"uri": uri_for("src/lib.rs"), "range": range_obj(1, 3, 1, 9)}} for i in range(120)
            ]})
    elif method == "textDocument/documentSymbol":
        if mode == "unsupported":
            error("documentSymbol not supported", ident)
        else:
            send({"jsonrpc": "2.0", "id": ident, "result": [
                {"name": "widget", "kind": 12, "range": range_obj(1, 0, 3, 1), "selectionRange": range_obj(1, 3, 1, 9), "children": [
                    {"name": "helper", "kind": 6, "range": range_obj(2, 2, 2, 20), "selectionRange": range_obj(2, 6, 2, 12)}
                ]},
                {"name": "Widget", "kind": 23, "range": range_obj(4, 0, 4, 13), "selectionRange": range_obj(4, 7, 4, 13)}
            ]})
    elif method == "textDocument/definition":
        send({"jsonrpc": "2.0", "id": ident, "result": {"uri": uri_for("src/lib.rs"), "range": range_obj(1, 3, 1, 9)}})
    elif method == "textDocument/references":
        if mode == "definition_only":
            error("references not supported", ident)
        else:
            send({"jsonrpc": "2.0", "id": ident, "result": [
                {"uri": uri_for("src/lib.rs"), "range": range_obj(1, 3, 1, 9)},
                {"uri": uri_for("src/lib.rs"), "range": range_obj(1, 3, 1, 9)},
                {"uri": uri_for("src/other.rs"), "range": range_obj(0, 0, 0, 6)},
                {"uri": "file:///etc/passwd", "range": range_obj(0, 0, 0, 1)},
            ]})
    elif method == "textDocument/hover":
        send({"jsonrpc": "2.0", "id": ident, "result": {"contents": {"kind": "markdown", "value": "**fn widget()**"}, "range": range_obj(1, 3, 1, 9)}})
    elif method == "textDocument/diagnostic":
        if mode in ("full", "diagnostics"):
            send({"jsonrpc": "2.0", "id": ident, "result": {"kind": "full", "items": [
                {"range": range_obj(1, 0, 1, 4), "severity": 1, "message": "pull error", "source": "fake", "code": "E1"},
                {"range": range_obj(1, 0, 1, 4), "severity": 1, "message": "pull error", "source": "fake", "code": "E1"},
                {"range": range_obj(2, 0, 2, 4), "severity": 2, "message": "pull warning", "source": "fake", "code": "W1"},
            ]}})
        else:
            error("textDocument/diagnostic not supported", ident)
    elif method == "shutdown":
        send({"jsonrpc": "2.0", "id": ident, "result": None})
    elif method == "exit":
        break
    elif ident is not None:
        error("method not found", ident)
"#;

fn fixture() -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        "// header\nfn widget() {}\nfn widget_builder() {}\n\nstruct Widget;\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/other.rs"), "fn widget() {}\n").unwrap();
    std::fs::write(dir.path().join("src/unicode.rs"), "// 😀 fn widget() {}\n").unwrap();
    dir
}

#[test]
fn recognizes_languages_and_commands() {
    assert_eq!(
        language_for_path(Path::new("src/lib.rs")).map(|language| language.id),
        Some("rust")
    );
    assert_eq!(
        language_for_path(Path::new("src/app.tsx")).map(|language| language.id),
        Some("typescript")
    );
    assert_eq!(
        language_for_path(Path::new("src/app.mjs")).map(|language| language.id),
        Some("javascript")
    );
    assert_eq!(
        language_for_path(Path::new("src/App.swift")).map(|language| language.id),
        Some("swift")
    );
    assert!(language_for_path(Path::new("README.md")).is_none());
    assert_eq!(
        language_by_name("Rust").map(|language| language.id),
        Some("rust")
    );
    assert_eq!(
        language_by_name("cpp").map(|language| language.id),
        Some("cpp")
    );
    assert!(find_on_path("definitely-not-a-real-language-server").is_none());
}

#[test]
fn orders_languages_for_a_polyglot_file_set() {
    let files = vec![
        PathBuf::from("src/a.rs"),
        PathBuf::from("src/b.rs"),
        PathBuf::from("web/app.ts"),
        PathBuf::from("README.md"),
    ];
    let languages = languages_for_files(&files, 2);
    assert_eq!(languages.len(), 2);
    assert_eq!(languages[0].id, "rust");
    assert_eq!(languages[1].id, "typescript");
    let languages = languages_for_files(&files, 1);
    assert_eq!(languages.len(), 1);
    assert_eq!(languages[0].id, "rust");
}

#[test]
fn maps_utf16_ranges_back_to_character_columns() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("emoji.rs");
    std::fs::write(&path, "a😀b\nnaïve😀x\n").unwrap();
    let mut cache = SourceCache::new(dir.path());
    let value = json!({
        "start": {"line": 0, "character": 4},
        "end": {"line": 1, "character": 7}
    });
    let (range, context) = cache.map_range(&path, &value).unwrap();
    assert_eq!(range.line, 1);
    assert_eq!(range.column, 4);
    assert_eq!(range.end_line, 2);
    assert_eq!(range.end_column, 7);
    assert_eq!(context, "a😀b");
    assert_eq!(character_column("a😀b", 2, PositionEncoding::Utf16), 3);
    assert_eq!(character_column("a😀b", 3, PositionEncoding::Utf16), 3);
    assert_eq!(character_column("a😀b", 1, PositionEncoding::Utf16), 2);
}

#[test]
fn supports_negotiated_utf8_and_utf32_position_encodings() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("a.rs");
    std::fs::write(&path, "a😀b\n").unwrap();
    assert_eq!(
        position_for(&path, 1, 3, PositionEncoding::Utf8).unwrap(),
        (0, 5)
    );
    assert_eq!(
        position_for(&path, 1, 3, PositionEncoding::Utf32).unwrap(),
        (0, 2)
    );
    assert_eq!(character_column("a😀b", 5, PositionEncoding::Utf8), 3);
    assert_eq!(character_column("a😀b", 2, PositionEncoding::Utf32), 3);

    let value = json!({
        "start": {"line": 0, "character": 5},
        "end": {"line": 0, "character": 5}
    });
    let mut utf8 = SourceCache::with_encoding(dir.path(), PositionEncoding::Utf8);
    let (range, _) = utf8.map_range(&path, &value).unwrap();
    assert_eq!(range.column, 3);
    let mut utf32 = SourceCache::with_encoding(dir.path(), PositionEncoding::Utf32);
    let value = json!({
        "start": {"line": 0, "character": 2},
        "end": {"line": 0, "character": 2}
    });
    let (range, _) = utf32.map_range(&path, &value).unwrap();
    assert_eq!(range.column, 3);
}

#[test]
fn capability_parser_reads_position_encoding() {
    let utf8 = LspCapabilities::from_initialize(&json!({
        "capabilities": {"positionEncoding": "utf-8"}
    }));
    assert_eq!(utf8.position_encoding, PositionEncoding::Utf8);
    let utf32 = LspCapabilities::from_initialize(&json!({
        "capabilities": {"positionEncoding": "utf-32"}
    }));
    assert_eq!(utf32.position_encoding, PositionEncoding::Utf32);
    let default = LspCapabilities::from_initialize(&json!({"capabilities": {}}));
    assert_eq!(default.position_encoding, PositionEncoding::Utf16);
}

#[test]
fn converts_positions_to_utf16_units() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("a.rs");
    std::fs::write(&path, "a😀b\n").unwrap();
    let (line, character) = position_for(&path, 1, 3, PositionEncoding::Utf16).unwrap();
    assert_eq!(line, 0);
    assert_eq!(character, 3);
}

#[test]
fn rejects_uris_outside_the_workspace() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/lib.rs"), "fn x() {}\n").unwrap();
    std::fs::write(dir.path().join("outside.rs"), "fn y() {}\n").unwrap();
    let inside = reqwest::Url::from_file_path(root.join("src/lib.rs"))
        .unwrap()
        .to_string();
    assert_eq!(
        uri_to_path(&root, &inside).unwrap(),
        root.join("src/lib.rs").canonicalize().unwrap()
    );
    let outside = reqwest::Url::from_file_path(dir.path().join("outside.rs"))
        .unwrap()
        .to_string();
    assert!(uri_to_path(&root, &outside).is_none());
    assert!(uri_to_path(&root, "https://example.com/x.rs").is_none());
    assert!(uri_to_path(&root, "file:///etc/passwd").is_none());
    let traversal = format!("file://{}/%2e%2e/outside.rs", root.to_string_lossy());
    assert!(uri_to_path(&root, &traversal).is_none());
}

#[tokio::test]
async fn reads_framed_messages() {
    let body = br#"{"jsonrpc":"2.0","id":1,"result":null}"#;
    let frame = format!(
        "Content-Length: {}\r\nX-Test: yes\r\n\r\n{}",
        body.len(),
        String::from_utf8_lossy(body)
    );
    let bytes = frame.into_bytes();
    let mut reader = BufReader::new(bytes.as_slice());
    let value = read_message(&mut reader).await.unwrap();
    assert_eq!(value["id"], 1);
    assert_eq!(value["result"], Value::Null);
}

#[tokio::test]
async fn rejects_framing_without_length_and_oversized_bodies() {
    let bytes = b"X-Test: yes\r\n\r\n{}".to_vec();
    let mut reader = BufReader::new(bytes.as_slice());
    let error = read_message(&mut reader).await.unwrap_err();
    assert!(error.to_string().contains("Content-Length"));

    let frame = format!("Content-Length: {}\r\n\r\n", MAX_LSP_MESSAGE_BYTES + 1);
    let mut reader = BufReader::new(frame.as_bytes());
    let error = read_message(&mut reader).await.unwrap_err();
    assert!(error.to_string().contains("oversized"));
}

#[test]
fn parses_capabilities_in_all_shapes() {
    let value = json!({"capabilities": {
        "definitionProvider": true,
        "referencesProvider": {"workDoneProgress": false},
        "hoverProvider": false,
        "documentSymbolProvider": {},
        "workspaceSymbolProvider": true,
        "diagnosticProvider": {"interFileDependencies": true}
    }});
    let capabilities = LspCapabilities::from_initialize(&value);
    assert!(capabilities.definition);
    assert!(capabilities.references);
    assert!(!capabilities.hover);
    assert!(capabilities.document_symbols);
    assert!(capabilities.workspace_symbols);
    assert!(capabilities.pull_diagnostics);
    assert!(capabilities.publish_diagnostics);
    assert!(capabilities.supports("workspace/symbol"));
    assert!(!capabilities.supports("textDocument/hover"));
    assert!(capabilities.names().contains(&"references"));
    assert_eq!(capabilities.summary()["definition"], true);
}

#[test]
fn maps_symbols_and_diagnostics_into_the_shared_contract() {
    let dir = fixture();
    let mut cache = SourceCache::new(dir.path());
    let value = json!([{
        "name": "Widget",
        "kind": 23,
        "range": {"start": {"line": 4, "character": 0}, "end": {"line": 4, "character": 13}},
        "selectionRange": {"start": {"line": 4, "character": 7}, "end": {"line": 4, "character": 13}},
        "children": [{
            "name": "new",
            "kind": 6,
            "range": {"start": {"line": 0, "character": 2}, "end": {"line": 0, "character": 10}},
            "selectionRange": {"start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 9}}
        }]
    }]);
    let file = dir.path().join("src/lib.rs");
    let symbols = document_symbols_from_value(&value, &mut cache, dir.path(), &file, "Rust", 10);
    assert_eq!(symbols.len(), 2);
    assert_eq!(symbols[0].kind, "struct");
    assert_eq!(symbols[0].kind_group, "type");
    assert_eq!(symbols[0].line, 5);
    assert_eq!(symbols[0].column, 8);
    assert_eq!(symbols[1].container, Some("Widget".to_string()));
    assert_eq!(symbols[1].source, "lsp");

    let diagnostic = json!({
        "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 4}},
        "severity": 1,
        "message": "cannot find value",
        "source": "rust-analyzer",
        "code": "E0425"
    });
    let diagnostics = diagnostics_from_items(
        &[diagnostic],
        &mut cache,
        dir.path(),
        Some(&file),
        Some("rust-analyzer"),
        10,
    );
    assert_eq!(diagnostics[0].line, 2);
    assert_eq!(diagnostics[0].severity, "error");
    assert_eq!(diagnostics[0].server.as_deref(), Some("rust-analyzer"));
    assert_eq!(diagnostics[0].code.as_ref().unwrap(), &json!("E0425"));
}

#[test]
fn workspace_symbols_dedupe_jail_and_cap() {
    let dir = fixture();
    let root = dir.path();
    let uri = reqwest::Url::from_file_path(root.join("src/lib.rs"))
        .unwrap()
        .to_string();
    let value = json!([
        {"name": "widget", "kind": 12, "location": {"uri": uri, "range": {"start": {"line": 1, "character": 3}, "end": {"line": 1, "character": 9}}}},
        {"name": "widget", "kind": 12, "location": {"uri": uri, "range": {"start": {"line": 1, "character": 3}, "end": {"line": 1, "character": 9}}}},
        {"name": "escape", "kind": 12, "location": {"uri": "file:///etc/passwd", "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}}},
        {"name": "widget_builder", "kind": 12, "location": {"uri": uri, "range": {"start": {"line": 2, "character": 0}, "end": {"line": 2, "character": 10}}}}
    ]);
    let mut cache = SourceCache::new(root);
    let symbols = workspace_symbols_from_value(&value, &mut cache, root, "Rust", 10);
    let (symbols, truncated) = prepare_symbols(symbols, Some("widget"), 10);
    assert!(!truncated);
    assert_eq!(symbols.len(), 2);
    assert_eq!(symbols[0].name, "widget");
    assert_eq!(symbols[0].column, 4);
    assert_eq!(symbols[1].name, "widget_builder");
}

#[tokio::test]
async fn fake_server_reports_capabilities_and_server_info() {
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "full").await;
    let info = connection.info();
    assert_eq!(info.language, "rust");
    assert!(info.capabilities.workspace_symbols);
    assert!(info.capabilities.definition);
    assert!(info.capabilities.pull_diagnostics);
    assert_eq!(info.server.as_deref(), Some("fake-lsp"));
    assert_eq!(info.server_version.as_deref(), Some("1.2.3"));
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn workspace_symbols_are_bounded_deduped_and_jailed_end_to_end() {
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "full").await;
    let scope = vec![dir.path().join("src/lib.rs")];
    let scan = symbols_on_connection(&connection, "widget", &scope, 8)
        .await
        .unwrap();
    assert_eq!(scan.method, "workspace/symbol");
    assert_eq!(scan.symbols.len(), 8);
    assert_eq!(scan.symbols[0].name, "widget");
    assert_eq!(scan.symbols.len(), 8);
    assert!(
        scan.symbols
            .iter()
            .all(|symbol| !symbol.path.contains("passwd"))
    );
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn fake_server_definition_references_and_hover_map_ranges() {
    let dir = fixture();
    let (connection, key, file) = fake_connection(dir.path(), "full").await;
    let definition = connection
            .request(
                "textDocument/definition",
                json!({"textDocument": {"uri": connection.open_or_update(&file).await.unwrap()}, "position": {"line": 1, "character": 4}}),
            )
            .await
            .unwrap();
    let root = connection.root();
    let mut cache = SourceCache::new(&root);
    let locations = locations_from_value(&mut cache, &root, &definition, 10);
    assert_eq!(locations.len(), 1);
    assert_eq!(locations[0].line, 2);
    assert_eq!(locations[0].column, 4);
    assert_eq!(locations[0].context.as_deref(), Some("fn widget() {}"));

    let scan = references_on_connection(
        &connection,
        &DeclarationPosition {
            path: file.clone(),
            line: 2,
            column: 4,
            kind: Some("function".into()),
        },
        true,
        10,
    )
    .await
    .unwrap();
    assert_eq!(scan.method, "textDocument/references");
    assert_eq!(scan.locations.len(), 2);
    assert_eq!(scan.locations[0].path, "src/lib.rs");
    assert!(
        scan.locations
            .iter()
            .all(|location| !location.path.contains("passwd"))
    );
    assert!(scan.locations[0].is_definition);
    assert_eq!(scan.locations[0].kind.as_deref(), Some("function"));

    let hover = connection.hover(&file, 2, 4).await.unwrap();
    assert!(hover_text(&hover["contents"]).contains("widget"));
    let range = hover.get("range").unwrap();
    let (mapped, _) = SourceCache::new(&root).map_range(&file, range).unwrap();
    assert_eq!(mapped.line, 2);
    assert_eq!(mapped.column, 4);
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn pull_diagnostics_are_grouped_and_deduped() {
    let dir = fixture();
    let (connection, key, file) = fake_connection(dir.path(), "diagnostics").await;
    let scan = diagnostics_on_connection(&connection, &[file], 100)
        .await
        .unwrap();
    assert_eq!(scan.method, "textDocument/diagnostic");
    assert_eq!(scan.diagnostics.len(), 2);
    let summary = prepare_diagnostics(scan.diagnostics, 100);
    assert_eq!(summary.errors, 1);
    assert_eq!(summary.warnings, 1);
    assert_eq!(summary.groups.len(), 1);
    assert_eq!(summary.groups[0].path, "src/lib.rs");
    assert!(!summary.ok());
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn publish_diagnostics_are_accepted_with_the_document_version() {
    let dir = fixture();
    let (connection, key, file) = fake_connection(dir.path(), "publish").await;
    let scan = diagnostics_on_connection(&connection, &[file], 100)
        .await
        .unwrap();
    assert_eq!(scan.method, "textDocument/publishDiagnostics");
    assert_eq!(scan.diagnostics.len(), 1);
    assert_eq!(scan.diagnostics[0].message, "published error");
    assert_eq!(scan.diagnostics[0].server.as_deref(), Some("fake-lsp"));
    assert!(scan.status.is_success());
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn unsupported_method_is_typed_not_a_string_guess() {
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "unsupported").await;
    let error = symbols_on_connection(&connection, "widget", &[], 5)
        .await
        .unwrap_err();
    assert!(error.is_method_not_found());
    assert_eq!(error.code(), "LSP_METHOD_UNAVAILABLE");
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn request_timeout_is_reported_with_method_and_bound() {
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "timeout").await;
    let error = connection
        .request_with_timeout(
            "workspace/symbol",
            json!({"query": "widget"}),
            Duration::from_millis(200),
        )
        .await
        .unwrap_err();
    assert!(matches!(error, LspError::Timeout { .. }));
    assert_eq!(error.status(), Status::Timeout);
    assert!(error.to_string().contains("workspace/symbol"));
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn crash_restart_reconnects_once_and_succeeds() {
    let dir = fixture();
    let marker = dir.path().join("crash.marker");
    write_fake_server(dir.path());
    let context = context(dir.path());
    let root = dir.path().canonicalize().unwrap();
    let key = ServerKey {
        root: root.clone(),
        language: "rust".into(),
    };
    let language = language_for_path(Path::new("a.rs")).unwrap();
    let server = start_server_with(
        &context,
        &key,
        language,
        "python3",
        &["fake_lsp.py", "crash_once", marker.to_str().unwrap()],
    )
    .await
    .unwrap();
    registry().lock().unwrap().insert(key.clone(), server);
    let scope = vec![dir.path().join("src/lib.rs")];
    let scan = match search_symbols_in_language(&context, language, "widget", &scope, 5, true).await
    {
        Ok(scan) => scan,
        Err(error) => {
            let keys = registry()
                .lock()
                .map(|servers| servers.keys().cloned().collect::<Vec<_>>())
                .unwrap_or_default();
            let alive = registry().lock().ok().and_then(|servers| {
                servers
                    .get(&key)
                    .map(|server| server.alive.load(Ordering::SeqCst))
            });
            panic!(
                "search failed: {error}; key={key:?}; registry={keys:?}; alive={alive:?}; marker={}",
                marker.exists()
            );
        }
    };
    assert_eq!(scan.0.len(), 2);
    let replaced = registry().lock().unwrap().get(&key).cloned();
    assert!(
        replaced
            .as_ref()
            .is_some_and(|server| server.alive.load(Ordering::SeqCst))
    );
    if let Some(server) = replaced {
        kill_server(&server);
    }
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn missing_server_reports_install_hint() {
    let dir = fixture();
    let context = context(dir.path());
    static MISSING: LspLanguage = LspLanguage {
        id: "missing",
        display: "Missing",
        extensions: &["missing"],
        candidates: &[("definitely-not-a-real-language-server", &[])],
        install_hint: "install a fake language server",
    };
    let error = match connect(&context, MISSING).await {
        Ok(_) => panic!("expected a missing language server error"),
        Err(error) => error,
    };
    assert!(matches!(error, LspConnectError::NotInstalled { .. }));
    assert_eq!(error.code(), "LSP_UNAVAILABLE");
    assert!(
        error
            .install_hint()
            .unwrap()
            .contains("install a fake language server")
    );
    assert!(
        error
            .searched()
            .iter()
            .any(|program| program == "definitely-not-a-real-language-server")
    );
}

#[tokio::test]
async fn document_symbol_fallback_when_workspace_symbols_are_absent() {
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "no_workspace").await;
    assert!(!connection.capabilities().workspace_symbols);
    assert!(connection.capabilities().document_symbols);
    let scope = vec![dir.path().join("src/lib.rs")];
    let scan = symbols_on_connection(&connection, "widget", &scope, 10)
        .await
        .unwrap();
    assert_eq!(scan.method, "textDocument/documentSymbol");
    assert_eq!(scan.status, Status::Partial);
    assert!(scan.symbols.iter().any(|symbol| symbol.name == "widget"));
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn document_size_cap_refuses_oversized_documents() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("src/lib.rs"),
        vec![b'a'; MAX_LSP_DOCUMENT_BYTES as usize + 1],
    )
    .unwrap();
    let (connection, key, _) = fake_connection(dir.path(), "full").await;
    let error = connection
        .open_document(&dir.path().join("src/lib.rs"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("larger than"));
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn utf8_position_encoding_is_negotiated_and_mapped_to_character_columns() {
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "utf8").await;
    assert_eq!(
        connection.capabilities().position_encoding,
        PositionEncoding::Utf8
    );
    let scope = vec![dir.path().join("src/unicode.rs")];
    let scan = symbols_on_connection(&connection, "widget", &scope, 10)
        .await
        .unwrap();
    assert_eq!(scan.symbols.len(), 1);
    assert_eq!(scan.symbols[0].path, "src/unicode.rs");
    assert_eq!(scan.symbols[0].line, 1);
    assert_eq!(scan.symbols[0].column, 9);
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn high_level_find_symbol_uses_the_fake_server_and_labels_exact() {
    use crate::tooling::code::FindSymbol;
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "full").await;
    let output = FindSymbol
        .execute(
            &context(dir.path()),
            json!({"query": "widget", "source": "lsp", "language": "Rust", "limit": 5}),
        )
        .await
        .unwrap();
    assert!(!output.is_error, "{}", output.content);
    let structured = output.structured.unwrap();
    assert_eq!(structured["source"], "lsp");
    assert_eq!(structured["status"], "ok", "structured: {structured}");
    assert_eq!(structured["language_server"], "fake-lsp");
    assert_eq!(structured["method"], "workspace/symbol");
    assert_eq!(structured["symbols"][0]["path"], "src/lib.rs");
    assert_eq!(structured["symbols"][0]["line"], 2);
    assert_eq!(structured["symbols"][0]["column"], 4);
    assert_eq!(structured["symbols"][0]["range"]["line"], 2);
    assert_eq!(structured["symbols"][0]["kind"], "function");
    assert_eq!(structured["symbols"][0]["source"], "lsp");
    assert!(output.content.contains("LSP · fake-lsp"));
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn high_level_find_references_uses_the_fake_server_and_definition_marker() {
    use crate::tooling::code::FindReferences;
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "full").await;
    let output = FindReferences
        .execute(
            &context(dir.path()),
            json!({
                "name": "widget",
                "path": "src/lib.rs",
                "line": 2,
                "column": 4,
                "source": "lsp",
            }),
        )
        .await
        .unwrap();
    assert!(!output.is_error, "{}", output.content);
    let structured = output.structured.unwrap();
    assert_eq!(structured["source"], "lsp");
    assert_eq!(structured["status"], "ok");
    assert_eq!(structured["symbol"]["name"], "widget");
    assert_eq!(structured["symbol"]["line"], 2);
    let references = structured["references"].as_array().unwrap();
    assert_eq!(references.len(), 2);
    assert!(
        references
            .iter()
            .any(|reference| reference["is_definition"] == true)
    );
    assert!(
        references
            .iter()
            .all(|reference| reference["kind"] == "function")
    );
    assert!(
        references
            .iter()
            .all(|reference| reference["source"] == "lsp")
    );
    assert!(output.content.contains("LSP · fake-lsp"));
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn high_level_diagnostics_use_pull_results_and_group_by_file() {
    use crate::tooling::code::CodeDiagnostics;
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "diagnostics").await;
    let output = CodeDiagnostics
        .execute(
            &context(dir.path()),
            json!({"source": "lsp", "paths": ["src/lib.rs"], "severity": "all"}),
        )
        .await
        .unwrap();
    assert!(!output.is_error, "{}", output.content);
    let structured = output.structured.unwrap();
    assert_eq!(structured["source"], "lsp");
    assert_eq!(structured["status"], "ok");
    assert_eq!(structured["ok"], false);
    assert_eq!(structured["error_count"], 1);
    assert_eq!(structured["warning_count"], 1);
    assert_eq!(structured["groups"][0]["path"], "src/lib.rs");
    assert_eq!(
        structured["groups"][0]["diagnostics"][0]["server"],
        "fake-lsp"
    );
    assert_eq!(structured["groups"][0]["diagnostics"][0]["source"], "fake");
    assert!(output.content.contains("LSP · fake-lsp"));
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn high_level_repo_map_can_enrich_symbols_from_lsp() {
    use crate::tooling::code::RepoMap;
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "full").await;
    let output = RepoMap
        .execute(
            &context(dir.path()),
            json!({"source": "lsp", "include_tests": true}),
        )
        .await
        .unwrap();
    assert!(!output.is_error, "{}", output.content);
    let structured = output.structured.unwrap();
    assert_eq!(structured["source"], "lsp");
    assert_eq!(structured["symbol_source"], "lsp");
    assert_eq!(structured["language_server"], "fake-lsp");
    assert!(
        structured["symbols"]
            .as_array()
            .is_some_and(|symbols| symbols.iter().all(|symbol| symbol["source"] == "lsp"))
    );
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn high_level_build_context_can_enrich_symbols_from_lsp() {
    use crate::tooling::code::BuildContext;
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "full").await;
    let output = BuildContext
        .execute(
            &context(dir.path()),
            json!({"goal": "change widget", "source": "lsp", "max_tokens": 1000}),
        )
        .await
        .unwrap();
    assert!(!output.is_error, "{}", output.content);
    let structured = output.structured.unwrap();
    assert_eq!(structured["source"], "lsp");
    assert_eq!(structured["symbol_source"], "lsp");
    assert!(
        structured["symbols"]
            .as_array()
            .is_some_and(|symbols| symbols.iter().all(|symbol| symbol["source"] == "lsp"))
    );
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn lsp_query_status_and_capabilities_report_the_running_server() {
    let dir = fixture();
    let (connection, key, file) = fake_connection(dir.path(), "full").await;
    let status = LspQuery
        .execute(&context(dir.path()), json!({"action": "status"}))
        .await
        .unwrap();
    assert!(!status.is_error);
    let structured = status.structured.unwrap();
    assert_eq!(structured["running"], 1);
    assert_eq!(structured["source"], "lsp");
    let rust = structured["languages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|language| language["language"] == "rust")
        .unwrap();
    assert_eq!(rust["running"], true);
    assert_eq!(rust["server"], "fake-lsp");
    assert!(
        rust["capabilities"]
            .as_array()
            .is_some_and(|values| values.iter().any(|value| value == "workspace_symbols"))
    );

    let capabilities = LspQuery
        .execute(
            &context(dir.path()),
            json!({"action": "capabilities", "path": "src/lib.rs"}),
        )
        .await
        .unwrap();
    assert!(!capabilities.is_error);
    let structured = capabilities.structured.unwrap();
    assert_eq!(structured["language_server"], "fake-lsp");
    assert_eq!(structured["capabilities"]["workspace_symbols"], true);
    assert!(
        structured["methods"]
            .as_array()
            .is_some_and(|methods| methods.iter().any(|method| method == "references"))
    );
    let _ = file;
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn stale_publish_version_is_not_accepted_for_a_newer_document() {
    let dir = fixture();
    let (connection, key, file) = fake_connection(dir.path(), "publish").await;
    let first = connection.open_document(&file).await.unwrap();
    let found = connection
        .wait_for_publish(std::slice::from_ref(&first), Duration::from_millis(500))
        .await;
    assert_eq!(found.len(), 1);

    let second = connection.open_document(&file).await.unwrap();
    assert!(second.version > first.version);
    let found = connection
        .wait_for_publish(std::slice::from_ref(&second), Duration::from_millis(100))
        .await;
    assert!(found.is_empty(), "stale publish must not be reused");
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn workspace_symbol_method_error_falls_back_to_document_symbols() {
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "workspace_error").await;
    assert!(connection.capabilities().workspace_symbols);
    let scope = vec![dir.path().join("src/lib.rs")];
    let scan = symbols_on_connection(&connection, "widget", &scope, 10)
        .await
        .unwrap();
    assert_eq!(scan.method, "textDocument/documentSymbol");
    assert_eq!(scan.status, Status::Partial);
    assert!(scan.symbols.iter().any(|symbol| symbol.name == "widget"));
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn definition_only_references_are_partial_and_report_the_method() {
    let dir = fixture();
    let (connection, key, file) = fake_connection(dir.path(), "definition_only").await;
    assert!(!connection.capabilities().references);
    assert!(connection.capabilities().definition);
    let scan = references_on_connection(
        &connection,
        &DeclarationPosition {
            path: file,
            line: 2,
            column: 4,
            kind: Some("function".into()),
        },
        true,
        10,
    )
    .await
    .unwrap();
    assert_eq!(scan.method, "textDocument/definition");
    assert_eq!(scan.status, Status::Partial);
    assert_eq!(scan.locations.len(), 1);
    assert!(scan.locations[0].is_definition);
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn lsp_query_definition_hover_symbols_workspace_symbols_and_diagnostics() {
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "diagnostics").await;
    let definition = LspQuery
        .execute(
            &context(dir.path()),
            json!({"action": "definition", "path": "src/lib.rs", "line": 2, "column": 4}),
        )
        .await
        .unwrap();
    assert!(!definition.is_error, "{}", definition.content);
    let structured = definition.structured.unwrap();
    assert_eq!(structured["source"], "lsp");
    assert_eq!(structured["locations"][0]["line"], 2);
    assert_eq!(structured["locations"][0]["column"], 4);
    assert_eq!(structured["locations"][0]["source"], "lsp");

    let hover = LspQuery
        .execute(
            &context(dir.path()),
            json!({"action": "hover", "path": "src/lib.rs", "line": 2, "column": 4}),
        )
        .await
        .unwrap();
    assert!(!hover.is_error);
    let structured = hover.structured.unwrap();
    assert!(structured["hover"].as_str().unwrap().contains("widget"));
    assert_eq!(structured["range"]["line"], 2);
    assert_eq!(structured["range"]["column"], 4);

    let symbols = LspQuery
        .execute(
            &context(dir.path()),
            json!({"action": "symbols", "path": "src/lib.rs"}),
        )
        .await
        .unwrap();
    assert!(!symbols.is_error);
    let structured = symbols.structured.unwrap();
    let symbols = structured["symbols"].as_array().unwrap();
    assert_eq!(symbols[0]["kind"], "function");
    assert!(symbols.iter().any(|symbol| symbol["name"] == "helper"));
    let widget = symbols
        .iter()
        .find(|symbol| symbol["name"] == "Widget")
        .unwrap();
    assert_eq!(widget["kind"], "struct");
    assert_eq!(widget["kind_group"], "type");

    let workspace = LspQuery
            .execute(
                &context(dir.path()),
                json!({"action": "workspace_symbols", "language": "Rust", "query": "widget", "limit": 6}),
            )
            .await
            .unwrap();
    assert!(!workspace.is_error);
    let structured = workspace.structured.unwrap();
    assert_eq!(structured["symbols"].as_array().unwrap().len(), 6);
    assert_eq!(structured["symbols"][0]["name"], "widget");

    let diagnostics = LspQuery
        .execute(
            &context(dir.path()),
            json!({"action": "diagnostics", "path": "src/lib.rs"}),
        )
        .await
        .unwrap();
    assert!(!diagnostics.is_error, "{}", diagnostics.content);
    let structured = diagnostics.structured.unwrap();
    assert_eq!(structured["error_count"], 1);
    assert_eq!(structured["warning_count"], 1);
    assert_eq!(structured["groups"][0]["path"], "src/lib.rs");
    assert_eq!(
        structured["groups"][0]["diagnostics"][0]["server"],
        "fake-lsp"
    );
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn lsp_query_missing_path_and_unknown_action_are_structured_errors() {
    let dir = fixture();
    let missing = LspQuery
        .execute(&context(dir.path()), json!({"action": "definition"}))
        .await
        .unwrap();
    assert!(missing.is_error);
    assert_eq!(missing.structured.unwrap()["code"], "INVALID_ARGUMENT");

    let unknown = LspQuery
        .execute(&context(dir.path()), json!({"action": "rename"}))
        .await
        .unwrap();
    assert!(unknown.is_error);
    let structured = unknown.structured.unwrap();
    assert_eq!(structured["code"], "INVALID_ARGUMENT");
    assert_eq!(structured["action"], "rename");
}

#[tokio::test]
async fn high_level_diagnostics_accept_push_results() {
    use crate::tooling::code::CodeDiagnostics;
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "publish").await;
    let output = CodeDiagnostics
        .execute(
            &context(dir.path()),
            json!({"source": "lsp", "paths": ["src/lib.rs"], "severity": "all"}),
        )
        .await
        .unwrap();
    assert!(!output.is_error, "{}", output.content);
    let structured = output.structured.unwrap();
    assert_eq!(structured["source"], "lsp");
    assert_eq!(structured["status"], "ok");
    assert_eq!(structured["error_count"], 1);
    assert_eq!(
        structured["groups"][0]["diagnostics"][0]["message"],
        "published error"
    );
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[cfg(unix)]
#[test]
fn symlink_escape_is_rejected_by_the_uri_jail() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(dir.path().join("outside.rs"), "fn secret() {}\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("outside.rs"), root.join("src/escape.rs")).unwrap();
    let uri = reqwest::Url::from_file_path(root.join("src/escape.rs"))
        .unwrap()
        .to_string();
    assert!(uri_to_path(&root, &uri).is_none());
}

#[test]
fn flat_document_symbols_map_paths_and_drop_outside_files() {
    let dir = fixture();
    let root = dir.path();
    let inside = reqwest::Url::from_file_path(root.join("src/lib.rs"))
        .unwrap()
        .to_string();
    let value = json!([
        {
            "name": "Widget",
            "kind": 23,
            "location": {
                "uri": inside,
                "range": {"start": {"line": 4, "character": 7}, "end": {"line": 4, "character": 13}}
            }
        },
        {
            "name": "escape",
            "kind": 12,
            "location": {
                "uri": "file:///etc/passwd",
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}
            }
        }
    ]);
    let mut cache = SourceCache::new(root);
    let symbols = document_symbols_from_value(
        &value,
        &mut cache,
        root,
        &root.join("src/lib.rs"),
        "Rust",
        10,
    );
    assert_eq!(symbols.len(), 1);
    assert_eq!(symbols[0].name, "Widget");
    assert_eq!(symbols[0].path, "src/lib.rs");
    assert_eq!(symbols[0].line, 5);
    assert_eq!(symbols[0].column, 8);
    assert_eq!(symbols[0].kind_group, "type");
}

#[test]
fn diagnostics_map_multiple_files_and_drop_outside_files() {
    let dir = fixture();
    let root = dir.path();
    let first = reqwest::Url::from_file_path(root.join("src/lib.rs"))
        .unwrap()
        .to_string();
    let second = reqwest::Url::from_file_path(root.join("src/other.rs"))
        .unwrap()
        .to_string();
    let items = json!([
        {
            "uri": first,
            "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 4}},
            "severity": 1,
            "message": "first",
            "source": "fake"
        },
        {
            "uri": second,
            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3}},
            "severity": 2,
            "message": "second",
            "source": "fake"
        },
        {
            "uri": "file:///etc/passwd",
            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
            "severity": 1,
            "message": "escape"
        }
    ]);
    let mut cache = SourceCache::new(root);
    let diagnostics = diagnostics_from_items(
        items.as_array().unwrap(),
        &mut cache,
        root,
        None,
        Some("fake-lsp"),
        50,
    );
    let summary = prepare_diagnostics(diagnostics, 50);
    assert_eq!(summary.groups.len(), 2);
    assert_eq!(summary.errors, 1);
    assert_eq!(summary.warnings, 1);
    assert!(
        summary
            .groups
            .iter()
            .all(|group| !group.path.contains("passwd"))
    );
}

#[tokio::test]
async fn references_can_exclude_the_declaration() {
    use crate::tooling::code::FindReferences;
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "full").await;
    let output = FindReferences
        .execute(
            &context(dir.path()),
            json!({
                "name": "widget",
                "path": "src/lib.rs",
                "line": 2,
                "column": 4,
                "source": "lsp",
                "include_declaration": false,
            }),
        )
        .await
        .unwrap();
    assert!(!output.is_error, "{}", output.content);
    let structured = output.structured.unwrap();
    let references = structured["references"].as_array().unwrap();
    assert!(!references.is_empty());
    assert!(
        references
            .iter()
            .all(|reference| reference["is_definition"] != true)
    );
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn high_level_diagnostics_severity_filter_is_applied_to_lsp_results() {
    use crate::tooling::code::CodeDiagnostics;
    let dir = fixture();
    let (connection, key, _) = fake_connection(dir.path(), "diagnostics").await;
    let output = CodeDiagnostics
        .execute(
            &context(dir.path()),
            json!({"source": "lsp", "paths": ["src/lib.rs"], "severity": "warning"}),
        )
        .await
        .unwrap();
    assert!(!output.is_error, "{}", output.content);
    let structured = output.structured.unwrap();
    assert_eq!(structured["error_count"], 0);
    assert_eq!(structured["warning_count"], 1);
    assert_eq!(
        structured["groups"][0]["diagnostics"][0]["severity"],
        "warning"
    );
    kill_server(&connection.server);
    registry().lock().unwrap().remove(&key);
}

#[tokio::test]
async fn repeated_start_failures_enter_a_bounded_cooldown() {
    let dir = fixture();
    let context = context(dir.path());
    static BROKEN: LspLanguage = LspLanguage {
        id: "broken-test",
        display: "Broken",
        extensions: &["broken"],
        candidates: &[("python3", &["-c", "import sys; sys.exit(1)"])],
        install_hint: "install a working test server",
    };
    let first = match connect(&context, BROKEN).await {
        Ok(_) => panic!("expected the broken test server to fail"),
        Err(error) => error,
    };
    assert!(matches!(first, LspConnectError::StartFailed { .. }));
    assert_eq!(first.code(), "LSP_START_FAILED");
    let second = match connect(&context, BROKEN).await {
        Ok(_) => panic!("expected cooldown"),
        Err(error) => error,
    };
    match second {
        LspConnectError::Cooldown {
            retry_after_secs,
            message,
            ..
        } => {
            assert!(retry_after_secs >= 1);
            assert!(!message.is_empty());
        }
        other => panic!("expected cooldown, got {other:?}"),
    }
    // A worktree reset clears the cooldown so a repaired server can retry.
    stop_lsp_servers(dir.path());
    let third = match connect(&context, BROKEN).await {
        Ok(_) => panic!("expected another start failure after reset"),
        Err(error) => error,
    };
    assert!(matches!(third, LspConnectError::StartFailed { .. }));
}

#[test]
fn status_report_never_spawns_and_labels_install_state() {
    let dir = TempDir::new().unwrap();
    let report = status_report(dir.path());
    assert_eq!(report.languages.len(), all_languages().len());
    assert!(report.languages.iter().all(|language| !language.running));
    assert!(
        report
            .languages
            .iter()
            .any(|language| language.language == "rust")
    );
    let rust = report
        .languages
        .iter()
        .find(|language| language.language == "rust")
        .unwrap();
    assert!(!rust.install_hint.is_empty());
}

#[tokio::test]
async fn preemption_sends_a_best_effort_lsp_cancel_request() {
    let root = TempDir::new().unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::write(root.path().join("src/lib.rs"), "fn widget() {}\n").unwrap();
    write_fake_server(root.path());
    let context = context(root.path());
    let canonical = root.path().canonicalize().unwrap();
    let key = ServerKey {
        root: canonical.clone(),
        language: "rust".into(),
    };
    let language = language_for_path(Path::new("a.rs")).unwrap();
    let marker = root.path().join("cancelled.txt");
    let server = start_server_with(
        &context,
        &key,
        language,
        "python3",
        &["fake_lsp.py", "cancel_marker", marker.to_str().unwrap()],
    )
    .await
    .unwrap();
    registry().lock().unwrap().insert(key, server);
    let token = crate::preemption::Token::disabled();
    let trigger = token.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        trigger.trigger(
            crate::preemption::Reason::Explicit,
            crate::preemption::Phase::Tool,
            true,
        );
    });
    let started = std::time::Instant::now();
    let result = crate::preemption::scope_token(
        token,
        search_symbols(
            &context,
            &[language],
            "widget",
            &[canonical.join("src/lib.rs")],
            10,
            true,
        ),
    )
    .await;
    assert!(started.elapsed() < Duration::from_secs(3));
    let error = result.expect_err("preempted LSP request");
    assert!(error.is_preempted(), "{error}");
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        if marker.is_file() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "no $/cancelRequest was sent"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
