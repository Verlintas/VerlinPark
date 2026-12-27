pub const STORE_SCHEMA_VERSION: i64 = schema_guard::STORE_SCHEMA_VERSION;

impl Store {
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| anyhow!("database connection mutex poisoned"))
    }
}

const AGENT_IDENTITY_COLUMNS: &str = "id, project_id, role, department, component, title,
    profile, model, parent_identity_id, status, generation, created_at, updated_at,
    retired_at, successor_id, policy_json, origin";

fn map_agent_identity(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentIdentity> {
    let policy_json: String = row.get(15)?;
    let policy = serde_json::from_str(&policy_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(15, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(AgentIdentity {
        id: row.get(0)?,
        project_id: row.get(1)?,
        role: row.get(2)?,
        department: row.get(3)?,
        component: row.get(4)?,
        title: row.get(5)?,
        profile: row.get(6)?,
        model: row.get(7)?,
        parent_identity_id: row.get(8)?,
        status: row.get(9)?,
        generation: row.get::<_, i64>(10)?.max(0) as u64,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
        retired_at: row.get(13)?,
        successor_id: row.get(14)?,
        policy,
        origin: row.get(16)?,
    })
}

fn map_agent_identity_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentIdentityEvent> {
    let payload: String = row.get(4)?;
    let payload = serde_json::from_str(&payload).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(AgentIdentityEvent {
        project_id: row.get(0)?,
        identity_id: row.get(1)?,
        seq: row.get::<_, i64>(2)?.max(0) as u64,
        kind: row.get(3)?,
        payload,
        created_at: row.get(5)?,
    })
}

fn agent_identity_policy_tx(tx: &Transaction<'_>, project_id: &str) -> Result<AgentIdentityPolicy> {
    let stored = tx
        .query_row(
            "SELECT policy FROM project_agent_identity_policies WHERE project_id = ?1",
            params![project_id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    match stored {
        Some(raw) => {
            let policy: AgentIdentityPolicy =
                serde_json::from_str(&raw).context("parsing stored agent identity policy")?;
            policy.normalized().map_err(|error| {
                AgentIdentityError::new(agent_identity_codes::IDENTITY_POLICY_INVALID, error).into()
            })
        }
        None => Ok(AgentIdentityPolicy::default()),
    }
}

fn get_agent_identity_tx(tx: &Transaction<'_>, id: &str) -> Result<AgentIdentity> {
    tx.query_row(
        &format!("SELECT {AGENT_IDENTITY_COLUMNS} FROM agent_identities WHERE id = ?1"),
        params![id],
        map_agent_identity,
    )
    .optional()?
    .ok_or_else(|| {
        AgentIdentityError::new(
            agent_identity_codes::IDENTITY_NOT_FOUND,
            format!("agent identity not found: {id}"),
        )
        .into()
    })
}

fn create_agent_identity_tx(
    tx: &Transaction<'_>,
    params: &CreateAgentIdentityParams,
) -> Result<AgentIdentity> {
    create_agent_identity_with_id_tx(tx, params, None)
}

/// Shared identity creation. S6 hire approval passes the id reserved by the
/// pending request so approval cannot silently create a different employee.
pub(crate) fn create_agent_identity_with_id_tx(
    tx: &Transaction<'_>,
    params: &CreateAgentIdentityParams,
    reserved_id: Option<&str>,
) -> Result<AgentIdentity> {
    let project_id = params.project_id.trim();
    let exists: bool = tx
        .query_row(
            "SELECT 1 FROM projects WHERE id = ?1",
            params![project_id],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);
    if !exists {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_NOT_FOUND,
            format!("project not found: {project_id}"),
        )
        .into());
    }
    let role = agent_identity_role(params.role.trim()).ok_or_else(|| {
        AgentIdentityError::new(
            agent_identity_codes::IDENTITY_ROLE_INVALID,
            format!(
                "role must be one of leader, manager, worker: {}",
                params.role
            ),
        )
    })?;
    let department = normalize_identity_text(
        params.department.as_deref(),
        "department",
        AGENT_IDENTITY_MAX_DEPARTMENT_CHARS,
    )?;
    let component = normalize_identity_text(
        params.component.as_deref(),
        "component",
        AGENT_IDENTITY_MAX_COMPONENT_CHARS,
    )?;
    let title = normalize_identity_text(
        params.title.as_deref(),
        "title",
        AGENT_IDENTITY_MAX_TITLE_CHARS,
    )?;
    let profile = normalize_identity_text(
        params.profile.as_deref(),
        "profile",
        AGENT_IDENTITY_MAX_DEPARTMENT_CHARS,
    )?;
    if let Some(profile) = &profile
        && !AGENT_IDENTITY_PROFILE_VALUES.contains(&profile.as_str())
    {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_INVALID,
            format!("profile must be one of coding, research, verification, generic: {profile}"),
        )
        .into());
    }
    let model = normalize_identity_text(
        params.model.as_deref(),
        "model",
        AGENT_IDENTITY_MAX_MODEL_CHARS,
    )?;
    let parent_identity_id = normalize_identity_text(
        params.parent_identity_id.as_deref(),
        "parent_identity_id",
        AGENT_IDENTITY_MAX_ID_CHARS,
    )?;
    validate_identity_parent_tx(tx, project_id, role, parent_identity_id.as_deref())?;
    ensure_identity_role_capacity_tx(tx, project_id, role, None)?;
    let empty_policy = serde_json::Value::Object(Default::default());
    let policy = normalize_identity_policy(params.policy.as_ref().unwrap_or(&empty_policy))?;
    let now = now_rfc3339();
    let identity = AgentIdentity {
        id: reserved_id
            .map(str::to_string)
            .unwrap_or_else(|| Uuid::now_v7().to_string()),
        project_id: project_id.to_string(),
        role: role.to_string(),
        department,
        component,
        title,
        profile,
        model,
        parent_identity_id,
        status: "active".to_string(),
        generation: 1,
        created_at: now.clone(),
        updated_at: now,
        retired_at: None,
        successor_id: None,
        policy,
        origin: "local".to_string(),
    };
    insert_agent_identity_row_tx(tx, &identity).map_err(|error| {
        if is_unique_constraint(&error) {
            AgentIdentityError::new(
                agent_identity_codes::IDENTITY_CONFLICT,
                format!(
                    "project {project_id} already has a live Leader identity; retire it before creating another"
                ),
            )
            .into()
        } else {
            error
        }
    })?;
    Ok(identity)
}

fn is_unique_constraint(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<rusqlite::Error>()
        .is_some_and(|error| match error {
            rusqlite::Error::SqliteFailure(inner, _) => {
                inner.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
            }
            _ => false,
        })
}

fn normalize_identity_text(
    value: Option<&str>,
    field: &str,
    max_chars: usize,
) -> Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > max_chars {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_INVALID,
            format!("{field} exceeds {max_chars} characters"),
        )
        .into());
    }
    if value.chars().any(|character| character.is_control()) {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_INVALID,
            format!("{field} contains a control character"),
        )
        .into());
    }
    Ok(Some(value.to_string()))
}

fn normalize_identity_policy(policy: &serde_json::Value) -> Result<serde_json::Value> {
    if !policy.is_object() {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_INVALID,
            "identity policy metadata must be a JSON object",
        )
        .into());
    }
    let encoded = serde_json::to_string(policy)?;
    if encoded.len() > AGENT_IDENTITY_MAX_POLICY_BYTES {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_INVALID,
            format!("identity policy metadata exceeds {AGENT_IDENTITY_MAX_POLICY_BYTES} bytes"),
        )
        .into());
    }
    Ok(policy.clone())
}

fn apply_identity_field(
    target: &mut Option<String>,
    input: Option<&Option<String>>,
    field: &'static str,
    max_chars: usize,
    changed_fields: &mut Vec<&'static str>,
) -> Result<()> {
    let Some(value) = input else {
        return Ok(());
    };
    let normalized = normalize_identity_text(value.as_deref(), field, max_chars)?;
    if normalized != *target {
        *target = normalized;
        changed_fields.push(field);
    }
    Ok(())
}

fn ensure_identity_mutable(identity: &AgentIdentity) -> Result<()> {
    if identity.origin != "local" {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_IMPORTED_READONLY,
            format!(
                "identity {} was imported from an archive and is read-only until an explicit rehome",
                identity.id
            ),
        )
        .into());
    }
    Ok(())
}

fn ensure_identity_role_capacity_tx(
    tx: &Transaction<'_>,
    project_id: &str,
    role: &str,
    exclude_id: Option<&str>,
) -> Result<()> {
    let policy = agent_identity_policy_tx(tx, project_id)?;
    let count = agent_identity_role_count_tx(tx, project_id, role, exclude_id)?;
    match role {
        "leader" => {
            if count > 0 {
                return Err(AgentIdentityError::new(
                    agent_identity_codes::IDENTITY_CONFLICT,
                    format!("project {project_id} already has a live Leader identity"),
                )
                .into());
            }
        }
        "manager" => {
            if count >= u64::from(policy.max_managers) {
                return Err(AgentIdentityError::new(
                    agent_identity_codes::IDENTITY_CAP_EXCEEDED,
                    format!(
                        "project {project_id} already has {count} live Manager identities; max_managers is {}",
                        policy.max_managers
                    ),
                )
                .into());
            }
        }
        "worker" => {
            if count >= u64::from(policy.max_workers) {
                return Err(AgentIdentityError::new(
                    agent_identity_codes::IDENTITY_CAP_EXCEEDED,
                    format!(
                        "project {project_id} already has {count} live Worker identities; max_workers is {}",
                        policy.max_workers
                    ),
                )
                .into());
            }
        }
        _ => {
            return Err(AgentIdentityError::new(
                agent_identity_codes::IDENTITY_ROLE_INVALID,
                format!("role must be one of leader, manager, worker: {role}"),
            )
            .into());
        }
    }
    Ok(())
}

fn agent_identity_role_count_tx(
    tx: &Transaction<'_>,
    project_id: &str,
    role: &str,
    exclude_id: Option<&str>,
) -> Result<u64> {
    let count: i64 = tx.query_row(
        "SELECT COUNT(*) FROM agent_identities
         WHERE project_id = ?1 AND role = ?2 AND status <> 'retired'
           AND (?3 IS NULL OR id <> ?3)",
        params![project_id, role, exclude_id],
        |row| row.get(0),
    )?;
    Ok(count.max(0) as u64)
}

fn validate_identity_parent_tx(
    tx: &Transaction<'_>,
    project_id: &str,
    role: &str,
    parent_id: Option<&str>,
) -> Result<()> {
    if role == "leader" {
        if parent_id.is_some() {
            return Err(AgentIdentityError::new(
                agent_identity_codes::IDENTITY_CONFLICT,
                "a Leader identity cannot have a parent identity",
            )
            .into());
        }
        return Ok(());
    }
    let expected_parent = match role {
        "manager" => "leader",
        "worker" => "manager",
        _ => {
            return Err(AgentIdentityError::new(
                agent_identity_codes::IDENTITY_ROLE_INVALID,
                format!("role must be one of leader, manager, worker: {role}"),
            )
            .into());
        }
    };
    let Some(parent_id) = parent_id else {
        return Ok(());
    };
    let parent: Option<(String, String, String)> = tx
        .query_row(
            "SELECT project_id, role, status FROM agent_identities WHERE id = ?1",
            params![parent_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((parent_project, parent_role, parent_status)) = parent else {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_NOT_FOUND,
            format!("parent identity not found: {parent_id}"),
        )
        .into());
    };
    if parent_project != project_id {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_PROJECT_MISMATCH,
            format!("parent identity {parent_id} belongs to another project"),
        )
        .into());
    }
    if parent_status == "retired" {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_RETIRED,
            format!("parent identity {parent_id} is retired"),
        )
        .into());
    }
    if parent_role != expected_parent {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_INVALID,
            format!("a {role} identity's parent must be a {expected_parent}"),
        )
        .into());
    }
    Ok(())
}

fn validate_identity_successor_tx(
    tx: &Transaction<'_>,
    project_id: &str,
    identity_id: &str,
    successor_id: &str,
) -> Result<()> {
    if successor_id == identity_id {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_CONFLICT,
            "an identity cannot be its own successor",
        )
        .into());
    }
    let successor: Option<(String, String, String)> = tx
        .query_row(
            "SELECT project_id, role, status FROM agent_identities WHERE id = ?1",
            params![successor_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((successor_project, successor_role, successor_status)) = successor else {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_NOT_FOUND,
            format!("successor identity not found: {successor_id}"),
        )
        .into());
    };
    if successor_project != project_id {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_PROJECT_MISMATCH,
            format!("successor identity {successor_id} belongs to another project"),
        )
        .into());
    }
    if successor_status == "retired" {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_RETIRED,
            format!("successor identity {successor_id} is retired"),
        )
        .into());
    }
    // Successor transfer is an S6 concern. S1 records only a same-project,
    // non-retired pointer; it does not infer authority, promotion, or a role
    // change from it.
    let _ = successor_role;
    Ok(())
}

fn insert_agent_identity_row_tx(tx: &Transaction<'_>, identity: &AgentIdentity) -> Result<()> {
    insert_agent_identity_row_conn(tx, identity)
}

/// True when an identity still owns live execution state. Projection repair
/// must never rewrite or delete such a row: foreign-key cascades would erase
/// assignments, inbox, workspaces, bindings, and identity memory for a live run.
fn identity_has_live_work_tx(tx: &Transaction<'_>, identity_id: &str) -> Result<bool> {
    let assignments: i64 = tx.query_row(
        "SELECT COUNT(*) FROM session_agent_assignments
         WHERE identity_id = ?1 AND status = 'active'",
        params![identity_id],
        |row| row.get(0),
    )?;
    if assignments > 0 {
        return Ok(true);
    }
    let bindings: i64 = tx.query_row(
        "SELECT COUNT(*) FROM session_worker_workspaces
         WHERE identity_id = ?1 AND status = 'active'",
        params![identity_id],
        |row| row.get(0),
    )?;
    if bindings > 0 {
        return Ok(true);
    }
    let workspaces: i64 = tx.query_row(
        "SELECT COUNT(*) FROM agent_workspaces
         WHERE identity_id = ?1 AND status = 'active'",
        params![identity_id],
        |row| row.get(0),
    )?;
    Ok(workspaces > 0)
}

fn validate_agent_identity_row(identity: &AgentIdentity) -> Result<()> {
    if identity.id.trim().is_empty() || identity.project_id.trim().is_empty() {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_INVALID,
            "identity row has an empty id or project id",
        )
        .into());
    }
    if agent_identity_role(&identity.role).is_none() {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_ROLE_INVALID,
            format!("identity {} has an invalid role", identity.id),
        )
        .into());
    }
    if !AGENT_IDENTITY_STATUSES.contains(&identity.status.as_str()) {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_INVALID,
            format!("identity {} has an invalid status", identity.id),
        )
        .into());
    }
    if !matches!(identity.origin.as_str(), "local" | "imported") {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_INVALID,
            format!("identity {} has an invalid origin", identity.id),
        )
        .into());
    }
    if identity.generation == 0 {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_INVALID,
            format!("identity {} has generation 0", identity.id),
        )
        .into());
    }
    normalize_identity_policy(&identity.policy)?;
    Ok(())
}

fn insert_agent_identity_row_conn(conn: &Connection, identity: &AgentIdentity) -> Result<()> {
    validate_agent_identity_row(identity)?;
    let policy_json = serde_json::to_string(&identity.policy)?;
    // Upsert, never INSERT OR REPLACE: REPLACE deletes the old row first, and
    // the identity foreign keys cascade. An import or repair must not erase
    // dependent coordination state just because the row already exists.
    conn.execute(
        "INSERT INTO agent_identities
         (id, project_id, role, department, component, title, profile, model,
          parent_identity_id, status, generation, created_at, updated_at, retired_at,
          successor_id, policy_json, origin)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT(id) DO UPDATE SET
            project_id = excluded.project_id,
            role = excluded.role,
            department = excluded.department,
            component = excluded.component,
            title = excluded.title,
            profile = excluded.profile,
            model = excluded.model,
            parent_identity_id = excluded.parent_identity_id,
            status = excluded.status,
            generation = excluded.generation,
            created_at = excluded.created_at,
            updated_at = excluded.updated_at,
            retired_at = excluded.retired_at,
            successor_id = excluded.successor_id,
            policy_json = excluded.policy_json,
            origin = excluded.origin",
        params![
            identity.id,
            identity.project_id,
            identity.role,
            identity.department,
            identity.component,
            identity.title,
            identity.profile,
            identity.model,
            identity.parent_identity_id,
            identity.status,
            identity.generation as i64,
            identity.created_at,
            identity.updated_at,
            identity.retired_at,
            identity.successor_id,
            policy_json,
            identity.origin
        ],
    )?;
    Ok(())
}

fn update_agent_identity_row_tx(tx: &Transaction<'_>, identity: &AgentIdentity) -> Result<()> {
    let policy_json = serde_json::to_string(&identity.policy)?;
    let changed = tx.execute(
        "UPDATE agent_identities
         SET role = ?1, department = ?2, component = ?3, title = ?4, profile = ?5,
             model = ?6, parent_identity_id = ?7, status = ?8, generation = ?9,
             updated_at = ?10, retired_at = ?11, successor_id = ?12, policy_json = ?13
         WHERE id = ?14",
        params![
            identity.role,
            identity.department,
            identity.component,
            identity.title,
            identity.profile,
            identity.model,
            identity.parent_identity_id,
            identity.status,
            identity.generation as i64,
            identity.updated_at,
            identity.retired_at,
            identity.successor_id,
            policy_json,
            identity.id
        ],
    )?;
    if changed == 0 {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_NOT_FOUND,
            format!("agent identity not found: {}", identity.id),
        )
        .into());
    }
    Ok(())
}

fn next_agent_identity_seq_tx(tx: &Transaction<'_>, identity_id: &str) -> Result<u64> {
    let seq: i64 = tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM agent_identity_events WHERE identity_id = ?1",
        params![identity_id],
        |row| row.get(0),
    )?;
    Ok(seq.max(1) as u64)
}

fn insert_agent_identity_event_tx(
    tx: &Transaction<'_>,
    identity: &AgentIdentity,
    kind: &str,
    payload: serde_json::Value,
) -> Result<AgentIdentityEvent> {
    let seq = next_agent_identity_seq_tx(tx, &identity.id)?;
    let created_at = now_rfc3339();
    let event = AgentIdentityEvent {
        identity_id: identity.id.clone(),
        project_id: identity.project_id.clone(),
        seq,
        kind: kind.to_string(),
        payload,
        created_at,
    };
    tx.execute(
        "INSERT INTO agent_identity_events
         (project_id, identity_id, seq, kind, payload, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            event.project_id,
            event.identity_id,
            event.seq as i64,
            event.kind,
            serde_json::to_string(&event.payload)?,
            event.created_at
        ],
    )?;
    Ok(event)
}

fn insert_agent_identity_event_snapshot_conn(
    conn: &Connection,
    event: &AgentIdentityEvent,
) -> Result<()> {
    if event.identity_id.trim().is_empty()
        || event.project_id.trim().is_empty()
        || event.seq == 0
        || !AGENT_IDENTITY_EVENT_KINDS.contains(&event.kind.as_str())
    {
        return Err(AgentIdentityError::new(
            agent_identity_codes::IDENTITY_INVALID,
            "identity event snapshot has an empty id/project, zero seq, or unknown kind",
        )
        .into());
    }
    conn.execute(
        "INSERT OR REPLACE INTO agent_identity_events
         (project_id, identity_id, seq, kind, payload, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            event.project_id,
            event.identity_id,
            event.seq as i64,
            event.kind,
            serde_json::to_string(&event.payload)?,
            event.created_at
        ],
    )?;
    Ok(())
}

fn get_agent_tx(tx: &Transaction<'_>, id: &str) -> Result<AgentRecord> {
    tx.query_row(
        "SELECT id, session_id, role, name, title, profile, parent_id, task_id, department,
                worktree, branch, status, model, created_at, identity_id, workspace_id,
                parent_workspace_id
         FROM agents WHERE id = ?1",
        params![id],
        map_agent_record,
    )
    .optional()?
    .ok_or_else(|| anyhow!("agent not found: {id}"))
}

fn map_agent_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentRecord> {
    Ok(AgentRecord {
        id: row.get(0)?,
        session_id: row.get(1)?,
        role: row.get(2)?,
        name: row.get(3)?,
        title: row.get(4)?,
        identity_id: row.get(14)?,
        workspace_id: row.get(15)?,
        parent_workspace_id: row.get(16)?,
        profile: row.get(5)?,
        parent_id: row.get(6)?,
        task_id: row.get(7)?,
        department: row.get(8)?,
        worktree: row.get(9)?,
        branch: row.get(10)?,
        status: row.get(11)?,
        model: row.get(12)?,
        created_at: row.get(13)?,
    })
}

fn normalize_write_scope(scope: &str) -> String {
    scope
        .trim()
        .trim_start_matches("./")
        .trim_end_matches("/**")
        .trim_end_matches('/')
        .to_string()
}

/// Mirrors the scheduler's path-overlap rule. An empty or wildcard scope is
/// unrestricted and conflicts with every other active scope in the project.
fn write_scopes_overlap(left: &[String], right: &[String]) -> bool {
    if left.is_empty() || right.is_empty() {
        return true;
    }
    let is_unrestricted = |scope: &str| matches!(normalize_write_scope(scope).as_str(), "*" | "**");
    if left.iter().any(|scope| is_unrestricted(scope))
        || right.iter().any(|scope| is_unrestricted(scope))
    {
        return true;
    }
    left.iter().any(|a| {
        let a = normalize_write_scope(a);
        right.iter().any(|b| {
            let b = normalize_write_scope(b);
            a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
        })
    })
}

const MCP_TASK_SELECT: &str = "SELECT id, project_id, session_id, agent_id, agent_name,
        task_id, server_id, server_name, tool_name, remote_task_id, status, ttl_secs,
        poll_interval_ms, created_at, updated_at, expires_at,
        CASE WHEN result_json IS NOT NULL AND result_json <> '' THEN 1 ELSE 0 END,
        effect_receipt_id, last_error
     FROM mcp_tasks";

fn insert_mcp_task_row_tx(tx: &rusqlite::Transaction<'_>, task: &McpTask) -> Result<()> {
    tx.execute(
        "INSERT INTO mcp_tasks
         (id, project_id, session_id, agent_id, agent_name, task_id, server_id,
          server_name, tool_name, remote_task_id, status, ttl_secs, poll_interval_ms,
          created_at, updated_at, expires_at, effect_receipt_id, last_error)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
        params![
            task.id,
            task.project_id,
            task.session_id,
            task.agent_id,
            task.agent_name,
            task.task_id,
            task.server_id,
            task.server_name,
            task.tool_name,
            task.remote_task_id,
            task.status,
            task.ttl_secs as i64,
            task.poll_interval_ms as i64,
            task.created_at,
            task.updated_at,
            task.expires_at,
            task.effect_receipt_id,
            task.last_error,
        ],
    )?;
    Ok(())
}

fn map_mcp_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<McpTask> {
    Ok(McpTask {
        id: row.get(0)?,
        project_id: row.get(1)?,
        session_id: row.get(2)?,
        agent_id: row.get(3)?,
        agent_name: row.get(4)?,
        task_id: row.get(5)?,
        server_id: row.get(6)?,
        server_name: row.get(7)?,
        tool_name: row.get(8)?,
        remote_task_id: row.get(9)?,
        status: row.get(10)?,
        ttl_secs: row.get::<_, i64>(11)?.max(0) as u64,
        poll_interval_ms: row.get::<_, i64>(12)?.max(0) as u64,
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
        expires_at: row.get(15)?,
        result_available: row.get::<_, i64>(16)? != 0,
        effect_receipt_id: row.get(17)?,
        last_error: row.get(18)?,
    })
}

fn map_scheduled_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduledTask> {
    let deps = row.get::<_, String>(8)?;
    let write_scope = row.get::<_, String>(9)?;
    Ok(ScheduledTask {
        session_id: row.get(0)?,
        project_id: row.get(1)?,
        plan_seq: row.get::<_, i64>(2)?.max(0) as u64,
        task_id: row.get(3)?,
        department: row.get(4)?,
        title: row.get(5)?,
        priority: row.get(6)?,
        status: row.get(7)?,
        deps: decode_row_json(8, &deps, "scheduled task deps")?,
        write_scope: decode_row_json(9, &write_scope, "scheduled task write_scope")?,
        attempts: row.get::<_, i64>(10)?.max(0) as u32,
        enqueued_at: row.get(11)?,
        started_at: row.get(12)?,
        finished_at: row.get(13)?,
        last_error: row.get(14)?,
        next_attempt_at: row.get(15)?,
    })
}

fn map_plan_task_progress(row: &rusqlite::Row<'_>) -> rusqlite::Result<PlanTaskProgress> {
    Ok(PlanTaskProgress {
        session_id: row.get(0)?,
        project_id: row.get(1)?,
        plan_seq: row.get::<_, i64>(2)?.max(0) as u64,
        task_id: row.get(3)?,
        last_progress_at: row.get(4)?,
        stall_count: row.get::<_, i64>(5)?.max(0) as u32,
        last_turn: row
            .get::<_, Option<i64>>(6)?
            .and_then(|value| u32::try_from(value).ok()),
        last_tool: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn map_scaling_decision(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScalingDecision> {
    let reasons = row.get::<_, String>(16)?;
    let action = row.get::<_, String>(6)?;
    Ok(ScalingDecision {
        decision_id: row.get(0)?,
        decision_key: row.get(1)?,
        project_id: row.get(2)?,
        session_id: row.get(3)?,
        plan_revision: row.get::<_, i64>(5)?.max(0) as u64,
        action: vp_protocol::scaling::ScalingAction::parse(&action).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                6,
                rusqlite::types::Type::Text,
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("invalid stored scaling action: {action}"),
                )),
            )
        })?,
        current_workers: row.get::<_, i64>(7)?.clamp(0, 10) as u32,
        current_labour: row.get::<_, i64>(8)?.clamp(0, 40) as u32,
        target_workers: row.get::<_, i64>(9)?.clamp(0, 10) as u32,
        target_labour: row.get::<_, i64>(10)?.clamp(0, 40) as u32,
        active_workers: row.get::<_, i64>(11)?.clamp(0, 10) as u32,
        active_labour: row.get::<_, i64>(12)?.clamp(0, 40) as u32,
        ready_tasks: row.get::<_, i64>(13)?.max(0) as u32,
        running_tasks: row.get::<_, i64>(14)?.max(0) as u32,
        inputs_hash: row.get(15)?,
        reasons: decode_row_json(16, &reasons, "scaling decision reasons")?,
        manager_recommended: row.get::<_, i64>(17)? != 0,
        manager_evidence: row.get(18)?,
        applied: row.get::<_, i64>(19)? != 0,
        idle_since_workers: row.get(20)?,
        idle_since_labour: row.get(21)?,
        replay_inputs: row
            .get::<_, Option<String>>(23)?
            .map(|json| decode_row_json(23, &json, "scaling replay_inputs"))
            .transpose()?,
        created_at: row.get(22)?,
    })
}

fn insert_scaling_decision_tx(
    tx: &Transaction<'_>,
    decision: &ScalingDecision,
    seq: u64,
) -> Result<()> {
    tx.execute(
        "INSERT INTO scaling_decisions
         (decision_id, session_id, project_id, seq, decision_key, plan_revision, action,
          current_workers, current_labour, target_workers, target_labour, active_workers,
          active_labour, ready_tasks, running_tasks, inputs_hash, reasons,
          manager_recommended, manager_evidence, applied, idle_since_workers,
          idle_since_labour, created_at, replay_inputs_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                 ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)",
        params![
            decision.decision_id,
            decision.session_id,
            decision.project_id,
            seq as i64,
            decision.decision_key,
            decision.plan_revision as i64,
            decision.action.as_str(),
            i64::from(decision.current_workers),
            i64::from(decision.current_labour),
            i64::from(decision.target_workers),
            i64::from(decision.target_labour),
            i64::from(decision.active_workers),
            i64::from(decision.active_labour),
            i64::from(decision.ready_tasks),
            i64::from(decision.running_tasks),
            decision.inputs_hash,
            serde_json::to_string(&decision.reasons)?,
            if decision.manager_recommended { 1 } else { 0 },
            decision.manager_evidence,
            if decision.applied { 1 } else { 0 },
            decision.idle_since_workers,
            decision.idle_since_labour,
            decision.created_at,
            decision
                .replay_inputs
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
        ],
    )?;
    Ok(())
}

fn map_orchestration_recovery(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrchestrationRecovery> {
    Ok(OrchestrationRecovery {
        session_id: row.get(0)?,
        project_id: row.get(1)?,
        plan_seq: row.get::<_, i64>(2)?.max(0) as u64,
        task_id: row.get(3)?,
        department: row.get(4)?,
        action: row.get(5)?,
        status: row.get(6)?,
        attempts: row.get::<_, i64>(7)?.max(0) as u32,
        last_stall_count: row.get::<_, i64>(8)?.max(0) as u32,
        requested_at: row.get(9)?,
        updated_at: row.get(10)?,
        last_error: row.get(11)?,
        next_action_at: row.get(12)?,
    })
}

fn recovery_row_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    plan_seq: u64,
    task_id: &str,
) -> Result<Option<OrchestrationRecovery>> {
    tx.query_row(
        "SELECT session_id, project_id, plan_seq, task_id, department, action, status,
                attempts, last_stall_count, requested_at, updated_at, last_error,
                next_action_at
         FROM orchestration_recoveries
         WHERE session_id = ?1 AND plan_seq = ?2 AND task_id = ?3",
        params![session_id, plan_seq as i64, task_id],
        map_orchestration_recovery,
    )
    .optional()
    .map_err(Into::into)
}

fn upsert_orchestration_recovery(
    tx: &Transaction<'_>,
    recovery: &OrchestrationRecovery,
) -> Result<()> {
    tx.execute(
        "INSERT INTO orchestration_recoveries
         (session_id, plan_seq, task_id, project_id, department, action, status,
          attempts, last_stall_count, requested_at, updated_at, last_error, next_action_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(session_id, plan_seq, task_id) DO UPDATE SET
            project_id = excluded.project_id,
            department = excluded.department,
            action = excluded.action,
            status = excluded.status,
            attempts = excluded.attempts,
            last_stall_count = excluded.last_stall_count,
            requested_at = excluded.requested_at,
            updated_at = excluded.updated_at,
            last_error = excluded.last_error,
            next_action_at = excluded.next_action_at",
        params![
            recovery.session_id,
            recovery.plan_seq as i64,
            recovery.task_id,
            recovery.project_id,
            recovery.department,
            recovery.action,
            recovery.status,
            i64::from(recovery.attempts),
            i64::from(recovery.last_stall_count),
            recovery.requested_at,
            recovery.updated_at,
            recovery.last_error,
            recovery.next_action_at
        ],
    )?;
    Ok(())
}

fn map_steering(row: &rusqlite::Row<'_>) -> rusqlite::Result<SteeringMessage> {
    Ok(SteeringMessage {
        id: row.get(0)?,
        session_id: row.get(1)?,
        agent_id: row.get(2)?,
        task_id: row.get(3)?,
        body: row.get(4)?,
        status: row.get(5)?,
        created_at: row.get(6)?,
        delivered_at: row.get(7)?,
    })
}

const SESSION_CONTINUATION_COLUMNS: &str = "id, session_id, project_id, body, watch_task_ids,
    watch_mode, deadline_at, status, attempts, max_attempts, wake_reason, outcomes,
    last_error, next_attempt_at, created_at, ready_at, delivered_at, updated_at,
    series_id, parent_continuation_id, recurrence_every_secs, recurrence_max_runs, run_count,
    watch_gate_id, lease_owner, lease_expires_at, delivery_attempt";

fn decode_stored_json<T: serde::de::DeserializeOwned>(
    column: usize,
    label: &str,
    raw: &str,
) -> rusqlite::Result<T> {
    serde_json::from_str(raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("malformed stored {label} JSON: {error}"),
            )),
        )
    })
}

fn map_session_continuation(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionContinuation> {
    let watch_task_ids = row.get::<_, String>(4)?;
    let outcomes = row.get::<_, String>(11)?;
    Ok(SessionContinuation {
        id: row.get(0)?,
        session_id: row.get(1)?,
        project_id: row.get(2)?,
        body: row.get(3)?,
        watch_task_ids: decode_stored_json(
            4,
            "session continuation watch_task_ids",
            &watch_task_ids,
        )?,
        watch_mode: row.get(5)?,
        deadline_at: row.get(6)?,
        status: row.get(7)?,
        attempts: row.get::<_, i64>(8)?.max(0) as u32,
        max_attempts: row.get::<_, i64>(9)?.max(1) as u32,
        wake_reason: row.get(10)?,
        outcomes: decode_stored_json(11, "session continuation outcomes", &outcomes)?,
        last_error: row.get(12)?,
        next_attempt_at: row.get(13)?,
        created_at: row.get(14)?,
        ready_at: row.get(15)?,
        delivered_at: row.get(16)?,
        updated_at: row.get(17)?,
        series_id: row.get(18)?,
        parent_continuation_id: row.get(19)?,
        recurrence_every_secs: row
            .get::<_, Option<i64>>(20)?
            .map(|value| value.max(0) as u64),
        recurrence_max_runs: row.get::<_, i64>(21)?.max(1) as u32,
        run_count: row.get::<_, i64>(22)?.max(0) as u32,
        watch_gate_id: row.get(23)?,
        lease_owner: row.get(24)?,
        lease_expires_at: row.get(25)?,
        delivery_attempt: row.get::<_, i64>(26)?.max(0) as u32,
    })
}

fn next_recurring_continuation(
    delivered: &SessionContinuation,
    delivered_at: &str,
) -> Result<Option<SessionContinuation>> {
    let Some(every_secs) = delivered.recurrence_every_secs else {
        return Ok(None);
    };
    if delivered.run_count >= delivered.recurrence_max_runs.max(1) {
        return Ok(None);
    }
    let delivered_at =
        time::OffsetDateTime::parse(delivered_at, &time::format_description::well_known::Rfc3339)
            .map_err(|error| anyhow!("parsing delivery time: {error}"))?;
    let seconds =
        i64::try_from(every_secs).map_err(|_| anyhow!("recurrence interval is too large"))?;
    let deadline = (delivered_at + time::Duration::seconds(seconds))
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|error| anyhow!("formatting recurrence deadline: {error}"))?;
    let series_id = if delivered.series_id.is_empty() {
        delivered.id.clone()
    } else {
        delivered.series_id.clone()
    };
    Ok(Some(SessionContinuation {
        id: Uuid::now_v7().to_string(),
        session_id: delivered.session_id.clone(),
        project_id: delivered.project_id.clone(),
        body: delivered.body.clone(),
        watch_task_ids: Vec::new(),
        watch_mode: "all".to_string(),
        watch_gate_id: None,
        deadline_at: Some(deadline),
        status: "pending".to_string(),
        attempts: 0,
        max_attempts: delivered.max_attempts.max(1),
        wake_reason: None,
        outcomes: Vec::new(),
        last_error: None,
        next_attempt_at: None,
        created_at: delivered.updated_at.clone(),
        ready_at: None,
        delivered_at: None,
        updated_at: delivered.updated_at.clone(),
        series_id,
        parent_continuation_id: Some(delivered.id.clone()),
        recurrence_every_secs: Some(every_secs),
        recurrence_max_runs: delivered.recurrence_max_runs.max(1),
        run_count: delivered.run_count,
        lease_owner: None,
        lease_expires_at: None,
        delivery_attempt: 0,
    }))
}

fn query_session_continuation_tx(
    tx: &Transaction<'_>,
    id: &str,
) -> Result<Option<SessionContinuation>> {
    Ok(tx
        .query_row(
            &format!(
                "SELECT {SESSION_CONTINUATION_COLUMNS} FROM session_continuations WHERE id = ?1"
            ),
            params![id],
            map_session_continuation,
        )
        .optional()?)
}

fn insert_session_continuation_tx(
    tx: &Transaction<'_>,
    continuation: &SessionContinuation,
) -> Result<()> {
    tx.execute(
        "INSERT INTO session_continuations
         (id, session_id, project_id, body, watch_task_ids, watch_mode, deadline_at,
          status, attempts, max_attempts, wake_reason, outcomes, last_error,
          next_attempt_at, created_at, ready_at, delivered_at, updated_at,
          series_id, parent_continuation_id, recurrence_every_secs, recurrence_max_runs,
          run_count, watch_gate_id, lease_owner, lease_expires_at, delivery_attempt)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                 ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27)",
        params![
            continuation.id,
            continuation.session_id,
            continuation.project_id,
            continuation.body,
            serde_json::to_string(&continuation.watch_task_ids)?,
            continuation.watch_mode,
            continuation.deadline_at,
            continuation.status,
            i64::from(continuation.attempts),
            i64::from(continuation.max_attempts),
            continuation.wake_reason,
            serde_json::to_string(&continuation.outcomes)?,
            continuation.last_error,
            continuation.next_attempt_at,
            continuation.created_at,
            continuation.ready_at,
            continuation.delivered_at,
            continuation.updated_at,
            continuation.series_id,
            continuation.parent_continuation_id,
            continuation
                .recurrence_every_secs
                .map(|value| i64::try_from(value).unwrap_or(i64::MAX)),
            i64::from(continuation.recurrence_max_runs),
            i64::from(continuation.run_count),
            continuation.watch_gate_id,
            continuation.lease_owner,
            continuation.lease_expires_at,
            i64::from(continuation.delivery_attempt)
        ],
    )?;
    Ok(())
}

pub(crate) fn steering_content(message: &SteeringMessage) -> String {
    format!("[Operator steering #{}] {}", message.id, message.body)
}

fn replace_run_journal_projections_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    runs: &[SessionRun],
    steps: &[RunStep],
    checkpoints: &[RunCheckpoint],
) -> Result<()> {
    for run in runs {
        if run.session_id != session_id {
            return Err(anyhow!("run {} belongs to a different session", run.run_id));
        }
        tx.execute(
            "INSERT INTO session_runs
             (run_id, session_id, project_id, agent_id, agent_name, agent_role, task_id,
              department, objective, provider, model, status, attempt, resumed_from_run_id,
              resume_root_id, top_level, started_at, updated_at, ended_at, budget_json,
              worktree_head, plan_revision, last_event_seq, failure_json, runtime_snapshot_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                     ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)
             ON CONFLICT(run_id) DO UPDATE SET
                session_id = excluded.session_id,
                project_id = excluded.project_id,
                agent_id = excluded.agent_id,
                agent_name = excluded.agent_name,
                agent_role = excluded.agent_role,
                task_id = excluded.task_id,
                department = excluded.department,
                objective = excluded.objective,
                provider = excluded.provider,
                model = excluded.model,
                status = excluded.status,
                attempt = excluded.attempt,
                resumed_from_run_id = excluded.resumed_from_run_id,
                resume_root_id = excluded.resume_root_id,
                top_level = excluded.top_level,
                started_at = excluded.started_at,
                updated_at = excluded.updated_at,
                ended_at = excluded.ended_at,
                budget_json = excluded.budget_json,
                worktree_head = excluded.worktree_head,
                plan_revision = excluded.plan_revision,
                last_event_seq = excluded.last_event_seq,
                failure_json = excluded.failure_json,
                runtime_snapshot_json = excluded.runtime_snapshot_json",
            params![
                run.run_id,
                run.session_id,
                run.project_id,
                run.agent_id,
                run.agent_name,
                run.agent_role,
                run.task_id,
                run.department,
                run.objective,
                run.provider,
                run.model,
                run.status,
                i64::from(run.attempt),
                run.resumed_from_run_id,
                run.resume_root_id,
                if run.top_level { 1 } else { 0 },
                run.started_at,
                run.updated_at,
                run.ended_at,
                serde_json::to_string(&run.budget)?,
                run.worktree_head,
                i64::from(run.plan_revision),
                run.last_event_seq as i64,
                run.failure
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?,
                run.runtime_snapshot
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()?
            ],
        )?;
    }
    let run_ids = runs
        .iter()
        .map(|run| run.run_id.clone())
        .collect::<std::collections::HashSet<_>>();
    let mut stmt = tx.prepare("SELECT run_id FROM session_runs WHERE session_id = ?1")?;
    let projected = stmt
        .query_map(params![session_id], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    for run_id in projected {
        if run_ids.contains(&run_id) {
            continue;
        }
        let has_tools: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM run_tool_calls WHERE run_id = ?1)",
            params![run_id],
            |row| row.get(0),
        )?;
        if !has_tools {
            tx.execute(
                "DELETE FROM session_runs WHERE run_id = ?1",
                params![run_id],
            )?;
        }
    }
    tx.execute(
        "DELETE FROM run_steps WHERE session_id = ?1",
        params![session_id],
    )?;
    for step in steps {
        if step.session_id != session_id {
            return Err(anyhow!(
                "run step {} belongs to a different session",
                step.step_id
            ));
        }
        insert_run_step_tx(tx, step)?;
    }
    tx.execute(
        "DELETE FROM run_checkpoints WHERE session_id = ?1",
        params![session_id],
    )?;
    for checkpoint in checkpoints {
        if checkpoint.session_id != session_id {
            return Err(anyhow!(
                "run checkpoint {} belongs to a different session",
                checkpoint.checkpoint_id
            ));
        }
        tx.execute(
            "INSERT INTO run_checkpoints
             (checkpoint_id, run_id, session_id, seq, turn, message_cursor, event_cursor,
              budget_json, worktree_head, plan_revision, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                checkpoint.checkpoint_id,
                checkpoint.run_id,
                checkpoint.session_id,
                checkpoint.seq as i64,
                i64::from(checkpoint.turn),
                checkpoint.message_cursor as i64,
                checkpoint.event_cursor as i64,
                serde_json::to_string(&checkpoint.budget)?,
                checkpoint.worktree_head,
                i64::from(checkpoint.plan_revision),
                checkpoint.created_at
            ],
        )?;
    }
    Ok(())
}

fn next_event_seq_tx(tx: &Transaction<'_>, session_id: &str) -> Result<u64> {
    Ok(tx.query_row(
        "SELECT COALESCE(MAX(seq), 0) + 1 FROM events WHERE session_id = ?1",
        params![session_id],
        |row| row.get(0),
    )?)
}

fn validate_run_status(status: &str, allowed: &[&str]) -> Result<()> {
    if !allowed.contains(&status) {
        return Err(anyhow!(
            "invalid run status {status}; expected {}",
            allowed.join(", ")
        ));
    }
    Ok(())
}

fn validate_step_status(status: &str, allowed: &[&str]) -> Result<()> {
    if !allowed.contains(&status) {
        return Err(anyhow!(
            "invalid run step status {status}; expected {}",
            allowed.join(", ")
        ));
    }
    Ok(())
}

fn insert_session_run_tx(tx: &Transaction<'_>, run: &SessionRun) -> Result<()> {
    tx.execute(
        "INSERT INTO session_runs
         (run_id, session_id, project_id, agent_id, agent_name, agent_role, task_id,
          department, objective, provider, model, status, attempt, resumed_from_run_id,
          resume_root_id, top_level, started_at, updated_at, ended_at, budget_json,
          worktree_head, plan_revision, last_event_seq, failure_json, runtime_snapshot_json)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                 ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
        params![
            run.run_id,
            run.session_id,
            run.project_id,
            run.agent_id,
            run.agent_name,
            run.agent_role,
            run.task_id,
            run.department,
            run.objective,
            run.provider,
            run.model,
            run.status,
            i64::from(run.attempt),
            run.resumed_from_run_id,
            run.resume_root_id,
            if run.top_level { 1 } else { 0 },
            run.started_at,
            run.updated_at,
            run.ended_at,
            serde_json::to_string(&run.budget)?,
            run.worktree_head,
            i64::from(run.plan_revision),
            run.last_event_seq as i64,
            run.failure
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            run.runtime_snapshot
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?
        ],
    )?;
    Ok(())
}

fn insert_run_step_tx(tx: &Transaction<'_>, step: &RunStep) -> Result<()> {
    tx.execute(
        "INSERT INTO run_steps
         (step_id, run_id, session_id, seq, turn, kind, status, input_hash, output_hash,
          payload_json, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            step.step_id,
            step.run_id,
            step.session_id,
            step.seq as i64,
            i64::from(step.turn),
            step.kind,
            step.status,
            step.input_hash,
            step.output_hash,
            serde_json::to_string(&step.payload)?,
            step.created_at,
            step.updated_at
        ],
    )?;
    Ok(())
}

fn insert_run_tool_call_tx(tx: &Transaction<'_>, tool: &RunToolCall) -> Result<()> {
    tx.execute(
        "INSERT INTO run_tool_calls
         (run_id, session_id, step_id, tool_call_id, tool_name, input_fingerprint, status,
          result_json, error, consumed_by_run_id, consumed_at, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            tool.run_id,
            tool.session_id,
            tool.step_id,
            tool.tool_call_id,
            tool.tool_name,
            tool.input_fingerprint,
            tool.status,
            tool.result
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?,
            tool.error,
            tool.consumed_by_run_id,
            tool.consumed_at,
            tool.created_at,
            tool.updated_at
        ],
    )?;
    Ok(())
}

fn map_effect_receipt(row: &rusqlite::Row<'_>) -> rusqlite::Result<EffectReceipt> {
    let target: String = row.get(5)?;
    let state: String = row.get(7)?;
    let evidence_json: String = row.get(11)?;
    Ok(EffectReceipt {
        id: row.get(0)?,
        session_id: row.get(1)?,
        task_id: row.get(2)?,
        attempt: row.get::<_, i64>(3)?.max(0) as u64,
        tool: row.get(4)?,
        target: EffectTarget::parse(&target),
        request_hash: row.get(6)?,
        state: EffectState::parse(&state).unwrap_or(EffectState::Unknown),
        provider_key: row.get(8)?,
        external_id: row.get(9)?,
        response_hash: row.get(10)?,
        evidence: decode_stored_json(11, "effect receipt evidence", &evidence_json)?,
        created_at: row.get(12)?,
        resolved_at: row.get(13)?,
    })
}

fn insert_effect_tx(conn: &Connection, receipt: &EffectReceipt) -> Result<()> {
    conn.execute(
        "INSERT INTO effect_receipts
         (id, session_id, task_id, attempt, tool, target, request_hash, state,
          provider_key, external_id, response_hash, evidence_json, created_at, resolved_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            receipt.id,
            receipt.session_id,
            receipt.task_id,
            receipt.attempt as i64,
            receipt.tool,
            receipt.target.canonical(),
            receipt.request_hash,
            receipt.state.as_str(),
            receipt.provider_key,
            receipt.external_id,
            receipt.response_hash,
            serde_json::to_string(&receipt.evidence)?,
            receipt.created_at,
            receipt.resolved_at
        ],
    )?;
    Ok(())
}

fn effect_by_id_tx(conn: &Connection, id: &str) -> Result<Option<EffectReceipt>> {
    conn.query_row(
        "SELECT id, session_id, task_id, attempt, tool, target, request_hash, state,
                provider_key, external_id, response_hash, evidence_json, created_at,
                resolved_at
         FROM effect_receipts WHERE id = ?1",
        params![id],
        map_effect_receipt,
    )
    .optional()
    .map_err(Into::into)
}

fn latest_effect_tx(
    conn: &Connection,
    session_id: &str,
    task_id: Option<&str>,
    tool: &str,
    target: &str,
    request_hash: &str,
) -> Result<Option<EffectReceipt>> {
    query_latest_effect(conn, session_id, task_id, tool, target, request_hash)
}

fn query_latest_effect(
    conn: &Connection,
    session_id: &str,
    task_id: Option<&str>,
    tool: &str,
    target: &str,
    request_hash: &str,
) -> Result<Option<EffectReceipt>> {
    conn.query_row(
        "SELECT id, session_id, task_id, attempt, tool, target, request_hash, state,
                provider_key, external_id, response_hash, evidence_json, created_at,
                resolved_at
         FROM effect_receipts
         WHERE session_id = ?1
           AND COALESCE(task_id, '') = COALESCE(?2, '')
           AND tool = ?3 AND target = ?4 AND request_hash = ?5
         ORDER BY attempt DESC, created_at DESC, id DESC
         LIMIT 1",
        params![session_id, task_id, tool, target, request_hash],
        map_effect_receipt,
    )
    .optional()
    .map_err(Into::into)
}

fn insert_effect_event_tx(tx: &Transaction<'_>, receipt: &EffectReceipt) -> Result<Event> {
    let kind = match receipt.state {
        EffectState::Intent => vp_protocol::types::EFFECT_INTENT_EVENT,
        EffectState::Done => vp_protocol::types::EFFECT_SETTLED_EVENT,
        EffectState::Failed => vp_protocol::types::EFFECT_FAILED_EVENT,
        EffectState::Unknown => vp_protocol::types::EFFECT_UNKNOWN_EVENT,
    };
    insert_event_tx(
        tx,
        &receipt.session_id,
        kind,
        serde_json::json!({"receipt": serde_json::to_value(receipt)?}),
    )
}

fn validate_effect_state(state: &EffectState, allowed: &[EffectState]) -> Result<()> {
    if !allowed.contains(state) {
        return Err(anyhow!(
            "invalid effect state {} for this operation",
            state.as_str()
        ));
    }
    Ok(())
}

fn validate_effect_receipt(receipt: &EffectReceipt) -> Result<()> {
    if receipt.id.trim().is_empty() {
        return Err(anyhow!("effect receipt id is required"));
    }
    if receipt.session_id.trim().is_empty() {
        return Err(anyhow!("effect receipt session_id is required"));
    }
    if receipt.tool.trim().is_empty() {
        return Err(anyhow!("effect receipt tool is required"));
    }
    if receipt.target.kind.trim().is_empty() {
        return Err(anyhow!("effect receipt target kind is required"));
    }
    if receipt.request_hash.trim().is_empty() {
        return Err(anyhow!("effect receipt request_hash is required"));
    }
    if receipt.evidence.paths.len() > 64 {
        return Err(anyhow!("effect receipt has too many path evidence rows"));
    }
    Ok(())
}

fn is_constraint_violation(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<rusqlite::Error>(),
            Some(rusqlite::Error::SqliteFailure(inner, _))
                if inner.code == rusqlite::ErrorCode::ConstraintViolation
        )
    })
}

fn bounded_label(value: Option<&str>, max_chars: usize) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.chars().take(max_chars).collect())
}

fn load_session_run_tx(tx: &Transaction<'_>, run_id: &str) -> Result<SessionRun> {
    tx.query_row(
        "SELECT run_id, session_id, project_id, agent_id, agent_name, agent_role, task_id,
                department, objective, provider, model, status, attempt, resumed_from_run_id,
                resume_root_id, top_level, started_at, updated_at, ended_at, budget_json,
                worktree_head, plan_revision, last_event_seq, failure_json, runtime_snapshot_json
         FROM session_runs WHERE run_id = ?1",
        params![run_id],
        map_session_run,
    )
    .optional()?
    .ok_or_else(|| anyhow!("run not found: {run_id}"))
}

fn map_session_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionRun> {
    let budget_json: String = row.get(19)?;
    let failure_json: Option<String> = row.get(23)?;
    let runtime_snapshot_json: Option<String> = row.get(24)?;
    Ok(SessionRun {
        run_id: row.get(0)?,
        session_id: row.get(1)?,
        project_id: row.get(2)?,
        agent_id: row.get(3)?,
        agent_name: row.get(4)?,
        agent_role: row.get(5)?,
        task_id: row.get(6)?,
        department: row.get(7)?,
        objective: row.get(8)?,
        provider: row.get(9)?,
        model: row.get(10)?,
        status: row.get(11)?,
        attempt: row.get::<_, i64>(12)?.max(1) as u32,
        resumed_from_run_id: row.get(13)?,
        resume_root_id: row.get(14)?,
        top_level: row.get::<_, i64>(15)? != 0,
        started_at: row.get(16)?,
        updated_at: row.get(17)?,
        ended_at: row.get(18)?,
        budget: decode_stored_json(19, "session run budget", &budget_json)?,
        worktree_head: row.get(20)?,
        plan_revision: row.get::<_, i64>(21)?.max(0) as u32,
        runtime_snapshot: match runtime_snapshot_json {
            Some(json) => Some(decode_stored_json(
                24,
                "session run runtime_snapshot",
                &json,
            )?),
            None => None,
        },
        last_event_seq: row.get::<_, i64>(22)?.max(0) as u64,
        failure: match failure_json {
            Some(json) => Some(decode_stored_json(23, "session run failure", &json)?),
            None => None,
        },
    })
}

fn map_run_step(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunStep> {
    let payload_json: String = row.get(9)?;
    Ok(RunStep {
        step_id: row.get(0)?,
        run_id: row.get(1)?,
        session_id: row.get(2)?,
        seq: row.get::<_, i64>(3)?.max(0) as u64,
        turn: row.get::<_, i64>(4)?.max(0) as u32,
        kind: row.get(5)?,
        status: row.get(6)?,
        input_hash: row.get(7)?,
        output_hash: row.get(8)?,
        payload: decode_stored_json(9, "run step payload", &payload_json)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

fn map_run_tool_call(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunToolCall> {
    let result_json: Option<String> = row.get(7)?;
    Ok(RunToolCall {
        run_id: row.get(0)?,
        session_id: row.get(1)?,
        step_id: row.get(2)?,
        tool_call_id: row.get(3)?,
        tool_name: row.get(4)?,
        input_fingerprint: row.get(5)?,
        status: row.get(6)?,
        result: result_json
            .map(|json| decode_stored_json(7, "run tool result", &json))
            .transpose()?,
        error: row.get(8)?,
        consumed_by_run_id: row.get(9)?,
        consumed_at: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

fn map_context_checkpoint(row: &rusqlite::Row<'_>) -> rusqlite::Result<ContextCheckpoint> {
    let structured_state: Option<String> = row.get(15)?;
    Ok(ContextCheckpoint {
        id: row.get(0)?,
        session_id: row.get(1)?,
        project_id: row.get(2)?,
        label: row.get(3)?,
        mode: row.get(4)?,
        summary: row.get(5)?,
        through_message_id: row.get(6)?,
        message_cursor: row.get::<_, i64>(7)?.max(0) as usize,
        plan_revision: row.get::<_, i64>(8)?.max(0) as u32,
        provider: row.get(9)?,
        model: row.get(10)?,
        prompt_prefix_hash: row.get(11)?,
        worktree_head: row.get(12)?,
        tokens_before: row.get::<_, i64>(13)?.max(0) as u64,
        tokens_after: row.get::<_, i64>(14)?.max(0) as u64,
        structured_state: structured_state
            .map(|value| decode_stored_json(15, "context checkpoint structured_state", &value))
            .transpose()?,
        source_compaction_seq: row
            .get::<_, Option<i64>>(16)?
            .map(|value| value.max(0) as u64),
        automatic: row.get::<_, i64>(17)? != 0,
        created_at: row.get(18)?,
    })
}

fn validate_supervised_process_row(process: &SupervisedProcess) -> Result<()> {
    if process.id.trim().is_empty() || process.id.len() > 128 {
        return Err(anyhow!("supervised process id is empty or too long"));
    }
    if process.session_id.trim().is_empty() {
        return Err(anyhow!("supervised process session id is empty"));
    }
    if process.command.len() > 16_384 {
        return Err(anyhow!(
            "supervised process command exceeds the 16 KiB limit"
        ));
    }
    if process.argv.len() > 64 {
        return Err(anyhow!("supervised process argv exceeds 64 entries"));
    }
    if let Some(pid) = process.pid
        && (pid <= 0 || pid > i32::MAX as i64)
    {
        return Err(anyhow!("supervised process pid is out of range"));
    }
    if let Some(pgid) = process.pgid
        && (pgid <= 0 || pgid > i32::MAX as i64)
    {
        return Err(anyhow!("supervised process pgid is out of range"));
    }
    if !matches!(
        process.state.as_str(),
        "starting"
            | "running"
            | "restarting"
            | "exited"
            | "stopped"
            | "lost"
            | "unknown"
            | "blocked"
    ) {
        return Err(anyhow!(
            "invalid supervised process state: {}",
            process.state
        ));
    }
    if process.output_path.len() > 4_096 || process.cwd.len() > 4_096 {
        return Err(anyhow!("supervised process path is too long"));
    }
    if process.idle_ttl_secs == 0 || process.idle_ttl_secs > 86_400 {
        return Err(anyhow!(
            "supervised process idle TTL must be 1..86400 seconds"
        ));
    }
    if process.max_output_bytes < 4_096 || process.max_output_bytes > 16 * 1024 * 1024 {
        return Err(anyhow!(
            "supervised process max_output_bytes must be 4096..16777216"
        ));
    }
    if process.max_output_lines < 100 || process.max_output_lines > 1_000_000 {
        return Err(anyhow!(
            "supervised process max_output_lines must be 100..1000000"
        ));
    }
    Ok(())
}

fn map_supervised_process(row: &rusqlite::Row<'_>) -> rusqlite::Result<SupervisedProcess> {
    let argv: String = row.get(4)?;
    Ok(SupervisedProcess {
        id: row.get(0)?,
        session_id: row.get(1)?,
        name: row.get(2)?,
        command: row.get(3)?,
        argv: decode_stored_json(4, "supervised process argv", &argv)?,
        cwd: row.get(5)?,
        worktree: row.get(6)?,
        env_hash: row.get(7)?,
        command_hash: row.get(8)?,
        state: row.get(9)?,
        pid: row.get(10)?,
        pgid: row.get(11)?,
        nonce: row.get(12)?,
        started_at: row.get(13)?,
        process_started_at: row.get(14)?,
        heartbeat_at: row.get(15)?,
        finished_at: row.get(16)?,
        exit_code: row.get::<_, Option<i64>>(17)?.map(|value| value as i32),
        signal: row.get::<_, Option<i64>>(18)?.map(|value| value as i32),
        output_path: row.get(19)?,
        output_bytes: row.get::<_, i64>(20)?.max(0) as u64,
        output_lines: row.get::<_, i64>(21)?.max(0) as u64,
        total_output_bytes: row.get::<_, i64>(22)?.max(0) as u64,
        output_rotations: row.get::<_, i64>(23)?.max(0) as u64,
        max_output_bytes: row.get::<_, i64>(24)?.max(1) as u64,
        max_output_lines: row.get::<_, i64>(25)?.max(1) as u64,
        owner_instance: row.get(26)?,
        retention_deadline: row.get(27)?,
        idle_ttl_secs: row.get::<_, i64>(28)?.max(1) as u64,
        last_access_at: row.get(29)?,
        restart_attempts: row.get::<_, i64>(30)?.max(0) as u32,
        restart_blocked_reason: row.get(31)?,
        detail: row.get(32)?,
    })
}

fn insert_supervised_process_tx(tx: &Transaction<'_>, process: &SupervisedProcess) -> Result<()> {
    tx.execute(
        "INSERT INTO supervised_processes
         (id, session_id, name, command, argv, cwd, worktree, env_hash,
          command_hash, state, pid, pgid, nonce, started_at, process_started_at,
          heartbeat_at, finished_at, exit_code, signal, output_path, output_bytes,
          output_lines, total_output_bytes, output_rotations, max_output_bytes,
          max_output_lines, owner_instance,
          retention_deadline, idle_ttl_secs, last_access_at, restart_attempts,
          restart_blocked_reason, detail)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                 ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26,
                 ?27, ?28, ?29, ?30, ?31, ?32, ?33)",
        params![
            process.id,
            process.session_id,
            process.name,
            process.command,
            serde_json::to_string(&process.argv)?,
            process.cwd,
            process.worktree,
            process.env_hash,
            process.command_hash,
            process.state,
            process.pid,
            process.pgid,
            process.nonce,
            process.started_at,
            process.process_started_at,
            process.heartbeat_at,
            process.finished_at,
            process.exit_code.map(i64::from),
            process.signal.map(i64::from),
            process.output_path,
            process.output_bytes as i64,
            process.output_lines as i64,
            process.total_output_bytes as i64,
            process.output_rotations as i64,
            process.max_output_bytes as i64,
            process.max_output_lines as i64,
            process.owner_instance,
            process.retention_deadline,
            process.idle_ttl_secs as i64,
            process.last_access_at,
            i64::from(process.restart_attempts),
            process.restart_blocked_reason,
            process.detail,
        ],
    )?;
    Ok(())
}

fn update_supervised_process_tx(tx: &Transaction<'_>, process: &SupervisedProcess) -> Result<()> {
    let changed = tx.execute(
        "UPDATE supervised_processes SET
            name = ?2, command = ?3, argv = ?4, cwd = ?5, worktree = ?6,
            env_hash = ?7, command_hash = ?8, state = ?9, pid = ?10, pgid = ?11,
            nonce = ?12, started_at = ?13, process_started_at = ?14,
            heartbeat_at = ?15, finished_at = ?16, exit_code = ?17, signal = ?18,
            output_path = ?19, output_bytes = ?20, output_lines = ?21,
            total_output_bytes = ?22, output_rotations = ?23,
            max_output_bytes = ?24, max_output_lines = ?25, owner_instance = ?26,
            retention_deadline = ?27, idle_ttl_secs = ?28, last_access_at = ?29,
            restart_attempts = ?30, restart_blocked_reason = ?31, detail = ?32
         WHERE id = ?1 AND session_id = ?33",
        params![
            process.id,
            process.name,
            process.command,
            serde_json::to_string(&process.argv)?,
            process.cwd,
            process.worktree,
            process.env_hash,
            process.command_hash,
            process.state,
            process.pid,
            process.pgid,
            process.nonce,
            process.started_at,
            process.process_started_at,
            process.heartbeat_at,
            process.finished_at,
            process.exit_code.map(i64::from),
            process.signal.map(i64::from),
            process.output_path,
            process.output_bytes as i64,
            process.output_lines as i64,
            process.total_output_bytes as i64,
            process.output_rotations as i64,
            process.max_output_bytes as i64,
            process.max_output_lines as i64,
            process.owner_instance,
            process.retention_deadline,
            process.idle_ttl_secs as i64,
            process.last_access_at,
            i64::from(process.restart_attempts),
            process.restart_blocked_reason,
            process.detail,
            process.session_id,
        ],
    )?;
    if changed == 0 {
        return Err(anyhow!("supervised process not found: {}", process.id));
    }
    Ok(())
}

fn replace_supervised_processes_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    processes: &[SupervisedProcess],
) -> Result<()> {
    tx.execute(
        "DELETE FROM supervised_processes WHERE session_id = ?1",
        params![session_id],
    )?;
    for process in processes {
        if process.session_id != session_id {
            return Err(anyhow!(
                "supervised process {} belongs to a different session",
                process.id
            ));
        }
        validate_supervised_process_row(process)?;
        insert_supervised_process_tx(tx, process)?;
    }
    Ok(())
}

fn insert_context_checkpoint_tx(
    tx: &Transaction<'_>,
    checkpoint: &ContextCheckpoint,
) -> Result<()> {
    let structured_state = checkpoint
        .structured_state
        .as_ref()
        .map(serde_json::to_string)
        .transpose()?;
    tx.execute(
        "INSERT INTO context_checkpoints
         (id, session_id, project_id, label, mode, summary, through_message_id,
          message_cursor, plan_revision, provider, model, prompt_prefix_hash,
          worktree_head, tokens_before, tokens_after, structured_state,
          source_compaction_seq, automatic, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                 ?15, ?16, ?17, ?18, ?19)",
        params![
            checkpoint.id,
            checkpoint.session_id,
            checkpoint.project_id,
            checkpoint.label,
            checkpoint.mode,
            checkpoint.summary,
            checkpoint.through_message_id,
            checkpoint.message_cursor as i64,
            i64::from(checkpoint.plan_revision),
            checkpoint.provider,
            checkpoint.model,
            checkpoint.prompt_prefix_hash,
            checkpoint.worktree_head,
            checkpoint.tokens_before as i64,
            checkpoint.tokens_after as i64,
            structured_state,
            checkpoint.source_compaction_seq.map(|value| value as i64),
            if checkpoint.automatic { 1 } else { 0 },
            checkpoint.created_at,
        ],
    )?;
    Ok(())
}

fn replace_context_checkpoints_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    checkpoints: &[ContextCheckpoint],
) -> Result<()> {
    tx.execute(
        "DELETE FROM context_checkpoints WHERE session_id = ?1",
        params![session_id],
    )?;
    for checkpoint in checkpoints {
        if checkpoint.session_id != session_id {
            return Err(anyhow!(
                "context checkpoint {} belongs to a different session",
                checkpoint.id
            ));
        }
        insert_context_checkpoint_tx(tx, checkpoint)?;
    }
    Ok(())
}

fn context_message_cursor_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    through_message_id: Option<&str>,
    fallback: usize,
) -> Result<usize> {
    let Some(through_message_id) = through_message_id else {
        return Ok(fallback);
    };
    let cursor = tx
        .query_row(
            "SELECT COUNT(*) FROM messages
             WHERE session_id = ?1
               AND rowid <= (SELECT rowid FROM messages WHERE session_id = ?1 AND id = ?2)",
            params![session_id, through_message_id],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    Ok(cursor.unwrap_or(fallback as i64).max(0) as usize)
}

fn payload_with_checkpoint_id(
    mut payload: serde_json::Value,
    checkpoint_id: &str,
) -> Result<serde_json::Value> {
    let object = payload
        .as_object_mut()
        .ok_or_else(|| anyhow!("context checkpoint payload must be an object"))?;
    object.insert("checkpoint_id".into(), serde_json::json!(checkpoint_id));
    Ok(payload)
}

fn validate_context_checkpoint_row(checkpoint: &ContextCheckpoint) -> Result<()> {
    if checkpoint.id.trim().is_empty()
        || checkpoint.session_id.trim().is_empty()
        || checkpoint.project_id.trim().is_empty()
    {
        return Err(anyhow!("context checkpoint row is missing required ids"));
    }
    if !matches!(checkpoint.mode.as_str(), "summary" | "trim" | "manual") {
        return Err(anyhow!(
            "unsupported context checkpoint mode: {}",
            checkpoint.mode
        ));
    }
    if checkpoint
        .summary
        .as_ref()
        .is_some_and(|summary| summary.len() > 128 * 1024)
    {
        return Err(anyhow!("context checkpoint summary exceeds 128 KiB"));
    }
    if let Some(state) = &checkpoint.structured_state {
        let encoded = serde_json::to_vec(state)?;
        if encoded.len() > 16 * 1024 {
            return Err(anyhow!(
                "context checkpoint structured state exceeds 16 KiB"
            ));
        }
    }
    Ok(())
}

fn map_run_checkpoint(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunCheckpoint> {
    let budget_json: String = row.get(7)?;
    Ok(RunCheckpoint {
        checkpoint_id: row.get(0)?,
        run_id: row.get(1)?,
        session_id: row.get(2)?,
        seq: row.get::<_, i64>(3)?.max(0) as u64,
        turn: row.get::<_, i64>(4)?.max(0) as u32,
        message_cursor: row.get::<_, i64>(5)?.max(0) as u64,
        event_cursor: row.get::<_, i64>(6)?.max(0) as u64,
        budget: decode_stored_json(7, "run checkpoint budget", &budget_json)?,
        worktree_head: row.get(8)?,
        plan_revision: row.get::<_, i64>(9)?.max(0) as u32,
        created_at: row.get(10)?,
    })
}

#[cfg(test)]
pub(crate) fn test_map_run_checkpoint(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunCheckpoint> {
    map_run_checkpoint(row)
}

fn insert_event_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    kind: &str,
    payload: serde_json::Value,
) -> Result<Event> {
    insert_event_at_tx(tx, session_id, kind, payload, &now_rfc3339())
}

/// Insert an event with an explicit timestamp. Callers that must keep an
/// event and a projection timestamp byte-identical (cache epochs) generate the
/// timestamp once.
fn insert_event_at_tx(
    tx: &Transaction<'_>,
    session_id: &str,
    kind: &str,
    payload: serde_json::Value,
    created_at: &str,
) -> Result<Event> {
    let seq = next_event_seq_tx(tx, session_id)?;
    let event = Event {
        session_id: session_id.to_string(),
        seq,
        kind: kind.to_string(),
        payload,
        created_at: created_at.to_string(),
    };
    tx.execute(
        "INSERT INTO events (session_id, seq, type, payload, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            event.session_id,
            event.seq as i64,
            event.kind,
            serde_json::to_string(&event.payload)?,
            event.created_at
        ],
    )?;
    Ok(event)
}

fn cache_epoch_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

fn prompt_prefix_aggregate_equal(
    left: &PromptPrefixAggregate,
    right: &PromptPrefixAggregate,
) -> bool {
    left.project_id == right.project_id
        && left.cache_epoch == right.cache_epoch
        && left.model == right.model
        && left.tool_bundle == right.tool_bundle
        && left.tool_bundle_hash == right.tool_bundle_hash
        && left.core_hash == right.core_hash
        && left.project_hash == right.project_hash
        && left.core_sections == right.core_sections
        && left.project_sections == right.project_sections
        && left.first_seen == right.first_seen
        && left.last_seen == right.last_seen
        && left.observed_input_tokens == right.observed_input_tokens
        && left.observed_cache_read_tokens == right.observed_cache_read_tokens
        && left.session_count == right.session_count
        && left.call_count == right.call_count
}

fn map_prompt_prefix_observation(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<PromptPrefixObservation> {
    let core_sections: String = row.get(8)?;
    let project_sections: String = row.get(9)?;
    Ok(PromptPrefixObservation {
        project_id: row.get(0)?,
        cache_epoch: row.get(1)?,
        session_id: row.get(2)?,
        model: row.get(3)?,
        tool_bundle: row.get(4)?,
        tool_bundle_hash: row.get(5)?,
        core_hash: row.get(6)?,
        project_hash: row.get(7)?,
        core_sections: decode_stored_json(8, "prompt prefix core_sections", &core_sections)?,
        project_sections: decode_stored_json(
            9,
            "prompt prefix project_sections",
            &project_sections,
        )?,
        first_seen: row.get(10)?,
        last_seen: row.get(11)?,
        observed_input_tokens: row.get::<_, i64>(12)?.max(0) as u64,
        observed_cache_read_tokens: row.get::<_, i64>(13)?.max(0) as u64,
        calls: row.get::<_, i64>(14)?.max(0) as u64,
    })
}

fn map_prompt_prefix_aggregate(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromptPrefixAggregate> {
    let core_sections: String = row.get(7)?;
    let project_sections: String = row.get(8)?;
    Ok(PromptPrefixAggregate {
        project_id: row.get(0)?,
        cache_epoch: row.get(1)?,
        model: row.get(2)?,
        tool_bundle: row.get(3)?,
        tool_bundle_hash: row.get(4)?,
        core_hash: row.get(5)?,
        project_hash: row.get(6)?,
        core_sections: decode_stored_json(7, "prompt aggregate core_sections", &core_sections)?,
        project_sections: decode_stored_json(
            8,
            "prompt aggregate project_sections",
            &project_sections,
        )?,
        first_seen: row.get(9)?,
        last_seen: row.get(10)?,
        observed_input_tokens: row.get::<_, i64>(11)?.max(0) as u64,
        observed_cache_read_tokens: row.get::<_, i64>(12)?.max(0) as u64,
        session_count: row.get::<_, i64>(13)?.max(0) as u64,
        call_count: row.get::<_, i64>(14)?.max(0) as u64,
    })
}

fn record_prompt_prefix_call_tx(
    tx: &Transaction<'_>,
    call: &PromptPrefixCall,
    at: &str,
) -> Result<PromptPrefixRecord> {
    let existing_calls: Option<i64> = tx
        .query_row(
            "SELECT calls FROM prompt_prefix_observations
             WHERE project_id = ?1 AND cache_epoch = ?2 AND session_id = ?3",
            params![call.project_id, call.cache_epoch, call.session_id],
            |row| row.get(0),
        )
        .optional()?;
    let prior_sessions: i64 = tx.query_row(
        "SELECT COUNT(*) FROM prompt_prefix_observations
         WHERE project_id = ?1 AND cache_epoch = ?2 AND session_id != ?3",
        params![call.project_id, call.cache_epoch, call.session_id],
        |row| row.get(0),
    )?;
    let core_sections = serde_json::to_string(&call.core_sections)?;
    let project_sections = serde_json::to_string(&call.project_sections)?;
    let input = i64::try_from(call.input_tokens).unwrap_or(i64::MAX);
    let read = i64::try_from(call.cache_read_tokens.min(call.input_tokens)).unwrap_or(i64::MAX);
    tx.execute(
        "INSERT INTO prompt_prefix_observations
         (project_id, cache_epoch, session_id, model, tool_bundle, tool_bundle_hash,
          core_hash, project_hash, core_sections, project_sections,
          first_seen, last_seen, observed_input_tokens,
          observed_cache_read_tokens, calls)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11, ?12, ?13, 1)
         ON CONFLICT(project_id, cache_epoch, session_id) DO UPDATE SET
            model = excluded.model,
            tool_bundle = excluded.tool_bundle,
            tool_bundle_hash = excluded.tool_bundle_hash,
            core_hash = excluded.core_hash,
            project_hash = excluded.project_hash,
            core_sections = excluded.core_sections,
            project_sections = excluded.project_sections,
            first_seen = MIN(prompt_prefix_observations.first_seen, excluded.first_seen),
            last_seen = MAX(prompt_prefix_observations.last_seen, excluded.last_seen),
            observed_input_tokens =
                prompt_prefix_observations.observed_input_tokens + excluded.observed_input_tokens,
            observed_cache_read_tokens =
                prompt_prefix_observations.observed_cache_read_tokens
                + excluded.observed_cache_read_tokens,
            calls = prompt_prefix_observations.calls + 1",
        params![
            call.project_id,
            call.cache_epoch,
            call.session_id,
            call.model,
            call.tool_bundle,
            call.tool_bundle_hash,
            call.core_hash,
            call.project_hash,
            core_sections,
            project_sections,
            at,
            input,
            read
        ],
    )?;
    let aggregate = recompute_prompt_prefix_aggregate_tx(tx, &call.project_id, &call.cache_epoch)?;
    Ok(PromptPrefixRecord {
        first_session_call: existing_calls.unwrap_or(0) == 0,
        prior_sessions: prior_sessions.max(0) as u64,
        aggregate,
    })
}

struct PromptPrefixAggregateMetadata {
    model: String,
    tool_bundle: String,
    tool_bundle_hash: String,
    core_hash: String,
    project_hash: String,
    core_sections: String,
    project_sections: String,
}

fn computed_prompt_prefix_aggregate(
    conn: &Connection,
    project_id: &str,
    cache_epoch: &str,
) -> Result<Option<PromptPrefixAggregate>> {
    let metadata: Option<PromptPrefixAggregateMetadata> = conn
        .query_row(
            "SELECT model, tool_bundle, tool_bundle_hash, core_hash, project_hash,
                    core_sections, project_sections
             FROM prompt_prefix_observations
             WHERE project_id = ?1 AND cache_epoch = ?2
             ORDER BY last_seen DESC, session_id ASC
             LIMIT 1",
            params![project_id, cache_epoch],
            |row| {
                Ok(PromptPrefixAggregateMetadata {
                    model: row.get(0)?,
                    tool_bundle: row.get(1)?,
                    tool_bundle_hash: row.get(2)?,
                    core_hash: row.get(3)?,
                    project_hash: row.get(4)?,
                    core_sections: row.get(5)?,
                    project_sections: row.get(6)?,
                })
            },
        )
        .optional()?;
    let Some(PromptPrefixAggregateMetadata {
        model,
        tool_bundle,
        tool_bundle_hash,
        core_hash,
        project_hash,
        core_sections,
        project_sections,
    }) = metadata
    else {
        return Ok(None);
    };
    let (first_seen, last_seen, input, read, sessions, calls): (
        String,
        String,
        i64,
        i64,
        i64,
        i64,
    ) = conn.query_row(
        "SELECT MIN(first_seen), MAX(last_seen),
                COALESCE(SUM(observed_input_tokens), 0),
                COALESCE(SUM(observed_cache_read_tokens), 0),
                COUNT(*), COALESCE(SUM(calls), 0)
         FROM prompt_prefix_observations
         WHERE project_id = ?1 AND cache_epoch = ?2",
        params![project_id, cache_epoch],
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        },
    )?;
    Ok(Some(PromptPrefixAggregate {
        project_id: project_id.to_string(),
        cache_epoch: cache_epoch.to_string(),
        model,
        tool_bundle,
        tool_bundle_hash,
        core_hash,
        project_hash,
        core_sections: decode_stored_json(5, "prompt aggregate core_sections", &core_sections)?,
        project_sections: decode_stored_json(
            6,
            "prompt aggregate project_sections",
            &project_sections,
        )?,
        first_seen,
        last_seen,
        observed_input_tokens: input.max(0) as u64,
        observed_cache_read_tokens: read.max(0) as u64,
        session_count: sessions.max(0) as u64,
        call_count: calls.max(0) as u64,
    }))
}

