//! Reads for the exam-neutral lesson surface.

use std::collections::{HashMap, HashSet};

use super::{
    catalog::{opt_json_col, opt_string},
    upstream, with_conn,
};
use crate::{
    core::models::{
        ContentBlock, ContentReference, Lesson, LessonAnswer, LessonPassage, LessonQuestion,
        LessonQuestionKind,
    },
    error::AppError,
    state::DbState,
};

#[derive(Clone, Debug, serde::Deserialize)]
pub struct LessonBundle {
    #[serde(default)]
    pub lessons: Vec<Lesson>,
    #[serde(default)]
    pub topic_links: Vec<TopicLessonLink>,
    #[serde(default)]
    pub example_question_links: Vec<LessonExampleQuestionLink>,
    /// Exam-neutral question records placed by `question_ref` blocks.
    #[serde(default)]
    pub questions: Vec<LessonQuestion>,
    /// Exam-neutral passage records placed by `passage_ref` blocks and by
    /// `passage_id` on lesson questions.
    #[serde(default)]
    pub passages: Vec<LessonPassage>,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct TopicLessonLink {
    pub exam: String,
    pub subject: String,
    pub topic_slug: String,
    #[serde(default)]
    pub subtopic_slug: Option<String>,
    pub lesson_id: String,
    #[serde(default)]
    pub order_index: i64,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct LinkParent {
    exam: String,
    subject: String,
    topic_slug: String,
    subtopic_slug: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
pub struct LessonExampleQuestionLink {
    pub lesson_id: String,
    pub question_id: String,
    #[serde(default)]
    pub order_index: i64,
}

fn json_col<T: serde::de::DeserializeOwned>(
    raw: String,
    name: &'static str,
) -> Result<T, AppError> {
    serde_json::from_str(&raw).map_err(|error| AppError::Upstream(format!("{name}: {error}")))
}

/// The `kind` column stores the bare snake_case token, not a JSON string.
fn lesson_question_kind_str(kind: LessonQuestionKind) -> &'static str {
    match kind {
        LessonQuestionKind::MultipleChoice => "multiple_choice",
        LessonQuestionKind::OpenResponse => "open_response",
        LessonQuestionKind::ShortAnswer => "short_answer",
    }
}

fn opt_text(value: &Option<String>) -> turso::Value {
    match value {
        Some(v) => turso::Value::Text(v.clone()),
        None => turso::Value::Null,
    }
}

fn opt_json<T: serde::Serialize>(value: &Option<T>) -> Result<turso::Value, AppError> {
    match value {
        Some(v) => Ok(turso::Value::Text(
            serde_json::to_string(v).map_err(|e| AppError::Internal(e.to_string()))?,
        )),
        None => Ok(turso::Value::Null),
    }
}

fn calculated_content_hash(lesson: &Lesson) -> Result<String, AppError> {
    use sha2::Digest;
    let payload = serde_json::to_vec(&(
        &lesson.title,
        &lesson.description,
        &lesson.subject,
        &lesson.level,
        lesson.estimated_minutes,
        &lesson.objectives,
        &lesson.content,
        &lesson.checks,
        &lesson.misconceptions,
        &lesson.summary,
        &lesson.provenance,
    ))
    .map_err(|e| AppError::BadRequest(format!("lesson {} cannot be hashed: {e}", lesson.id)))?;
    Ok(format!(
        "sha256:{}",
        crate::core::hex::encode(&sha2::Sha256::digest(payload))
    ))
}

pub async fn get_lesson(s: &DbState, id: &str) -> Result<Option<Lesson>, AppError> {
    let id = id.to_string();
    with_conn(s, |conn| {
        let id = id.clone();
        async move {
            let mut rows = conn
                .query(
                    "SELECT id, status, title, description, subject, level, estimated_minutes, objectives, content, checks, misconceptions, summary, example_question_refs, provenance, content_hash FROM lessons WHERE id=?1 AND status='published' LIMIT 1",
                    [id.as_str()],
                )
                .await
                .map_err(upstream)?;
            let Some(row) = rows.next().await.map_err(upstream)? else {
                return Ok(None);
            };

            let description: String = row.get(3).map_err(upstream)?;
            let objectives: String = row.get(7).map_err(upstream)?;
            let content: String = row.get(8).map_err(upstream)?;
            let checks: String = row.get(9).map_err(upstream)?;
            let misconceptions: String = row.get(10).map_err(upstream)?;
            let summary: String = row.get(11).map_err(upstream)?;
            let example_question_refs: String = row.get(12).map_err(upstream)?;
            let provenance: String = row.get(13).map_err(upstream)?;

            Ok(Some(Lesson {
                id: row.get(0).map_err(upstream)?,
                status: row.get(1).map_err(upstream)?,
                title: row.get(2).map_err(upstream)?,
                description: json_col(description, "lessons.description")?,
                subject: row.get(4).map_err(upstream)?,
                level: row.get(5).map_err(upstream)?,
                estimated_minutes: row.get(6).map_err(upstream)?,
                objectives: json_col(objectives, "lessons.objectives")?,
                content: json_col(content, "lessons.content")?,
                checks: json_col(checks, "lessons.checks")?,
                misconceptions: json_col(misconceptions, "lessons.misconceptions")?,
                summary: json_col(summary, "lessons.summary")?,
                example_question_refs: json_col(example_question_refs, "lessons.example_question_refs")?,
                provenance: json_col(provenance, "lessons.provenance")?,
                content_hash: row.get(14).map_err(upstream)?,
                questions: HashMap::new(),
                passages: HashMap::new(),
            }))
        }
    })
    .await
}

pub(crate) async fn published_lesson_titles(
    s: &DbState,
) -> Result<HashMap<String, String>, AppError> {
    with_conn(s, |conn| async move {
        let mut rows = conn
            .query("SELECT id, title FROM lessons WHERE status='published'", ())
            .await
            .map_err(upstream)?;
        let mut titles = HashMap::new();
        while let Some(row) = rows.next().await.map_err(upstream)? {
            let id: String = row.get(0).map_err(upstream)?;
            let title: String = row.get(1).map_err(upstream)?;
            titles.insert(id, title);
        }
        Ok(titles)
    })
    .await
}

fn numbered_refs(refs: Vec<ContentReference>) -> Vec<ContentReference> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for mut reference in refs {
        if !seen.insert(reference.id.clone()) {
            continue;
        }
        reference.order = out.len() as u32 + 1;
        out.push(reference);
    }
    out
}

fn parse_refs(raw: &str, name: &'static str) -> Result<Vec<ContentReference>, AppError> {
    json_col(raw.to_string(), name)
}

pub(crate) fn visible_refs(
    raw: &str,
    name: &'static str,
    titles: &HashMap<String, String>,
) -> Result<Vec<ContentReference>, AppError> {
    let refs = parse_refs(raw, name)?
        .into_iter()
        .filter_map(|mut reference| {
            titles.get(&reference.id).map(|title| {
                reference.title = title.clone();
                reference
            })
        })
        .collect();
    Ok(numbered_refs(refs))
}

/// Filter stored refs to published lessons and number them from the JSON array.
pub async fn visible_lesson_refs(
    s: &DbState,
    raw: &str,
    name: &'static str,
) -> Result<Vec<ContentReference>, AppError> {
    let titles = published_lesson_titles(s).await?;
    visible_refs(raw, name, &titles)
}

/// One subject's topic and subtopic refs, read from the same JSON rows the
/// topic detail surface reads. The array position is the curriculum order.
#[derive(Clone, Debug, Default)]
pub struct SyllabusLessonRefs {
    topics: HashMap<String, Vec<ContentReference>>,
    subtopics: HashMap<(String, String), Vec<ContentReference>>,
}

impl SyllabusLessonRefs {
    pub fn topic(&self, slug: &str) -> Vec<ContentReference> {
        self.topics.get(slug).cloned().unwrap_or_default()
    }

    pub fn subtopic(&self, topic: &str, subtopic: &str) -> Vec<ContentReference> {
        self.subtopics
            .get(&(topic.to_string(), subtopic.to_string()))
            .cloned()
            .unwrap_or_default()
    }
}

pub async fn syllabus_lesson_refs(
    s: &DbState,
    exam: &str,
    subject: &str,
) -> Result<SyllabusLessonRefs, AppError> {
    let (exam, subject) = (exam.to_string(), subject.to_string());
    let titles = published_lesson_titles(s).await?;
    with_conn(s, |conn| {
        let (exam, subject, titles) = (exam.clone(), subject.clone(), titles.clone());
        async move {
            let mut out = SyllabusLessonRefs::default();
            let mut rows = conn
                .query(
                    "SELECT slug, COALESCE(lesson_refs,'[]') FROM topics WHERE exam=?1 AND subject=?2",
                    [exam.as_str(), subject.as_str()],
                )
                .await
                .map_err(upstream)?;
            while let Some(row) = rows.next().await.map_err(upstream)? {
                let slug: String = row.get(0).map_err(upstream)?;
                let raw: String = row.get(1).map_err(upstream)?;
                out.topics
                    .insert(slug, visible_refs(&raw, "topics.lesson_refs", &titles)?);
            }

            let mut ambiguous = conn
                .query(
                    "SELECT st.topic FROM subtopics st JOIN topics t ON t.slug=st.topic WHERE t.exam=?1 AND t.subject=?2 GROUP BY st.topic HAVING (SELECT COUNT(DISTINCT t2.exam || '/' || t2.subject) FROM topics t2 WHERE t2.slug=st.topic) > 1 LIMIT 1",
                    [exam.as_str(), subject.as_str()],
                )
                .await
                .map_err(upstream)?;
            if let Some(row) = ambiguous.next().await.map_err(upstream)? {
                return Err(ambiguous_topic_error(
                    &row.get::<String>(0).map_err(upstream)?,
                ));
            }

            let mut rows = conn
                .query(
                    "SELECT st.topic, st.slug, COALESCE(st.lesson_refs,'[]') FROM subtopics st JOIN topics t ON t.slug=st.topic WHERE t.exam=?1 AND t.subject=?2 ORDER BY st.topic, st.slug",
                    [exam.as_str(), subject.as_str()],
                )
                .await
                .map_err(upstream)?;
            while let Some(row) = rows.next().await.map_err(upstream)? {
                let topic: String = row.get(0).map_err(upstream)?;
                let subtopic: String = row.get(1).map_err(upstream)?;
                let raw: String = row.get(2).map_err(upstream)?;
                out.subtopics.insert(
                    (topic, subtopic),
                    visible_refs(&raw, "subtopics.lesson_refs", &titles)?,
                );
            }
            Ok(out)
        }
    })
    .await
}

/// A subtopic row is keyed by topic slug only. If two exams own one topic slug,
/// the shared row cannot carry exam-specific refs, so readers and writers fail
/// closed instead of serving one exam's refs to another.
fn ambiguous_topic_error(slug: &str) -> AppError {
    AppError::Internal(format!(
        "topic slug {slug} has multiple syllabus owners; subtopic lesson refs cannot be scoped"
    ))
}

async fn ambiguous_topic_slugs(s: &DbState) -> Result<Vec<String>, AppError> {
    with_conn(s, |conn| async move {
        let mut rows = conn
            .query(
                "SELECT t.slug FROM topics t JOIN subtopics st ON st.topic=t.slug GROUP BY t.slug HAVING COUNT(DISTINCT t.exam || '/' || t.subject) > 1",
                (),
            )
            .await
            .map_err(upstream)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(upstream)? {
            out.push(row.get::<String>(0).map_err(upstream)?);
        }
        Ok(out)
    })
    .await
}

async fn assert_topic_owner_unambiguous(s: &DbState, slug: &str) -> Result<(), AppError> {
    let slug = slug.to_string();
    if ambiguous_topic_slugs(s)
        .await?
        .iter()
        .any(|candidate| candidate == &slug)
    {
        return Err(ambiguous_topic_error(&slug));
    }
    Ok(())
}

async fn raw_parent_refs(s: &DbState, parent: &LinkParent) -> Result<String, AppError> {
    if parent.subtopic_slug.is_empty() {
        with_conn(s, |conn| {
            let parent = parent.clone();
            async move {
                let mut rows = conn
                    .query(
                        "SELECT COALESCE(lesson_refs,'[]') FROM topics WHERE exam=?1 AND subject=?2 AND slug=?3",
                        [
                            parent.exam.as_str(),
                            parent.subject.as_str(),
                            parent.topic_slug.as_str(),
                        ],
                    )
                    .await
                    .map_err(upstream)?;
                Ok(rows
                    .next()
                    .await
                    .map_err(upstream)?
                    .and_then(|row| row.get(0).ok())
                    .unwrap_or_else(|| "[]".to_string()))
            }
        })
        .await
    } else {
        assert_topic_owner_unambiguous(s, &parent.topic_slug).await?;
        with_conn(s, |conn| {
            let parent = parent.clone();
            async move {
                let mut rows = conn
                    .query(
                        "SELECT COALESCE(st.lesson_refs,'[]') FROM subtopics st JOIN topics t ON t.slug=st.topic WHERE st.topic=?1 AND st.slug=?2 AND t.exam=?3 AND t.subject=?4",
                        [
                            parent.topic_slug.as_str(),
                            parent.subtopic_slug.as_str(),
                            parent.exam.as_str(),
                            parent.subject.as_str(),
                        ],
                    )
                    .await
                    .map_err(upstream)?;
                Ok(rows
                    .next()
                    .await
                    .map_err(upstream)?
                    .and_then(|row| row.get(0).ok())
                    .unwrap_or_else(|| "[]".to_string()))
            }
        })
        .await
    }
}

pub async fn import_bundle(s: &DbState, bundle: &LessonBundle) -> Result<u64, AppError> {
    let mut topic_link_orders = std::collections::HashSet::new();
    let mut topic_link_keys = std::collections::HashSet::new();
    for link in &bundle.topic_links {
        if link.order_index < 1 {
            return Err(AppError::BadRequest(format!(
                "lesson link {} has an order_index below 1",
                link.lesson_id
            )));
        }
        let subtopic = link.subtopic_slug.as_deref().unwrap_or_default();
        let parent = (
            link.exam.as_str(),
            link.subject.as_str(),
            link.topic_slug.as_str(),
            subtopic,
        );
        if !topic_link_keys.insert((parent, link.lesson_id.as_str())) {
            return Err(AppError::BadRequest(format!(
                "duplicate lesson link {} for {}/{}/{}{}",
                link.lesson_id,
                link.exam,
                link.subject,
                link.topic_slug,
                if subtopic.is_empty() {
                    String::new()
                } else {
                    format!("/{subtopic}")
                }
            )));
        }
        if !topic_link_orders.insert((parent, link.order_index)) {
            return Err(AppError::BadRequest(format!(
                "duplicate lesson order_index {} for {}/{}/{}{}",
                link.order_index,
                link.exam,
                link.subject,
                link.topic_slug,
                if subtopic.is_empty() {
                    String::new()
                } else {
                    format!("/{subtopic}")
                }
            )));
        }
    }
    let mut example_link_orders = std::collections::HashSet::new();
    for link in &bundle.example_question_links {
        if link.order_index < 0 {
            return Err(AppError::BadRequest(format!(
                "example question link {} has a negative order_index",
                link.question_id
            )));
        }
        if !example_link_orders.insert((link.lesson_id.as_str(), link.order_index)) {
            return Err(AppError::BadRequest(format!(
                "duplicate example question order_index {} for lesson {}",
                link.order_index, link.lesson_id
            )));
        }
    }
    let lesson_ids: std::collections::HashSet<&str> = bundle
        .lessons
        .iter()
        .map(|lesson| lesson.id.as_str())
        .collect();
    for lesson in &bundle.lessons {
        crate::core::catalog::validate_lesson(lesson)?;
        if !lesson.content_hash.is_empty()
            && lesson.content_hash != calculated_content_hash(lesson)?
        {
            return Err(AppError::BadRequest(format!(
                "lesson {} has an invalid content_hash",
                lesson.id
            )));
        }
    }
    for link in &bundle.topic_links {
        let stored_subject = if lesson_ids.contains(link.lesson_id.as_str()) {
            None
        } else {
            with_conn(s, |conn| {
                let id = link.lesson_id.clone();
                async move {
                    let mut rows = conn
                        .query("SELECT subject FROM lessons WHERE id=?1", [id.as_str()])
                        .await
                        .map_err(upstream)?;
                    let subject: Option<String> = rows
                        .next()
                        .await
                        .map_err(upstream)?
                        .and_then(|row| row.get(0).ok());
                    Ok(subject)
                }
            })
            .await?
        };
        if stored_subject.is_none() && !lesson_ids.contains(link.lesson_id.as_str()) {
            return Err(AppError::BadRequest(format!(
                "topic lesson link names unknown lesson {}",
                link.lesson_id
            )));
        }
        let (exam, subject, topic, subtopic) = (
            link.exam.clone(),
            link.subject.clone(),
            link.topic_slug.clone(),
            link.subtopic_slug.clone().unwrap_or_default(),
        );
        let valid_topic = with_conn(s, |conn| {
            let exam = exam.clone(); let subject = subject.clone(); let topic = topic.clone(); let subtopic = subtopic.clone();
            async move {
            let mut rows = conn.query("SELECT 1 FROM topics t WHERE t.exam=?1 AND t.subject=?2 AND t.slug=?3 AND (?4='' OR EXISTS (SELECT 1 FROM subtopics st WHERE st.topic=t.slug AND st.slug=?4))", [exam.as_str(), subject.as_str(), topic.as_str(), subtopic.as_str()]).await.map_err(upstream)?;
            Ok(rows.next().await.map_err(upstream)?.is_some())
            }
        }).await?;
        if !valid_topic {
            return Err(AppError::BadRequest(format!(
                "topic lesson link names unknown topic {}/{}/{}",
                link.exam, link.subject, link.topic_slug
            )));
        }
        if !subtopic.is_empty() {
            assert_topic_owner_unambiguous(s, &topic).await?;
        }
        let lesson_subject = bundle
            .lessons
            .iter()
            .find(|lesson| lesson.id == link.lesson_id)
            .map(|lesson| lesson.subject.clone())
            .or(stored_subject);
        if let Some(lesson_subject) = lesson_subject {
            if lesson_subject != link.subject {
                return Err(AppError::BadRequest(format!(
                    "lesson {} subject does not match topic subject {}",
                    link.lesson_id, link.subject
                )));
            }
        }
    }
    for link in &bundle.example_question_links {
        if !lesson_ids.contains(link.lesson_id.as_str()) {
            return Err(AppError::BadRequest(format!(
                "question lesson link names unknown lesson {}",
                link.lesson_id
            )));
        }
        let question_id = link.question_id.clone();
        let known_question = with_conn(s, |conn| {
            let question_id = question_id.clone();
            async move {
                let mut rows = conn
                    .query(
                        "SELECT 1 FROM questions WHERE id=?1",
                        [question_id.as_str()],
                    )
                    .await
                    .map_err(upstream)?;
                Ok(rows.next().await.map_err(upstream)?.is_some())
            }
        })
        .await?;
        if !known_question {
            return Err(AppError::BadRequest(format!(
                "lesson link names unknown question {}",
                link.question_id
            )));
        }
        let lesson_subject = bundle
            .lessons
            .iter()
            .find(|lesson| lesson.id == link.lesson_id)
            .map(|lesson| lesson.subject.clone());
        if let Some(lesson_subject) = lesson_subject {
            let question_id = link.question_id.clone();
            let question_subject = with_conn(s, |conn| {
                let question_id = question_id.clone();
                async move {
                    let mut rows = conn
                        .query(
                            "SELECT subject FROM questions WHERE id=?1",
                            [question_id.as_str()],
                        )
                        .await
                        .map_err(upstream)?;
                    Ok(rows
                        .next()
                        .await
                        .map_err(upstream)?
                        .and_then(|row| row.get::<String>(0).ok()))
                }
            })
            .await?;
            if question_subject.as_deref() != Some(lesson_subject.as_str()) {
                return Err(AppError::BadRequest(format!(
                    "lesson {} subject does not match question {} subject",
                    link.lesson_id, link.question_id
                )));
            }
        }
    }
    // Lesson-authored questions and passages are first-class records in
    // the same bundle; lesson content places them by id through
    // `question_ref`/`passage_ref` blocks. Every reference must resolve
    // before anything commits: a missing id is an authoring error, never
    // something to drop or inline.
    let mut bundle_question_ids: HashMap<&str, &LessonQuestion> = HashMap::new();
    for question in &bundle.questions {
        if question.id.trim().is_empty() {
            return Err(AppError::BadRequest(
                "lesson question has an empty id".to_string(),
            ));
        }
        if bundle_question_ids
            .insert(question.id.as_str(), question)
            .is_some()
        {
            return Err(AppError::BadRequest(format!(
                "duplicate lesson question {}",
                question.id
            )));
        }
        if question.prompt.text.trim().is_empty() {
            return Err(AppError::BadRequest(format!(
                "lesson question {} has an empty prompt",
                question.id
            )));
        }
        if question.kind == LessonQuestionKind::MultipleChoice {
            let mut option_ids = HashSet::new();
            for option in &question.options {
                if !option_ids.insert(option.id.as_str()) {
                    return Err(AppError::BadRequest(format!(
                        "lesson question {} has duplicate option id {}",
                        question.id, option.id
                    )));
                }
            }
            if let Some(LessonAnswer::Option(answer)) = &question.answer {
                if !option_ids.contains(answer.option_id.as_str()) {
                    return Err(AppError::BadRequest(format!(
                        "lesson question {} answer names unknown option {}",
                        question.id, answer.option_id
                    )));
                }
            }
        }
    }
    let mut bundle_passage_ids: HashSet<&str> = HashSet::new();
    for passage in &bundle.passages {
        if passage.id.trim().is_empty() {
            return Err(AppError::BadRequest(
                "lesson passage has an empty id".to_string(),
            ));
        }
        if !bundle_passage_ids.insert(passage.id.as_str()) {
            return Err(AppError::BadRequest(format!(
                "duplicate lesson passage {}",
                passage.id
            )));
        }
        if passage.kind.trim().is_empty() || passage.text.text.trim().is_empty() {
            return Err(AppError::BadRequest(format!(
                "lesson passage {} has an empty kind or text",
                passage.id
            )));
        }
    }
    // A question's own `passage_id` resolves against the same neutral
    // passage records; there is no second stimulus store.
    for question in &bundle.questions {
        if let Some(passage_id) = &question.passage_id {
            if bundle_passage_ids.contains(passage_id.as_str()) {
                continue;
            }
            let known = with_conn(s, |conn| {
                let passage_id = passage_id.clone();
                async move {
                    let mut rows = conn
                        .query(
                            "SELECT 1 FROM lesson_passages WHERE id=?1",
                            [passage_id.as_str()],
                        )
                        .await
                        .map_err(upstream)?;
                    Ok(rows.next().await.map_err(upstream)?.is_some())
                }
            })
            .await?;
            if !known {
                return Err(AppError::BadRequest(format!(
                    "lesson question {} names unknown passage {}",
                    question.id, passage_id
                )));
            }
        }
    }
    // Content references resolve against the bundle first, then the
    // stored tables, so a lesson may place records authored earlier.
    let mut referenced_question_ids: HashSet<String> = HashSet::new();
    for lesson in &bundle.lessons {
        for block in &lesson.content {
            match block {
                ContentBlock::QuestionRef {
                    id: _,
                    question_id,
                    presentation,
                } => {
                    // `presentation` stays a string on the wire so a new
                    // value keeps serving, but import pins the vocabulary:
                    // authors get an error here, not a silent unknown at
                    // read time.
                    if let Some(presentation) = presentation {
                        if presentation != "worked_example" {
                            return Err(AppError::BadRequest(format!(
                                "lesson {} question_ref {} has unknown presentation {}",
                                lesson.id, question_id, presentation
                            )));
                        }
                    }
                    referenced_question_ids.insert(question_id.clone());
                    if !bundle_question_ids.contains_key(question_id.as_str()) {
                        let known = with_conn(s, |conn| {
                            let question_id = question_id.clone();
                            async move {
                                let mut rows = conn
                                    .query(
                                        "SELECT 1 FROM lesson_questions WHERE id=?1",
                                        [question_id.as_str()],
                                    )
                                    .await
                                    .map_err(upstream)?;
                                Ok(rows.next().await.map_err(upstream)?.is_some())
                            }
                        })
                        .await?;
                        if !known {
                            return Err(AppError::BadRequest(format!(
                                "lesson {} names unknown question {}",
                                lesson.id, question_id
                            )));
                        }
                    }
                }
                ContentBlock::PassageRef { passage_id, .. }
                    if !bundle_passage_ids.contains(passage_id.as_str()) =>
                {
                    let known = with_conn(s, |conn| {
                        let passage_id = passage_id.clone();
                        async move {
                            let mut rows = conn
                                .query(
                                    "SELECT 1 FROM lesson_passages WHERE id=?1",
                                    [passage_id.as_str()],
                                )
                                .await
                                .map_err(upstream)?;
                            Ok(rows.next().await.map_err(upstream)?.is_some())
                        }
                    })
                    .await?;
                    if !known {
                        return Err(AppError::BadRequest(format!(
                            "lesson {} names unknown passage {}",
                            lesson.id, passage_id
                        )));
                    }
                }
                _ => {}
            }
        }
    }
    // A question's objective_id must name an objective of every lesson
    // that places it, and a `worked_example` placement must target a
    // question that carries a worked_solution — otherwise the placement
    // promises teaching the record cannot show. Stored questions need one
    // lookup; bundle questions are already in hand.
    let stored_question_ids: Vec<String> = referenced_question_ids
        .iter()
        .filter(|id| !bundle_question_ids.contains_key(id.as_str()))
        .cloned()
        .collect();
    let mut stored_question_meta: HashMap<String, (Option<String>, bool)> = HashMap::new();
    if !stored_question_ids.is_empty() {
        let placeholders = vec!["?"; stored_question_ids.len()].join(",");
        let sql = format!(
            "SELECT id, objective_id, worked_solution IS NOT NULL FROM lesson_questions WHERE id IN ({placeholders})"
        );
        let params: Vec<turso::Value> = stored_question_ids
            .iter()
            .cloned()
            .map(turso::Value::Text)
            .collect();
        stored_question_meta = with_conn(s, |conn| {
            let sql = sql.clone();
            let params = params.clone();
            async move {
                let mut out = HashMap::new();
                let mut rows = conn.query(&sql, params).await.map_err(upstream)?;
                while let Some(row) = rows.next().await.map_err(upstream)? {
                    let id: String = row.get(0).map_err(upstream)?;
                    let objective_id =
                        opt_string(row.get_value(1).map_err(upstream)?, "objective_id")?;
                    let has_worked_solution: i64 = row.get(2).map_err(upstream)?;
                    out.insert(id, (objective_id, has_worked_solution != 0));
                }
                Ok(out)
            }
        })
        .await?;
    }
    for lesson in &bundle.lessons {
        for block in &lesson.content {
            let ContentBlock::QuestionRef {
                question_id,
                presentation,
                ..
            } = block
            else {
                continue;
            };
            let (objective_id, has_worked_solution) = bundle_question_ids
                .get(question_id.as_str())
                .map(|q| (q.objective_id.clone(), q.worked_solution.is_some()))
                .or_else(|| stored_question_meta.get(question_id).cloned())
                .unwrap_or((None, false));
            if let Some(objective_id) = objective_id {
                if !lesson.objectives.iter().any(|o| o.id == objective_id) {
                    return Err(AppError::BadRequest(format!(
                        "lesson {} places question {} whose objective_id {} is not one of its objectives",
                        lesson.id, question_id, objective_id
                    )));
                }
            }
            if presentation.as_deref() == Some("worked_example") && !has_worked_solution {
                return Err(AppError::BadRequest(format!(
                    "lesson {} places question {} as worked_example but the question has no worked_solution",
                    lesson.id, question_id
                )));
            }
        }
    }
    let bundle_titles: HashMap<&str, String> = bundle
        .lessons
        .iter()
        .map(|lesson| (lesson.id.as_str(), lesson.title.clone()))
        .collect();
    let existing_titles = published_lesson_titles(s).await?;
    let mut link_groups: HashMap<LinkParent, Vec<&TopicLessonLink>> = HashMap::new();
    for link in &bundle.topic_links {
        let parent = LinkParent {
            exam: link.exam.clone(),
            subject: link.subject.clone(),
            topic_slug: link.topic_slug.clone(),
            subtopic_slug: link.subtopic_slug.clone().unwrap_or_default(),
        };
        link_groups.entry(parent).or_default().push(link);
    }

    let mut statements: Vec<(&str, Vec<turso::Value>)> = Vec::new();
    for lesson in &bundle.lessons {
        let content_hash = if lesson.content_hash.is_empty() {
            calculated_content_hash(lesson)?
        } else {
            lesson.content_hash.clone()
        };
        let example_refs: Vec<ContentReference> = bundle
            .example_question_links
            .iter()
            .filter(|link| link.lesson_id == lesson.id)
            .map(|link| ContentReference {
                id: link.question_id.clone(),
                title: link.question_id.clone(),
                order: link.order_index as u32,
            })
            .collect();
        let example_refs_json =
            serde_json::to_string(&example_refs).map_err(|e| AppError::Internal(e.to_string()))?;
        statements.push((
            "INSERT INTO lessons (id, status, title, description, subject, level, estimated_minutes, objectives, content, checks, misconceptions, summary, example_question_refs, provenance, content_hash) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15) ON CONFLICT(id) DO UPDATE SET status=excluded.status, title=excluded.title, description=excluded.description, subject=excluded.subject, level=excluded.level, estimated_minutes=excluded.estimated_minutes, objectives=excluded.objectives, content=excluded.content, checks=excluded.checks, misconceptions=excluded.misconceptions, summary=excluded.summary, example_question_refs=excluded.example_question_refs, provenance=excluded.provenance, content_hash=excluded.content_hash, updated_at=CURRENT_TIMESTAMP",
            vec![
                turso::Value::Text(lesson.id.clone()),
                turso::Value::Text(lesson.status.clone()),
                turso::Value::Text(lesson.title.clone()),
                turso::Value::Text(serde_json::to_string(&lesson.description).map_err(|e| AppError::Internal(e.to_string()))?),
                turso::Value::Text(lesson.subject.clone()),
                turso::Value::Text(lesson.level.clone()),
                turso::Value::Integer(lesson.estimated_minutes as i64),
                turso::Value::Text(serde_json::to_string(&lesson.objectives).map_err(|e| AppError::Internal(e.to_string()))?),
                turso::Value::Text(serde_json::to_string(&lesson.content).map_err(|e| AppError::Internal(e.to_string()))?),
                turso::Value::Text(serde_json::to_string(&lesson.checks).map_err(|e| AppError::Internal(e.to_string()))?),
                turso::Value::Text(serde_json::to_string(&lesson.misconceptions).map_err(|e| AppError::Internal(e.to_string()))?),
                turso::Value::Text(serde_json::to_string(&lesson.summary).map_err(|e| AppError::Internal(e.to_string()))?),
                turso::Value::Text(example_refs_json),
                turso::Value::Text(serde_json::to_string(&lesson.provenance).map_err(|e| AppError::Internal(e.to_string()))?),
                turso::Value::Text(content_hash),
            ],
        ));
    }
    for question in &bundle.questions {
        statements.push((
            "INSERT INTO lesson_questions (id, kind, title, prompt, options, answer, answer_guidance, feedback, hint, objective_id, passage_id, worked_solution, provenance) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13) ON CONFLICT(id) DO UPDATE SET kind=excluded.kind, title=excluded.title, prompt=excluded.prompt, options=excluded.options, answer=excluded.answer, answer_guidance=excluded.answer_guidance, feedback=excluded.feedback, hint=excluded.hint, objective_id=excluded.objective_id, passage_id=excluded.passage_id, worked_solution=excluded.worked_solution, provenance=excluded.provenance",
            vec![
                turso::Value::Text(question.id.clone()),
                turso::Value::Text(lesson_question_kind_str(question.kind).to_string()),
                opt_text(&question.title),
                turso::Value::Text(
                    serde_json::to_string(&question.prompt)
                        .map_err(|e| AppError::Internal(e.to_string()))?,
                ),
                turso::Value::Text(
                    serde_json::to_string(&question.options)
                        .map_err(|e| AppError::Internal(e.to_string()))?,
                ),
                opt_json(&question.answer)?,
                opt_json(&question.answer_guidance)?,
                opt_json(&question.feedback)?,
                opt_json(&question.hint)?,
                opt_text(&question.objective_id),
                opt_text(&question.passage_id),
                opt_json(&question.worked_solution)?,
                turso::Value::Text(
                    serde_json::to_string(&question.provenance)
                        .map_err(|e| AppError::Internal(e.to_string()))?,
                ),
            ],
        ));
    }
    for passage in &bundle.passages {
        statements.push((
            "INSERT INTO lesson_passages (id, kind, title, author, text, provenance) VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(id) DO UPDATE SET kind=excluded.kind, title=excluded.title, author=excluded.author, text=excluded.text, provenance=excluded.provenance",
            vec![
                turso::Value::Text(passage.id.clone()),
                turso::Value::Text(passage.kind.clone()),
                opt_text(&passage.title),
                opt_text(&passage.author),
                turso::Value::Text(
                    serde_json::to_string(&passage.text)
                        .map_err(|e| AppError::Internal(e.to_string()))?,
                ),
                turso::Value::Text(
                    serde_json::to_string(&passage.provenance)
                        .map_err(|e| AppError::Internal(e.to_string()))?,
                ),
            ],
        ));
    }
    for (parent, mut links) in link_groups {
        links.sort_by_key(|link| link.order_index);
        let raw = raw_parent_refs(s, &parent).await?;
        let link_ids: HashSet<&str> = links.iter().map(|link| link.lesson_id.as_str()).collect();
        let mut refs: Vec<ContentReference> = parse_refs(&raw, "lesson_refs")?
            .into_iter()
            .filter(|reference| !link_ids.contains(reference.id.as_str()))
            .collect();
        for link in links {
            let title = bundle_titles
                .get(link.lesson_id.as_str())
                .cloned()
                .or_else(|| existing_titles.get(&link.lesson_id).cloned())
                .unwrap_or_default();
            let at = (link.order_index as usize)
                .saturating_sub(1)
                .min(refs.len());
            refs.insert(
                at,
                ContentReference {
                    id: link.lesson_id.clone(),
                    title,
                    order: 0,
                },
            );
        }
        let json = serde_json::to_string(&numbered_refs(refs))
            .map_err(|e| AppError::Internal(e.to_string()))?;
        if parent.subtopic_slug.is_empty() {
            statements.push((
                "UPDATE topics SET lesson_refs=?1 WHERE exam=?2 AND subject=?3 AND slug=?4",
                vec![
                    turso::Value::Text(json),
                    turso::Value::Text(parent.exam),
                    turso::Value::Text(parent.subject),
                    turso::Value::Text(parent.topic_slug),
                ],
            ));
        } else {
            statements.push((
                "UPDATE subtopics SET lesson_refs=?1 WHERE topic=?2 AND slug=?3 AND EXISTS (SELECT 1 FROM topics t WHERE t.slug=subtopics.topic AND t.exam=?4 AND t.subject=?5)",
                vec![
                    turso::Value::Text(json),
                    turso::Value::Text(parent.topic_slug),
                    turso::Value::Text(parent.subtopic_slug),
                    turso::Value::Text(parent.exam),
                    turso::Value::Text(parent.subject),
                ],
            ));
        }
    }
    let written = crate::store::write::execute_write_batch(s, statements).await?;
    collect_unreferenced_lesson_records(s, bundle).await?;
    Ok(written)
}

/// Garbage-collect lesson records nothing places. A record survives while
/// any lesson's content references it (drafts count — their placements are
/// still authored intent), while a question's `passage_id` names it, or
/// while the current bundle just authored it, which gives freshly staged
/// records one import of grace before collection.
async fn collect_unreferenced_lesson_records(
    s: &DbState,
    bundle: &LessonBundle,
) -> Result<(), AppError> {
    // Phase 1: question and passage-placement ids referenced by any
    // lesson's content.
    let mut question_refs = HashSet::new();
    let mut passage_refs = HashSet::new();
    let contents = with_conn(s, |conn| async move {
        let mut rows = conn
            .query("SELECT content FROM lessons", ())
            .await
            .map_err(upstream)?;
        let mut contents = Vec::new();
        while let Some(row) = rows.next().await.map_err(upstream)? {
            contents.push(row.get::<String>(0).map_err(upstream)?);
        }
        Ok::<_, AppError>(contents)
    })
    .await?;
    for content in contents {
        let blocks: Vec<ContentBlock> = serde_json::from_str(&content)
            .map_err(|e| AppError::Upstream(format!("lessons.content: {e}")))?;
        for block in blocks {
            match block {
                ContentBlock::QuestionRef { question_id, .. } => {
                    question_refs.insert(question_id);
                }
                ContentBlock::PassageRef { passage_id, .. } => {
                    passage_refs.insert(passage_id);
                }
                _ => {}
            }
        }
    }
    for question in &bundle.questions {
        question_refs.insert(question.id.clone());
    }
    for passage in &bundle.passages {
        passage_refs.insert(passage.id.clone());
    }

    // Phase 2: delete unreferenced questions first. A passage kept alive
    // only by a collected question's passage_id must die with it, so the
    // passage reference set is computed after the question deletes commit.
    let question_ids = select_ids(s, "lesson_questions").await?;
    let question_deletes: Vec<(&str, Vec<turso::Value>)> = question_ids
        .into_iter()
        .filter(|id| !question_refs.contains(id))
        .map(|id| {
            (
                "DELETE FROM lesson_questions WHERE id=?1",
                vec![turso::Value::Text(id)],
            )
        })
        .collect();
    crate::store::write::execute_write_batch(s, question_deletes).await?;

    // Phase 3: passage ids placed by lesson content or by surviving
    // questions' passage_id.
    let question_passage_ids = with_conn(s, |conn| async move {
        let mut rows = conn
            .query(
                "SELECT passage_id FROM lesson_questions WHERE passage_id IS NOT NULL",
                (),
            )
            .await
            .map_err(upstream)?;
        let mut ids = Vec::new();
        while let Some(row) = rows.next().await.map_err(upstream)? {
            ids.push(row.get::<String>(0).map_err(upstream)?);
        }
        Ok::<_, AppError>(ids)
    })
    .await?;
    passage_refs.extend(question_passage_ids);

    let passage_ids = select_ids(s, "lesson_passages").await?;
    let passage_deletes: Vec<(&str, Vec<turso::Value>)> = passage_ids
        .into_iter()
        .filter(|id| !passage_refs.contains(id))
        .map(|id| {
            (
                "DELETE FROM lesson_passages WHERE id=?1",
                vec![turso::Value::Text(id)],
            )
        })
        .collect();
    crate::store::write::execute_write_batch(s, passage_deletes).await?;
    Ok(())
}

async fn select_ids(s: &DbState, table: &str) -> Result<Vec<String>, AppError> {
    let sql = format!("SELECT id FROM {table}");
    with_conn(s, |conn| {
        let sql = sql.clone();
        async move {
            let mut rows = conn.query(&sql, ()).await.map_err(upstream)?;
            let mut ids = Vec::new();
            while let Some(row) = rows.next().await.map_err(upstream)? {
                ids.push(row.get::<String>(0).map_err(upstream)?);
            }
            Ok(ids)
        }
    })
    .await
}

/// Remove every lesson-scoped row and detach lessons from syllabus parents.
/// Used to start the lesson catalog from a clean slate before a v2 re-import;
/// tracked like any write so the reset pushes upstream.
pub async fn reset_lessons(s: &DbState) -> Result<(), AppError> {
    let statements = vec![
        ("DELETE FROM lesson_questions", Vec::new()),
        ("DELETE FROM lesson_passages", Vec::new()),
        ("DELETE FROM lessons", Vec::new()),
        (
            "UPDATE topics SET lesson_refs='[]' WHERE lesson_refs IS NOT NULL AND lesson_refs<>'[]'",
            Vec::new(),
        ),
        (
            "UPDATE subtopics SET lesson_refs='[]' WHERE lesson_refs IS NOT NULL AND lesson_refs<>'[]'",
            Vec::new(),
        ),
    ];
    crate::store::write::execute_write_batch(s, statements).await?;
    Ok(())
}

fn map_lesson_question(row: &turso::Row) -> Result<LessonQuestion, AppError> {
    let kind_raw: String = row.get(1).map_err(upstream)?;
    let kind = match kind_raw.as_str() {
        "multiple_choice" => LessonQuestionKind::MultipleChoice,
        "open_response" => LessonQuestionKind::OpenResponse,
        "short_answer" => LessonQuestionKind::ShortAnswer,
        other => {
            return Err(AppError::Upstream(format!(
                "lesson_questions.kind: unknown kind {other}"
            )))
        }
    };
    let prompt: String = row.get(3).map_err(upstream)?;
    let options: String = row.get(4).map_err(upstream)?;
    let provenance: String = row.get(12).map_err(upstream)?;
    Ok(LessonQuestion {
        id: row.get(0).map_err(upstream)?,
        kind,
        title: opt_string(
            row.get_value(2).map_err(upstream)?,
            "lesson_questions.title",
        )?,
        prompt: json_col(prompt, "lesson_questions.prompt")?,
        options: json_col(options, "lesson_questions.options")?,
        answer: opt_json_col(
            row.get_value(5).map_err(upstream)?,
            "lesson_questions.answer",
        )?,
        answer_guidance: opt_json_col(
            row.get_value(6).map_err(upstream)?,
            "lesson_questions.answer_guidance",
        )?,
        feedback: opt_json_col(
            row.get_value(7).map_err(upstream)?,
            "lesson_questions.feedback",
        )?,
        hint: opt_json_col(row.get_value(8).map_err(upstream)?, "lesson_questions.hint")?,
        objective_id: opt_string(
            row.get_value(9).map_err(upstream)?,
            "lesson_questions.objective_id",
        )?,
        passage_id: opt_string(
            row.get_value(10).map_err(upstream)?,
            "lesson_questions.passage_id",
        )?,
        worked_solution: opt_json_col(
            row.get_value(11).map_err(upstream)?,
            "lesson_questions.worked_solution",
        )?,
        provenance: json_col(provenance, "lesson_questions.provenance")?,
    })
}

fn map_lesson_passage(row: &turso::Row) -> Result<LessonPassage, AppError> {
    let text: String = row.get(4).map_err(upstream)?;
    let provenance: String = row.get(5).map_err(upstream)?;
    Ok(LessonPassage {
        id: row.get(0).map_err(upstream)?,
        kind: row.get(1).map_err(upstream)?,
        title: opt_string(row.get_value(2).map_err(upstream)?, "lesson_passages.title")?,
        author: opt_string(
            row.get_value(3).map_err(upstream)?,
            "lesson_passages.author",
        )?,
        text: json_col(text, "lesson_passages.text")?,
        provenance: json_col(provenance, "lesson_passages.provenance")?,
    })
}

/// Batch lookup lesson questions by id, keyed by id. Ids that resolve to
/// nothing are simply absent from the map; import validation is what keeps
/// a served lesson from referencing a missing record.
pub async fn get_lesson_questions(
    s: &DbState,
    ids: &[String],
) -> Result<HashMap<String, LessonQuestion>, AppError> {
    let mut unique_ids: Vec<String> = ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    unique_ids.sort();
    unique_ids.dedup();
    if unique_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let placeholders = vec!["?"; unique_ids.len()].join(",");
    let sql = format!(
        "SELECT id,kind,title,prompt,options,answer,answer_guidance,feedback,hint,objective_id,passage_id,worked_solution,provenance FROM lesson_questions WHERE id IN ({placeholders})"
    );
    let params: Vec<turso::Value> = unique_ids.into_iter().map(turso::Value::Text).collect();
    with_conn(s, |conn| {
        let sql = sql.clone();
        let params = params.clone();
        async move {
            let mut rows = conn.query(&sql, params).await.map_err(upstream)?;
            let mut out = HashMap::new();
            while let Some(row) = rows.next().await.map_err(upstream)? {
                let q = map_lesson_question(&row)?;
                out.insert(q.id.clone(), q);
            }
            Ok(out)
        }
    })
    .await
}

/// Batch lookup lesson passages by id, keyed by id.
pub async fn get_lesson_passages(
    s: &DbState,
    ids: &[String],
) -> Result<HashMap<String, LessonPassage>, AppError> {
    let mut unique_ids: Vec<String> = ids
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    unique_ids.sort();
    unique_ids.dedup();
    if unique_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let placeholders = vec!["?"; unique_ids.len()].join(",");
    let sql = format!(
        "SELECT id,kind,title,author,text,provenance FROM lesson_passages WHERE id IN ({placeholders})"
    );
    let params: Vec<turso::Value> = unique_ids.into_iter().map(turso::Value::Text).collect();
    with_conn(s, |conn| {
        let sql = sql.clone();
        let params = params.clone();
        async move {
            let mut rows = conn.query(&sql, params).await.map_err(upstream)?;
            let mut out = HashMap::new();
            while let Some(row) = rows.next().await.map_err(upstream)? {
                let p = map_lesson_passage(&row)?;
                out.insert(p.id.clone(), p);
            }
            Ok(out)
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core::models::{
            Choice, ContentBlock, LessonQuestion, LessonQuestionKind, OpeningAnchor, RichText,
            StudyCheck, StudyCheckAnswer, StudyCheckKind, StudyCheckOption,
        },
        testing::{api_schema, bank_schema, conn_of, db_state, replica},
    };

    /// Every lesson places at least one question via `question_ref`; bundles
    /// using `valid_lesson` must include this record (or another resolving
    /// question) in `questions`.
    pub const FIXTURE_QUESTION_ID: &str = "lq-fixture";

    fn valid_question(id: &str) -> LessonQuestion {
        LessonQuestion {
            id: id.to_string(),
            kind: LessonQuestionKind::MultipleChoice,
            title: None,
            prompt: RichText {
                text: "Prompt".to_string(),
                inline: Vec::new(),
            },
            options: vec![Choice {
                id: "a".to_string(),
                text: RichText::default(),
            }],
            answer: None,
            answer_guidance: None,
            feedback: None,
            hint: None,
            objective_id: None,
            passage_id: None,
            worked_solution: None,
            provenance: Default::default(),
        }
    }

    fn valid_lesson(id: &str, subject: &str, title: &str) -> Lesson {
        let text = || RichText {
            text: "Text".to_string(),
            inline: Vec::new(),
        };
        Lesson {
            id: id.to_string(),
            status: "published".to_string(),
            title: title.to_string(),
            description: RichText::default(),
            subject: subject.to_string(),
            level: "secondary".to_string(),
            estimated_minutes: 5,
            objectives: Vec::new(),
            content: vec![
                ContentBlock::Opening {
                    id: "opening".to_string(),
                    anchor: OpeningAnchor::Scenario,
                    heading: "Start".to_string(),
                    text: text(),
                },
                ContentBlock::QuestionRef {
                    id: "question-ref".to_string(),
                    question_id: FIXTURE_QUESTION_ID.to_string(),
                    presentation: None,
                },
            ],
            checks: Vec::new(),
            misconceptions: Vec::new(),
            summary: vec![text()],
            example_question_refs: Vec::new(),
            provenance: Default::default(),
            content_hash: String::new(),
            questions: HashMap::new(),
            passages: HashMap::new(),
        }
    }

    #[tokio::test]
    async fn import_bundle_feeds_both_exam_syllabuses_from_json_refs() {
        let s = db_state(replica().await);
        let conn = conn_of(&s).await;
        api_schema(&conn).await;
        bank_schema(
            &conn,
            &["exams", "subjects", "topics", "subtopics", "questions"],
        )
        .await;

        conn.execute(
            "INSERT INTO exams VALUES ('JAMB','JAMB','[\"NG\"]','active',1,NULL,NULL,'[]')",
            (),
        )
        .await
        .expect("jamb exam");
        conn.execute(
            "INSERT INTO exams VALUES ('WAEC','WAEC','[\"NG\"]','active',1,NULL,NULL,'[]')",
            (),
        )
        .await
        .expect("waec exam");
        for exam in ["JAMB", "WAEC"] {
            conn.execute(
                "INSERT INTO subjects VALUES ('english-language',?1,'English Language',0,0,50,'[]',NULL,NULL)",
                [exam],
            )
            .await
            .expect("subject");
            let slug = format!("{}-comprehension", exam.to_ascii_lowercase());
            conn.execute(
                "INSERT INTO topics VALUES (?1,'english-language',?2,'Comprehension',1,0,'[]','[]','[]')",
                [slug.as_str(), exam],
            )
            .await
            .expect("topic");
        }
        conn.execute(
            "INSERT INTO subtopics VALUES ('comprehension','jamb-comprehension','Comprehension',1,'[]','[]')",
            (),
        )
        .await
        .expect("subtopic");
        for (id, title) in [
            ("lesson:english:first", "First lesson"),
            ("lesson:english:second", "Second lesson"),
        ] {
            conn.execute(
                "INSERT INTO lessons (id,status,title,description,subject,level,estimated_minutes,objectives,content,checks,misconceptions,summary,example_question_refs,provenance,content_hash) VALUES (?1,'published',?2,'{}','english-language','secondary',5,'[]','[]','[]','[]','[]','[]','{}','hash')",
                [id, title],
            )
            .await
            .expect("lesson");
        }

        let link = |exam: &str, topic: &str, subtopic: Option<&str>, id: &str, order: i64| {
            TopicLessonLink {
                exam: exam.to_string(),
                subject: "english-language".to_string(),
                topic_slug: topic.to_string(),
                subtopic_slug: subtopic.map(str::to_string),
                lesson_id: id.to_string(),
                order_index: order,
            }
        };
        let bundle = LessonBundle {
            lessons: Vec::new(),
            topic_links: vec![
                link(
                    "JAMB",
                    "jamb-comprehension",
                    None,
                    "lesson:english:second",
                    2,
                ),
                link(
                    "JAMB",
                    "jamb-comprehension",
                    None,
                    "lesson:english:first",
                    1,
                ),
                link(
                    "WAEC",
                    "waec-comprehension",
                    None,
                    "lesson:english:first",
                    1,
                ),
                link(
                    "JAMB",
                    "jamb-comprehension",
                    Some("comprehension"),
                    "lesson:english:first",
                    1,
                ),
            ],
            example_question_links: Vec::new(),
            questions: Vec::new(),
            passages: Vec::new(),
        };
        import_bundle(&s, &bundle).await.expect("import");
        import_bundle(&s, &bundle)
            .await
            .expect("reimport is idempotent");

        let refs = syllabus_lesson_refs(&s, "JAMB", "english-language")
            .await
            .expect("jamb refs");
        assert_eq!(
            refs.topic("jamb-comprehension"),
            vec![
                ContentReference {
                    id: "lesson:english:first".to_string(),
                    title: "First lesson".to_string(),
                    order: 1,
                },
                ContentReference {
                    id: "lesson:english:second".to_string(),
                    title: "Second lesson".to_string(),
                    order: 2,
                },
            ]
        );
        assert_eq!(
            refs.subtopic("jamb-comprehension", "comprehension")[0].id,
            "lesson:english:first"
        );

        let waec = syllabus_lesson_refs(&s, "WAEC", "english-language")
            .await
            .expect("waec refs");
        assert_eq!(waec.topic("waec-comprehension").len(), 1);
        assert_eq!(
            waec.topic("waec-comprehension")[0].id,
            "lesson:english:first"
        );

        let jamb_syllabus =
            crate::api::v1::subjects::build_syllabus(&s, "JAMB", "english-language", None)
                .await
                .expect("jamb syllabus");
        assert_eq!(jamb_syllabus.topics[0].lesson_refs.len(), 2);
        let waec_syllabus =
            crate::api::v1::subjects::build_syllabus(&s, "WAEC", "english-language", None)
                .await
                .expect("waec syllabus");
        assert_eq!(
            waec_syllabus.topics[0].lesson_refs[0].id,
            "lesson:english:first"
        );

        let topic =
            crate::store::catalog::get_topic(&s, "JAMB", "english-language", "jamb-comprehension")
                .await
                .expect("topic read")
                .expect("topic present");
        assert_eq!(topic.lesson_refs, refs.topic("jamb-comprehension"));
    }

    #[tokio::test]
    async fn visible_refs_hide_drafts_and_number_from_array_position() {
        let s = db_state(replica().await);
        let conn = conn_of(&s).await;
        api_schema(&conn).await;
        conn.execute(
            "INSERT INTO lessons (id,status,title,description,subject,level,estimated_minutes,objectives,content,checks,misconceptions,summary,example_question_refs,provenance,content_hash) VALUES ('lesson:live','published','Live','{}','physics','secondary',5,'[]','[]','[]','[]','[]','[]','{}','hash')",
            (),
        )
        .await
        .expect("published lesson");
        conn.execute(
            "INSERT INTO lessons (id,status,title,description,subject,level,estimated_minutes,objectives,content,checks,misconceptions,summary,example_question_refs,provenance,content_hash) VALUES ('lesson:draft','draft','Draft','{}','physics','secondary',5,'[]','[]','[]','[]','[]','[]','{}','hash')",
            (),
        )
        .await
        .expect("draft lesson");

        let refs = visible_lesson_refs(
            &s,
            r#"[{"id":"lesson:draft","title":"Draft","order":1},{"id":"lesson:live","title":"Earlier title","order":9}]"#,
            "test.lesson_refs",
        )
        .await
        .expect("visible refs");
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].id, "lesson:live");
        assert_eq!(refs[0].title, "Live");
        assert_eq!(refs[0].order, 1);
    }

    #[tokio::test]
    async fn import_bundle_preserves_refs_on_parents_outside_partial_bundle() {
        let s = db_state(replica().await);
        let conn = conn_of(&s).await;
        api_schema(&conn).await;
        bank_schema(
            &conn,
            &["exams", "subjects", "topics", "subtopics", "questions"],
        )
        .await;

        for exam in ["JAMB", "WAEC"] {
            conn.execute(
                "INSERT INTO exams VALUES (?1,?1,'[\"NG\"]','active',1,NULL,NULL,'[]')",
                [exam],
            )
            .await
            .expect("exam");
            conn.execute(
                "INSERT INTO subjects VALUES ('english-language',?1,'English Language',0,0,50,'[]',NULL,NULL)",
                [exam],
            )
            .await
            .expect("subject");
            let slug = format!("{}-comprehension", exam.to_ascii_lowercase());
            conn.execute(
                "INSERT INTO topics VALUES (?1,'english-language',?2,'Comprehension',1,0,'[]','[]','[]')",
                [slug.as_str(), exam],
            )
            .await
            .expect("topic");
        }
        conn.execute(
            "INSERT INTO subtopics VALUES ('comprehension','jamb-comprehension','Comprehension',1,'[]','[]')",
            (),
        )
        .await
        .expect("subtopic");
        conn.execute(
            "UPDATE topics SET lesson_refs=?1 WHERE exam='JAMB'",
            [r#"[{"id":"lesson:a","title":"Earlier A","order":1},{"id":"lesson:b","title":"B","order":2}]"#],
        )
        .await
        .expect("jamb refs");
        conn.execute(
            "UPDATE topics SET lesson_refs=?1 WHERE exam='WAEC'",
            [r#"[{"id":"lesson:a","title":"Earlier A","order":1}]"#],
        )
        .await
        .expect("waec refs");
        conn.execute(
            "UPDATE subtopics SET lesson_refs=?1",
            [r#"[{"id":"lesson:a","title":"Earlier A","order":1}]"#],
        )
        .await
        .expect("subtopic refs");
        for (id, title) in [("lesson:a", "Earlier A"), ("lesson:b", "B")] {
            conn.execute(
                "INSERT INTO lessons (id,status,title,description,subject,level,estimated_minutes,objectives,content,checks,misconceptions,summary,example_question_refs,provenance,content_hash) VALUES (?1,'published',?2,'{}','english-language','secondary',5,'[]','[]','[]','[]','[]','[]','{}','hash')",
                [id, title],
            )
            .await
            .expect("lesson");
        }

        let bundle = LessonBundle {
            lessons: vec![valid_lesson("lesson:a", "english-language", "New A")],
            topic_links: vec![TopicLessonLink {
                exam: "WAEC".to_string(),
                subject: "english-language".to_string(),
                topic_slug: "waec-comprehension".to_string(),
                subtopic_slug: None,
                lesson_id: "lesson:a".to_string(),
                order_index: 1,
            }],
            example_question_links: Vec::new(),
            questions: vec![valid_question(FIXTURE_QUESTION_ID)],
            passages: Vec::new(),
        };
        import_bundle(&s, &bundle).await.expect("partial import");

        let jamb = syllabus_lesson_refs(&s, "JAMB", "english-language")
            .await
            .expect("jamb refs");
        assert_eq!(jamb.topic("jamb-comprehension").len(), 2);
        assert_eq!(jamb.topic("jamb-comprehension")[0].id, "lesson:a");
        assert_eq!(jamb.topic("jamb-comprehension")[0].title, "New A");
        assert_eq!(jamb.topic("jamb-comprehension")[1].id, "lesson:b");
        assert_eq!(
            jamb.subtopic("jamb-comprehension", "comprehension")[0].id,
            "lesson:a"
        );

        let waec = syllabus_lesson_refs(&s, "WAEC", "english-language")
            .await
            .expect("waec refs");
        assert_eq!(waec.topic("waec-comprehension").len(), 1);
        assert_eq!(waec.topic("waec-comprehension")[0].id, "lesson:a");
    }

    #[tokio::test]
    async fn raw_parent_refs_requires_parent_exam_to_own_topic() {
        let s = db_state(replica().await);
        let conn = conn_of(&s).await;
        api_schema(&conn).await;
        bank_schema(
            &conn,
            &["exams", "subjects", "topics", "subtopics", "questions"],
        )
        .await;
        conn.execute(
            "INSERT INTO exams VALUES ('JAMB','JAMB','[\"NG\"]','active',1,NULL,NULL,'[]')",
            (),
        )
        .await
        .expect("exam");
        conn.execute(
            "INSERT INTO subjects VALUES ('english-language','JAMB','English Language',0,0,50,'[]',NULL,NULL)",
            (),
        )
        .await
        .expect("subject");
        conn.execute(
            "INSERT INTO topics VALUES ('comprehension','english-language','JAMB','Comprehension',1,0,'[]','[]','[]')",
            (),
        )
        .await
        .expect("topic");
        let raw_refs = r#"[{"id":"lesson:jamb","title":"Jamb","order":1}]"#;
        conn.execute(
            "INSERT INTO subtopics VALUES ('intro','comprehension','Intro',1,'[]',?1)",
            [raw_refs],
        )
        .await
        .expect("subtopic");

        let owner = LinkParent {
            exam: "JAMB".to_string(),
            subject: "english-language".to_string(),
            topic_slug: "comprehension".to_string(),
            subtopic_slug: "intro".to_string(),
        };
        assert_eq!(
            raw_parent_refs(&s, &owner).await.expect("owner refs"),
            raw_refs
        );

        let other_exam = LinkParent {
            exam: "WAEC".to_string(),
            ..owner.clone()
        };
        assert_eq!(
            raw_parent_refs(&s, &other_exam)
                .await
                .expect("other exam refs"),
            "[]"
        );

        let other_subject = LinkParent {
            subject: "physics".to_string(),
            ..owner
        };
        assert_eq!(
            raw_parent_refs(&s, &other_subject)
                .await
                .expect("other subject refs"),
            "[]"
        );
    }

    #[tokio::test]
    async fn import_bundle_validates_subject_for_existing_lesson() {
        let s = db_state(replica().await);
        let conn = conn_of(&s).await;
        api_schema(&conn).await;
        bank_schema(
            &conn,
            &["exams", "subjects", "topics", "subtopics", "questions"],
        )
        .await;
        conn.execute(
            "INSERT INTO exams VALUES ('JAMB','JAMB','[\"NG\"]','active',1,NULL,NULL,'[]')",
            (),
        )
        .await
        .expect("exam");
        conn.execute(
            "INSERT INTO subjects VALUES ('english-language','JAMB','English Language',0,0,50,'[]',NULL,NULL)",
            (),
        )
        .await
        .expect("subject");
        conn.execute(
            "INSERT INTO topics VALUES ('comprehension','english-language','JAMB','Comprehension',1,0,'[]','[]','[]')",
            (),
        )
        .await
        .expect("topic");
        conn.execute(
            "INSERT INTO lessons (id,status,title,description,subject,level,estimated_minutes,objectives,content,checks,misconceptions,summary,example_question_refs,provenance,content_hash) VALUES ('lesson:physics','published','Physics','{}','physics','secondary',5,'[]','[]','[]','[]','[]','[]','{}','hash')",
            (),
        )
        .await
        .expect("lesson");

        let bundle = LessonBundle {
            lessons: Vec::new(),
            topic_links: vec![TopicLessonLink {
                exam: "JAMB".to_string(),
                subject: "english-language".to_string(),
                topic_slug: "comprehension".to_string(),
                subtopic_slug: None,
                lesson_id: "lesson:physics".to_string(),
                order_index: 1,
            }],
            example_question_links: Vec::new(),
            questions: Vec::new(),
            passages: Vec::new(),
        };
        match import_bundle(&s, &bundle)
            .await
            .expect_err("subject mismatch")
        {
            AppError::BadRequest(message) => {
                assert!(message.contains("subject does not match"), "{message}")
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn import_bundle_inserts_links_at_authored_position_in_existing_refs() {
        let s = db_state(replica().await);
        let conn = conn_of(&s).await;
        api_schema(&conn).await;
        bank_schema(&conn, &["topics", "subtopics"]).await;
        conn.execute(
            "INSERT INTO topics VALUES ('comprehension','english-language','JAMB','Comprehension',1,0,'[]','[]',?1)",
            [r#"[{"id":"lesson:previous","title":"Earlier","order":1},{"id":"lesson:tail","title":"Tail","order":2}]"#],
        )
        .await
        .expect("topic with existing refs");
        conn.execute(
            "INSERT INTO subtopics VALUES ('intro','comprehension','Intro',1,'[]',?1)",
            [r#"[{"id":"lesson:previous","title":"Earlier","order":1},{"id":"lesson:tail","title":"Tail","order":2}]"#],
        )
        .await
        .expect("subtopic with existing refs");
        for (id, title) in [("lesson:previous", "Earlier"), ("lesson:tail", "Tail")] {
            conn.execute(
                "INSERT INTO lessons (id,status,title,description,subject,level,estimated_minutes,objectives,content,checks,misconceptions,summary,example_question_refs,provenance,content_hash) VALUES (?1,'published',?2,'{}','english-language','secondary',5,'[]','[]','[]','[]','[]','[]','{}','hash')",
                [id, title],
            )
            .await
            .expect("existing lesson");
        }

        let bundle = LessonBundle {
            lessons: vec![valid_lesson("lesson:new", "english-language", "New")],
            topic_links: vec![
                TopicLessonLink {
                    exam: "JAMB".to_string(),
                    subject: "english-language".to_string(),
                    topic_slug: "comprehension".to_string(),
                    subtopic_slug: None,
                    lesson_id: "lesson:new".to_string(),
                    order_index: 1,
                },
                TopicLessonLink {
                    exam: "JAMB".to_string(),
                    subject: "english-language".to_string(),
                    topic_slug: "comprehension".to_string(),
                    subtopic_slug: Some("intro".to_string()),
                    lesson_id: "lesson:new".to_string(),
                    order_index: 1,
                },
            ],
            example_question_links: Vec::new(),
            questions: vec![valid_question(FIXTURE_QUESTION_ID)],
            passages: Vec::new(),
        };
        import_bundle(&s, &bundle).await.expect("import");

        let refs = syllabus_lesson_refs(&s, "JAMB", "english-language")
            .await
            .expect("refs");
        let visible = refs.topic("comprehension");
        let ids: Vec<_> = visible.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["lesson:new", "lesson:previous", "lesson:tail"]);
        let orders: Vec<_> = visible.iter().map(|r| r.order).collect();
        assert_eq!(orders, [1, 2, 3]);
        let visible_subtopic = refs.subtopic("comprehension", "intro");
        assert_eq!(
            visible_subtopic
                .iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>(),
            ["lesson:new", "lesson:previous", "lesson:tail"]
        );

        let mut rows = conn
            .query(
                "SELECT lesson_refs FROM topics WHERE exam='JAMB' AND subject='english-language' AND slug='comprehension'",
                (),
            )
            .await
            .expect("stored refs");
        let raw: String = rows
            .next()
            .await
            .expect("row")
            .expect("result")
            .get(0)
            .expect("json");
        let stored: Vec<ContentReference> = serde_json::from_str(&raw).expect("stored json");
        assert_eq!(
            stored.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["lesson:new", "lesson:previous", "lesson:tail"]
        );
        assert_eq!(
            stored.iter().map(|r| r.order).collect::<Vec<_>>(),
            [1, 2, 3]
        );
    }

    #[tokio::test]
    async fn duplicate_topic_slug_fails_closed_for_subtopic_refs() {
        let s = db_state(replica().await);
        let conn = conn_of(&s).await;
        api_schema(&conn).await;
        bank_schema(
            &conn,
            &["exams", "subjects", "topics", "subtopics", "questions"],
        )
        .await;
        for exam in ["JAMB", "WAEC"] {
            conn.execute(
                "INSERT INTO exams VALUES (?1,?1,'[\"NG\"]','active',1,NULL,NULL,'[]')",
                [exam],
            )
            .await
            .expect("exam");
            conn.execute(
                "INSERT INTO subjects VALUES ('english-language',?1,'English Language',0,0,50,'[]',NULL,NULL)",
                [exam],
            )
            .await
            .expect("subject");
            conn.execute(
                "INSERT INTO topics VALUES ('comprehension','english-language',?1,'Comprehension',1,0,'[]','[]','[]')",
                [exam],
            )
            .await
            .expect("topic");
        }
        conn.execute(
            "INSERT INTO exams VALUES ('NECO','NECO','[\"NG\"]','active',1,NULL,NULL,'[]')",
            (),
        )
        .await
        .expect("unrelated exam");
        conn.execute(
            "INSERT INTO subjects VALUES ('physics','NECO','Physics',0,0,50,'[]',NULL,NULL)",
            (),
        )
        .await
        .expect("unrelated subject");
        conn.execute(
            "INSERT INTO topics VALUES ('motion','physics','NECO','Motion',1,0,'[]','[]','[]')",
            (),
        )
        .await
        .expect("unrelated topic");
        conn.execute(
            "INSERT INTO subtopics VALUES ('intro','comprehension','Intro',1,'[]','[]')",
            (),
        )
        .await
        .expect("subtopic");

        let topic_bundle = LessonBundle {
            lessons: vec![valid_lesson(
                "lesson:shared",
                "english-language",
                "Shared lesson",
            )],
            topic_links: vec![TopicLessonLink {
                exam: "JAMB".to_string(),
                subject: "english-language".to_string(),
                topic_slug: "comprehension".to_string(),
                subtopic_slug: None,
                lesson_id: "lesson:shared".to_string(),
                order_index: 1,
            }],
            example_question_links: Vec::new(),
            questions: vec![valid_question(FIXTURE_QUESTION_ID)],
            passages: Vec::new(),
        };
        import_bundle(&s, &topic_bundle).await.expect("topic link");

        let subtopic_bundle = LessonBundle {
            lessons: Vec::new(),
            topic_links: vec![TopicLessonLink {
                exam: "WAEC".to_string(),
                subject: "english-language".to_string(),
                topic_slug: "comprehension".to_string(),
                subtopic_slug: Some("intro".to_string()),
                lesson_id: "lesson:shared".to_string(),
                order_index: 1,
            }],
            example_question_links: Vec::new(),
            questions: Vec::new(),
            passages: Vec::new(),
        };
        match import_bundle(&s, &subtopic_bundle)
            .await
            .expect_err("ambiguous subtopic owner")
        {
            AppError::Internal(message) => {
                assert!(message.contains("multiple syllabus owners"), "{message}")
            }
            other => panic!("expected Internal, got {other:?}"),
        }

        let mut rows = conn
            .query(
                "SELECT COALESCE(lesson_refs,'[]') FROM subtopics WHERE topic='comprehension' AND slug='intro'",
                (),
            )
            .await
            .expect("subtopic refs");
        let raw: String = rows
            .next()
            .await
            .expect("row")
            .expect("result")
            .get(0)
            .expect("json");
        assert_eq!(raw, "[]");

        match syllabus_lesson_refs(&s, "JAMB", "english-language").await {
            Err(AppError::Internal(message)) => {
                assert!(message.contains("multiple syllabus owners"), "{message}")
            }
            other => panic!("expected a fail-closed read, got {other:?}"),
        }
        let unrelated = syllabus_lesson_refs(&s, "NECO", "physics")
            .await
            .expect("unrelated syllabus still reads");
        assert!(unrelated.topic("motion").is_empty());
    }

    #[tokio::test]
    async fn import_bundle_keeps_bundle_lessons_without_a_link_on_that_parent() {
        let s = db_state(replica().await);
        let conn = conn_of(&s).await;
        api_schema(&conn).await;
        bank_schema(&conn, &["topics", "subtopics"]).await;
        conn.execute(
            "INSERT INTO topics VALUES ('comprehension','english-language','JAMB','Comprehension',1,0,'[]','[]',?1)",
            [r#"[{"id":"lesson:a","title":"Earlier A","order":1}]"#],
        )
        .await
        .expect("topic with existing ref");
        conn.execute(
            "INSERT INTO lessons (id,status,title,description,subject,level,estimated_minutes,objectives,content,checks,misconceptions,summary,example_question_refs,provenance,content_hash) VALUES ('lesson:a','published','Earlier A','{}','english-language','secondary',5,'[]','[]','[]','[]','[]','[]','{}','hash')",
            (),
        )
        .await
        .expect("existing lesson");

        let bundle = LessonBundle {
            lessons: vec![
                valid_lesson("lesson:a", "english-language", "New A"),
                valid_lesson("lesson:c", "english-language", "C"),
            ],
            topic_links: vec![TopicLessonLink {
                exam: "JAMB".to_string(),
                subject: "english-language".to_string(),
                topic_slug: "comprehension".to_string(),
                subtopic_slug: None,
                lesson_id: "lesson:c".to_string(),
                order_index: 1,
            }],
            example_question_links: Vec::new(),
            questions: vec![valid_question(FIXTURE_QUESTION_ID)],
            passages: Vec::new(),
        };
        import_bundle(&s, &bundle).await.expect("partial import");

        let refs = syllabus_lesson_refs(&s, "JAMB", "english-language")
            .await
            .expect("refs");
        let visible = refs.topic("comprehension");
        assert_eq!(
            visible.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["lesson:c", "lesson:a"]
        );
        assert_eq!(visible[1].title, "New A");
    }

    #[tokio::test]
    async fn import_bundle_rejects_zero_order_index() {
        let s = db_state(replica().await);
        let bundle = LessonBundle {
            lessons: Vec::new(),
            topic_links: vec![TopicLessonLink {
                exam: "JAMB".to_string(),
                subject: "english-language".to_string(),
                topic_slug: "comprehension".to_string(),
                subtopic_slug: None,
                lesson_id: "lesson:one".to_string(),
                order_index: 0,
            }],
            example_question_links: Vec::new(),
            questions: Vec::new(),
            passages: Vec::new(),
        };
        match import_bundle(&s, &bundle)
            .await
            .expect_err("zero is not a one-based position")
        {
            AppError::BadRequest(message) => {
                assert!(message.contains("order_index below 1"), "{message}")
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    fn text(s: &str) -> RichText {
        RichText {
            text: s.to_string(),
            inline: Vec::new(),
        }
    }

    fn bundle_with_refs() -> LessonBundle {
        let mut lesson = valid_lesson("lesson:refs", "physics", "Refs");
        // Drop the fixture placement; this bundle exercises its own refs.
        lesson
            .content
            .retain(|b| !matches!(b, ContentBlock::QuestionRef { question_id, .. } if question_id == FIXTURE_QUESTION_ID));
        lesson.content.push(ContentBlock::PassageRef {
            id: "b-passage".to_string(),
            passage_id: "lp-1".to_string(),
        });
        lesson.content.push(ContentBlock::QuestionRef {
            id: "b-question".to_string(),
            question_id: "lq-1".to_string(),
            presentation: Some("worked_example".to_string()),
        });
        LessonBundle {
            lessons: vec![lesson],
            topic_links: Vec::new(),
            example_question_links: Vec::new(),
            questions: vec![LessonQuestion {
                id: "lq-1".to_string(),
                kind: LessonQuestionKind::MultipleChoice,
                title: None,
                prompt: text("Pick one"),
                options: vec![crate::core::models::Choice {
                    id: "a".to_string(),
                    text: text("Alpha"),
                }],
                answer: Some(LessonAnswer::Option(StudyCheckAnswer {
                    option_id: "a".to_string(),
                })),
                answer_guidance: None,
                feedback: None,
                hint: None,
                objective_id: None,
                passage_id: Some("lp-1".to_string()),
                worked_solution: Some(crate::core::models::WorkedSolution {
                    steps: Vec::new(),
                    answer: text("Alpha"),
                }),
                provenance: Default::default(),
            }],
            passages: vec![LessonPassage {
                id: "lp-1".to_string(),
                kind: "reading".to_string(),
                title: Some("Stimulus".to_string()),
                author: None,
                text: text("Passage body"),
                provenance: Default::default(),
            }],
        }
    }

    async fn seeded_state() -> DbState {
        let s = db_state(replica().await);
        let conn = conn_of(&s).await;
        api_schema(&conn).await;
        s
    }

    #[tokio::test]
    async fn import_bundle_stores_lesson_questions_and_passages() {
        let s = seeded_state().await;
        import_bundle(&s, &bundle_with_refs())
            .await
            .expect("import");
        import_bundle(&s, &bundle_with_refs())
            .await
            .expect("reimport is idempotent");

        let questions = get_lesson_questions(&s, &["lq-1".to_string()])
            .await
            .expect("questions");
        let question = questions.get("lq-1").expect("question present");
        assert_eq!(question.kind, LessonQuestionKind::MultipleChoice);
        assert_eq!(question.passage_id.as_deref(), Some("lp-1"));
        let passages = get_lesson_passages(&s, &["lp-1".to_string()])
            .await
            .expect("passages");
        assert_eq!(passages["lp-1"].text.text, "Passage body");

        // The stored lesson still deserializes its reference blocks.
        let lesson = get_lesson(&s, "lesson:refs")
            .await
            .expect("lesson read")
            .expect("lesson present");
        assert!(lesson.content.iter().any(
            |b| matches!(b, ContentBlock::QuestionRef { question_id, .. } if question_id == "lq-1")
        ));
    }

    #[tokio::test]
    async fn import_bundle_rejects_unknown_lesson_refs() {
        let s = seeded_state().await;
        let mut bundle = bundle_with_refs();
        bundle.questions.clear();
        bundle.passages.clear();
        for lesson in &mut bundle.lessons {
            lesson
                .content
                .retain(|b| !matches!(b, ContentBlock::PassageRef { .. }));
        }
        match import_bundle(&s, &bundle)
            .await
            .expect_err("refs to absent records must fail")
        {
            AppError::BadRequest(message) => {
                assert!(message.contains("unknown question lq-1"), "{message}")
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn import_bundle_accepts_a_v2_shaped_lesson() {
        let s = seeded_state().await;
        let mut bundle = bundle_with_refs();
        // Strip the lesson to the v2 shape: an opening, teaching prose, and
        // reference placements — no inline example, checks, or summary.
        let lesson = &mut bundle.lessons[0];
        lesson.content = vec![
            ContentBlock::Opening {
                id: "opening".to_string(),
                anchor: OpeningAnchor::Scenario,
                heading: "Start".to_string(),
                text: text("Intro"),
            },
            ContentBlock::Paragraph {
                id: "p1".to_string(),
                text: text("Teaching prose"),
            },
            ContentBlock::PassageRef {
                id: "b-passage".to_string(),
                passage_id: "lp-1".to_string(),
            },
            ContentBlock::QuestionRef {
                id: "b-question".to_string(),
                question_id: "lq-1".to_string(),
                presentation: Some("worked_example".to_string()),
            },
        ];
        lesson.checks.clear();
        lesson.summary.clear();
        import_bundle(&s, &bundle)
            .await
            .expect("v2-shaped lesson imports");
        let stored = get_lesson(&s, "lesson:refs")
            .await
            .expect("lesson read")
            .expect("lesson present");
        assert!(stored.checks.is_empty());
        assert!(stored.summary.is_empty());
    }

    #[tokio::test]
    async fn import_bundle_rejects_unknown_question_ref_presentation() {
        let s = seeded_state().await;
        let mut bundle = bundle_with_refs();
        for lesson in &mut bundle.lessons {
            for block in &mut lesson.content {
                if let ContentBlock::QuestionRef { presentation, .. } = block {
                    *presentation = Some("pop_quiz".to_string());
                }
            }
        }
        match import_bundle(&s, &bundle)
            .await
            .expect_err("unknown presentation must fail at import")
        {
            AppError::BadRequest(message) => {
                assert!(
                    message.contains("unknown presentation pop_quiz"),
                    "{message}"
                )
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn import_bundle_rejects_v1_shaped_lessons() {
        let s = seeded_state().await;

        // Inline example block — the v1 worked-example shape.
        let mut bundle = bundle_with_refs();
        bundle.lessons[0].content.push(ContentBlock::Example {
            id: "ex".to_string(),
            title: None,
            prompt: text("Worked example"),
            steps: Vec::new(),
            answer: None,
        });
        match import_bundle(&s, &bundle)
            .await
            .expect_err("inline example must fail")
        {
            AppError::BadRequest(message) => {
                assert!(message.contains("inline example"), "{message}")
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }

        // Non-empty checks array — the v1 formative-check shape.
        let mut bundle = bundle_with_refs();
        bundle.lessons[0].checks.push(StudyCheck {
            id: "check".to_string(),
            order: 1,
            position_after_block_id: None,
            objective_id: None,
            kind: StudyCheckKind::MultipleChoice,
            prompt: text("Check"),
            options: vec![StudyCheckOption {
                id: "option".to_string(),
                content: text("Option"),
            }],
            answer: StudyCheckAnswer {
                option_id: "option".to_string(),
            },
            feedback: text("Feedback"),
            hint: None,
            provenance: Default::default(),
        });
        match import_bundle(&s, &bundle)
            .await
            .expect_err("checks must fail")
        {
            AppError::BadRequest(message) => {
                assert!(
                    message.contains("checks must be lesson_questions"),
                    "{message}"
                )
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }

        // A lesson with no question_ref placement at all.
        let mut bundle = bundle_with_refs();
        for lesson in &mut bundle.lessons {
            lesson
                .content
                .retain(|b| !matches!(b, ContentBlock::QuestionRef { .. }));
        }
        match import_bundle(&s, &bundle)
            .await
            .expect_err("questionless lesson must fail")
        {
            AppError::BadRequest(message) => {
                assert!(message.contains("question_ref placement"), "{message}")
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn import_bundle_rejects_worked_example_without_solution() {
        let s = seeded_state().await;
        let mut bundle = bundle_with_refs();
        bundle.questions[0].worked_solution = None;
        match import_bundle(&s, &bundle)
            .await
            .expect_err("worked_example needs a worked_solution")
        {
            AppError::BadRequest(message) => {
                assert!(message.contains("no worked_solution"), "{message}")
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn import_bundle_collects_unreferenced_lesson_records() {
        let s = seeded_state().await;
        import_bundle(&s, &bundle_with_refs())
            .await
            .expect("first import");

        // Re-import the same lesson placing a different question. lq-1 and
        // lp-1 become unreferenced and are collected; the fixture question
        // survives because the lesson places it.
        let bundle = LessonBundle {
            lessons: vec![valid_lesson("lesson:refs", "physics", "Refs")],
            topic_links: Vec::new(),
            example_question_links: Vec::new(),
            questions: vec![valid_question(FIXTURE_QUESTION_ID)],
            passages: Vec::new(),
        };
        import_bundle(&s, &bundle).await.expect("reimport");

        assert!(get_lesson_questions(&s, &["lq-1".to_string()])
            .await
            .expect("questions")
            .is_empty());
        assert!(get_lesson_passages(&s, &["lp-1".to_string()])
            .await
            .expect("passages")
            .is_empty());
        assert!(get_lesson_questions(&s, &[FIXTURE_QUESTION_ID.to_string()])
            .await
            .expect("fixture question")
            .contains_key(FIXTURE_QUESTION_ID));
    }

    #[tokio::test]
    async fn reset_lessons_clears_all_lesson_state() {
        let s = db_state(replica().await);
        let conn = conn_of(&s).await;
        api_schema(&conn).await;
        bank_schema(&conn, &["topics", "subtopics"]).await;
        conn.execute(
            "INSERT INTO topics VALUES ('motion','physics','JAMB','Motion',1,0,'[]','[]','[]')",
            (),
        )
        .await
        .expect("topic");
        let mut bundle = bundle_with_refs();
        bundle.topic_links.push(TopicLessonLink {
            exam: "JAMB".to_string(),
            subject: "physics".to_string(),
            topic_slug: "motion".to_string(),
            subtopic_slug: None,
            lesson_id: "lesson:refs".to_string(),
            order_index: 1,
        });
        import_bundle(&s, &bundle).await.expect("import");

        reset_lessons(&s).await.expect("reset");

        assert!(get_lesson(&s, "lesson:refs")
            .await
            .expect("lesson read")
            .is_none());
        assert!(get_lesson_questions(&s, &["lq-1".to_string()])
            .await
            .expect("questions")
            .is_empty());
        assert!(get_lesson_passages(&s, &["lp-1".to_string()])
            .await
            .expect("passages")
            .is_empty());
        let mut rows = conn
            .query("SELECT lesson_refs FROM topics WHERE slug='motion'", ())
            .await
            .expect("topic refs");
        let raw: String = rows
            .next()
            .await
            .expect("row")
            .expect("result")
            .get(0)
            .expect("json");
        assert_eq!(raw, "[]");
    }

    #[tokio::test]
    async fn import_bundle_rejects_question_with_unknown_passage() {
        let s = seeded_state().await;
        let mut bundle = bundle_with_refs();
        bundle.passages.clear();
        // Remove the placed passage_ref so only the question's passage_id
        // is under test.
        for lesson in &mut bundle.lessons {
            lesson
                .content
                .retain(|b| !matches!(b, ContentBlock::PassageRef { .. }));
        }
        match import_bundle(&s, &bundle)
            .await
            .expect_err("question passage_id must resolve")
        {
            AppError::BadRequest(message) => {
                assert!(message.contains("unknown passage lp-1"), "{message}")
            }
            other => panic!("expected BadRequest, got {other:?}"),
        }
    }
}
