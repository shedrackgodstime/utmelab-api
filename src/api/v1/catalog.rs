//! `GET /api/v1/catalog`: the whole static curriculum in one answer.
//!
//! The tree is exam → subject → topic → subtopic, the same nodes the exams,
//! subjects, syllabus, and topic endpoints serve. It is built once per bank
//! version and cached as bytes with a strong ETag. The route is mounted
//! outside the generic ETag layer in `api::router` because this body is larger
//! than that layer's collect cap and because the handler can answer a
//! conditional request from the cache without serialising or hashing again.
//!
//! Static means static: no questions, no live counts. A question edit changes
//! the question surface, not this snapshot.

use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};

use crate::{
    auth::{api_key::AuthedKey, SCOPE_READ_CATALOG},
    core,
    error::AppError,
    state::{AppState, DbState},
    store,
};

#[utoipa::path(
    get,
    path = "/api/v1/catalog",
    tag = "catalog",
    operation_id = "getCatalog",
    summary = "The whole static curriculum in one snapshot, with a strong ETag.",
    responses(
        (status = 200, body = core::models::Catalog),
        (status = 304, description = "The caller's ETag still matches the bank."),
        core::models::ApiErrorResponses,
    ),
)]
pub async fn snapshot(
    State(s): State<DbState>,
    AuthedKey(auth): AuthedKey,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    auth.require(SCOPE_READ_CATALOG)?;
    let catalog = store::catalog::catalog_artifact(&s).await?;
    let tag = catalog.etag.to_str().unwrap_or("");
    let wanted = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");

    if crate::api::middleware::etag_matches(wanted, tag) {
        let mut response = StatusCode::NOT_MODIFIED.into_response();
        response
            .headers_mut()
            .insert(header::ETAG, catalog.etag.clone());
        return Ok(response);
    }

    let mut response = Response::new(Body::from(catalog.body.clone()));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
        .headers_mut()
        .insert(header::ETAG, catalog.etag.clone());
    Ok(response)
}

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/v1/catalog", get(snapshot))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use crate::testing::{
        api_schema, bank_schema, call, call_with_headers, connect, issue_key, replica, state,
    };
    use axum::http::StatusCode;

    fn keys(value: &serde_json::Value) -> Vec<&str> {
        let mut out: Vec<&str> = value
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        out.sort_unstable();
        out
    }

    /// An omitted array and an empty array are the same fact. Lean nodes drop
    /// the key, while the resource endpoints always emit it.
    fn arr(value: &serde_json::Value) -> &[serde_json::Value] {
        value.as_array().map(Vec::as_slice).unwrap_or(&[])
    }

    /// Three exams, two real syllabi, and one NECO subject that borrows WAEC's
    /// biology tree. That last row is the whole point of the test: the catalog
    /// must point at the owner, not copy it.
    async fn seeded_app() -> (axum::Router, crate::state::AppState) {
        let db = replica().await;
        let conn = connect(&db).await;
        api_schema(&conn).await;
        bank_schema(
            &conn,
            &["exams", "subjects", "topics", "subtopics", "questions"],
        )
        .await;
        for insert in [
            "INSERT INTO exams VALUES ('JAMB','Joint Admissions','[\"NG\"]','live',1,4,120,'[\"no calculator\"]')",
            "INSERT INTO exams VALUES ('WAEC','West African Examinations Council','[\"NG\",\"GH\"]','live',NULL,NULL,NULL,'[]')",
            "INSERT INTO exams VALUES ('NECO','National Examinations Council','[\"NG\"]','live',NULL,NULL,NULL,'[]')",
            "INSERT INTO subjects VALUES ('physics','JAMB','Physics',3,0,40,'[]',NULL,NULL)",
            "INSERT INTO subjects VALUES ('biology','WAEC','Biology',1,0,NULL,'[]',NULL,NULL)",
            "INSERT INTO subjects VALUES ('accounting','WAEC','Accounting',2,0,NULL,'[]','WAEC','accounting')",
            "INSERT INTO subjects VALUES ('biology','NECO','Biology',1,0,NULL,'[]','WAEC','biology')",
            "INSERT INTO subjects VALUES ('chemistry','NECO','Chemistry',1,0,NULL,'[]','WAEC','chemistry')",
            "INSERT INTO topics VALUES ('mechanics','physics','JAMB','Mechanics',1,5,'[\"state newton laws\"]','[]','[]')",
            "INSERT INTO topics VALUES ('cell-biology','biology','WAEC','Cell Biology',1,0,'[]','[]','[]')",
            "INSERT INTO topics VALUES ('principles','accounting','WAEC','Principles of Accounting',1,0,'[]','[]','[]')",
            "INSERT INTO topics VALUES ('organic','chemistry','NECO','Organic Chemistry',1,0,'[]','[]','[]')",
            "INSERT INTO subtopics VALUES ('newton','mechanics','Newton laws',1,'[]','[]')",
            "INSERT INTO subtopics VALUES ('membrane','cell-biology','Cell membrane',1,'[]','[]')",
            "INSERT INTO subtopics VALUES ('double-entry','principles','Double entry',1,'[]','[]')",
        ] {
            conn.execute(insert, ()).await.expect("seed row");
        }
        issue_key(&conn, "reader.secret", "commercial", "read:catalog", false).await;
        issue_key(
            &conn,
            "reports.secret",
            "commercial",
            "write:reports",
            false,
        )
        .await;
        let st = state(db);
        (
            crate::routes::router(st.clone(), &crate::config::Config::default()),
            st,
        )
    }

    #[tokio::test]
    async fn catalog_is_keyed_and_scoped() {
        let (app, _) = seeded_app().await;
        assert_eq!(
            call(app.clone(), "GET", "/api/v1/catalog", None, None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(app, "GET", "/api/v1/catalog", Some("reports.secret"), None)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
    }

    /// The tree is the resource shapes, nested once: the parent keys are the
    /// nesting, live counts are absent, and a borrowed syllabus is a pointer.
    #[tokio::test]
    async fn catalog_nests_the_static_tree_without_repeating_parents() {
        let (app, st) = seeded_app().await;
        let (status, body) = call(app, "GET", "/api/v1/catalog", Some("reader.secret"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["revision"],
            format!("v{}", crate::store::schema::CONTRACT_VERSION)
        );

        let exams = body["exams"].as_array().expect("exams");
        let jamb = exams
            .iter()
            .find(|exam| exam["code"] == "JAMB")
            .expect("JAMB");
        assert_eq!(jamb["has_full_paper"], true);
        assert_eq!(jamb["subjects_required"], 4);
        assert_eq!(jamb["rules"][0], "no calculator");

        let physics = &jamb["subjects"][0];
        assert_eq!(physics["slug"], "physics");
        assert!(physics.get("exam").is_none(), "the parent is the nesting");
        assert!(physics.get("lesson_refs").is_none(), "lessons are out");
        assert_eq!(
            keys(physics),
            [
                "is_compulsory",
                "name",
                "objective_paper_questions",
                "order",
                "slug",
                "topics"
            ]
        );

        let mechanics = &physics["topics"][0];
        assert_eq!(mechanics["slug"], "mechanics");
        assert_eq!(mechanics["weight"], 5);
        assert_eq!(mechanics["objectives"][0], "state newton laws");
        assert!(mechanics.get("subject").is_none());
        assert!(mechanics.get("exam").is_none());
        assert!(mechanics.get("question_count").is_none());
        assert!(mechanics.get("lesson_refs").is_none());

        let newton = &mechanics["subtopics"][0];
        assert_eq!(
            keys(newton),
            ["name", "order", "slug"],
            "a subtopic carries no country scope, parent keys, or empty objectives"
        );

        let neco = exams
            .iter()
            .find(|exam| exam["code"] == "NECO")
            .expect("NECO");
        let borrowed = &neco["subjects"][0];
        assert_eq!(borrowed["syllabus_exam"], "WAEC");
        assert_eq!(borrowed["syllabus_subject"], "biology");
        assert!(
            borrowed.get("topics").is_none(),
            "a borrowed tree is a pointer, not a copy"
        );

        let dangling = &neco["subjects"][1];
        assert_eq!(dangling["slug"], "chemistry");
        assert_eq!(
            dangling["syllabus_exam"], "WAEC",
            "the catalog reports the stored pointer, like the subject endpoint"
        );
        assert_eq!(dangling["syllabus_subject"], "chemistry");
        assert!(
            dangling.get("topics").is_none(),
            "the pointer means the owner's tree, even when it is missing, not this subject's own rows"
        );

        let waec = exams
            .iter()
            .find(|exam| exam["code"] == "WAEC")
            .expect("WAEC");
        assert_eq!(waec["subjects"][0]["topics"][0]["slug"], "cell-biology");

        let accounting = waec["subjects"]
            .as_array()
            .expect("subjects")
            .iter()
            .find(|subject| subject["slug"] == "accounting")
            .expect("accounting");
        assert!(
            accounting.get("syllabus_exam").is_none(),
            "a board pointing at itself is not a mapping"
        );
        assert_eq!(
            accounting["topics"][0]["slug"], "principles",
            "the self-mapped subject keeps its own tree"
        );

        assert!(
            st.catalog_cache.read().await.is_some(),
            "the first answer is cached for the next caller"
        );
    }

    /// Every catalog node is the same node its resource route serves. Compare
    /// the shared fields, follow each pointer, and prove a subject with no
    /// pointer carries exactly the syllabus endpoint's tree.
    #[tokio::test]
    async fn catalog_nodes_match_their_resource_endpoints() {
        let (app, _) = seeded_app().await;
        let (status, catalog) = call(
            app.clone(),
            "GET",
            "/api/v1/catalog",
            Some("reader.secret"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let (status, exams) = call(
            app.clone(),
            "GET",
            "/api/v1/exams",
            Some("reader.secret"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let exams = exams.as_array().expect("exams");
        let catalog_exams = catalog["exams"].as_array().expect("catalog exams");
        assert_eq!(catalog_exams.len(), exams.len());
        for (catalog_exam, exam) in catalog_exams.iter().zip(exams) {
            assert_eq!(catalog_exam["code"], exam["code"]);
            assert_eq!(catalog_exam["name"], exam["name"]);
            assert_eq!(catalog_exam["status"], exam["status"]);
            assert_eq!(catalog_exam["has_full_paper"], exam["has_full_paper"]);
            assert_eq!(catalog_exam["subjects_required"], exam["subjects_required"]);
            assert_eq!(catalog_exam["duration_minutes"], exam["duration_minutes"]);
            assert_eq!(arr(&catalog_exam["countries"]), arr(&exam["countries"]));
            assert_eq!(arr(&catalog_exam["rules"]), arr(&exam["rules"]));
        }

        for exam in catalog_exams {
            let exam_code = exam["code"].as_str().expect("code");
            let (status, subjects) = call(
                app.clone(),
                "GET",
                &format!("/api/v1/exams/{exam_code}/subjects"),
                Some("reader.secret"),
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let subjects = subjects.as_array().expect("subjects");
            let catalog_subjects = exam["subjects"].as_array().expect("catalog subjects");
            assert_eq!(catalog_subjects.len(), subjects.len());

            for (catalog_subject, subject) in catalog_subjects.iter().zip(subjects) {
                assert_eq!(catalog_subject["slug"], subject["slug"]);
                assert_eq!(catalog_subject["name"], subject["name"]);
                assert_eq!(catalog_subject["order"], subject["order"]);
                assert_eq!(catalog_subject["is_compulsory"], subject["is_compulsory"]);
                assert_eq!(
                    catalog_subject["objective_paper_questions"],
                    subject["objective_paper_questions"]
                );
                assert_eq!(
                    arr(&catalog_subject["countries"]),
                    arr(&subject["countries"])
                );
                let subject_slug = catalog_subject["slug"].as_str().expect("slug");
                assert_eq!(
                    catalog_subject["syllabus_exam"], subject["syllabus_exam"],
                    "{exam_code}/{subject_slug} catalog={:?} endpoint={:?}",
                    catalog_subject["syllabus_exam"], subject["syllabus_exam"]
                );
                assert_eq!(
                    catalog_subject["syllabus_subject"], subject["syllabus_subject"],
                    "{exam_code}/{subject_slug}"
                );

                let syllabus_path = format!("/api/v1/subjects/{exam_code}/{subject_slug}/syllabus");
                let (status, syllabus) = call(
                    app.clone(),
                    "GET",
                    &syllabus_path,
                    Some("reader.secret"),
                    None,
                )
                .await;
                assert_eq!(status, StatusCode::OK);

                if let (Some(owner_exam), Some(owner_subject)) = (
                    catalog_subject["syllabus_exam"].as_str(),
                    catalog_subject["syllabus_subject"].as_str(),
                ) {
                    assert!(
                        catalog_subject.get("topics").is_none(),
                        "a pointer must not also carry a copy"
                    );
                    let (status, owner_syllabus) = call(
                        app.clone(),
                        "GET",
                        &format!("/api/v1/subjects/{owner_exam}/{owner_subject}/syllabus"),
                        Some("reader.secret"),
                        None,
                    )
                    .await;
                    if status == StatusCode::OK {
                        assert_eq!(
                            syllabus["topics"], owner_syllabus["topics"],
                            "the pointer must resolve to the tree the owner serves"
                        );
                    } else {
                        assert_eq!(status, StatusCode::NOT_FOUND);
                        assert!(
                            arr(&syllabus["topics"]).is_empty(),
                            "a pointer to a missing owner serves an empty tree"
                        );
                    }
                    continue;
                }

                let expected_topics = syllabus["topics"].as_array().expect("topics");
                let catalog_topics = arr(&catalog_subject["topics"]);
                assert_eq!(catalog_topics.len(), expected_topics.len());
                for (catalog_topic, expected) in catalog_topics.iter().zip(expected_topics) {
                    assert_eq!(catalog_topic["slug"], expected["slug"]);
                    assert_eq!(catalog_topic["name"], expected["name"]);
                    assert_eq!(catalog_topic["order"], expected["order"]);
                    assert_eq!(catalog_topic["weight"], expected["weight"]);
                    assert_eq!(
                        arr(&catalog_topic["objectives"]),
                        arr(&expected["objectives"])
                    );
                    assert_eq!(
                        arr(&catalog_topic["countries"]),
                        arr(&expected["countries"])
                    );

                    let topic_slug = catalog_topic["slug"].as_str().expect("topic slug");
                    let (status, topic) = call(
                        app.clone(),
                        "GET",
                        &format!("/api/v1/topics/{exam_code}/{subject_slug}/{topic_slug}"),
                        Some("reader.secret"),
                        None,
                    )
                    .await;
                    assert_eq!(status, StatusCode::OK);
                    assert_eq!(topic["slug"], catalog_topic["slug"]);
                    assert_eq!(topic["subject"], subject_slug);
                    assert_eq!(topic["exam"], exam_code);
                    assert_eq!(topic["name"], catalog_topic["name"]);
                    assert_eq!(topic["order"], catalog_topic["order"]);
                    assert_eq!(topic["weight"], catalog_topic["weight"]);
                    assert_eq!(arr(&topic["objectives"]), arr(&catalog_topic["objectives"]));

                    let catalog_subtopics = arr(&catalog_topic["subtopics"]);
                    let expected_subtopics = expected["subtopics"].as_array().expect("subtopics");
                    assert_eq!(catalog_subtopics.len(), expected_subtopics.len());
                    for (catalog_subtopic, expected) in
                        catalog_subtopics.iter().zip(expected_subtopics)
                    {
                        assert_eq!(catalog_subtopic["slug"], expected["slug"]);
                        assert_eq!(catalog_subtopic["name"], expected["name"]);
                        assert_eq!(catalog_subtopic["order"], expected["order"]);
                        assert_eq!(
                            arr(&catalog_subtopic["objectives"]),
                            arr(&expected["objectives"])
                        );
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn catalog_revalidates_from_the_cached_etag() {
        let (app, _) = seeded_app().await;
        let (status, headers, _) = call_with_headers(
            app.clone(),
            "GET",
            "/api/v1/catalog",
            Some("reader.secret"),
            &[],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let etag = headers
            .get(axum::http::header::ETAG)
            .and_then(|value| value.to_str().ok())
            .expect("a strong ETag")
            .to_string();
        assert!(etag.starts_with('"') && etag.ends_with('"'));

        let (status, headers, body) = call_with_headers(
            app,
            "GET",
            "/api/v1/catalog",
            Some("reader.secret"),
            &[("if-none-match", etag.as_str())],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
        assert_eq!(
            headers
                .get(axum::http::header::ETAG)
                .and_then(|value| value.to_str().ok()),
            Some(etag.as_str())
        );
        assert_eq!(body, serde_json::Value::Null, "a 304 has no body");
    }

    /// The snapshot is a cache, not a live read. A row added while the version
    /// stands still must not appear, and a version move must rebuild.
    #[tokio::test]
    async fn catalog_is_cached_until_the_bank_version_moves() {
        use axum::extract::FromRef;

        let (app, st) = seeded_app().await;
        let (_, first) = call(
            app.clone(),
            "GET",
            "/api/v1/catalog",
            Some("reader.secret"),
            None,
        )
        .await;
        assert_eq!(first["exams"].as_array().expect("exams").len(), 3);

        let db = crate::state::DbState::from_ref(&st);
        let conn = crate::testing::conn_of(&db).await;
        conn.execute(
            "INSERT INTO exams VALUES ('NEW','New Board','[]','live',NULL,NULL,NULL,'[]')",
            (),
        )
        .await
        .expect("insert behind the cache");

        let (_, cached) = call(
            app.clone(),
            "GET",
            "/api/v1/catalog",
            Some("reader.secret"),
            None,
        )
        .await;
        assert_eq!(
            cached["exams"].as_array().expect("exams").len(),
            3,
            "the cached snapshot is reused while the version stands still"
        );
        assert!(
            cached["exams"]
                .as_array()
                .expect("exams")
                .iter()
                .all(|exam| exam["code"] != "NEW"),
            "an unseen row must not leak into a cached answer"
        );

        *st.bank_version.write().expect("bank version") = "v-next".to_string();
        let (_, refreshed) = call(app, "GET", "/api/v1/catalog", Some("reader.secret"), None).await;
        assert_eq!(
            refreshed["exams"].as_array().expect("exams").len(),
            4,
            "a version move rebuilds the snapshot"
        );
        assert!(refreshed["exams"]
            .as_array()
            .expect("exams")
            .iter()
            .any(|exam| exam["code"] == "NEW"));
    }

    /// No exams is a valid catalog, not a 500 and not a missing document.
    #[tokio::test]
    async fn an_empty_bank_answers_an_empty_catalog() {
        let db = replica().await;
        let conn = connect(&db).await;
        api_schema(&conn).await;
        bank_schema(&conn, &["exams", "subjects", "topics", "subtopics"]).await;
        issue_key(&conn, "reader.secret", "commercial", "read:catalog", false).await;
        let app = crate::routes::router(state(db), &crate::config::Config::default());

        let (status, body) = call(app, "GET", "/api/v1/catalog", Some("reader.secret"), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["exams"], serde_json::json!([]));
        assert_eq!(
            body["revision"],
            format!("v{}", crate::store::schema::CONTRACT_VERSION)
        );
    }
}
