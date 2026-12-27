const MAX_INDEX_FILES: usize = 5_000;
const MAX_INDEX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_REPO_MAP_SYMBOLS: usize = 800;
const MAX_FIND_RESULTS: usize = 100;
const MAX_REFERENCES: usize = 200;
const MAX_GRAPH_NODES: usize = 200;
const MAX_SCAN_FILES: usize = 2_000;

/// A preempted LSP-backed tool must not fall back to lexical results that look
/// like a successful outcome. The typed marker lets the run loop emit
/// `tool.preempted` and stop (or, for a tool deadline, feed the failure back).
fn preempted_tool_output(tool: &str) -> Option<ToolOutput> {
    crate::preemption::current_token()
        .and_then(|token| token.snapshot())
        .map(|snapshot| crate::preemption::tool_output(tool, &snapshot))
}
const MAX_SCAN_BYTES: u64 = 64 * 1024 * 1024;
const INDEX_TTL: Duration = Duration::from_secs(20);
const MAX_CONTEXT_TOKENS: usize = 16_000;

pub struct RepoMap;
pub struct FindSymbol;
pub struct FindReferences;
pub struct CodeDiagnostics;
pub struct AffectedTests;
pub struct DependencyGraph;
pub struct BuildContext;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Symbol {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub language: String,
    pub path: String,
    pub line: usize,
    pub end_line: usize,
    pub signature: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
    pub confidence: f64,
}

#[derive(Debug, Clone, Serialize)]
struct LanguageCount {
    name: String,
    files: usize,
    symbols: usize,
}

#[derive(Debug, Clone)]
struct IndexedFile {
    path: String,
    language: &'static str,
    bytes: u64,
    is_test: bool,
    is_config: bool,
}

#[derive(Debug, Clone, Default)]
struct CodeIndex {
    root: PathBuf,
    files: Vec<IndexedFile>,
    symbols: Vec<Symbol>,
    languages: Vec<LanguageCount>,
    truncated: bool,
    build_ms: u128,
}

type IndexCache = HashMap<PathBuf, (Instant, Arc<CodeIndex>)>;

static INDEX_CACHE: OnceLock<Mutex<IndexCache>> = OnceLock::new();

/// Drop the lexical index for a worktree after a write. Shell commands and
/// file tools invalidate eagerly because they can change any number of files.
pub(crate) fn invalidate_index(root: &Path) {
    let cache = INDEX_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if let Ok(mut cache) = cache.lock() {
        cache.remove(&key);
    }
}

fn cached_index(root: &Path) -> Arc<CodeIndex> {
    let cache = INDEX_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if let Ok(cache) = cache.lock()
        && let Some((built, index)) = cache.get(&key)
        && built.elapsed() < INDEX_TTL
    {
        return index.clone();
    }
    let index = Arc::new(build_index(&key));
    if let Ok(mut cache) = cache.lock() {
        if cache.len() >= 32 {
            let oldest = cache
                .iter()
                .min_by_key(|(_, (built, _))| *built)
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                cache.remove(&oldest);
            }
        }
        cache.insert(key, (Instant::now(), index.clone()));
    }
    index
}

fn build_index(root: &Path) -> CodeIndex {
    let started = Instant::now();
    let mut files = Vec::new();
    let mut symbols = Vec::new();
    let mut truncated = false;
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .require_git(false)
        .max_depth(Some(20))
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !matches!(
                name.as_ref(),
                ".git"
                    | "target"
                    | "node_modules"
                    | "dist"
                    | "build"
                    | ".build"
                    | "DerivedData"
                    | "Pods"
                    | "vendor"
                    | ".venv"
                    | "venv"
                    | "coverage"
            )
        });
    for entry in builder.build().flatten() {
        let Some(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        let Some(language) = language_for_file(path) else {
            continue;
        };
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.len() > MAX_INDEX_FILE_BYTES {
            continue;
        }
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };
        let relative = relative_path(root, path);
        let is_test = is_test_path(&relative);
        let is_config = is_config_file(&relative);
        if is_config {
            files.push(IndexedFile {
                path: relative.clone(),
                language,
                bytes: metadata.len(),
                is_test,
                is_config,
            });
            continue;
        }
        symbols.extend(extract_symbols(root, path, language, &content));
        files.push(IndexedFile {
            path: relative,
            language,
            bytes: metadata.len(),
            is_test,
            is_config,
        });
        if files.len() >= MAX_INDEX_FILES {
            truncated = true;
            break;
        }
    }
    symbols.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.line.cmp(&right.line))
            .then_with(|| left.name.cmp(&right.name))
    });
    let mut language_map: BTreeMap<&'static str, (usize, usize)> = BTreeMap::new();
    for file in &files {
        let entry = language_map.entry(file.language).or_default();
        entry.0 += 1;
    }
    for symbol in &symbols {
        if let Some((_, count)) = language_map.get_mut(symbol.language.as_str()) {
            *count += 1;
        }
    }
    let languages = language_map
        .into_iter()
        .map(|(name, (files, symbols))| LanguageCount {
            name: name.to_string(),
            files,
            symbols,
        })
        .collect();
    CodeIndex {
        root: root.to_path_buf(),
        files,
        symbols,
        languages,
        truncated,
        build_ms: started.elapsed().as_millis(),
    }
}

fn relative_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .to_string()
}

fn language_for_file(path: &Path) -> Option<&'static str> {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match extension.as_str() {
        "rs" => Some("Rust"),
        "swift" => Some("Swift"),
        "ts" | "tsx" | "mts" | "cts" => Some("TypeScript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("JavaScript"),
        "py" | "pyi" => Some("Python"),
        "go" => Some("Go"),
        "java" => Some("Java"),
        "kt" | "kts" => Some("Kotlin"),
        "c" | "h" => Some("C"),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => Some("C++"),
        "cs" => Some("C#"),
        "rb" => Some("Ruby"),
        "php" => Some("PHP"),
        _ => None,
    }
}

pub(crate) fn is_test_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("/tests/")
        || lower.contains("/test/")
        || lower.contains("/__tests__/")
        || lower.contains("/spec/")
        || lower.starts_with("tests/")
        || lower.starts_with("test/")
        || lower.ends_with("_test.rs")
        || lower.ends_with("_test.go")
        || lower.ends_with("_test.py")
        || lower.contains(".test.")
        || lower.contains(".spec.")
        || lower.ends_with("tests.swift")
        || lower.ends_with("test.swift")
}

fn is_config_file(path: &str) -> bool {
    matches!(
        Path::new(path).file_name().and_then(|name| name.to_str()),
        Some(
            "Cargo.toml"
                | "package.json"
                | "pyproject.toml"
                | "requirements.txt"
                | "go.mod"
                | "Package.swift"
                | "project.yml"
                | "Makefile"
                | "justfile"
                | "Justfile"
                | "tsconfig.json"
                | "vite.config.ts"
                | "next.config.js"
                | "CMakeLists.txt"
                | "pom.xml"
                | "build.gradle"
                | "build.gradle.kts"
                | "docker-compose.yml"
                | "Dockerfile"
        )
    )
}

fn extract_symbols(root: &Path, path: &Path, language: &'static str, content: &str) -> Vec<Symbol> {
    let relative = relative_path(root, path);
    let lines = content.lines().collect::<Vec<_>>();
    let mut symbols = Vec::new();
    let mut python_scope: Vec<(usize, String)> = Vec::new();
    let mut rust_impl: Option<(String, usize)> = None;
    for (index, raw) in lines.iter().enumerate() {
        let line_number = index + 1;
        if rust_impl
            .as_ref()
            .is_some_and(|(_, end)| line_number > *end)
        {
            rust_impl = None;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("//")
            || trimmed.starts_with('#')
            || trimmed.starts_with("/*")
            || trimmed.starts_with('*')
            || trimmed.starts_with("<!--")
            || trimmed.starts_with("--")
        {
            continue;
        }
        if language == "Python" {
            let indent = raw.len() - raw.trim_start().len();
            while python_scope
                .last()
                .is_some_and(|(scope_indent, _)| *scope_indent >= indent)
            {
                python_scope.pop();
            }
            if let Some(name) = python_class(trimmed) {
                let kind = "class";
                let container = python_scope.last().map(|(_, name)| name.clone());
                let end_line = python_end_line(&lines, index, indent);
                symbols.push(symbol(
                    &relative,
                    language,
                    &name,
                    kind,
                    line_number,
                    end_line,
                    trimmed,
                    container,
                    visibility(trimmed),
                ));
                python_scope.push((indent, name));
                continue;
            }
            if let Some(name) = python_def(trimmed) {
                let container = python_scope.last().map(|(_, name)| name.clone());
                let end_line = python_end_line(&lines, index, indent);
                symbols.push(symbol(
                    &relative,
                    language,
                    &name,
                    "function",
                    line_number,
                    end_line,
                    trimmed,
                    container,
                    visibility(trimmed),
                ));
                python_scope.push((indent, name));
                continue;
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("impl") {
            let name = rest
                .split(['{', '<'])
                .next()
                .unwrap_or_default()
                .trim()
                .trim_end_matches(':')
                .to_string();
            if !name.is_empty() {
                let end_line = brace_end_line(&lines, index);
                symbols.push(symbol(
                    &relative,
                    language,
                    &name,
                    "impl",
                    line_number,
                    end_line,
                    trimmed,
                    None,
                    visibility(trimmed),
                ));
                rust_impl = Some((name, end_line));
            }
            continue;
        }
        let candidates = match language {
            "Rust" => rust_symbol(trimmed),
            "Swift" => swift_symbol(trimmed),
            "TypeScript" | "JavaScript" => js_symbol(trimmed),
            "Go" => go_symbol(trimmed),
            "Java" | "Kotlin" => jvm_symbol(trimmed),
            "C" | "C++" | "C#" => c_symbol(trimmed),
            _ => fallback_symbol(trimmed),
        };
        for (name, kind) in candidates {
            let end_line = if matches!(
                language,
                "Rust"
                    | "Swift"
                    | "TypeScript"
                    | "JavaScript"
                    | "Go"
                    | "Java"
                    | "Kotlin"
                    | "C"
                    | "C++"
                    | "C#"
            ) {
                brace_end_line(&lines, index)
            } else {
                line_number
            };
            let container = if language == "Rust" {
                rust_impl.as_ref().map(|(name, _)| name.clone())
            } else {
                None
            };
            symbols.push(symbol(
                &relative,
                language,
                &name,
                &kind,
                line_number,
                end_line,
                trimmed,
                container,
                visibility(trimmed),
            ));
        }
    }
    symbols
}

#[allow(clippy::too_many_arguments)]
fn symbol(
    path: &str,
    language: &str,
    name: &str,
    kind: &str,
    line: usize,
    end_line: usize,
    signature: &str,
    container: Option<String>,
    visibility: Option<String>,
) -> Symbol {
    Symbol {
        id: format!("{path}:{line}:{name}"),
        name: name.to_string(),
        kind: kind.to_string(),
        language: language.to_string(),
        path: path.to_string(),
        line,
        end_line: end_line.max(line),
        signature: signature.chars().take(240).collect(),
        container,
        visibility,
        confidence: 0.75,
    }
}

fn visibility(line: &str) -> Option<String> {
    if line.contains("pub ")
        || line.contains("public ")
        || line.contains("open ")
        || line.starts_with("export ")
    {
        Some("public".to_string())
    } else {
        None
    }
}

fn python_end_line(lines: &[&str], start: usize, indent: usize) -> usize {
    let mut end = start + 1;
    let mut index = start + 1;
    while index < lines.len() {
        let line = lines[index];
        if line.trim().is_empty() {
            index += 1;
            continue;
        }
        let current_indent = line.len() - line.trim_start().len();
        if current_indent <= indent {
            break;
        }
        end = index + 1;
        index += 1;
    }
    end
}

fn brace_end_line(lines: &[&str], start: usize) -> usize {
    let mut depth = 0isize;
    let mut seen = false;
    for (index, line) in lines.iter().enumerate().skip(start).take(1_000) {
        for ch in line.chars() {
            match ch {
                '{' => {
                    depth += 1;
                    seen = true;
                }
                '}' => {
                    depth -= 1;
                    if seen && depth <= 0 {
                        return index + 1;
                    }
                }
                _ => {}
            }
        }
        if !seen && index > start {
            // One-line declarations without braces, or signatures spanning a
            // few lines. Stop at a blank line to avoid swallowing the file.
            if line.trim().is_empty() {
                return index;
            }
        }
    }
    if seen { lines.len() } else { start + 1 }
}

fn python_class(line: &str) -> Option<String> {
    regex_capture_at(r"^class\s+([A-Za-z_][A-Za-z0-9_]*)", line, 1)
}

fn python_def(line: &str) -> Option<String> {
    regex_capture_at(r"^(?:async\s+)?def\s+([A-Za-z_][A-Za-z0-9_]*)", line, 1)
}

fn rust_symbol(line: &str) -> Vec<(String, String)> {
    if let Some(name) = regex_capture_at(
        r"^(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?(?:const\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)",
        line,
        1,
    ) {
        return vec![(name, "function".to_string())];
    }
    if let Some(name) = regex_capture_at(
        r"^(?:pub(?:\([^)]*\))?\s+)?(?:struct|enum|trait|union|type)\s+([A-Za-z_][A-Za-z0-9_]*)",
        line,
        1,
    ) {
        return vec![(name, "type".to_string())];
    }
    if let Some(name) = regex_capture_at(
        r"^(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)",
        line,
        1,
    ) {
        return vec![(name, "module".to_string())];
    }
    if let Some(name) = regex_capture_at(
        r"^(?:pub(?:\([^)]*\))?\s+)?(?:const|static)\s+([A-Za-z_][A-Za-z0-9_]*)",
        line,
        1,
    ) {
        return vec![(name, "constant".to_string())];
    }
    if let Some(name) = regex_capture_at(r"^macro_rules!\s+([A-Za-z_][A-Za-z0-9_]*)", line, 1) {
        return vec![(name, "macro".to_string())];
    }
    Vec::new()
}

fn swift_symbol(line: &str) -> Vec<(String, String)> {
    let prefixes = r"^(?:@\w+\s+)*(?:(?:public|private|internal|fileprivate|open|final|static|class|override|mutating|nonmutating|convenience|required|async|throws)\s+)*";
    if let Some(name) = regex_capture_at(
        &format!(r"{prefixes}func\s+([A-Za-z_][A-Za-z0-9_]*)"),
        line,
        1,
    ) {
        return vec![(name, "function".to_string())];
    }
    if let Some(name) = regex_capture_at(
        &format!(
            r"{prefixes}(?:class|struct|enum|protocol|extension|actor|typealias)\s+([A-Za-z_][A-Za-z0-9_]*)"
        ),
        line,
        1,
    ) {
        return vec![(name, "type".to_string())];
    }
    if let Some(name) = regex_capture_at(
        &format!(r"{prefixes}(?:var|let)\s+([A-Za-z_][A-Za-z0-9_]*)"),
        line,
        1,
    ) {
        return vec![(name, "constant".to_string())];
    }
    Vec::new()
}

fn js_symbol(line: &str) -> Vec<(String, String)> {
    if let Some(name) = regex_capture_at(
        r"^(?:export\s+)?(?:default\s+)?(?:async\s+)?(?:function|class|interface|type|enum)\s+([A-Za-z_$][A-Za-z0-9_$]*)",
        line,
        1,
    ) {
        return vec![(name, "symbol".to_string())];
    }
    if let Some(name) = regex_capture_at(
        r"^(?:export\s+)?(?:const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:async\s*)?(?:\([^)]*\)|[A-Za-z_$][A-Za-z0-9_$]*)\s*=>",
        line,
        1,
    ) {
        return vec![(name, "function".to_string())];
    }
    Vec::new()
}

fn go_symbol(line: &str) -> Vec<(String, String)> {
    if let Some(name) = regex_capture_at(
        r"^func\s+(?:\([^)]*\)\s*)?([A-Za-z_][A-Za-z0-9_]*)",
        line,
        1,
    ) {
        return vec![(name, "function".to_string())];
    }
    if let Some(name) = regex_capture_at(
        r"^type\s+([A-Za-z_][A-Za-z0-9_]*)\s+(?:struct|interface|func|map|chan|\[)",
        line,
        1,
    ) {
        return vec![(name, "type".to_string())];
    }
    Vec::new()
}

fn jvm_symbol(line: &str) -> Vec<(String, String)> {
    if let Some(name) = regex_capture_at(
        r"^(?:(?:public|private|protected|internal|static|final|abstract|open|data|sealed|override|suspend|inline|operator)\s+)*(?:class|interface|enum|record|object)\s+([A-Za-z_][A-Za-z0-9_]*)",
        line,
        1,
    ) {
        return vec![(name, "type".to_string())];
    }
    if let Some(name) = regex_capture_at(
        r"^(?:(?:public|private|protected|internal|static|final|abstract|open|override|suspend|inline|operator)\s+)*fun\s+([A-Za-z_][A-Za-z0-9_]*)",
        line,
        1,
    ) {
        return vec![(name, "function".to_string())];
    }
    Vec::new()
}

fn c_symbol(line: &str) -> Vec<(String, String)> {
    if let Some(name) = regex_capture_at(
        r"^(?:typedef\s+)?(?:class|struct|enum|union|namespace)\s+([A-Za-z_][A-Za-z0-9_]*)",
        line,
        1,
    ) {
        return vec![(name, "type".to_string())];
    }
    if line.contains('(')
        && !line.ends_with(';')
        && let Some(name) = regex_capture_at(
            r"^(?:[A-Za-z_][A-Za-z0-9_:<>,\*&\s]+)\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(",
            line,
            1,
        )
        && !matches!(
            name.as_str(),
            "if" | "for" | "while" | "switch" | "return" | "sizeof"
        )
    {
        return vec![(name, "function".to_string())];
    }
    Vec::new()
}

fn fallback_symbol(line: &str) -> Vec<(String, String)> {
    if let Some(name) = regex_capture_at(
        r"^(?:def|func|fn|function|class|struct|interface|enum|module)\s+([A-Za-z_][A-Za-z0-9_]*)",
        line,
        1,
    ) {
        vec![(name, "symbol".to_string())]
    } else {
        Vec::new()
    }
}

fn compiled_regex(pattern: &str) -> Option<Regex> {
    static CACHE: OnceLock<Mutex<HashMap<String, Regex>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(cache) = cache.lock()
        && let Some(regex) = cache.get(pattern)
    {
        return Some(regex.clone());
    }
    let regex = Regex::new(pattern).ok()?;
    if let Ok(mut cache) = cache.lock() {
        if cache.len() >= 128 {
            cache.clear();
        }
        cache.insert(pattern.to_string(), regex.clone());
    }
    Some(regex)
}

fn regex_capture_at(pattern: &str, line: &str, group: usize) -> Option<String> {
    let regex = compiled_regex(pattern)?;
    regex
        .captures(line)
        .and_then(|captures| captures.get(group))
        .map(|value| value.as_str().to_string())
}

#[async_trait]
impl AgentTool for DependencyGraph {
    fn name(&self) -> &'static str {
        "dependency_graph"
    }

    fn description(&self) -> &'static str {
        "Show local import edges for a file: what it imports, what imports it, or both, with cycles and external imports."
    }

    fn schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "File path relative to the worktree root"},
                "direction": {"type": "string", "enum": ["imports", "imported_by", "both"], "description": "Default both"},
                "depth": {"type": "integer", "minimum": 1, "maximum": 10, "description": "Default 2"},
                "include_external": {"type": "boolean", "description": "Default false"}
            },
            "required": ["path"]
        })
    }

    async fn execute(&self, context: &ToolContext, input: Value) -> Result<ToolOutput> {
        let relative = input
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("path is required"))?;
        let target = safe_existing_path(&context.root, relative)?;
        if !target.is_file() {
            return Ok(ToolOutput::error_structured(
                "dependency_graph path must be a file",
                json!({"code": "INVALID_ARGUMENT", "path": relative}),
            ));
        }
        let direction = input
            .get("direction")
            .and_then(Value::as_str)
            .unwrap_or("both");
        let depth = input
            .get("depth")
            .and_then(Value::as_u64)
            .unwrap_or(2)
            .clamp(1, 10) as usize;
        let include_external = input
            .get("include_external")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let index = cached_index(&context.root);
        let (graph, scan_truncated) = build_dependency_graph(&context.root, &index);
        let start = relative.trim_start_matches("./").to_string();
        if !graph.contains_key(&start) {
            return Ok(ToolOutput::error_structured(
                "file is not in the lexical index",
                json!({"code": "SYMBOL_NOT_FOUND", "path": start}),
            ));
        }
        let mut nodes = BTreeSet::new();
        let mut edges = Vec::new();
        let mut queue = VecDeque::from([(start.clone(), 0usize)]);
        let mut visited = HashSet::from([start.clone()]);
        while let Some((path, level)) = queue.pop_front() {
            nodes.insert(path.clone());
            if level >= depth {
                continue;
            }
            let links = match direction {
                "imports" => graph.get(&path).cloned().unwrap_or_default(),
                "imported_by" => graph
                    .iter()
                    .filter(|(_, imports)| imports.iter().any(|edge| edge.to == path))
                    .map(|(from, _)| ImportEdge {
                        from: from.clone(),
                        to: path.clone(),
                        external: false,
                        target: None,
                    })
                    .collect(),
                _ => {
                    let mut links = graph.get(&path).cloned().unwrap_or_default();
                    links.extend(
                        graph
                            .iter()
                            .filter(|(_, imports)| imports.iter().any(|edge| edge.to == path))
                            .map(|(from, _)| ImportEdge {
                                from: from.clone(),
                                to: path.clone(),
                                external: false,
                                target: None,
                            }),
                    );
                    links
                }
            };
            for edge in links {
                if edge.external && !include_external {
                    continue;
                }
                edges.push(edge.clone());
                if !edge.external && visited.insert(edge.to.clone()) {
                    queue.push_back((edge.to, level + 1));
                }
            }
            if nodes.len() >= MAX_GRAPH_NODES {
                break;
            }
        }
        edges.sort_by(|left, right| {
            left.from
                .cmp(&right.from)
                .then_with(|| left.to.cmp(&right.to))
        });
        edges.dedup_by(|left, right| {
            left.from == right.from && left.to == right.to && left.external == right.external
        });
        let cycles = find_cycles(&graph, &nodes);
        let rendered = edges
            .iter()
            .map(|edge| {
                if edge.external {
                    format!("{} -> external:{}", edge.from, edge.to)
                } else {
                    format!("{} -> {}", edge.from, edge.to)
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        Ok(ToolOutput::ok_structured(
            truncate(if rendered.is_empty() {
                "no matching import edges".to_string()
            } else {
                rendered
            }),
            json!({
                "root": start,
                "direction": direction,
                "nodes": nodes,
                "edges": edges,
                "cycles": cycles,
                "confidence": "lexical",
                "truncated": nodes.len() >= MAX_GRAPH_NODES || scan_truncated,
            }),
        ))
    }
}

#[derive(Debug, Clone, Serialize)]
struct ImportEdge {
    from: String,
    to: String,
    external: bool,
    target: Option<String>,
}

fn build_dependency_graph(
    root: &Path,
    index: &CodeIndex,
) -> (BTreeMap<String, Vec<ImportEdge>>, bool) {
    let file_set = index
        .files
        .iter()
        .map(|file| file.path.clone())
        .collect::<HashSet<_>>();
    let mut graph = BTreeMap::new();
    let mut scanned_files = 0usize;
    let mut scanned_bytes = 0u64;
    let mut truncated = false;
    for file in &index.files {
        if file.is_config {
            continue;
        }
        if scanned_files >= MAX_SCAN_FILES || scanned_bytes >= MAX_SCAN_BYTES {
            truncated = true;
            break;
        }
        scanned_files += 1;
        scanned_bytes = scanned_bytes.saturating_add(file.bytes);
        let Ok(content) = std::fs::read_to_string(root.join(&file.path)) else {
            continue;
        };
        let mut edges = Vec::new();
        for import in parse_imports(&file.path, file.language, &content) {
            if let Some(resolved) = resolve_import(root, &file.path, &import.target)
                && file_set.contains(&resolved)
            {
                edges.push(ImportEdge {
                    from: file.path.clone(),
                    to: resolved,
                    external: false,
                    target: Some(import.target),
                });
                continue;
            }
            edges.push(ImportEdge {
                from: file.path.clone(),
                to: import.target.clone(),
                external: import.external,
                target: Some(import.target),
            });
        }
        graph.insert(file.path.clone(), edges);
    }
    (graph, truncated)
}

/// Reverse lexical dependency closure for deterministic impact mapping.
#[derive(Debug, Clone, Default)]
pub(crate) struct ImpactDependency {
    pub paths: Vec<String>,
    pub digest: String,
    pub truncated: bool,
}

/// Reference locations from an already-running language server. This is an
/// optional enrichment source; an empty result is expected when no server is
/// running and never blocks the lexical/profile mapping.
#[derive(Debug, Clone, Default)]
pub(crate) struct ImpactLspResult {
    pub available: bool,
    pub paths: Vec<String>,
    pub checked_symbols: usize,
    pub notes: Vec<String>,
}

/// Compute the bounded reverse import closure (files that may be affected by a
/// changed file) without reading test results or executing tests.
pub(crate) fn impact_dependency_closure(
    root: &Path,
    changed: &[String],
    max_depth: usize,
) -> ImpactDependency {
    const MAX_DEPENDENCY_PATHS: usize = 300;
    let index = cached_index(root);
    let (graph, scan_truncated) = build_dependency_graph(root, &index);
    let changed_set = changed
        .iter()
        .map(|path| path.trim_start_matches("./").to_string())
        .collect::<BTreeSet<_>>();
    if changed_set.is_empty() {
        return ImpactDependency::default();
    }
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    for (from, edges) in &graph {
        for edge in edges {
            if edge.external {
                continue;
            }
            reverse
                .entry(edge.to.as_str())
                .or_default()
                .push(from.as_str());
        }
    }
    let mut closure = BTreeSet::new();
    let mut queue = VecDeque::new();
    for path in &changed_set {
        queue.push_back((path.clone(), 0usize));
    }
    while let Some((path, depth)) = queue.pop_front() {
        if depth >= max_depth {
            continue;
        }
        if let Some(importers) = reverse.get(path.as_str()) {
            for importer in importers {
                if changed_set.contains(*importer) || !closure.insert((*importer).to_string()) {
                    continue;
                }
                if closure.len() >= MAX_DEPENDENCY_PATHS {
                    break;
                }
                queue.push_back(((*importer).to_string(), depth + 1));
            }
        }
        if closure.len() >= MAX_DEPENDENCY_PATHS {
            break;
        }
    }
    let mut digest = Sha256::new();
    digest.update(b"impact-dependency-v1");
    for path in &changed_set {
        digest.update((path.len() as u64).to_le_bytes());
        digest.update(path.as_bytes());
    }
    for path in &closure {
        digest.update((path.len() as u64).to_le_bytes());
        digest.update(path.as_bytes());
    }
    let mut edges = Vec::new();
    for (from, imports) in &graph {
        if !changed_set.contains(from) && !closure.contains(from) {
            continue;
        }
        for edge in imports {
            if !edge.external && (changed_set.contains(&edge.to) || closure.contains(&edge.to)) {
                edges.push(format!("{from}->{}", edge.to));
            }
        }
    }
    edges.sort();
    for edge in &edges {
        digest.update((edge.len() as u64).to_le_bytes());
        digest.update(edge.as_bytes());
    }
    let digest = digest
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    ImpactDependency {
        paths: closure.into_iter().collect(),
        digest,
        truncated: scan_truncated,
    }
}

/// Query references for up to four defined symbols per changed file using only
/// an already-running language server. No server is spawned and no test is
/// executed; an unavailable backend is reported as a note.
pub(crate) async fn impact_lsp_targets(
    context: &ToolContext,
    changed: &[String],
) -> ImpactLspResult {
    const MAX_SYMBOLS_PER_FILE: usize = 4;
    const MAX_REFERENCE_PATHS: usize = 80;
    let index = cached_index(&context.root);
    let mut result = ImpactLspResult::default();
    if index.truncated {
        result
            .notes
            .push("lexical index was truncated; LSP enrichment is partial".to_string());
    }
    const MAX_LSP_DEFINITIONS: usize = 24;
    let mut definitions = Vec::new();
    'paths: for path in changed {
        let normalized = path.trim_start_matches("./");
        let mut symbols = index
            .symbols
            .iter()
            .filter(|symbol| symbol.path == normalized)
            .collect::<Vec<_>>();
        symbols.sort_by(|left, right| {
            left.line
                .cmp(&right.line)
                .then_with(|| left.name.cmp(&right.name))
        });
        for symbol in symbols.into_iter().take(MAX_SYMBOLS_PER_FILE) {
            if definitions.len() >= MAX_LSP_DEFINITIONS {
                result.notes.push(format!(
                    "LSP reference lookup was bounded at {MAX_LSP_DEFINITIONS} symbols"
                ));
                break 'paths;
            }
            definitions.push((normalized.to_string(), symbol.line, symbol.name.clone()));
        }
    }
    if definitions.is_empty() {
        result
            .notes
            .push("no lexical symbol definitions were found for LSP references".to_string());
        return result;
    }
    let mut paths = BTreeSet::new();
    for (path, line, name) in definitions {
        if paths.len() >= MAX_REFERENCE_PATHS {
            break;
        }
        let Some(column) = line_column(&context.root, &path, line, &name) else {
            continue;
        };
        let declaration = DeclarationPosition {
            path: context.root.join(&path),
            line: line as u64,
            column,
            kind: None,
        };
        match lsp::find_references_without_spawn(context, &declaration, false, 20).await {
            Ok(batch) => {
                result.available = true;
                result.checked_symbols += 1;
                for location in batch.locations {
                    if location.path.is_empty() || location.path == path {
                        continue;
                    }
                    paths.insert(location.path);
                    if paths.len() >= MAX_REFERENCE_PATHS {
                        break;
                    }
                }
                if batch.truncated {
                    result
                        .notes
                        .push("LSP reference results were truncated".to_string());
                }
            }
            Err(error) => {
                let note = format!("{}: {}", error.code(), error.reason());
                if !result.notes.contains(&note) {
                    result.notes.push(note);
                }
            }
        }
    }
    result.paths = paths.into_iter().collect();
    result
}

/// Existing profile candidates for a changed path, filtered by existence and
/// capped so one path never floods the impact map.
pub(crate) fn impact_profile_candidates(root: &Path, path: &str) -> Vec<(String, f64)> {
    profile_affected_candidates(root, path)
        .into_iter()
        .take(6)
        .collect()
}

struct ImportRef {
    target: String,
    external: bool,
}

fn parse_imports(path: &str, language: &str, content: &str) -> Vec<ImportRef> {
    let mut imports = Vec::new();
    match language {
        "Rust" => {
            for line in content.lines() {
                let line = line.trim();
                for prefix in ["use ", "pub use "] {
                    if let Some(rest) = line.strip_prefix(prefix) {
                        let target = rest
                            .trim_end_matches(';')
                            .split("::{")
                            .next()
                            .unwrap_or(rest)
                            .trim()
                            .to_string();
                        let external = !target.starts_with("crate::")
                            && !target.starts_with("self::")
                            && !target.starts_with("super::");
                        imports.push(ImportRef { target, external });
                    }
                }
                if let Some(rest) = line.strip_prefix("mod ")
                    && let Some(name) = rest.trim_end_matches(';').split_whitespace().next()
                {
                    imports.push(ImportRef {
                        target: format!("self::{name}"),
                        external: false,
                    });
                }
            }
        }
        "Python" => {
            for line in content.lines() {
                let line = line.trim();
                if let Some(rest) = line.strip_prefix("from ") {
                    if let Some((module, _)) = rest.split_once(" import ") {
                        imports.push(ImportRef {
                            target: module.trim().to_string(),
                            external: !module.trim().starts_with('.'),
                        });
                    }
                } else if let Some(rest) = line.strip_prefix("import ") {
                    for module in rest.split(',') {
                        imports.push(ImportRef {
                            target: module.trim().to_string(),
                            external: true,
                        });
                    }
                }
            }
        }
        "TypeScript" | "JavaScript" => {
            for line in content.lines() {
                let line = line.trim();
                if let Some(rest) = line.strip_prefix("import ") {
                    if let Some(module) = rest.split("from").nth(1) {
                        if let Some(target) = quoted(module) {
                            imports.push(ImportRef {
                                target: target.to_string(),
                                external: !target.starts_with('.'),
                            });
                        }
                    } else if let Some(target) = quoted(rest) {
                        imports.push(ImportRef {
                            target: target.to_string(),
                            external: !target.starts_with('.'),
                        });
                    }
                } else if let Some(position) = line.find("require(")
                    && let Some(target) = quoted(&line[position + 8..])
                {
                    imports.push(ImportRef {
                        target: target.to_string(),
                        external: !target.starts_with('.'),
                    });
                }
            }
        }
        "Go" => {
            let mut in_block = false;
            for line in content.lines() {
                let line = line.trim();
                if line.starts_with("import (") {
                    in_block = true;
                    continue;
                }
                if in_block && line == ")" {
                    in_block = false;
                    continue;
                }
                let target = if in_block {
                    quoted(line).map(str::to_string)
                } else if let Some(rest) = line.strip_prefix("import ") {
                    quoted(rest).map(str::to_string)
                } else {
                    None
                };
                if let Some(target) = target {
                    let external = !target.contains(".");
                    imports.push(ImportRef { target, external });
                }
            }
        }
        "Swift" => {
            for line in content.lines() {
                if let Some(rest) = line.trim().strip_prefix("import ") {
                    imports.push(ImportRef {
                        target: rest.trim().to_string(),
                        external: true,
                    });
                }
            }
        }
        _ => {
            for line in content.lines() {
                if let Some(rest) = line.trim().strip_prefix("import ") {
                    imports.push(ImportRef {
                        target: rest.trim().to_string(),
                        external: true,
                    });
                }
            }
        }
    }
    let _ = path;
    imports
}

fn quoted(value: &str) -> Option<&str> {
    let start = value.find(['"', '\''])?;
    let quote = value.as_bytes()[start] as char;
    let rest = &value[start + 1..];
    let end = rest.find(quote)?;
    Some(&rest[..end])
}

fn resolve_import(root: &Path, from: &str, target: &str) -> Option<String> {
    let from_path = Path::new(from);
    let from_dir = from_path.parent().unwrap_or_else(|| Path::new(""));
    let candidates = if target.starts_with('.') {
        let base = from_dir.join(target);
        module_candidates(&base)
    } else if target.starts_with("crate::") {
        let rest = target.trim_start_matches("crate::").replace("::", "/");
        module_candidates(&PathBuf::from("src").join(rest))
    } else if target.starts_with("self::") {
        let rest = target.trim_start_matches("self::").replace("::", "/");
        module_candidates(&from_dir.join(rest))
    } else if target.starts_with("super::") {
        let rest = target.trim_start_matches("super::").replace("::", "/");
        module_candidates(&from_dir.join("..").join(rest))
    } else if target.contains("::") {
        let base = from_dir.join(target.replace("::", "/"));
        module_candidates(&base)
    } else if target.ends_with(".go") {
        vec![PathBuf::from(target)]
    } else if target.contains('/') && !target.starts_with('@') {
        module_candidates(&PathBuf::from(target))
    } else {
        vec![
            from_dir.join(format!("{target}.py")),
            from_dir.join(target).join("__init__.py"),
        ]
    };
    for candidate in candidates {
        let normalized = normalize_path(&candidate);
        if root.join(&normalized).is_file() {
            return Some(normalized);
        }
    }
    None
}

fn module_candidates(base: &Path) -> Vec<PathBuf> {
    let base = PathBuf::from(normalize_path(base));
    let mut candidates = vec![base.clone()];
    for extension in [
        "rs", "ts", "tsx", "js", "jsx", "py", "go", "swift", "kt", "java",
    ] {
        candidates.push(PathBuf::from(format!(
            "{}.{}",
            base.to_string_lossy(),
            extension
        )));
    }
    for index in [
        "mod.rs",
        "index.ts",
        "index.tsx",
        "index.js",
        "index.jsx",
        "__init__.py",
    ] {
        candidates.push(base.join(index));
    }
    candidates
}

fn normalize_path(path: &Path) -> String {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                parts.pop();
            }
            std::path::Component::Normal(value) => parts.push(value.to_string_lossy().to_string()),
            std::path::Component::RootDir | std::path::Component::Prefix(_) => {}
        }
    }
    parts.join("/")
}

fn find_cycles(
    graph: &BTreeMap<String, Vec<ImportEdge>>,
    nodes: &BTreeSet<String>,
) -> Vec<Vec<String>> {
    let mut cycles = Vec::new();
    let mut stack = Vec::new();
    let mut visiting = HashSet::new();
    let mut visited = HashSet::new();
    for node in nodes {
        visit_cycles(
            node,
            graph,
            nodes,
            &mut stack,
            &mut visiting,
            &mut visited,
            &mut cycles,
        );
        if cycles.len() >= 10 {
            break;
        }
    }
    cycles
}

fn visit_cycles(
    node: &str,
    graph: &BTreeMap<String, Vec<ImportEdge>>,
    nodes: &BTreeSet<String>,
    stack: &mut Vec<String>,
    visiting: &mut HashSet<String>,
    visited: &mut HashSet<String>,
    cycles: &mut Vec<Vec<String>>,
) {
    if cycle_limit_reached(cycles) {
        return;
    }
    if !visiting.insert(node.to_string()) {
        if let Some(position) = stack.iter().position(|entry| entry == node) {
            cycles.push(stack[position..].to_vec());
        }
        return;
    }
    stack.push(node.to_string());
    for edge in graph.get(node).into_iter().flatten() {
        if !edge.external && nodes.contains(&edge.to) {
            visit_cycles(&edge.to, graph, nodes, stack, visiting, visited, cycles);
        }
        if cycle_limit_reached(cycles) {
            break;
        }
    }
    stack.pop();
    visiting.remove(node);
    visited.insert(node.to_string());
}

fn cycle_limit_reached(cycles: &[Vec<String>]) -> bool {
    cycles.len() >= 10
}
