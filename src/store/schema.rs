//! Single source of truth for production shapes.
//!
//! The pipeline stages whatever it wants in its own database, but what
//! lands in the production database must match this file. Two guards,
//! because drift can travel in two directions:
//!
//! - `contract_version` is the pipeline's announcement. A version the
//!   server does not know fails loudly instead of serving misshapen rows.
//! - `READ_SHAPES` is the server's own dependency list. `check_shapes`
//!   probes the replica on every boot and re-check, and fails closed when
//!   a table or column we read is absent, so a shape the pipeline changed
//!   without announcing it is caught anyway.
//!
//! `DDL` and `INDEXES` create the current tables and indexes the API owns.
//! The bank tables (questions, subjects, passages, …) are owned and created by
//! the pipeline, so the API never creates them: they are declared here as
//! reads, not DDL.

use super::{upstream, with_conn};
use crate::{error::AppError, state::DbState};

/// Bump when a production shape changes. The pipeline stamps what it
/// promoted against; anything else fails the version half of the check.
pub const CONTRACT_VERSION: u64 = 1;

/// Tables the API owns and creates at boot.
pub(crate) const DDL: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS api_keys (prefix TEXT PRIMARY KEY, hash TEXT NOT NULL, tier TEXT NOT NULL DEFAULT 'commercial', scopes TEXT NOT NULL DEFAULT 'read:catalog', revoked INTEGER NOT NULL DEFAULT 0, owner TEXT NOT NULL DEFAULT '', idempotency_hash TEXT UNIQUE, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)",
    "CREATE TABLE IF NOT EXISTS dashboard_users (username TEXT PRIMARY KEY, pw_hash TEXT NOT NULL, role TEXT NOT NULL DEFAULT 'customer', created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)",
    "CREATE TABLE IF NOT EXISTS sessions (token_hash TEXT PRIMARY KEY, username TEXT NOT NULL, expires_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS api_access_tokens (token_hash TEXT PRIMARY KEY, parent_prefix TEXT NOT NULL, scopes TEXT NOT NULL, expires_at INTEGER NOT NULL, revoked INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)",
    "CREATE TABLE IF NOT EXISTS reports (id TEXT PRIMARY KEY, target_type TEXT NOT NULL, target_id TEXT NOT NULL, reporter TEXT NOT NULL, reason TEXT NOT NULL, detail TEXT, created_at INTEGER NOT NULL, UNIQUE(reporter, target_type, target_id, reason))",
    "CREATE TABLE IF NOT EXISTS lessons (id TEXT PRIMARY KEY, status TEXT NOT NULL DEFAULT 'published', title TEXT NOT NULL, description TEXT NOT NULL DEFAULT '{}', subject TEXT NOT NULL, level TEXT NOT NULL DEFAULT '', estimated_minutes INTEGER NOT NULL DEFAULT 0, objectives TEXT NOT NULL DEFAULT '[]', content TEXT NOT NULL DEFAULT '[]', checks TEXT NOT NULL DEFAULT '[]', misconceptions TEXT NOT NULL DEFAULT '[]', summary TEXT NOT NULL DEFAULT '[]', example_question_refs TEXT NOT NULL DEFAULT '[]', provenance TEXT NOT NULL DEFAULT '{}', content_hash TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP, updated_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)",
    "CREATE TABLE IF NOT EXISTS theory_questions (id TEXT PRIMARY KEY, exam TEXT NOT NULL, subject TEXT NOT NULL, year INTEGER NOT NULL, paper INTEGER NOT NULL DEFAULT 2, section TEXT NOT NULL, question_number TEXT NOT NULL, topic_slug TEXT NOT NULL, subtopic_slug TEXT, total_marks INTEGER NOT NULL, stem TEXT NOT NULL, diagram_url TEXT, sub_parts TEXT NOT NULL DEFAULT '[]', formulation_bridge TEXT NOT NULL DEFAULT '[]', marking_methods TEXT NOT NULL DEFAULT '[]', diagram_rubric TEXT, penalties TEXT NOT NULL DEFAULT '[]', examiner_report TEXT NOT NULL, content_hash TEXT NOT NULL, created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)",
    "CREATE TABLE IF NOT EXISTS lesson_questions (id TEXT PRIMARY KEY, kind TEXT NOT NULL, title TEXT, prompt TEXT NOT NULL, options TEXT NOT NULL DEFAULT '[]', answer TEXT, answer_guidance TEXT, feedback TEXT, hint TEXT, objective_id TEXT, passage_id TEXT, worked_solution TEXT, provenance TEXT NOT NULL DEFAULT '{}', created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)",
    "CREATE TABLE IF NOT EXISTS lesson_passages (id TEXT PRIMARY KEY, kind TEXT NOT NULL, title TEXT, author TEXT, text TEXT NOT NULL, provenance TEXT NOT NULL DEFAULT '{}', created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)",
];

/// Indexes the API owns. Kept out of [`DDL`] because that list is the table
/// shape contract; these are applied after the tables exist.
pub(crate) const INDEXES: &[&str] = &[
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_api_keys_idempotency_hash ON api_keys(idempotency_hash)",
    "CREATE INDEX IF NOT EXISTS idx_access_tokens_parent ON api_access_tokens(parent_prefix)",
    "CREATE INDEX IF NOT EXISTS idx_access_tokens_expiry ON api_access_tokens(expires_at)",
    "CREATE INDEX IF NOT EXISTS idx_theory_lookup ON theory_questions (exam, subject, topic_slug)",
    "CREATE INDEX IF NOT EXISTS idx_theory_year_lookup ON theory_questions (exam, subject, year)",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_theory_unique ON theory_questions (exam, subject, year, paper, question_number)",
];

/// Indexes for pipeline-owned tables. The pipeline may not have installed
/// these tables when the API first boots, so they are applied opportunistically
/// by [`ensure_schema`] instead of being part of the test fixture's API-only
/// schema.
pub(crate) const OPTIONAL_INDEXES: &[(&str, &str)] = &[
    // Read paths used by the subject detail and coverage surfaces. These tables are
    // pipeline-owned; the API only adds indexes for the queries it serves.
    (
        "questions",
        "CREATE INDEX IF NOT EXISTS idx_questions_exam_subject_subtopic ON questions (exam, subject, subtopic_id)",
    ),
    (
        "topics",
        "CREATE INDEX IF NOT EXISTS idx_topics_exam_subject_order ON topics (exam, subject, \"order\", slug)",
    ),
    (
        "subtopics",
        "CREATE INDEX IF NOT EXISTS idx_subtopics_topic_order ON subtopics (topic, \"order\", slug)",
    ),
    (
        "lessons",
        "CREATE INDEX IF NOT EXISTS idx_lessons_status_id ON lessons (status, id)",
    ),
];

/// Every table the store reads, and the columns it depends on. This is the
/// list `check_shapes` enforces against the live replica. A table with no
/// columns asserted (`countries`) only needs to exist, because the meta
/// surface reads it with `SELECT *`.
///
/// When a reader starts depending on a new column, add it here in the same
/// change. The test below fails otherwise only if the table itself is new,
/// so treat this list as part of the reader's definition, not paperwork.
pub const READ_SHAPES: &[(&str, &[&str])] = &[
    // Account tables the API owns.
    ("meta", &["key", "value"]),
    (
        "lessons",
        &[
            "id",
            "status",
            "title",
            "description",
            "subject",
            "level",
            "estimated_minutes",
            "objectives",
            "content",
            "checks",
            "misconceptions",
            "summary",
            "example_question_refs",
            "provenance",
            "content_hash",
        ],
    ),
    (
        "api_keys",
        &[
            "prefix",
            "hash",
            "tier",
            "scopes",
            "revoked",
            "owner",
            "created_at",
        ],
    ),
    (
        "dashboard_users",
        &["username", "pw_hash", "role", "created_at"],
    ),
    ("sessions", &["token_hash", "username", "expires_at"]),
    (
        "api_access_tokens",
        &[
            "token_hash",
            "parent_prefix",
            "scopes",
            "expires_at",
            "revoked",
            "created_at",
        ],
    ),
    (
        "reports",
        &[
            "id",
            "target_type",
            "target_id",
            "reporter",
            "reason",
            "detail",
            "created_at",
        ],
    ),
    (
        "lesson_questions",
        &[
            "id",
            "kind",
            "title",
            "prompt",
            "options",
            "answer",
            "answer_guidance",
            "feedback",
            "hint",
            "objective_id",
            "passage_id",
            "worked_solution",
            "provenance",
        ],
    ),
    (
        "lesson_passages",
        &["id", "kind", "title", "author", "text", "provenance"],
    ),
    (
        "theory_questions",
        &[
            "id",
            "exam",
            "subject",
            "year",
            "paper",
            "section",
            "question_number",
            "topic_slug",
            "subtopic_slug",
            "total_marks",
            "stem",
            "diagram_url",
            "sub_parts",
            "formulation_bridge",
            "marking_methods",
            "diagram_rubric",
            "penalties",
            "examiner_report",
            "content_hash",
        ],
    ),
    // Bank tables the pipeline owns.
    (
        "exams",
        &[
            "code",
            "name",
            "countries",
            "status",
            "has_full_paper",
            "subjects_required",
            "duration_minutes",
            "rules",
        ],
    ),
    (
        "exam_requirements",
        &["exam", "country", "group", "min_select", "subjects"],
    ),
    (
        "subjects",
        &[
            "slug",
            "exam",
            "name",
            "order",
            "is_compulsory",
            "objective_paper_questions",
            "countries",
            "syllabus_exam",
            "syllabus_subject",
        ],
    ),
    (
        "topics",
        &[
            "slug",
            "subject",
            "exam",
            "name",
            "order",
            "weight",
            "objectives",
            "countries",
            "lesson_refs",
        ],
    ),
    (
        "subtopics",
        &[
            "slug",
            "topic",
            "name",
            "order",
            "objectives",
            "lesson_refs",
        ],
    ),
    ("countries", &[]),
    (
        "questions",
        &[
            "id",
            "exam",
            "subject",
            "year",
            "source",
            "text",
            "inline",
            "options",
            "answer",
            "subtopic_id",
            "section",
            "passage_id",
            "explanation",
            "marks",
            "difficulty",
            "content_hash",
        ],
    ),
    (
        "verifications",
        &[
            "id",
            "question_id",
            "kind",
            "verdict",
            "scope",
            "verifier",
            "detail",
            "content_hash",
            "created_at",
        ],
    ),
    (
        "passages",
        &[
            "id", "exam", "subject", "year", "kind", "title", "author", "text", "inline",
        ],
    ),
    (
        "novels",
        &[
            "id",
            "title",
            "author",
            "year_published",
            "exam",
            "year_prescribed",
            "category",
            "featured",
            "synopsis",
            "setting_place",
            "setting_period",
            "cover_image",
        ],
    ),
    (
        "novel_chapters",
        &["novel_id", "number", "title", "summary", "key_events"],
    ),
    (
        "novel_characters",
        &["novel_id", "name", "role", "character_type", "description"],
    ),
    (
        "novel_themes",
        &["novel_id", "name", "description", "evidence"],
    ),
    (
        "novel_questions",
        &[
            "id",
            "novel_id",
            "chapter_number",
            "text",
            "inline",
            "options",
            "answer",
            "explanation",
            "content_hash",
        ],
    ),
    (
        "blueprints",
        &[
            "exam",
            "subject",
            "level",
            "topic",
            "section",
            "members",
            "paper_size",
            "pct",
            "pct_low",
            "pct_high",
            "expected",
            "expected_low",
            "expected_high",
            "source",
            "sample",
            "method",
            "confidence",
            "status",
            "note",
        ],
    ),
];

/// Create every production table we read. Idempotent; safe to run at boot.
pub async fn ensure_schema(s: &DbState) -> Result<(), AppError> {
    for ddl in DDL {
        super::write::execute_ddl_local(s, ddl).await?;
    }
    for index in INDEXES {
        super::write::execute_ddl_local(s, index).await?;
    }
    for (table, index) in OPTIONAL_INDEXES {
        let present = super::with_conn(s, |conn| {
            let table = (*table).to_owned();
            async move {
                let mut rows = conn
                    .query(
                        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1 LIMIT 1",
                        [table.as_str()],
                    )
                    .await
                    .map_err(super::upstream)?;
                Ok(rows.next().await.map_err(super::upstream)?.is_some())
            }
        })
        .await?;
        if present {
            super::write::execute_ddl_local(s, index).await?;
        }
    }
    Ok(())
}

/// The first way the replica departs from the shapes this binary reads, or
/// `None` when every table and column in `READ_SHAPES` is present. Reads
/// only, so it runs on every boot and every re-check.
pub async fn check_shapes(s: &DbState) -> Result<Option<String>, AppError> {
    for (table, columns) in READ_SHAPES {
        let present: Vec<String> = with_conn(s, |conn| {
            let table = table.to_string();
            async move {
                let mut rows = conn
                    .query(format!("PRAGMA table_info(\"{table}\")"), ())
                    .await
                    .map_err(upstream)?;
                let mut cols = Vec::new();
                while let Some(row) = rows.next().await.map_err(upstream)? {
                    cols.push(row.get::<String>(1).map_err(upstream)?);
                }
                Ok(cols)
            }
        })
        .await?;
        if present.is_empty() {
            return Ok(Some(format!("table {table} is missing")));
        }
        for col in *columns {
            if !present.iter().any(|c| c == col) {
                return Ok(Some(format!("table {table} is missing column {col}")));
            }
        }
    }
    Ok(None)
}

/// Fold both guards into one answer: `None` when the replica matches this
/// binary, or the reason it does not. Reads the stamped version, stamping
/// ours when absent, then checks the shapes we read.
pub async fn check_contract(s: &DbState) -> Result<Option<String>, AppError> {
    let current: Option<String> = with_conn(s, |conn| async move {
        let mut rows = conn
            .query("SELECT value FROM meta WHERE key='contract_version'", ())
            .await
            .map_err(upstream)?;
        Ok(rows
            .next()
            .await
            .map_err(upstream)?
            .and_then(|r| r.get(0).ok()))
    })
    .await?;
    match current {
        None => {
            super::write::execute_write_local(
                s,
                "INSERT INTO meta (key, value) VALUES ('contract_version', ?1)",
                vec![turso::Value::Text(CONTRACT_VERSION.to_string())],
            )
            .await?;
        }
        Some(v) if v.trim() != CONTRACT_VERSION.to_string() => {
            return Ok(Some(format!(
                "contract version {} != {}",
                v.trim(),
                CONTRACT_VERSION
            )));
        }
        Some(_) => {}
    }
    check_shapes(s).await
}

/// Resolve the passive bank version from the meta table or fallback to the contract version.
pub async fn read_bank_version(s: &DbState) -> String {
    let val: Option<String> = with_conn(s, |conn| async move {
        let mut rows = conn
            .query(
                "SELECT value FROM meta WHERE key IN ('bank_version', 'contract_version') ORDER BY CASE WHEN key='bank_version' THEN 0 ELSE 1 END LIMIT 1",
                (),
            )
            .await
            .map_err(upstream)?;
        Ok(rows
            .next()
            .await
            .map_err(upstream)?
            .and_then(|r| r.get(0).ok()))
    })
    .await
    .unwrap_or(None);

    match val {
        Some(v) if !v.trim().is_empty() => {
            let trimmed = v.trim();
            if trimmed.starts_with('v') {
                trimmed.to_string()
            } else {
                format!("v{trimmed}")
            }
        }
        _ => format!("v{}", CONTRACT_VERSION),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{conn_of, db_state, replica};

    async fn local_db() -> crate::state::DbState {
        db_state(replica().await)
    }

    /// Startup schema work is local. An unreachable remote must not keep the
    /// process from serving reads: every DDL and index lands, each failed push
    /// is handed to the supervisor, and only a request write surfaces the
    /// failure to the caller.
    #[tokio::test]
    async fn startup_schema_completes_while_the_remote_is_unreachable() {
        let s = local_db().await;
        ensure_schema(&s)
            .await
            .expect("schema work must not depend on a successful push");

        let conn = conn_of(&s).await;
        let mut rows = conn
            .query(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name='api_keys'",
                (),
            )
            .await
            .expect("sqlite_master");
        assert!(
            rows.next().await.expect("next").is_some(),
            "the schema must be present even when the cloud is not"
        );

        // The contrast: a request write is not startup work, so the same
        // the cloud push remains pending.
        let accepted = crate::store::write::execute_write(
            &s,
            "INSERT INTO meta (key, value) VALUES ('probe', 'v')",
            vec![],
        )
        .await;
        assert!(accepted.is_ok(), "a request write is accepted locally");
    }

    async fn create(conn: &turso::Connection, table: &str, columns: &[&str]) {
        let cols = if columns.is_empty() {
            String::from("\"c\" INTEGER")
        } else {
            columns
                .iter()
                .map(|c| format!("\"{c}\" TEXT"))
                .collect::<Vec<_>>()
                .join(",")
        };
        conn.execute(&format!("CREATE TABLE \"{table}\" ({cols})"), ())
            .await
            .expect("ddl");
    }

    #[tokio::test]
    async fn declared_shapes_pass_when_present() {
        let s = local_db().await;
        let conn = conn_of(&s).await;
        for (table, columns) in READ_SHAPES {
            create(&conn, table, columns).await;
        }
        assert_eq!(check_shapes(&s).await.expect("probe"), None);
    }

    #[tokio::test]
    async fn missing_table_is_named() {
        let s = local_db().await;
        assert_eq!(
            check_shapes(&s).await.expect("probe"),
            Some(String::from("table meta is missing"))
        );
    }

    #[tokio::test]
    async fn missing_column_is_named() {
        let s = local_db().await;
        let conn = conn_of(&s).await;
        for (table, columns) in READ_SHAPES {
            let cols: Vec<&str> = if *table == "questions" {
                columns
                    .iter()
                    .copied()
                    .filter(|c| *c != "content_hash")
                    .collect()
            } else {
                columns.to_vec()
            };
            create(&conn, table, &cols).await;
        }
        assert_eq!(
            check_shapes(&s).await.expect("probe"),
            Some(String::from(
                "table questions is missing column content_hash"
            ))
        );
    }

    #[test]
    fn every_owned_table_has_a_declared_shape() {
        for ddl in DDL {
            let name = ddl
                .strip_prefix("CREATE TABLE IF NOT EXISTS ")
                .and_then(|rest| rest.split_whitespace().next())
                .expect("ddl names its table");
            assert!(
                READ_SHAPES.iter().any(|(t, _)| *t == name),
                "{name} is created by DDL but has no READ_SHAPES entry"
            );
        }
    }

    #[test]
    fn every_introspectable_table_has_a_declared_shape() {
        for table in crate::core::catalog::INTROSPECTABLE_TABLES {
            assert!(
                READ_SHAPES.iter().any(|(t, _)| t == table),
                "{table} is introspectable but has no READ_SHAPES entry"
            );
        }
    }

    #[tokio::test]
    async fn duplicate_theory_questions_are_rejected_by_the_unique_index() {
        let s = local_db().await;
        let conn = conn_of(&s).await;
        crate::testing::api_schema(&conn).await;

        let insert = |id: &'static str| {
            let conn = &conn;
            async move {
                conn.execute(
                    "INSERT INTO theory_questions (id, exam, subject, year, paper, section, question_number, topic_slug, subtopic_slug, total_marks, stem, diagram_url, sub_parts, formulation_bridge, marking_methods, diagram_rubric, penalties, examiner_report, content_hash) \
                     VALUES (?1, 'WAEC', 'general-mathematics', 2023, 2, 'Section A', '4', 'algebra', null, 8, '{\"text\":\"s\",\"inline\":[]}', null, '[]', '[]', '[]', null, '[]', '{\"general_performance\":\"g\",\"common_errors\":[],\"remedies\":\"r\"}', 'hash')",
                    vec![turso::Value::Text(id.to_string())],
                )
                .await
            }
        };

        insert("q1").await.expect("first question");
        assert!(
            insert("q2").await.is_err(),
            "a second question for the same exam, subject, year, paper, and question_number must be rejected"
        );

        // Different paper in the same year and question_number is allowed
        conn.execute(
            "INSERT INTO theory_questions (id, exam, subject, year, paper, section, question_number, topic_slug, subtopic_slug, total_marks, stem, diagram_url, sub_parts, formulation_bridge, marking_methods, diagram_rubric, penalties, examiner_report, content_hash) \
             VALUES ('q3', 'WAEC', 'general-mathematics', 2023, 3, 'Section A', '4', 'algebra', null, 8, '{\"text\":\"s\",\"inline\":[]}', null, '[]', '[]', '[]', null, '[]', '{\"general_performance\":\"g\",\"common_errors\":[],\"remedies\":\"r\"}', 'hash')",
            (),
        )
        .await
        .expect("paper 3 question with same number must be allowed");
    }
}
