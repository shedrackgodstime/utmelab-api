//! Exam-neutral lesson content.

use axum::{
    extract::{Path, State},
    routing::get,
    Json, Router,
};

use crate::{
    auth::{api_key::AuthedKey, SCOPE_READ_CATALOG},
    core::{self, models::ContentBlock},
    error::AppError,
    state::{AppState, DbState},
    store,
};

#[utoipa::path(
    get,
    path = "/api/v1/lessons/{id}",
    tag = "lessons",
    operation_id = "getLesson",
    summary = "One exam-neutral teaching lesson.",
    params(
        ("id" = String, Path, description = "Lesson id."),
    ),
    responses(
        (status = 200, body = core::models::Lesson),
        (status = 404, description = "No such lesson", body = crate::core::models::ErrorResponse),
        core::models::ApiErrorResponses,
    ),
)]
pub async fn one(
    State(s): State<DbState>,
    AuthedKey(auth): AuthedKey,
    Path(id): Path<String>,
) -> Result<Json<core::models::Lesson>, AppError> {
    auth.require(SCOPE_READ_CATALOG)?;
    let Some(mut lesson) = store::lessons::get_lesson(&s, &id).await? else {
        return Err(AppError::NotFound);
    };
    core::catalog::resolve_rich_text(&mut lesson.description, s.media_base_url.as_ref());
    for block in &mut lesson.content {
        core::catalog::resolve_content_block(block, s.media_base_url.as_ref());
    }
    // `question_ref`/`passage_ref` blocks carry ids only; resolve them into
    // first-class records so the consumer renders objects, not strings. A
    // question's own `passage_id` joins the same passage map, so one
    // stimulus serves a placement and every question that uses it.
    let mut question_ids = Vec::new();
    let mut passage_ids = Vec::new();
    for block in &lesson.content {
        match block {
            ContentBlock::QuestionRef { question_id, .. } => {
                question_ids.push(question_id.clone());
            }
            ContentBlock::PassageRef { passage_id, .. } => {
                passage_ids.push(passage_id.clone());
            }
            _ => {}
        }
    }
    let mut questions = store::lessons::get_lesson_questions(&s, &question_ids).await?;
    for question in questions.values() {
        if let Some(passage_id) = &question.passage_id {
            passage_ids.push(passage_id.clone());
        }
    }
    let mut passages = store::lessons::get_lesson_passages(&s, &passage_ids).await?;
    for question in questions.values_mut() {
        core::catalog::resolve_lesson_question(question, s.media_base_url.as_ref());
    }
    for passage in passages.values_mut() {
        core::catalog::resolve_lesson_passage(passage, s.media_base_url.as_ref());
    }
    lesson.questions = questions;
    lesson.passages = passages;
    Ok(Json(lesson))
}

pub fn router(state: AppState) -> Router<AppState> {
    Router::new()
        .route("/v1/lessons/{id}", get(one))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use crate::testing::{api_schema, call, connect, issue_key, replica, state};
    use axum::http::StatusCode;

    async fn seeded_app() -> axum::Router {
        let db = replica().await;
        let conn = connect(&db).await;
        api_schema(&conn).await;
        crate::testing::bank_schema(&conn, &["questions"]).await;
        conn.execute(
            "INSERT INTO lessons (id, status, title, description, subject, level, estimated_minutes, objectives, content, checks, misconceptions, summary, example_question_refs, provenance, content_hash) VALUES ('lesson-1', 'published', 'Lesson One', '{\"text\":\"Intro\",\"inline\":[]}', 'physics', 'secondary', 10, '[]', '[]', '[]', '[]', '[]', '[{\"id\":\"question-1\",\"title\":\"Question one\"}]', '{}', 'hash-1')",
            (),
        )
        .await
        .expect("lesson");
        issue_key(&conn, "reader.secret", "commercial", "read:catalog", false).await;
        crate::routes::router(state(db), &crate::config::Config::default())
    }

    #[tokio::test]
    async fn lesson_is_read_by_stable_id_with_example_question_refs() {
        let app = seeded_app().await;
        assert_eq!(
            call(app.clone(), "GET", "/api/v1/lessons/lesson-1", None, None)
                .await
                .0,
            StatusCode::UNAUTHORIZED
        );
        let (status, body) = call(
            app,
            "GET",
            "/api/v1/lessons/lesson-1",
            Some("reader.secret"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["id"], "lesson-1");
        assert_eq!(body["subject"], "physics");
        assert_eq!(body["example_question_refs"][0]["id"], "question-1");
        // No reference blocks, so no resolved maps are attached.
        assert!(body.get("questions").is_none());
        assert!(body.get("passages").is_none());
    }

    #[tokio::test]
    async fn lesson_resolves_question_and_passage_refs_into_maps() {
        let db = replica().await;
        let conn = connect(&db).await;
        api_schema(&conn).await;
        conn.execute(
            "INSERT INTO lessons (id, status, title, description, subject, level, estimated_minutes, objectives, content, checks, misconceptions, summary, example_question_refs, provenance, content_hash) VALUES ('lesson-refs', 'published', 'Refs', '{\"text\":\"Intro\",\"inline\":[]}', 'physics', 'secondary', 10, '[]', '[{\"type\":\"passage_ref\",\"id\":\"b1\",\"passage_id\":\"lp-placed\"},{\"type\":\"question_ref\",\"id\":\"b2\",\"question_id\":\"lq-1\",\"presentation\":\"worked_example\"}]', '[]', '[]', '[]', '[]', '{}', 'hash-refs')",
            (),
        )
        .await
        .expect("lesson");
        conn.execute(
            "INSERT INTO lesson_passages (id, kind, title, text, provenance) VALUES ('lp-placed', 'reading', 'Placed', '{\"text\":\"Placed passage body\",\"inline\":[]}', '{}'), ('lp-linked', 'reading', 'Linked', '{\"text\":\"Linked passage body\",\"inline\":[]}', '{}')",
            (),
        )
        .await
        .expect("passages");
        conn.execute(
            "INSERT INTO lesson_questions (id, kind, title, prompt, options, answer, passage_id, worked_solution, provenance) VALUES ('lq-1', 'multiple_choice', 'Q one', '{\"text\":\"Pick one\",\"inline\":[]}', '[{\"id\":\"a\",\"text\":{\"text\":\"Alpha\",\"inline\":[]}}]', '{\"option_id\":\"a\"}', 'lp-linked', '{\"answer\":{\"text\":\"Alpha\",\"inline\":[]}}', '{}')",
            (),
        )
        .await
        .expect("question");
        issue_key(&conn, "reader.secret", "commercial", "read:catalog", false).await;
        let app = crate::routes::router(state(db), &crate::config::Config::default());

        let (status, body) = call(
            app,
            "GET",
            "/api/v1/lessons/lesson-refs",
            Some("reader.secret"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        // The ref block keeps its authored position and only carries ids.
        assert_eq!(body["content"][0]["type"], "passage_ref");
        assert_eq!(body["content"][1]["type"], "question_ref");
        assert_eq!(body["content"][1]["presentation"], "worked_example");
        // The placed passage and the question's own passage both resolve.
        assert_eq!(body["passages"]["lp-placed"]["title"], "Placed");
        assert_eq!(
            body["passages"]["lp-linked"]["text"]["text"],
            "Linked passage body"
        );
        let question = &body["questions"]["lq-1"];
        assert_eq!(question["kind"], "multiple_choice");
        assert_eq!(question["prompt"]["text"], "Pick one");
        assert_eq!(question["answer"]["option_id"], "a");
        assert_eq!(question["passage_id"], "lp-linked");
        assert_eq!(question["worked_solution"]["answer"]["text"], "Alpha");
    }
}
