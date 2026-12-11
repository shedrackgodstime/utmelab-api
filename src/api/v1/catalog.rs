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
//! the question surface, not this snapshot. Lesson placements are the one
//! live-flavoured extra, and only behind `include_lesson_refs`: the batch
//! variant freezes published refs and titles at snapshot time, so a caller
//! that needs placements with the tree pays no follow-up calls.

use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use serde::Deserialize;

use crate::{
    auth::{api_key::AuthedKey, SCOPE_READ_CATALOG},
    core,
    error::AppError,
    state::{AppState, DbState},
    store,
};

#[derive(Deserialize, utoipa::IntoParams)]
pub struct CatalogQuery {
    /// Carry published lesson placements on topics and subtopics. The
    /// batch variant: one call returns the tree and its lesson refs, so
    /// no follow-up detail calls are needed for placements.
    pub include_lesson_refs: Option<bool>,
    /// Carry per-node question counts and per-subject summaries, frozen
    /// at snapshot time. Independent of the lesson refs option.
    pub include_question_counts: Option<bool>,
}

#[utoipa::path(
    get,
    path = "/api/v1/catalog",
    tag = "catalog",
    operation_id = "getCatalog",
    summary = "The whole static curriculum in one snapshot, with a strong ETag.",
    params(CatalogQuery),
    responses(
        (status = 200, body = core::models::Catalog),
        (status = 304, description = "The caller's ETag still matches the bank."),
        core::models::ApiErrorResponses,
    ),
)]
pub async fn snapshot(
    State(s): State<DbState>,
    AuthedKey(auth): AuthedKey,
    Query(f): Query<CatalogQuery>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    auth.require(SCOPE_READ_CATALOG)?;
    let catalog = store::catalog::catalog_artifact(
        &s,
        f.include_lesson_refs.unwrap_or(false),
        f.include_question_counts.unwrap_or(false),
    )
    .await?;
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
            "INSERT INTO topics VALUES ('mechanics','physics','JAMB','Mechanics',1,5,'[\"state newton laws\"]','[\"NG\"]','[{\"id\":\"lesson:newtons-second-law\",\"title\":\"Stale Title\",\"order\":9}]')",
            "INSERT INTO topics VALUES ('cell-biology','biology','WAEC','Cell Biology',1,0,'[]','[]','[]')",
            "INSERT INTO topics VALUES ('principles','accounting','WAEC','Principles of Accounting',1,0,'[]','[]','[]')",
            "INSERT INTO topics VALUES ('organic','chemistry','NECO','Organic Chemistry',1,0,'[]','[]','[]')",
            "INSERT INTO subtopics VALUES ('newton','mechanics','Newton laws',1,'[]','[{\"id\":\"lesson:force-basics\",\"title\":\"Stale Force\",\"order\":7},{\"id\":\"lesson:draft-idea\",\"title\":\"Draft Idea\",\"order\":8}]')",
            "INSERT INTO subtopics VALUES ('membrane','cell-biology','Cell membrane',1,'[]','[]')",
            "INSERT INTO subtopics VALUES ('double-entry','principles','Double entry',1,'[]','[]')",
            "INSERT INTO lessons (id,title,subject,content_hash) VALUES ('lesson:newtons-second-law','Newton Second Law','physics','h1')",
            "INSERT INTO lessons (id,title,subject,content_hash) VALUES ('lesson:force-basics','Force Basics','physics','h2')",
            "INSERT INTO lessons (id,status,title,subject,content_hash) VALUES ('lesson:draft-idea','draft','Draft Idea','physics','h3')",
            "INSERT INTO questions VALUES ('q1','JAMB','physics',2025,'past_paper','What is force?','[]','[{\"id\":\"a\",\"text\":{\"text\":\"mass x accel\",\"inline\":[]}}]','a','newton',NULL,NULL,NULL,1.0,2,'h1')",
            "INSERT INTO questions VALUES ('q2','JAMB','physics',2025,'past_paper','What is acceleration?','[]','[{\"id\":\"a\",\"text\":{\"text\":\"change in velocity\",\"inline\":[]}}]','a','newton',NULL,NULL,NULL,1.0,2,'h2')",
            "INSERT INTO questions VALUES ('q3','WAEC','biology',2024,'past_paper','What is a membrane?','[]','[{\"id\":\"a\",\"text\":{\"text\":\"barrier\",\"inline\":[]}}]','a','membrane',NULL,NULL,NULL,1.0,2,'h3')",
            "INSERT INTO questions VALUES ('q4','NECO','biology',2024,'past_paper','What is a membrane?','[]','[{\"id\":\"a\",\"text\":{\"text\":\"barrier\",\"inline\":[]}}]','a','membrane',NULL,NULL,NULL,1.0,2,'h4')",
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
            st.catalog_cache
                .read()
                .await
                .variants
                .contains_key(&(false, false)),
            "the first answer is cached for the next caller"
        );
    }

    /// Every catalog node is the same node its resource route serves. Compare
    /// the shared fields, follow each pointer, and prove a subject with no
    /// pointer carries exactly the tree its subject detail serves.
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

                // Subject detail is the expected tree: identity, topics,
                // subtopics, counts, and summary in one answer, resolved
                // through the syllabus owner for borrowed subjects.
                let (status, detail) = call(
                    app.clone(),
                    "GET",
                    &format!("/api/v1/subjects/{exam_code}/{subject_slug}"),
                    Some("reader.secret"),
                    None,
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{exam_code}/{subject_slug} detail");
                assert_eq!(detail["slug"], subject_slug);
                assert_eq!(detail["exam"], exam_code);
                let detail_topics = arr(&detail["topics"]);
                assert_eq!(
                    detail["summary"]["topics"],
                    detail_topics.len(),
                    "the detail summary counts its own topics"
                );
                for detail_topic in detail_topics {
                    assert!(
                        detail_topic["question_count"].is_number(),
                        "counts ride on each topic"
                    );
                    for detail_subtopic in arr(&detail_topic["subtopics"]) {
                        assert!(
                            detail_subtopic["question_count"].is_number(),
                            "counts ride on each subtopic"
                        );
                    }
                }

                if let (Some(owner_exam), Some(owner_subject)) = (
                    catalog_subject["syllabus_exam"].as_str(),
                    catalog_subject["syllabus_subject"].as_str(),
                ) {
                    assert!(
                        catalog_subject.get("topics").is_none(),
                        "a pointer must not also carry a copy"
                    );
                    let (status, owner_detail) = call(
                        app.clone(),
                        "GET",
                        &format!("/api/v1/subjects/{owner_exam}/{owner_subject}"),
                        Some("reader.secret"),
                        None,
                    )
                    .await;
                    if status == StatusCode::OK {
                        assert_eq!(
                            detail["topics"], owner_detail["topics"],
                            "the pointer must resolve to the tree the owner serves"
                        );
                    } else {
                        assert_eq!(status, StatusCode::NOT_FOUND);
                        assert!(
                            detail_topics.is_empty(),
                            "a pointer to a missing owner serves an empty tree"
                        );
                    }
                    continue;
                }

                let expected_topics = detail_topics;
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
                    assert!(
                        topic["question_count"].is_number(),
                        "counts ride on the topic"
                    );
                    assert_eq!(arr(&topic["objectives"]), arr(&catalog_topic["objectives"]));
                    assert_eq!(arr(&topic["countries"]), arr(&catalog_topic["countries"]));

                    let catalog_subtopics = arr(&catalog_topic["subtopics"]);
                    let topic_subtopics = arr(&topic["subtopics"]);
                    assert_eq!(
                        topic_subtopics.len(),
                        catalog_subtopics.len(),
                        "topic detail carries its subtopics"
                    );
                    for (topic_subtopic, catalog_subtopic) in
                        topic_subtopics.iter().zip(catalog_subtopics)
                    {
                        assert_eq!(topic_subtopic["slug"], catalog_subtopic["slug"]);
                        assert_eq!(topic_subtopic["name"], catalog_subtopic["name"]);
                        assert_eq!(topic_subtopic["order"], catalog_subtopic["order"]);
                        assert_eq!(
                            arr(&topic_subtopic["objectives"]),
                            arr(&catalog_subtopic["objectives"])
                        );
                    }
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

    /// Lesson placements are the batch option: the default snapshot omits
    /// them, the opt-in variant carries published refs with clean titles
    /// and renumbered order, drafts filtered out, as separate cached bytes.
    #[tokio::test]
    async fn catalog_lesson_refs_variant_is_optional_and_separate() {
        let (app, st) = seeded_app().await;

        let (status, headers, plain) = call_with_headers(
            app.clone(),
            "GET",
            "/api/v1/catalog",
            Some("reader.secret"),
            &[],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let plain_etag = headers
            .get(axum::http::header::ETAG)
            .and_then(|value| value.to_str().ok())
            .expect("plain etag")
            .to_string();
        let jamb = plain["exams"]
            .as_array()
            .expect("exams")
            .iter()
            .find(|exam| exam["code"] == "JAMB")
            .expect("JAMB");
        assert!(
            jamb["subjects"][0]["topics"][0]
                .get("lesson_refs")
                .is_none(),
            "the default snapshot carries no lesson refs"
        );

        let (status, headers, with_refs) = call_with_headers(
            app.clone(),
            "GET",
            "/api/v1/catalog?include_lesson_refs=true",
            Some("reader.secret"),
            &[],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let refs_etag = headers
            .get(axum::http::header::ETAG)
            .and_then(|value| value.to_str().ok())
            .expect("refs etag")
            .to_string();
        assert_ne!(plain_etag, refs_etag, "the variants are different bytes");

        let jamb = with_refs["exams"]
            .as_array()
            .expect("exams")
            .iter()
            .find(|exam| exam["code"] == "JAMB")
            .expect("JAMB");
        let mechanics = &jamb["subjects"][0]["topics"][0];
        assert_eq!(mechanics["lesson_refs"].as_array().expect("refs").len(), 1);
        assert_eq!(
            mechanics["lesson_refs"][0]["id"],
            "lesson:newtons-second-law"
        );
        assert_eq!(
            mechanics["lesson_refs"][0]["title"], "Newton Second Law",
            "the published title replaces the stored one"
        );
        assert_eq!(
            mechanics["lesson_refs"][0]["order"], 1,
            "refs renumber from their visible position"
        );
        let newton = &mechanics["subtopics"][0];
        assert_eq!(
            newton["lesson_refs"].as_array().expect("refs").len(),
            1,
            "the draft placement is filtered out"
        );
        assert_eq!(newton["lesson_refs"][0]["id"], "lesson:force-basics");
        assert_eq!(newton["lesson_refs"][0]["title"], "Force Basics");

        let cache = st.catalog_cache.read().await;
        assert!(
            cache.variants.contains_key(&(false, false)),
            "the lean variant is cached"
        );
        assert!(
            cache.variants.contains_key(&(true, false)),
            "the refs variant is cached"
        );

        // The batch variant revalidates against its own tag only.
        let (status, _, _) = call_with_headers(
            app,
            "GET",
            "/api/v1/catalog?include_lesson_refs=true",
            Some("reader.secret"),
            &[("if-none-match", refs_etag.as_str())],
            None,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_MODIFIED);
    }

    /// Question counts are the second batch option: absent from the lean
    /// snapshot, present per node with a per-subject summary in the counts
    /// variant, counted under the syllabus owner for borrowed subjects.
    #[tokio::test]
    async fn catalog_counts_variant_carries_counts_and_summaries() {
        let (app, _) = seeded_app().await;

        let (_, plain) = call(
            app.clone(),
            "GET",
            "/api/v1/catalog",
            Some("reader.secret"),
            None,
        )
        .await;
        let jamb = plain["exams"]
            .as_array()
            .expect("exams")
            .iter()
            .find(|exam| exam["code"] == "JAMB")
            .expect("JAMB");
        assert!(
            jamb["subjects"][0]["topics"][0]
                .get("question_count")
                .is_none(),
            "the lean snapshot carries no counts"
        );
        assert!(
            jamb["subjects"][0].get("summary").is_none(),
            "the lean snapshot carries no summaries"
        );

        let (status, counted) = call(
            app.clone(),
            "GET",
            "/api/v1/catalog?include_question_counts=true",
            Some("reader.secret"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let exams = counted["exams"].as_array().expect("exams");
        let find_subject = |exam_code: &str, slug: &str| {
            exams
                .iter()
                .find(|exam| exam["code"] == exam_code)
                .expect("exam")["subjects"]
                .as_array()
                .expect("subjects")
                .iter()
                .find(|subject| subject["slug"] == slug)
                .expect("subject")
                .clone()
        };

        let physics = find_subject("JAMB", "physics");
        assert_eq!(physics["topics"][0]["question_count"], 2);
        assert_eq!(physics["topics"][0]["subtopics"][0]["question_count"], 2);
        assert_eq!(physics["summary"]["topics"], 1);
        assert_eq!(physics["summary"]["topics_with_questions"], 1);
        assert_eq!(physics["summary"]["subtopics"], 1);
        assert_eq!(physics["summary"]["subtopics_with_questions"], 1);
        assert_eq!(physics["summary"]["questions"], 2);

        let neco_biology = find_subject("NECO", "biology");
        assert_eq!(neco_biology["syllabus_exam"], "WAEC");
        assert!(
            neco_biology.get("topics").is_none(),
            "a borrowed subject stays a pointer in the catalog"
        );
        assert_eq!(
            neco_biology["summary"]["questions"], 1,
            "the summary counts under the owner, so the NECO-tagged row is not double counted"
        );

        // Both batch options together: refs and counts in one snapshot.
        let (status, both) = call(
            app,
            "GET",
            "/api/v1/catalog?include_lesson_refs=true&include_question_counts=true",
            Some("reader.secret"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let jamb = both["exams"]
            .as_array()
            .expect("exams")
            .iter()
            .find(|exam| exam["code"] == "JAMB")
            .expect("JAMB");
        let mechanics = &jamb["subjects"][0]["topics"][0];
        assert_eq!(mechanics["question_count"], 2);
        assert_eq!(
            mechanics["lesson_refs"][0]["id"],
            "lesson:newtons-second-law"
        );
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
