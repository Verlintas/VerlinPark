use super::*;

pub(super) struct SourceCache {
    files: HashMap<PathBuf, Option<Vec<String>>>,
    encoding: PositionEncoding,
}

impl SourceCache {
    #[cfg(test)]
    pub(super) fn new(_root: &Path) -> Self {
        Self::with_encoding(_root, PositionEncoding::Utf16)
    }

    pub(super) fn with_encoding(_root: &Path, encoding: PositionEncoding) -> Self {
        Self {
            files: HashMap::new(),
            encoding,
        }
    }

    fn lines(&mut self, path: &Path) -> Option<&[String]> {
        let key = path.to_path_buf();
        if !self.files.contains_key(&key) {
            let loaded = std::fs::metadata(&key)
                .ok()
                .filter(|metadata| metadata.len() <= MAX_LSP_DOCUMENT_BYTES)
                .and_then(|_| std::fs::read_to_string(&key).ok())
                .map(|text| text.split('\n').map(str::to_string).collect::<Vec<_>>());
            self.files.insert(key.clone(), loaded);
        }
        self.files.get(&key).and_then(|lines| lines.as_deref())
    }

    pub(super) fn map_range(&mut self, path: &Path, range: &Value) -> Option<(CodeRange, String)> {
        let (start_line, start_character, end_line, end_character) = raw_range_parts(range)?;
        let encoding = self.encoding;
        let lines = self.lines(path)?;
        if lines.is_empty() {
            return None;
        }
        let last = lines.len().saturating_sub(1);
        let start_index = usize::try_from(start_line).ok()?.min(last);
        let end_index = usize::try_from(end_line).ok()?.min(last);
        let start_text = lines.get(start_index)?.trim_end_matches('\r');
        let end_text = lines.get(end_index)?.trim_end_matches('\r');
        let mapped = CodeRange {
            line: (start_index as u64).saturating_add(1),
            column: character_column(start_text, start_character, encoding),
            end_line: (end_index as u64).saturating_add(1),
            end_column: character_column(end_text, end_character, encoding),
        };
        let context = start_text.trim().chars().take(300).collect::<String>();
        Some((mapped, context))
    }
}

pub(super) fn location_from_value(
    cache: &mut SourceCache,
    root: &Path,
    value: &Value,
    kind: Option<&str>,
) -> Option<CodeLocation> {
    let uri = value
        .get("uri")
        .or_else(|| value.get("targetUri"))
        .and_then(Value::as_str)?;
    let path = uri_to_path(root, uri)?;
    let range = value
        .get("range")
        .or_else(|| value.get("targetSelectionRange"))
        .or_else(|| value.get("targetRange"))?;
    let (mapped, context) = cache.map_range(&path, range)?;
    Some(CodeLocation {
        path: relative_path(root, &path),
        line: mapped.line,
        column: mapped.column,
        end_line: mapped.end_line,
        end_column: mapped.end_column,
        range: mapped,
        context: Some(context),
        is_definition: false,
        kind: kind.map(str::to_string),
        source: "lsp".to_string(),
        confidence: "lsp".to_string(),
        confidence_score: LSP_CONFIDENCE_REFERENCE,
    })
}

pub(super) fn locations_from_value(
    cache: &mut SourceCache,
    root: &Path,
    value: &Value,
    limit: usize,
) -> Vec<CodeLocation> {
    let values = if let Some(array) = value.as_array() {
        array.iter().collect::<Vec<_>>()
    } else if value.is_object() {
        vec![value]
    } else {
        Vec::new()
    };
    values
        .into_iter()
        .filter_map(|location| location_from_value(cache, root, location, None))
        .take(limit)
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn symbol_from_kind(
    name: &str,
    kind_number: u64,
    path: &str,
    language: &str,
    range: CodeRange,
    container: Option<String>,
    signature: String,
    score: f64,
) -> CodeSymbol {
    let kind = symbol_kind(kind_number).to_string();
    CodeSymbol {
        id: format!("{path}:{}:{name}", range.line),
        name: name.to_string(),
        kind_group: kind_group(&kind).to_string(),
        kind,
        language: language.to_string(),
        path: path.to_string(),
        line: range.line,
        column: range.column,
        end_line: range.end_line,
        end_column: range.end_column,
        range,
        container,
        visibility: None,
        signature,
        score,
        source: "lsp".to_string(),
        confidence: "lsp".to_string(),
        confidence_score: LSP_CONFIDENCE_SYMBOL,
    }
}

pub(super) fn document_symbols_from_value(
    value: &Value,
    cache: &mut SourceCache,
    root: &Path,
    file: &Path,
    language: &str,
    limit: usize,
) -> Vec<CodeSymbol> {
    let mut output = Vec::new();
    if let Some(array) = value.as_array() {
        for symbol in array {
            collect_document_symbol(
                symbol,
                None,
                cache,
                root,
                file,
                language,
                &mut output,
                limit,
            );
            if output.len() >= limit {
                break;
            }
        }
    }
    output
}

#[allow(clippy::too_many_arguments)]
pub(super) fn collect_document_symbol(
    symbol: &Value,
    container: Option<&str>,
    cache: &mut SourceCache,
    root: &Path,
    file: &Path,
    language: &str,
    output: &mut Vec<CodeSymbol>,
    limit: usize,
) {
    if output.len() >= limit {
        return;
    }
    let name = symbol
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("?")
        .to_string();
    let path = if let Some(uri) = symbol
        .get("location")
        .and_then(|location| location.get("uri"))
        .and_then(Value::as_str)
    {
        let Some(path) = uri_to_path(root, uri) else {
            return;
        };
        path
    } else {
        file.to_path_buf()
    };
    let range_value = symbol
        .get("selectionRange")
        .or_else(|| {
            symbol
                .get("location")
                .and_then(|location| location.get("range"))
        })
        .or_else(|| symbol.get("range"));
    if let Some(range_value) = range_value
        && let Some((mut range, context)) = cache.map_range(&path, range_value)
    {
        if let Some(full_range) = symbol
            .get("range")
            .and_then(|value| cache.map_range(&path, value))
        {
            range.end_line = full_range.0.end_line;
            range.end_column = full_range.0.end_column;
        }
        let signature = context.trim().chars().take(240).collect::<String>();
        output.push(symbol_from_kind(
            &name,
            symbol.get("kind").and_then(Value::as_u64).unwrap_or(0),
            &relative_path(root, &path),
            language,
            range,
            container.map(str::to_string),
            signature,
            0.0,
        ));
    }
    if let Some(children) = symbol.get("children").and_then(Value::as_array) {
        for child in children {
            collect_document_symbol(
                child,
                Some(&name),
                cache,
                root,
                file,
                language,
                output,
                limit,
            );
            if output.len() >= limit {
                break;
            }
        }
    }
}

pub(super) fn workspace_symbols_from_value(
    value: &Value,
    cache: &mut SourceCache,
    root: &Path,
    language: &str,
    limit: usize,
) -> Vec<CodeSymbol> {
    let Some(array) = value.as_array() else {
        return Vec::new();
    };
    array
        .iter()
        .filter_map(|symbol| {
            let location = symbol.get("location")?;
            let uri = location.get("uri").and_then(Value::as_str)?;
            let path = uri_to_path(root, uri)?;
            let range_value = location.get("range")?;
            let (range, context) = cache.map_range(&path, range_value)?;
            let name = symbol.get("name").and_then(Value::as_str).unwrap_or("?");
            Some(symbol_from_kind(
                name,
                symbol.get("kind").and_then(Value::as_u64).unwrap_or(0),
                &relative_path(root, &path),
                language,
                range,
                symbol
                    .get("containerName")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                context.trim().chars().take(240).collect(),
                0.0,
            ))
        })
        .take(limit)
        .collect()
}

pub(super) fn symbol_kind(kind: u64) -> &'static str {
    match kind {
        1 => "file",
        2 => "module",
        3 => "namespace",
        4 => "package",
        5 => "class",
        6 => "method",
        7 => "property",
        8 => "field",
        9 => "constructor",
        10 => "enum",
        11 => "interface",
        12 => "function",
        13 => "variable",
        14 => "constant",
        15 => "string",
        16 => "number",
        17 => "boolean",
        18 => "array",
        19 => "object",
        20 => "key",
        21 => "null",
        22 => "enum_member",
        23 => "struct",
        24 => "event",
        25 => "operator",
        26 => "type_parameter",
        _ => "symbol",
    }
}

pub(super) fn diagnostic_severity(severity: Option<u64>) -> &'static str {
    match severity {
        Some(1) => "error",
        Some(2) => "warning",
        Some(3) => "information",
        Some(4) => "hint",
        _ => "error",
    }
}

pub(super) fn diagnostics_from_items(
    items: &[Value],
    cache: &mut SourceCache,
    root: &Path,
    fallback_path: Option<&Path>,
    server: Option<&str>,
    limit: usize,
) -> Vec<CodeDiagnostic> {
    items
        .iter()
        .filter_map(|diagnostic| {
            let range_value = diagnostic.get("range")?;
            let path = diagnostic
                .get("uri")
                .and_then(Value::as_str)
                .and_then(|uri| uri_to_path(root, uri))
                .or_else(|| fallback_path.map(Path::to_path_buf))?;
            let (range, _) = cache.map_range(&path, range_value)?;
            Some(CodeDiagnostic {
                path: relative_path(root, &path),
                line: range.line,
                column: range.column,
                end_line: range.end_line,
                end_column: range.end_column,
                range,
                severity: diagnostic_severity(diagnostic.get("severity").and_then(Value::as_u64))
                    .to_string(),
                code: diagnostic.get("code").cloned(),
                source: diagnostic
                    .get("source")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                server: server.map(str::to_string),
                message: diagnostic
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(2_000)
                    .collect(),
                backend: "lsp".to_string(),
                confidence_score: LSP_CONFIDENCE_DIAGNOSTIC,
            })
        })
        .take(limit)
        .collect()
}

pub(super) fn diagnostics_from_pull(
    value: &Value,
    cache: &mut SourceCache,
    root: &Path,
    path: &Path,
    server: Option<&str>,
    limit: usize,
) -> Vec<CodeDiagnostic> {
    value
        .get("items")
        .and_then(Value::as_array)
        .map(|items| diagnostics_from_items(items, cache, root, Some(path), server, limit))
        .unwrap_or_default()
}

pub(super) fn diagnostics_from_publish(
    value: &Value,
    cache: &mut SourceCache,
    root: &Path,
    path: &Path,
    server: Option<&str>,
    limit: usize,
) -> Vec<CodeDiagnostic> {
    value
        .get("diagnostics")
        .and_then(Value::as_array)
        .map(|items| diagnostics_from_items(items, cache, root, Some(path), server, limit))
        .unwrap_or_default()
}

pub(super) fn hover_text(contents: &Value) -> String {
    let raw = match contents {
        Value::String(text) => text.clone(),
        Value::Object(object) => object
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::String(text) => text.clone(),
                Value::Object(object) => object
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                _ => String::new(),
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    };
    raw.chars().take(MAX_HOVER_CHARS).collect()
}

#[derive(Debug, Clone)]
pub(crate) struct DeclarationPosition {
    pub path: PathBuf,
    pub line: u64,
    pub column: u64,
    pub kind: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct SymbolScan {
    pub symbols: Vec<CodeSymbol>,
    pub method: String,
    pub status: Status,
}

#[derive(Debug, Clone)]
pub(crate) struct ReferenceScan {
    pub locations: Vec<CodeLocation>,
    pub declaration: Option<CodeLocation>,
    pub method: String,
    pub status: Status,
    pub truncated: bool,
    pub server: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct DiagnosticScan {
    pub diagnostics: Vec<CodeDiagnostic>,
    pub method: String,
    pub status: Status,
    pub truncated: bool,
    pub server: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct SymbolBatch {
    pub symbols: Vec<CodeSymbol>,
    pub attempts: Vec<LspAttempt>,
    pub status: Status,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ReferenceBatch {
    pub locations: Vec<CodeLocation>,
    pub declaration: Option<CodeLocation>,
    pub attempts: Vec<LspAttempt>,
    pub status: Status,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct DiagnosticBatch {
    pub diagnostics: Vec<CodeDiagnostic>,
    pub attempts: Vec<LspAttempt>,
    pub status: Status,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct FileSymbolBatch {
    pub symbols: Vec<CodeSymbol>,
    pub attempts: Vec<LspAttempt>,
    pub status: Status,
}

#[derive(Debug, Clone)]
pub(crate) struct LspAttempt {
    pub language: String,
    pub server: Option<String>,
    pub server_version: Option<String>,
    pub method: Option<String>,
    pub status: Status,
    pub message: Option<String>,
    pub install_hint: Option<String>,
}

impl LspAttempt {
    fn success(language: LspLanguage, info: &LspConnectionInfo, method: &str) -> Self {
        Self {
            language: language.id.to_string(),
            server: info.server.clone(),
            server_version: info.server_version.clone(),
            method: Some(method.to_string()),
            status: Status::Ok,
            message: None,
            install_hint: None,
        }
    }

    fn failure(language: LspLanguage, error: &LspAttemptError) -> Self {
        Self {
            language: language.id.to_string(),
            server: error.server().map(str::to_string),
            server_version: None,
            method: error.method().map(str::to_string),
            status: error.status(),
            message: Some(error.to_string()),
            install_hint: error.install_hint(),
        }
    }

    pub(crate) fn to_backend_attempt(&self) -> BackendAttempt {
        BackendAttempt {
            language: self.language.clone(),
            server: self.server.clone(),
            method: self.method.clone(),
            status: self.status.as_str().to_string(),
            message: self.message.clone(),
            install_hint: self.install_hint.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) enum LspAttemptError {
    Unavailable {
        language: String,
        display: String,
        message: String,
        install_hint: Option<String>,
        searched: Vec<String>,
    },
    Unsupported {
        language: String,
        display: String,
        server: Option<String>,
        method: String,
        capabilities: LspCapabilities,
    },
    Failed {
        language: String,
        display: String,
        server: Option<String>,
        error: Box<LspError>,
    },
    NoLanguage {
        supported: Vec<String>,
    },
}

impl LspAttemptError {
    pub(crate) fn status(&self) -> Status {
        match self {
            Self::Unavailable { .. } | Self::NoLanguage { .. } => Status::Unavailable,
            Self::Unsupported { .. } => Status::Unsupported,
            Self::Failed { error, .. } => error.status(),
        }
    }

    pub(crate) fn is_preempted(&self) -> bool {
        matches!(self, Self::Failed { error, .. } if error.is_preempted())
    }

    pub(crate) fn reason(&self) -> &'static str {
        match self {
            Self::Unavailable { .. } => "lsp_unavailable",
            Self::Unsupported { .. } => "lsp_unsupported_method",
            Self::Failed { error, .. } => error.reason(),
            Self::NoLanguage { .. } => "lsp_unsupported_language",
        }
    }

    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::Unavailable { .. } => "LSP_UNAVAILABLE",
            Self::Unsupported { .. } => "LSP_METHOD_UNAVAILABLE",
            Self::Failed { error, .. } => error.code(),
            Self::NoLanguage { .. } => "LSP_UNAVAILABLE",
        }
    }

    pub(crate) fn install_hint(&self) -> Option<String> {
        match self {
            Self::Unavailable { install_hint, .. } => install_hint.clone(),
            Self::Failed { .. } | Self::Unsupported { .. } | Self::NoLanguage { .. } => None,
        }
    }

    pub(crate) fn language(&self) -> Option<&str> {
        match self {
            Self::Unavailable { language, .. }
            | Self::Unsupported { language, .. }
            | Self::Failed { language, .. } => Some(language),
            Self::NoLanguage { .. } => None,
        }
    }

    pub(crate) fn server(&self) -> Option<&str> {
        match self {
            Self::Unsupported { server, .. } | Self::Failed { server, .. } => server.as_deref(),
            Self::Unavailable { .. } | Self::NoLanguage { .. } => None,
        }
    }

    pub(crate) fn method(&self) -> Option<&str> {
        match self {
            Self::Unsupported { method, .. } => Some(method),
            Self::Failed { .. } | Self::Unavailable { .. } | Self::NoLanguage { .. } => None,
        }
    }

    pub(crate) fn capabilities(&self) -> Option<&LspCapabilities> {
        match self {
            Self::Unsupported { capabilities, .. } => Some(capabilities),
            _ => None,
        }
    }

    pub(crate) fn searched(&self) -> Vec<String> {
        match self {
            Self::Unavailable { searched, .. } => searched.clone(),
            _ => Vec::new(),
        }
    }

    pub(crate) fn attempt(&self) -> BackendAttempt {
        BackendAttempt {
            language: self.language().unwrap_or("unknown").to_string(),
            server: self.server().map(str::to_string),
            method: self.method().map(str::to_string),
            status: self.status().as_str().to_string(),
            message: Some(self.to_string()),
            install_hint: self.install_hint(),
        }
    }

    /// Prefer a missing-install explanation over a timeout from another
    /// language when several languages were attempted.
    pub(crate) fn merge(errors: Vec<LspAttemptError>) -> Self {
        if errors.is_empty() {
            return Self::NoLanguage {
                supported: all_languages()
                    .iter()
                    .map(|language| language.id.to_string())
                    .collect(),
            };
        }
        if let Some(error) = errors.iter().find(|error| error.is_preempted()) {
            return error.clone();
        }
        if let Some(error) = errors.iter().find(|error| {
            matches!(
                error,
                Self::Unavailable {
                    install_hint: Some(_),
                    ..
                }
            )
        }) {
            return error.clone();
        }
        if errors
            .iter()
            .all(|error| matches!(error, Self::NoLanguage { .. }))
        {
            return errors.into_iter().next().unwrap_or(Self::NoLanguage {
                supported: Vec::new(),
            });
        }
        errors.into_iter().next().unwrap_or(Self::NoLanguage {
            supported: Vec::new(),
        })
    }
}

impl std::fmt::Display for LspAttemptError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable {
                display, message, ..
            } => write!(formatter, "{display}: {message}"),
            Self::Unsupported {
                display,
                server,
                method,
                ..
            } => write!(
                formatter,
                "{display} language server ({}) does not support {method}",
                server.as_deref().unwrap_or("unknown")
            ),
            Self::Failed { display, error, .. } => write!(formatter, "{display}: {error}"),
            Self::NoLanguage { supported } => write!(
                formatter,
                "no supported language server mapping; supported languages: {}",
                supported.join(", ")
            ),
        }
    }
}

impl std::error::Error for LspAttemptError {}

pub(super) fn attempt_error_from_connect(
    _language: LspLanguage,
    error: LspConnectError,
) -> LspAttemptError {
    match error {
        LspConnectError::NotInstalled {
            language: id,
            display,
            hint,
            searched,
        } => LspAttemptError::Unavailable {
            language: id,
            display,
            message: "no language server is installed".to_string(),
            install_hint: Some(hint),
            searched: searched
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect(),
        },
        LspConnectError::StartFailed {
            language: id,
            display,
            program,
            message,
        } => LspAttemptError::Failed {
            language: id,
            display,
            server: Some(program),
            error: Box::new(LspError::Message(format!("failed to start: {message}"))),
        },
        LspConnectError::Cooldown {
            language: id,
            display,
            retry_after_secs,
            message,
        } => LspAttemptError::Unavailable {
            language: id,
            display,
            message: format!(
                "language server recently failed to start and is cooling down for {retry_after_secs}s: {message}"
            ),
            install_hint: None,
            searched: Vec::new(),
        },
    }
}

pub(super) fn attempt_error_from_lsp(
    language: LspLanguage,
    info: &LspConnectionInfo,
    error: LspError,
) -> LspAttemptError {
    LspAttemptError::Failed {
        language: language.id.to_string(),
        display: language.display.to_string(),
        server: info.server.clone(),
        error: Box::new(error),
    }
}

async fn connect_for_language(
    context: &ToolContext,
    language: LspLanguage,
    allow_spawn: bool,
) -> Result<LspConnection, LspAttemptError> {
    if allow_spawn {
        return connect(context, language)
            .await
            .map_err(|error| attempt_error_from_connect(language, error));
    }
    running_connection(context, language).ok_or_else(|| LspAttemptError::Unavailable {
        language: language.id.to_string(),
        display: language.display.to_string(),
        message: "no running language server; auto enrichment does not spawn one".to_string(),
        install_hint: Some(language.install_hint.to_string()),
        searched: language
            .candidates
            .iter()
            .map(|(program, _)| (*program).to_string())
            .collect(),
    })
}

pub(super) fn unsupported(
    language: LspLanguage,
    info: &LspConnectionInfo,
    method: &str,
) -> LspAttemptError {
    LspAttemptError::Unsupported {
        language: language.id.to_string(),
        display: language.display.to_string(),
        server: info.server.clone(),
        method: method.to_string(),
        capabilities: info.capabilities.clone(),
    }
}

pub(crate) async fn symbols_on_connection(
    connection: &LspConnection,
    query: &str,
    scope_files: &[PathBuf],
    limit: usize,
) -> Result<SymbolScan, LspError> {
    let info = connection.info();
    let root = connection.root();
    let mut cache = SourceCache::with_encoding(&root, info.capabilities.position_encoding);
    if info.capabilities.workspace_symbols {
        match connection
            .request("workspace/symbol", json!({"query": query}))
            .await
        {
            Ok(value) => {
                let mut symbols = workspace_symbols_from_value(
                    &value,
                    &mut cache,
                    &root,
                    &info.display_language,
                    MAX_SYMBOLS,
                );
                for symbol in &mut symbols {
                    symbol.score = score_name_match(&symbol.name, query);
                    symbol.language = info.display_language.clone();
                }
                if !query.trim().is_empty() {
                    symbols.retain(|symbol| symbol.score > 0.0);
                }
                let (symbols, truncated) = prepare_symbols(symbols, Some(query), limit);
                let _ = truncated;
                return Ok(SymbolScan {
                    symbols,
                    method: "workspace/symbol".to_string(),
                    status: Status::Ok,
                });
            }
            Err(error) if error.is_method_not_found() => {
                // Fall through to document symbols when a server advertises
                // workspace symbols but rejects the method.
            }
            Err(error) => return Err(error),
        }
    }
    if info.capabilities.document_symbols && !scope_files.is_empty() {
        let (symbols, truncated) =
            document_symbols_on_connection(connection, scope_files, MAX_SYMBOLS).await?;
        let symbols = symbols
            .into_iter()
            .filter(|symbol| query.trim().is_empty() || score_name_match(&symbol.name, query) > 0.0)
            .map(|mut symbol| {
                symbol.score = score_name_match(&symbol.name, query);
                symbol
            })
            .collect::<Vec<_>>();
        let (symbols, _) = prepare_symbols(symbols, Some(query), limit);
        let _ = truncated;
        return Ok(SymbolScan {
            symbols,
            method: "textDocument/documentSymbol".to_string(),
            status: Status::Partial,
        });
    }
    Err(LspError::Rpc {
        code: -32601,
        message: "workspace/symbol and textDocument/documentSymbol are unavailable".to_string(),
        data: None,
    })
}

async fn document_symbols_on_connection(
    connection: &LspConnection,
    files: &[PathBuf],
    limit: usize,
) -> Result<(Vec<CodeSymbol>, bool), LspError> {
    let info = connection.info();
    let root = connection.root();
    let mut cache = SourceCache::with_encoding(&root, info.capabilities.position_encoding);
    let mut symbols = Vec::new();
    let mut truncated = files.len() > MAX_DOCUMENT_SYMBOL_FILES;
    for file in files.iter().take(MAX_DOCUMENT_SYMBOL_FILES) {
        if symbols.len() >= limit {
            truncated = true;
            break;
        }
        let document = connection.open_document(file).await?;
        let value = connection
            .request(
                "textDocument/documentSymbol",
                json!({"textDocument": {"uri": document.uri}}),
            )
            .await?;
        let remaining = limit.saturating_sub(symbols.len());
        let mut file_symbols = document_symbols_from_value(
            &value,
            &mut cache,
            &root,
            file,
            &info.display_language,
            remaining,
        );
        for symbol in &mut file_symbols {
            symbol.language = info.display_language.clone();
        }
        symbols.extend(file_symbols);
    }
    let (mut symbols, capped) = prepare_symbols(symbols, None, limit);
    truncated |= capped;
    symbols.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.column.cmp(&right.column))
    });
    Ok((symbols, truncated))
}

pub(crate) async fn references_on_connection(
    connection: &LspConnection,
    declaration: &DeclarationPosition,
    include_declaration: bool,
    limit: usize,
) -> Result<ReferenceScan, LspError> {
    let info = connection.info();
    let (line, character) = position_for(
        &declaration.path,
        declaration.line,
        declaration.column,
        info.capabilities.position_encoding,
    )
    .map_err(|error| LspError::Message(error.to_string()))?;
    let document = connection.open_document(&declaration.path).await?;
    let position = json!({"line": line, "character": character});
    let root = connection.root();
    let mut cache = SourceCache::with_encoding(&root, info.capabilities.position_encoding);
    let mut declaration_location = None;
    if info.capabilities.definition
        && let Ok(value) = connection
            .request(
                "textDocument/definition",
                json!({"textDocument": {"uri": document.uri}, "position": position}),
            )
            .await
    {
        declaration_location = locations_from_value(&mut cache, &root, &value, 1)
            .into_iter()
            .next();
        if let Some(location) = &mut declaration_location {
            location.is_definition = true;
            location.kind = declaration.kind.clone();
        }
    }
    if !info.capabilities.references {
        if let Some(location) = declaration_location {
            let (locations, truncated) = prepare_locations(vec![location.clone()], limit);
            return Ok(ReferenceScan {
                locations,
                declaration: Some(location),
                method: "textDocument/definition".to_string(),
                status: Status::Partial,
                truncated,
                server: info.server.clone(),
            });
        }
        return Err(LspError::Rpc {
            code: -32601,
            message: "textDocument/references is unavailable".to_string(),
            data: None,
        });
    }
    let value = connection
        .request(
            "textDocument/references",
            json!({
                "textDocument": {"uri": document.uri},
                "position": position,
                "context": {"includeDeclaration": include_declaration},
            }),
        )
        .await?;
    let mut locations = locations_from_value(&mut cache, &root, &value, MAX_LOCATIONS);
    for location in &mut locations {
        location.kind = declaration.kind.clone();
        location.confidence_score = LSP_CONFIDENCE_REFERENCE;
        if let Some(declaration_location) = &declaration_location {
            location.is_definition = location.path == declaration_location.path
                && location.line == declaration_location.line
                && location.column == declaration_location.column;
        }
    }
    let (locations, truncated) = prepare_locations(locations, limit);
    Ok(ReferenceScan {
        locations,
        declaration: declaration_location,
        method: "textDocument/references".to_string(),
        status: Status::Ok,
        truncated,
        server: info.server.clone(),
    })
}

pub(crate) async fn diagnostics_on_connection(
    connection: &LspConnection,
    files: &[PathBuf],
    limit: usize,
) -> Result<DiagnosticScan, LspError> {
    let info = connection.info();
    let root = connection.root();
    let deadline = Instant::now() + Duration::from_secs(LSP_DIAGNOSTIC_TOTAL_SECS);
    let mut cache = SourceCache::with_encoding(&root, info.capabilities.position_encoding);
    let mut documents = Vec::new();
    let mut diagnostics = Vec::new();
    let mut truncated = false;
    for file in files.iter().take(MAX_DIAGNOSTIC_FILES) {
        if Instant::now() >= deadline {
            truncated = true;
            break;
        }
        match connection.open_document(file).await {
            Ok(document) => documents.push((file.clone(), document)),
            Err(LspError::Message(_)) => continue,
            Err(error) => return Err(error),
        }
    }
    if documents.len() < files.len().min(MAX_DIAGNOSTIC_FILES) {
        truncated = true;
    }
    if info.capabilities.pull_diagnostics {
        let method = "textDocument/diagnostic".to_string();
        let mut pull_failed = false;
        for (path, document) in &documents {
            if Instant::now() >= deadline {
                truncated = true;
                break;
            }
            let value = connection
                .request_with_timeout(
                    "textDocument/diagnostic",
                    json!({
                        "textDocument": {"uri": document.uri},
                        "identifier": null,
                        "previousResultId": null,
                    }),
                    Duration::from_secs(LSP_DIAGNOSTIC_REQUEST_SECS),
                )
                .await;
            match value {
                Ok(value) => {
                    let remaining = limit.saturating_sub(diagnostics.len()).max(1);
                    diagnostics.extend(diagnostics_from_pull(
                        &value,
                        &mut cache,
                        &root,
                        path,
                        info.server.as_deref(),
                        remaining,
                    ));
                    connection.store_pull(&document.uri, value);
                }
                Err(error) if error.is_method_not_found() => {
                    pull_failed = true;
                    break;
                }
                Err(LspError::Timeout { .. }) => {
                    let summary = prepare_diagnostics(diagnostics, limit);
                    let status = if summary.total > 0 {
                        Status::Partial
                    } else {
                        Status::Timeout
                    };
                    return Ok(DiagnosticScan {
                        diagnostics: summary
                            .groups
                            .into_iter()
                            .flat_map(|group| group.diagnostics)
                            .collect(),
                        method,
                        status,
                        truncated: true,
                        server: info.server.clone(),
                    });
                }
                Err(error) => return Err(error),
            }
        }
        if !pull_failed {
            let summary = prepare_diagnostics(diagnostics, limit);
            let capped = summary.truncated;
            return Ok(DiagnosticScan {
                diagnostics: summary
                    .groups
                    .into_iter()
                    .flat_map(|group| group.diagnostics)
                    .collect(),
                method,
                status: if truncated || capped {
                    Status::Partial
                } else {
                    Status::Ok
                },
                truncated: truncated || capped,
                server: info.server.clone(),
            });
        }
        diagnostics.clear();
    }
    let method = "textDocument/publishDiagnostics".to_string();
    let mut missing = Vec::new();
    for (path, document) in &documents {
        if let Some(diagnostic) = connection.published_diagnostic(&document.uri) {
            let fresh = match diagnostic.version {
                Some(version) => version >= document.version,
                None => true,
            };
            if fresh {
                diagnostics.extend(diagnostics_from_publish(
                    &diagnostic.params,
                    &mut cache,
                    &root,
                    path,
                    info.server.as_deref(),
                    limit,
                ));
                continue;
            }
        }
        missing.push(document.clone());
    }
    let mut timed_out = false;
    if !missing.is_empty() {
        let published = connection
            .wait_for_publish(&missing, Duration::from_millis(LSP_DIAGNOSTIC_WAIT_MS))
            .await;
        if published.len() < missing.len() {
            timed_out = true;
        }
        for (document, value) in published {
            let path = documents
                .iter()
                .find(|(_, candidate)| candidate.uri == document.uri)
                .map(|(path, _)| path.clone())
                .unwrap_or_else(|| root.clone());
            diagnostics.extend(diagnostics_from_publish(
                &value,
                &mut cache,
                &root,
                &path,
                info.server.as_deref(),
                limit,
            ));
        }
    }
    let summary = prepare_diagnostics(diagnostics, limit);
    let capped = summary.truncated;
    let status = if timed_out {
        if summary.total > 0 {
            Status::Partial
        } else {
            Status::Timeout
        }
    } else if capped {
        Status::Partial
    } else {
        Status::Ok
    };
    Ok(DiagnosticScan {
        diagnostics: summary
            .groups
            .into_iter()
            .flat_map(|group| group.diagnostics)
            .collect(),
        method,
        status,
        truncated: timed_out || capped,
        server: info.server.clone(),
    })
}

pub(super) async fn search_symbols_in_language(
    context: &ToolContext,
    language: LspLanguage,
    query: &str,
    scope_files: &[PathBuf],
    limit: usize,
    allow_spawn: bool,
) -> Result<(Vec<CodeSymbol>, LspAttempt), LspAttemptError> {
    let mut attempt = 0usize;
    loop {
        let connection = connect_for_language(context, language, allow_spawn).await?;
        let info = connection.info();
        let capabilities = info.capabilities.clone();
        if !capabilities.workspace_symbols
            && !(capabilities.document_symbols && !scope_files.is_empty())
        {
            return Err(unsupported(language, &info, "workspace/symbol"));
        }
        match symbols_on_connection(&connection, query, scope_files, limit).await {
            Ok(scan) => {
                return Ok((
                    scan.symbols,
                    LspAttempt {
                        language: language.id.to_string(),
                        server: info.server.clone(),
                        server_version: info.server_version.clone(),
                        method: Some(scan.method),
                        status: scan.status,
                        message: None,
                        install_hint: None,
                    },
                ));
            }
            Err(error) if error.is_transport() && attempt < RESTART_ATTEMPTS => {
                match restart_language(context, language).await {
                    Ok(_) => attempt += 1,
                    Err(error) => return Err(attempt_error_from_connect(language, error)),
                }
            }
            Err(error) => return Err(attempt_error_from_lsp(language, &info, error)),
        }
    }
}

async fn references_in_language(
    context: &ToolContext,
    language: LspLanguage,
    declaration: &DeclarationPosition,
    include_declaration: bool,
    limit: usize,
) -> Result<ReferenceScan, LspAttemptError> {
    let mut attempt = 0usize;
    loop {
        let connection = connect_for_language(context, language, true).await?;
        let info = connection.info();
        if !info.capabilities.references && !info.capabilities.definition {
            return Err(unsupported(language, &info, "textDocument/references"));
        }
        match references_on_connection(&connection, declaration, include_declaration, limit).await {
            Ok(mut scan) => {
                scan.locations = scan
                    .locations
                    .into_iter()
                    .map(|mut location| {
                        location.kind = declaration.kind.clone();
                        location
                    })
                    .collect();
                return Ok(scan);
            }
            Err(error) if error.is_transport() && attempt < RESTART_ATTEMPTS => {
                match restart_language(context, language).await {
                    Ok(_) => attempt += 1,
                    Err(error) => return Err(attempt_error_from_connect(language, error)),
                }
            }
            Err(error) => return Err(attempt_error_from_lsp(language, &info, error)),
        }
    }
}

async fn diagnostics_in_language(
    context: &ToolContext,
    language: LspLanguage,
    files: &[PathBuf],
    limit: usize,
) -> Result<DiagnosticScan, LspAttemptError> {
    let mut attempt = 0usize;
    loop {
        let connection = connect_for_language(context, language, true).await?;
        let info = connection.info();
        match diagnostics_on_connection(&connection, files, limit).await {
            Ok(scan) => return Ok(scan),
            Err(error) if error.is_transport() && attempt < RESTART_ATTEMPTS => {
                match restart_language(context, language).await {
                    Ok(_) => attempt += 1,
                    Err(error) => return Err(attempt_error_from_connect(language, error)),
                }
            }
            Err(error) => return Err(attempt_error_from_lsp(language, &info, error)),
        }
    }
}

pub(crate) async fn search_symbols(
    context: &ToolContext,
    languages: &[LspLanguage],
    query: &str,
    scope_files: &[PathBuf],
    limit: usize,
    allow_spawn: bool,
) -> Result<SymbolBatch, LspAttemptError> {
    if languages.is_empty() {
        return Err(LspAttemptError::NoLanguage {
            supported: all_languages()
                .iter()
                .map(|language| language.id.to_string())
                .collect(),
        });
    }
    let mut symbols = Vec::new();
    let mut attempts = Vec::new();
    let mut errors = Vec::new();
    let mut truncated = false;
    for language in languages.iter().take(MAX_LANGUAGES_PER_QUERY) {
        let files = scope_files
            .iter()
            .filter(|file| {
                language_for_path(file).is_some_and(|candidate| candidate.id == language.id)
            })
            .cloned()
            .collect::<Vec<_>>();
        match search_symbols_in_language(context, *language, query, &files, limit, allow_spawn)
            .await
        {
            Ok((mut found, attempt)) => {
                symbols.append(&mut found);
                attempts.push(attempt);
            }
            Err(error) => {
                attempts.push(LspAttempt::failure(*language, &error));
                errors.push(error);
            }
        }
    }
    if attempts.iter().all(|attempt| !attempt.status.is_success()) {
        return Err(LspAttemptError::merge(errors));
    }
    let any_success = attempts.iter().any(|attempt| attempt.status.is_success());
    let any_failure = attempts.iter().any(|attempt| !attempt.status.is_success());
    let (symbols, capped) = prepare_symbols(symbols, Some(query), limit);
    truncated |= capped;
    Ok(SymbolBatch {
        symbols,
        status: if any_success && any_failure {
            Status::Partial
        } else {
            attempts
                .iter()
                .find(|attempt| attempt.status.is_success())
                .map(|attempt| attempt.status)
                .unwrap_or(Status::Partial)
        },
        attempts,
        truncated,
    })
}

pub(crate) async fn find_references(
    context: &ToolContext,
    declaration: &DeclarationPosition,
    include_declaration: bool,
    limit: usize,
) -> Result<ReferenceBatch, LspAttemptError> {
    let Some(language) = language_for_path(&declaration.path) else {
        return Err(LspAttemptError::NoLanguage {
            supported: all_languages()
                .iter()
                .map(|language| language.id.to_string())
                .collect(),
        });
    };
    match references_in_language(context, language, declaration, include_declaration, limit).await {
        Ok(scan) => {
            let attempt = LspAttempt {
                language: language.id.to_string(),
                server: scan.server.clone(),
                server_version: None,
                method: Some(scan.method.clone()),
                status: scan.status,
                message: None,
                install_hint: None,
            };
            Ok(ReferenceBatch {
                locations: scan.locations,
                declaration: scan.declaration,
                attempts: vec![attempt],
                status: scan.status,
                truncated: scan.truncated,
            })
        }
        Err(error) => Err(error),
    }
}

/// Exact references from an already-running language server. This never spawns
/// a server, so deterministic impact mapping cannot turn into hidden process
/// startup. Callers label an unavailable result and continue lexically.
pub(crate) async fn find_references_without_spawn(
    context: &ToolContext,
    declaration: &DeclarationPosition,
    include_declaration: bool,
    limit: usize,
) -> Result<ReferenceBatch, LspAttemptError> {
    let Some(language) = language_for_path(&declaration.path) else {
        return Err(LspAttemptError::NoLanguage {
            supported: all_languages()
                .iter()
                .map(|language| language.id.to_string())
                .collect(),
        });
    };
    let connection = connect_for_language(context, language, false).await?;
    let info = connection.info();
    if !info.capabilities.references && !info.capabilities.definition {
        return Err(unsupported(language, &info, "textDocument/references"));
    }
    let scan = references_on_connection(&connection, declaration, include_declaration, limit)
        .await
        .map_err(|error| attempt_error_from_lsp(language, &info, error))?;
    Ok(ReferenceBatch {
        locations: scan
            .locations
            .into_iter()
            .map(|mut location| {
                location.kind = declaration.kind.clone();
                location
            })
            .collect(),
        declaration: scan.declaration,
        attempts: vec![LspAttempt {
            language: language.id.to_string(),
            server: scan.server.clone(),
            server_version: info.server_version.clone(),
            method: Some(scan.method.clone()),
            status: scan.status,
            message: None,
            install_hint: None,
        }],
        status: scan.status,
        truncated: scan.truncated,
    })
}

pub(crate) async fn collect_diagnostics(
    context: &ToolContext,
    files: &[PathBuf],
    limit: usize,
) -> Result<DiagnosticBatch, LspAttemptError> {
    let languages = languages_for_files(files, MAX_LANGUAGES_PER_QUERY);
    if languages.is_empty() {
        return Err(LspAttemptError::NoLanguage {
            supported: all_languages()
                .iter()
                .map(|language| language.id.to_string())
                .collect(),
        });
    }
    let mut diagnostics = Vec::new();
    let mut attempts = Vec::new();
    let mut errors = Vec::new();
    let mut truncated = false;
    for language in &languages {
        let scoped = files
            .iter()
            .filter(|file| {
                language_for_path(file).is_some_and(|candidate| candidate.id == language.id)
            })
            .cloned()
            .collect::<Vec<_>>();
        match diagnostics_in_language(context, *language, &scoped, limit).await {
            Ok(scan) => {
                let success = scan.status.is_success();
                diagnostics.extend(scan.diagnostics);
                truncated |= scan.truncated;
                attempts.push(LspAttempt {
                    language: language.id.to_string(),
                    server: scan.server.clone(),
                    server_version: None,
                    method: Some(scan.method),
                    status: scan.status,
                    message: None,
                    install_hint: None,
                });
                if !success {
                    errors.push(LspAttemptError::Failed {
                        language: language.id.to_string(),
                        display: language.display.to_string(),
                        server: scan.server,
                        error: Box::new(LspError::Timeout {
                            method: "textDocument/publishDiagnostics".to_string(),
                            secs: LSP_DIAGNOSTIC_WAIT_MS / 1_000,
                        }),
                    });
                }
            }
            Err(error) => {
                attempts.push(LspAttempt::failure(*language, &error));
                errors.push(error);
            }
        }
    }
    if attempts.iter().all(|attempt| !attempt.status.is_success()) {
        return Err(LspAttemptError::merge(errors));
    }
    let summary = prepare_diagnostics(diagnostics, limit);
    let capped = summary.truncated;
    Ok(DiagnosticBatch {
        diagnostics: summary
            .groups
            .into_iter()
            .flat_map(|group| group.diagnostics)
            .collect(),
        status: if attempts.iter().any(|attempt| !attempt.status.is_success()) || capped {
            Status::Partial
        } else {
            Status::Ok
        },
        attempts,
        truncated: truncated || capped,
    })
}

pub(crate) async fn collect_file_symbols(
    context: &ToolContext,
    files: &[PathBuf],
    limit: usize,
    allow_spawn: bool,
) -> Result<FileSymbolBatch, LspAttemptError> {
    let languages = languages_for_files(files, MAX_LANGUAGES_PER_QUERY);
    if languages.is_empty() {
        return Err(LspAttemptError::NoLanguage {
            supported: all_languages()
                .iter()
                .map(|language| language.id.to_string())
                .collect(),
        });
    }
    let mut symbols = Vec::new();
    let mut attempts = Vec::new();
    let mut errors = Vec::new();
    let mut truncated = false;
    for language in &languages {
        let scoped = files
            .iter()
            .filter(|file| {
                language_for_path(file).is_some_and(|candidate| candidate.id == language.id)
            })
            .take(MAX_DOCUMENT_SYMBOL_FILES)
            .cloned()
            .collect::<Vec<_>>();
        let connection = match connect_for_language(context, *language, allow_spawn).await {
            Ok(connection) => connection,
            Err(error) => {
                attempts.push(LspAttempt::failure(*language, &error));
                errors.push(error);
                continue;
            }
        };
        let info = connection.info();
        if !info.capabilities.document_symbols {
            let error = unsupported(*language, &info, "textDocument/documentSymbol");
            attempts.push(LspAttempt::failure(*language, &error));
            errors.push(error);
            continue;
        }
        match document_symbols_on_connection(&connection, &scoped, limit).await {
            Ok((found, capped)) => {
                truncated |= capped;
                symbols.extend(found);
                attempts.push(LspAttempt::success(
                    *language,
                    &info,
                    "textDocument/documentSymbol",
                ));
            }
            Err(error) => {
                let error = attempt_error_from_lsp(*language, &info, error);
                attempts.push(LspAttempt::failure(*language, &error));
                errors.push(error);
            }
        }
    }
    if attempts.iter().all(|attempt| !attempt.status.is_success()) {
        return Err(LspAttemptError::merge(errors));
    }
    let (symbols, capped) = prepare_symbols(symbols, None, limit);
    Ok(FileSymbolBatch {
        symbols,
        status: if attempts.iter().any(|attempt| !attempt.status.is_success())
            || capped
            || truncated
        {
            Status::Partial
        } else {
            Status::Ok
        },
        attempts,
    })
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct LspStatusEntry {
    pub language: String,
    pub display: String,
    pub server: Option<String>,
    pub installed: bool,
    pub running: bool,
    pub capabilities: Vec<String>,
    pub install_hint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct LspStatusReport {
    pub root: String,
    pub languages: Vec<LspStatusEntry>,
    pub running: usize,
    pub installed: usize,
}

/// Non-spawning status used by the CLI/daemon. It only checks `PATH` and the
/// in-process registry; it never starts a server.
pub(crate) fn status_report(root: &Path) -> LspStatusReport {
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let now = Instant::now();
    let servers = registry()
        .lock()
        .map(|servers| {
            servers
                .iter()
                .filter(|(key, _)| key.root == canonical)
                .map(|(key, server)| (key.language.clone(), server.clone()))
                .collect::<HashMap<_, _>>()
        })
        .unwrap_or_default();
    let mut languages = Vec::new();
    let mut running = 0usize;
    let mut installed = 0usize;
    for language in LANGUAGES.iter().take(MAX_STATUS_LANGUAGES) {
        let server = servers.get(language.id);
        let alive = server.is_some_and(|server| server.alive.load(Ordering::SeqCst));
        if alive {
            running += 1;
        }
        let candidate = discover_server(*language);
        let available = alive || candidate.is_some();
        if available {
            installed += 1;
        }
        let (capabilities, name, idle_secs) = match server {
            Some(server) if alive => (
                server
                    .capabilities
                    .names()
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                server
                    .server_info
                    .as_ref()
                    .map(|info| info.name.clone())
                    .or_else(|| candidate.as_ref().map(|(program, _)| program.clone())),
                server
                    .last_used
                    .lock()
                    .ok()
                    .map(|last| now.duration_since(*last).as_secs()),
            ),
            _ => (
                Vec::new(),
                candidate.as_ref().map(|(program, _)| program.clone()),
                None,
            ),
        };
        languages.push(LspStatusEntry {
            language: language.id.to_string(),
            display: language.display.to_string(),
            server: name,
            installed: available,
            running: alive,
            capabilities,
            install_hint: language.install_hint.to_string(),
            idle_secs,
        });
    }
    LspStatusReport {
        root: canonical.to_string_lossy().to_string(),
        languages,
        running,
        installed,
    }
}

pub(super) fn unavailable_output(error: &LspAttemptError, action: &str) -> ToolOutput {
    let status = error.status();
    let mut structured = json!({
        "action": action,
        "code": error.code(),
        "status": status.as_str(),
        "source": "lsp",
        "confidence": "lsp",
        "confidence_score": 0.0,
        "message": error.to_string(),
        "fallback_reason": error.reason(),
        "searched": error.searched(),
        "supported_languages": all_languages().iter().map(|language| language.id).collect::<Vec<_>>(),
    });
    if let Some(language) = error.language() {
        structured["language"] = json!(language);
    }
    if let Some(server) = error.server() {
        structured["language_server"] = json!(server);
    }
    if let Some(hint) = error.install_hint() {
        structured["install_hint"] = json!(hint);
    }
    if let Some(capabilities) = error.capabilities() {
        structured["capabilities"] = capabilities.summary();
    }
    ToolOutput::error_structured(error.to_string(), structured)
}

#[async_trait]
impl AgentTool for LspQuery {
    fn name(&self) -> &'static str {
        "lsp_query"
    }

    fn description(&self) -> &'static str {
        "Query an installed language server for definitions, references, hover, document/workspace symbols, diagnostics, capabilities, or status. Never installs a server; missing servers return LSP_UNAVAILABLE with an install hint."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["definition", "references", "hover", "symbols", "workspace_symbols", "diagnostics", "capabilities", "status"]},
                "path": {"type": "string", "description": "File path relative to the worktree root"},
                "language": {"type": "string", "description": "Optional language id for workspace_symbols or capabilities"},
                "line": {"type": "integer", "minimum": 1, "description": "1-based line"},
                "column": {"type": "integer", "minimum": 1, "description": "1-based character column"},
                "query": {"type": "string", "description": "Workspace symbol query"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 500, "description": "Default 100"},
                "include_declaration": {"type": "boolean", "description": "References include the declaration; default true"}
            },
            "required": ["action"]
        })
    }

    async fn execute(&self, context: &ToolContext, input: Value) -> Result<ToolOutput> {
        let action = input
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("action is required"))?;
        let limit = input
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(100)
            .clamp(1, MAX_SYMBOLS as u64) as usize;
        if action == "status" {
            let report = status_report(&context.root);
            let mut structured = json!({
                "action": "status",
                "root": report.root,
                "languages": report.languages,
                "running": report.running,
                "installed": report.installed,
                "supported_languages": all_languages().iter().map(|language| language.id).collect::<Vec<_>>(),
            });
            Backend::lsp("unknown", None, "status", Status::Ok)
                .with_score(1.0)
                .apply(&mut structured);
            return Ok(ToolOutput::ok_structured(
                format!(
                    "{} language servers running · {} installed",
                    report.running, report.installed
                ),
                structured,
            ));
        }
        let path = input.get("path").and_then(Value::as_str);
        let language_hint = input.get("language").and_then(Value::as_str);
        if !matches!(action, "workspace_symbols" | "capabilities" | "status") && path.is_none() {
            return Ok(ToolOutput::error_structured(
                "path is required for this LSP action",
                json!({"code": "INVALID_ARGUMENT", "action": action}),
            ));
        }
        let file = if let Some(path) = path {
            let file = safe_existing_path(&context.root, path)?;
            if !file.is_file() {
                return Ok(ToolOutput::error_structured(
                    "LSP path must be a file",
                    json!({"code": "INVALID_ARGUMENT", "path": path}),
                ));
            }
            Some(file)
        } else {
            None
        };
        let language = if let Some(file) = &file {
            language_for_path(file)
        } else if let Some(language) = language_hint {
            language_by_name(language)
        } else {
            first_source_file(&context.root).and_then(|path| language_for_path(&path))
        };
        let Some(language) = language else {
            let error = LspAttemptError::NoLanguage {
                supported: all_languages()
                    .iter()
                    .map(|language| language.id.to_string())
                    .collect(),
            };
            return Ok(unavailable_output(&error, action));
        };
        let connection = match connect(context, language).await {
            Ok(connection) => connection,
            Err(error) => {
                let error = attempt_error_from_connect(language, error);
                return Ok(unavailable_output(&error, action));
            }
        };
        let info = connection.info();
        if action == "capabilities" {
            let mut structured = json!({
                "action": "capabilities",
                "language": info.language,
                "language_server": info.server,
                "language_server_version": info.server_version,
                "capabilities": info.capabilities.summary(),
                "methods": info.capabilities.names(),
            });
            Backend::lsp(
                &info.language,
                info.server.as_deref(),
                "initialize",
                Status::Ok,
            )
            .with_score(1.0)
            .apply(&mut structured);
            return Ok(ToolOutput::ok_structured(
                format!(
                    "{} · {} · {}",
                    info.server.as_deref().unwrap_or("language server"),
                    info.language,
                    info.capabilities.names().join(", ")
                ),
                structured,
            ));
        }
        let result: Result<(Value, String, Status, String), LspAttemptError> = match action {
            "definition" | "references" | "hover" => {
                let method = match action {
                    "definition" => "textDocument/definition",
                    "references" => "textDocument/references",
                    "hover" => "textDocument/hover",
                    _ => unreachable!(),
                };
                if !info.capabilities.supports(method) {
                    return Ok(unavailable_output(
                        &unsupported(language, &info, method),
                        action,
                    ));
                }
                let file = file.as_deref().expect("checked above");
                let line = input
                    .get("line")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| anyhow!("line is required"))?;
                let column = input
                    .get("column")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| anyhow!("column is required"))?;
                let (line_zero, character) =
                    position_for(file, line, column, info.capabilities.position_encoding)?;
                let document = connection
                    .open_document(file)
                    .await
                    .map_err(|error| attempt_error_from_lsp(language, &info, error))?;
                let position = json!({"line": line_zero, "character": character});
                if action == "definition" {
                    let value = connection
                        .request(
                            "textDocument/definition",
                            json!({"textDocument": {"uri": document.uri}, "position": position}),
                        )
                        .await
                        .map_err(|error| attempt_error_from_lsp(language, &info, error))?;
                    let root = connection.root();
                    let mut cache =
                        SourceCache::with_encoding(&root, info.capabilities.position_encoding);
                    let locations = locations_from_value(&mut cache, &root, &value, limit.max(1));
                    let (locations, truncated) = prepare_locations(locations, limit);
                    let rendered = render_locations(&locations);
                    Ok((
                        json!({"locations": locations, "truncated": truncated}),
                        rendered,
                        Status::Ok,
                        method.to_string(),
                    ))
                } else if action == "references" {
                    let include_declaration = input
                        .get("include_declaration")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let value = connection
                        .request(
                            "textDocument/references",
                            json!({
                                "textDocument": {"uri": document.uri},
                                "position": position,
                                "context": {"includeDeclaration": include_declaration},
                            }),
                        )
                        .await
                        .map_err(|error| attempt_error_from_lsp(language, &info, error))?;
                    let root = connection.root();
                    let mut cache =
                        SourceCache::with_encoding(&root, info.capabilities.position_encoding);
                    let locations = locations_from_value(&mut cache, &root, &value, limit.max(1));
                    let (locations, truncated) = prepare_locations(locations, limit);
                    let rendered = render_locations(&locations);
                    Ok((
                        json!({"locations": locations, "truncated": truncated}),
                        rendered,
                        Status::Ok,
                        method.to_string(),
                    ))
                } else {
                    let value = connection
                        .request(
                            "textDocument/hover",
                            json!({"textDocument": {"uri": document.uri}, "position": position}),
                        )
                        .await
                        .map_err(|error| attempt_error_from_lsp(language, &info, error))?;
                    let text = value.get("contents").map(hover_text).unwrap_or_default();
                    let root = connection.root();
                    let mut cache =
                        SourceCache::with_encoding(&root, info.capabilities.position_encoding);
                    let range = value
                        .get("range")
                        .and_then(|range| cache.map_range(file, range))
                        .map(|(range, _)| range);
                    Ok((
                        json!({"hover": text, "range": range}),
                        text,
                        Status::Ok,
                        method.to_string(),
                    ))
                }
            }
            "symbols" => {
                if !info.capabilities.document_symbols {
                    return Ok(unavailable_output(
                        &unsupported(language, &info, "textDocument/documentSymbol"),
                        action,
                    ));
                }
                let file = file.as_deref().expect("checked above");
                let document = connection
                    .open_document(file)
                    .await
                    .map_err(|error| attempt_error_from_lsp(language, &info, error))?;
                let value = connection
                    .request(
                        "textDocument/documentSymbol",
                        json!({"textDocument": {"uri": document.uri}}),
                    )
                    .await
                    .map_err(|error| attempt_error_from_lsp(language, &info, error))?;
                let root = connection.root();
                let mut cache =
                    SourceCache::with_encoding(&root, info.capabilities.position_encoding);
                let symbols = document_symbols_from_value(
                    &value,
                    &mut cache,
                    &root,
                    file,
                    &info.display_language,
                    limit.max(1),
                );
                let (symbols, truncated) = prepare_symbols(symbols, None, limit);
                let rendered = render_symbols(&symbols);
                Ok((
                    json!({"symbols": symbols, "truncated": truncated}),
                    rendered,
                    Status::Ok,
                    "textDocument/documentSymbol".to_string(),
                ))
            }
            "workspace_symbols" => {
                if !info.capabilities.workspace_symbols {
                    return Ok(unavailable_output(
                        &unsupported(language, &info, "workspace/symbol"),
                        action,
                    ));
                }
                let query = input.get("query").and_then(Value::as_str).unwrap_or("");
                let value = connection
                    .request("workspace/symbol", json!({"query": query}))
                    .await
                    .map_err(|error| attempt_error_from_lsp(language, &info, error))?;
                let root = connection.root();
                let mut cache =
                    SourceCache::with_encoding(&root, info.capabilities.position_encoding);
                let mut symbols = workspace_symbols_from_value(
                    &value,
                    &mut cache,
                    &root,
                    &info.display_language,
                    MAX_SYMBOLS,
                );
                for symbol in &mut symbols {
                    symbol.score = score_name_match(&symbol.name, query);
                }
                if !query.trim().is_empty() {
                    symbols.retain(|symbol| symbol.score > 0.0);
                }
                let (symbols, truncated) = prepare_symbols(symbols, Some(query), limit);
                let rendered = render_symbols(&symbols);
                Ok((
                    json!({"query": query, "symbols": symbols, "truncated": truncated}),
                    rendered,
                    Status::Ok,
                    "workspace/symbol".to_string(),
                ))
            }
            "diagnostics" => {
                let file = file.as_deref().expect("checked above");
                let scan = diagnostics_on_connection(&connection, &[file.to_path_buf()], limit)
                    .await
                    .map_err(|error| attempt_error_from_lsp(language, &info, error))?;
                if scan.status == Status::Timeout {
                    return Ok(unavailable_output(
                        &LspAttemptError::Failed {
                            language: language.id.to_string(),
                            display: language.display.to_string(),
                            server: info.server.clone(),
                            error: Box::new(LspError::Timeout {
                                method: scan.method,
                                secs: LSP_DIAGNOSTIC_WAIT_MS / 1_000,
                            }),
                        },
                        action,
                    ));
                }
                let summary = prepare_diagnostics(scan.diagnostics, limit);
                let rendered = render_diagnostics(&summary);
                Ok((
                    json!({
                        "diagnostics": summary.groups.iter().flat_map(|group| group.diagnostics.clone()).collect::<Vec<_>>(),
                        "groups": summary.groups,
                        "error_count": summary.errors,
                        "warning_count": summary.warnings,
                        "ok": summary.ok(),
                        "method": scan.method,
                        "truncated": scan.truncated || summary.truncated,
                    }),
                    rendered,
                    scan.status,
                    scan.method,
                ))
            }
            other => {
                return Ok(ToolOutput::error_structured(
                    format!("unsupported LSP action: {other}"),
                    json!({"code": "INVALID_ARGUMENT", "action": other}),
                ));
            }
        };
        let (mut structured, rendered, status, method) = match result {
            Ok(value) => value,
            Err(error) => return Ok(unavailable_output(&error, action)),
        };
        let backend = Backend::lsp(&info.language, info.server.as_deref(), &method, status)
            .with_language(&info.display_language)
            .with_score(match status {
                Status::Ok => LSP_CONFIDENCE_DEFINITION,
                _ => LSP_CONFIDENCE_SYMBOL,
            });
        backend.apply(&mut structured);
        let header = backend_sentence(&backend);
        let text = if rendered.is_empty() {
            format!("{header}\nlanguage server returned no result")
        } else {
            format!("{header}\n{rendered}")
        };
        Ok(ToolOutput::ok_structured(truncate(text), structured))
    }
}

pub(super) fn first_source_file(root: &Path) -> Option<PathBuf> {
    let mut builder = ignore::WalkBuilder::new(root);
    builder
        .hidden(true)
        .git_ignore(true)
        .require_git(false)
        .max_depth(Some(8));
    builder.build().flatten().find_map(|entry| {
        let path = entry.path();
        (entry.file_type().is_some_and(|kind| kind.is_file()) && language_for_path(path).is_some())
            .then(|| path.to_path_buf())
    })
}
