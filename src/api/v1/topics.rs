use axum::{
    extract::{Path, State},
    routing::get,
    Json, Router,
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
    path = "/api/v1/topics/{exam}/{subject}/{slug}",
    tag = "catalog",
    operation_id = "getTopic",
    summary = "One syllabus topic, with its subtopics and examinable objectives.",
    params(
        ("exam" = String, Path, description = "Exam code, e.g. `JAMB`."),
        ("subject" = String, Path, description = "Subject slug, e.g. `physics`."),
        ("slug" = String, Path, description = "Topic slug, e.g. `mechanics`."),
    ),
    responses(
        (status = 200, body = core::models::Topic),
        (status = 404, description = "No such topic", body = crate::core::models::ErrorResponse),
        core::models::ApiErrorResponses,
    ),
)]
pub async fn one(
    State(s): State<DbState>,
    AuthedKey(auth): AuthedKey,
    Path((exam, subject, slug)): Path<(String, String, String)>,
) -> Result<Json<core::models::Topic>, AppError> {
    auth.require(SCOPE_READ_CATALOG)?;
    match store::catalog::get_topic(&s, &exam, &subject, &slug).await? {
        Some(t) => Ok(Json(t)),
        None => Err(AppError::NotFound),
    }
}

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/v1/topics/{exam}/{subject}/{slug}", get(one))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use crate::testing::{api_schema, bank_schema, call, connect, issue_key, replica, state};
    use axum::http::StatusCode;

    async fn seeded_app() -> axum::Router {
        let db = replica().await;
        let conn = connect(&db).await;
        api_schema(&conn).await;
        bank_schema(&conn, &["topics", "subtopics", "questions"]).await;
        conn.execute(
            "INSERT INTO topics VALUES ('mechanics','physics','JAMB','Mechanics',1,0,'[\"state newton laws\"]','[\"NG\"]','[]')",
            (),
        )
        .await
        .expect("insert topic");
        conn.execute(
            "INSERT INTO subtopics VALUES ('newton','mechanics','Newton laws',1,'[\"state force\"]','[]')",
            (),
        )
        .await
        .expect("insert subtopic");
        conn.execute(
            "INSERT INTO questions VALUES ('q1','JAMB','physics',2025,'past_paper','What is force?','[]','[{\"id\":\"a\",\"text\":{\"text\":\"mass x accel\",\"inline\":[]}}]','a','newton',NULL,NULL,NULL,1.0,2,'h1')",
            (),
        )
        .await
        .expect("insert question");
        issue_key(&conn, "reader.secret", "commercial", "read:catalog", false).await;
        crate::routes::router(state(db), &crate::config::Config::default())
    }

    /// The topic resolves by its full key, carries its subtopics and country
    /// scope in the same answer, and a slug the exam does not hold is 404.
    #[tokio::test]
    async fn topic_read_is_keyed_and_404s_when_absent() {
        let app = seeded_app().await;

        assert_eq!(
            call(
                app.clone(),
                "GET",
                "/api/v1/topics/JAMB/physics/mechanics",
                None,
                None
            )
            .await
            .0,
            StatusCode::UNAUTHORIZED
        );

        let (status, v) = call(
            app.clone(),
            "GET",
            "/api/v1/topics/JAMB/physics/mechanics",
            Some("reader.secret"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["slug"], "mechanics");
        assert_eq!(v["subject"], "physics");
        assert_eq!(v["order"], 1);
        assert_eq!(v["weight"], 0);
        assert_eq!(
            v["question_count"], 1,
            "the topic count rolls up its subtopic"
        );
        assert_eq!(v["objectives"][0], "state newton laws");
        assert_eq!(v["countries"][0], "NG");
        assert_eq!(v["subtopics"].as_array().expect("subtopics").len(), 1);
        assert_eq!(v["subtopics"][0]["slug"], "newton");
        assert_eq!(v["subtopics"][0]["question_count"], 1);
        assert_eq!(v["subtopics"][0]["objectives"][0], "state force");
        assert_eq!(
            v["subtopics"][0]["countries"][0], "NG",
            "a subtopic inherits its topic's country scope"
        );

        assert_eq!(
            call(
                app,
                "GET",
                "/api/v1/topics/JAMB/physics/nope",
                Some("reader.secret"),
                None
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
    }
}
