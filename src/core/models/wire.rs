//! What the API answers with.
//!
//! Every type here is a response, not a stored row. The `Rendered*` types
//! are the served form of a domain type (the answer is withheld unless it
//! was asked for), and the page envelope is shared so a new paged endpoint
//! copies a constructor instead of a formula. `ReportFiled` is the outcome
//! of a write a consumer made.

use std::collections::HashMap;

use super::domain::{
    Choice, ContentReference, DiagramRubric, ExaminerPenalty, Explanation, FormulationClause,
    MarkingMethod, Passage, RichText, Subject, TheoryExaminerReport, TheorySubPart,
};

/// Stable body returned by HTTP error responses.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct ErrorResponse {
    pub error: String,
    pub code: String,
}

/// Errors produced by the keyed API boundary and shared middleware.
#[derive(utoipa::IntoResponses)]
pub enum ApiErrorResponses {
    #[response(status = 401, description = "An API key is missing or invalid.")]
    Unauthorized(ErrorResponse),
    #[response(status = 403, description = "The API key lacks the required scope.")]
    Forbidden(ErrorResponse),
    #[response(
        status = 429,
        description = "The caller has exceeded the applicable rate limit."
    )]
    RateLimited(ErrorResponse),
    #[response(status = 503, description = "The API is temporarily unavailable.")]
    ServiceUnavailable(ErrorResponse),
}

/// Errors produced by the public, keyless API boundary.
#[derive(utoipa::IntoResponses)]
pub enum PublicApiErrorResponses {
    #[response(
        status = 429,
        description = "The caller has exceeded the applicable rate limit."
    )]
    RateLimited(ErrorResponse),
    #[response(status = 503, description = "The API is temporarily unavailable.")]
    ServiceUnavailable(ErrorResponse),
}

/// One page of a collection in the shape every paged endpoint serves.
/// The envelope lives here, once, so a new paged endpoint cannot
/// re-derive the counts: `total_pages` comes from `total_records` and
/// `per_page` through [`Page::new`], never from the call site.
///
/// The collection field is `questions` because both surfaces that page
/// today page questions; a future non-question page renames it there.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct Page<T> {
    pub questions: Vec<T>,
    pub page: u32,
    pub per_page: u32,
    pub total_pages: u32,
    pub total_records: usize,
    pub includes_explanation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passages: Option<HashMap<String, Passage>>,
}

impl<T> Page<T> {
    /// Build the envelope. `per_page` has already passed
    /// [`crate::core::catalog::page_bounds`], so it is never zero.
    pub fn new(
        questions: Vec<T>,
        page: u32,
        per_page: u32,
        total_records: usize,
        includes_explanation: bool,
    ) -> Self {
        Self {
            questions,
            page,
            per_page,
            total_pages: if total_records == 0 {
                0
            } else {
                total_records.div_ceil(per_page as usize) as u32
            },
            total_records,
            includes_explanation,
            passages: None,
        }
    }

    pub fn with_passages(mut self, passages: HashMap<String, Passage>) -> Self {
        if !passages.is_empty() {
            self.passages = Some(passages);
        }
        self
    }
}

/// Page of questions as served. Counts describe the filtered set, not
/// the bank. A consumer pages `total_pages`, never guesses.
pub type QuestionPageResponse = Page<RenderedQuestion>;

/// A bounded page of prescribed texts.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct NovelPage {
    pub novels: Vec<super::domain::Novel>,
    pub page: u32,
    pub per_page: u32,
    pub total_pages: u32,
    pub total_records: usize,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct PassagePage {
    pub passages: Vec<super::domain::Passage>,
    pub page: u32,
    pub per_page: u32,
    pub total_pages: u32,
    pub total_records: usize,
}

impl PassagePage {
    pub fn new(
        passages: Vec<super::domain::Passage>,
        page: u32,
        per_page: u32,
        total_records: usize,
    ) -> Self {
        Self {
            passages,
            page,
            per_page,
            total_pages: if total_records == 0 {
                0
            } else {
                total_records.div_ceil(per_page as usize) as u32
            },
            total_records,
        }
    }
}

impl NovelPage {
    pub fn new(
        novels: Vec<super::domain::Novel>,
        page: u32,
        per_page: u32,
        total_records: usize,
    ) -> Self {
        Self {
            novels,
            page,
            per_page,
            total_pages: if total_records == 0 {
                0
            } else {
                total_records.div_ceil(per_page as usize) as u32
            },
            total_records,
        }
    }
}

/// A sampled set of questions for fast practice or quick quiz flows.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct SampledQuestions {
    pub exam: String,
    pub subject: String,
    pub count: usize,
    pub total_available: usize,
    pub questions: Vec<RenderedQuestion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passages: Option<HashMap<String, Passage>>,
}

/// Outcome of filing a consumer flag. `duplicate` is true when an
/// identical filing already existed; `id` is then the original's.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct ReportFiled {
    pub id: String,
    pub target_type: String,
    pub target_id: String,
    pub reason: String,
    pub duplicate: bool,
}

/// One node of a subject's syllabus as served: what you must be able to do
/// (objectives) beside what you can actually practise (`question_count`).
/// The stored form is `core::papers::SyllabusTopic`; this one adds counts.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct SyllabusTopic {
    pub slug: String,
    pub name: String,
    pub order: u32,
    pub weight: u32,
    pub question_count: usize,
    pub objectives: Vec<String>,
    /// Countries this topic belongs to. Empty means every member country.
    pub countries: Vec<String>,
    pub subtopics: Vec<SyllabusSubtopic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lesson_refs: Vec<ContentReference>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct SyllabusSubtopic {
    pub slug: String,
    pub name: String,
    pub order: u32,
    pub question_count: usize,
    pub objectives: Vec<String>,
    /// Inherited from the parent topic. A subtopic carries no scope of its own.
    pub countries: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lesson_refs: Vec<ContentReference>,
}

/// Counts over a subject's syllabus, for progress bars and checklists.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct SyllabusSummary {
    pub topics: usize,
    pub topics_with_questions: usize,
    pub subtopics: usize,
    pub subtopics_with_questions: usize,
    pub questions: usize,
}

/// One subject's whole topic tree with live counts.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct Syllabus {
    pub exam: String,
    pub subject: Subject,
    pub topics: Vec<SyllabusTopic>,
    pub summary: SyllabusSummary,
}

/// Coverage without the tree: the same counts and nothing else.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct Coverage {
    pub exam: String,
    pub subject: Subject,
    pub summary: SyllabusSummary,
}

/// One subject offering with its whole syllabus tree and live counts. The
/// subject fields ride flat, as the subject endpoint has always served them,
/// and `topics` carries the tree: a caller who asked for this subject gets
/// its topics, subtopics, and question counts in the same answer, with no
/// follow-up request to a separate syllabus surface.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct SubjectDetail {
    #[serde(flatten)]
    pub subject: Subject,
    pub topics: Vec<SubjectTopic>,
    pub summary: SyllabusSummary,
}

/// One topic in a subject detail tree. The parent keys are the wrapping
/// subject, so a topic repeats neither subject nor exam.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct SubjectTopic {
    pub slug: String,
    pub name: String,
    pub order: u32,
    pub weight: u32,
    /// Questions attributed to this topic's subtopics.
    pub question_count: usize,
    pub objectives: Vec<String>,
    /// Countries this topic belongs to. Empty means every member country.
    pub countries: Vec<String>,
    pub subtopics: Vec<SubjectSubtopic>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lesson_refs: Vec<ContentReference>,
}

/// One subtopic in a subject detail tree, with the parent topic's country
/// scope inherited rather than restated from a row of its own.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct SubjectSubtopic {
    pub slug: String,
    pub name: String,
    pub order: u32,
    /// Questions attributed to this subtopic.
    pub question_count: usize,
    pub objectives: Vec<String>,
    /// Inherited from the parent topic.
    pub countries: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lesson_refs: Vec<ContentReference>,
}

/// The whole static curriculum, one call: every exam, its subjects, and each
/// subject's syllabus tree. `revision` is the replica's bank version, so a
/// client can compare rather than diff.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct Catalog {
    pub revision: String,
    pub exams: Vec<CatalogExam>,
}

/// One exam in the catalog. Same identity as `GET /v1/exams`, with its
/// subjects nested under it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct CatalogExam {
    pub code: String,
    pub name: String,
    /// Member countries running this exam. Empty where unstated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub countries: Vec<String>,
    pub status: String,
    /// Whether a full paper can be assembled at all. Null where unstated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_full_paper: Option<bool>,
    /// Subjects in a full paper (JAMB: 4). Null where unstated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subjects_required: Option<u32>,
    /// Minutes for a full sitting, verified only. Null where unverified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_minutes: Option<u32>,
    /// Board-stated rules a consumer must know. Empty where unstated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<String>,
    pub subjects: Vec<CatalogSubject>,
}

/// One subject offering in the catalog. The parent exam is the nesting, so it
/// is not repeated. `topics` is absent when the subject borrows another
/// offering's syllabus; follow `syllabus_exam` and `syllabus_subject`.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct CatalogSubject {
    pub slug: String,
    pub name: String,
    /// Canonical subject position within the exam.
    pub order: u32,
    pub is_compulsory: bool,
    /// MCQs the objective paper holds. Null where unverified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub objective_paper_questions: Option<u32>,
    /// Countries this exam offers the subject in. Empty means every country
    /// the exam runs in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub countries: Vec<String>,
    /// Set only when this subject uses another offering's syllabus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syllabus_exam: Option<String>,
    /// Set only when this subject uses another offering's syllabus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syllabus_subject: Option<String>,
    /// The syllabus tree. Absent when it is borrowed or empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub topics: Vec<CatalogTopic>,
    /// Count totals over this subject's tree, borrowed trees included.
    /// Present only in the question-counts variant of the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<SyllabusSummary>,
}

/// One topic in a subject's syllabus. The parent keys are the nesting, and a
/// subtopic inherits the topic's country scope.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct CatalogTopic {
    pub slug: String,
    pub name: String,
    /// Canonical position within the subject.
    pub order: u32,
    /// Marks the board gives this topic. Zero means "not published".
    pub weight: u32,
    /// Questions attributed to this topic's subtopics, frozen at snapshot
    /// time. Present only in the question-counts variant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_count: Option<usize>,
    /// Examinable statements attached at topic level. Empty where the board
    /// states none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objectives: Vec<String>,
    /// Countries this topic belongs to. Empty means every member country.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub countries: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtopics: Vec<CatalogSubtopic>,
    /// Published lesson placements. Present only in the lesson-refs
    /// variant of the catalog, and only where the topic carries any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lesson_refs: Vec<ContentReference>,
}

/// One leaf under a topic. It carries no country scope: that is the topic's.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct CatalogSubtopic {
    pub slug: String,
    pub name: String,
    /// Canonical position within the topic.
    pub order: u32,
    /// Questions attributed to this subtopic, frozen at snapshot time.
    /// Present only in the question-counts variant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_count: Option<usize>,
    /// Leaf-level objectives where the bank states them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objectives: Vec<String>,
    /// Published lesson placements. Present only in the lesson-refs
    /// variant of the catalog, and only where the subtopic carries any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lesson_refs: Vec<ContentReference>,
}

/// One novel quiz row as served. `novel_id` is stamped by the caller.
/// The stored row does not carry it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct RenderedNovelQuestion {
    pub id: String,
    pub novel_id: String,
    pub chapter_number: Option<u8>,
    pub text: RichText,
    pub options: Vec<Choice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explanation: Option<Explanation>,
    pub verified: bool,
}

/// One page of novel quiz rows. Counts describe the chapter-filtered
/// set, same envelope rule as questions.
pub type NovelQuestionPage = Page<RenderedNovelQuestion>;

/// One question as served. Identical to storage except the answer and
/// working, which are present only when explicitly requested. An answer
/// in a default payload gets rendered by somebody, eventually, by
/// accident. `verified` comes from the verification log, never a stored flag.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct RenderedQuestion {
    pub id: String,
    pub exam: String,
    pub subject: String,
    pub year: u16,
    pub source: String,
    /// The syllabus topic tag for this question when the catalogue provides one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub topic_slug: Option<String>,
    pub text: RichText,
    pub options: Vec<Choice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtopic_id: Option<String>,
    pub section: Option<String>,
    /// A stimulus this row belongs to. Fetch it, never ignore it: the
    /// stem may be unanswerable without it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passage_id: Option<String>,
    /// The attached stimulus if requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passage: Option<Passage>,
    pub marks: f32,
    pub difficulty: u8,
    pub verified: bool,
    /// Lessons that teach the idea assessed by this question.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lesson_refs: Vec<ContentReference>,
    /// Present only when explanations were requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explanation: Option<Explanation>,
}

/// Totals for the discovery surface, served without a key.
///
/// `held` is every row on file; `verified` is the subset whose latest human
/// verification passed under the rule every keyed read applies (see
/// `store::catalog`). Both are here because both are real reads on the keyed
/// surface: a default page returns `held` rows, and `?verified=true` returns
/// `verified`, so a published figure can always be reconciled with a call.
/// It is the same pair `SubjectStat` already serves.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct PublicSummary {
    pub exams: u32,
    pub subjects: u32,
    pub held: u32,
    pub verified: u32,
}

/// One exam as the discovery surface serves it: identity, size, and its
/// subjects. No board rules, no paper shape, nothing a key is for.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct PublicExam {
    pub code: String,
    pub name: String,
    /// Member countries running this exam. Empty where unstated.
    pub countries: Vec<String>,
    pub status: String,
    /// Minutes for a full sitting. Null where the board's shape is unstated.
    pub duration_minutes: Option<u32>,
    /// Rows held, summed over `subjects`.
    pub held: u32,
    /// Human-verified rows, summed over `subjects`.
    pub verified: u32,
    pub subjects: Vec<PublicSubject>,
}

/// One subject on the discovery surface: the name, whether the board makes
/// it compulsory, and how many rows sit behind it.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct PublicSubject {
    pub slug: String,
    pub name: String,
    pub is_compulsory: bool,
    /// MCQs the objective paper holds. Null where unverified, never zero
    /// standing in for a fact nobody stated.
    pub objective_paper_questions: Option<u32>,
    pub held: u32,
    pub verified: u32,
}

/// Short summary of a Paper 2 theory question for paged discovery.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct TheoryQuestionSummary {
    pub id: String,
    pub exam: String,
    pub subject: String,
    pub year: u32,
    pub paper: u8,
    pub section: String,
    pub question_number: String,
    pub topic_slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtopic_slug: Option<String>,
    pub total_marks: u32,
    pub preview: String,
    pub has_diagram: bool,
    pub sub_parts_count: u8,
}

/// Served representation of a theory question.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct RenderedTheoryQuestion {
    pub id: String,
    pub exam: String,
    pub subject: String,
    pub year: u32,
    pub paper: u8,
    pub section: String,
    pub question_number: String,
    pub topic_slug: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtopic_slug: Option<String>,
    pub total_marks: u32,
    pub stem: RichText,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagram_url: Option<String>,
    pub sub_parts: Vec<TheorySubPart>,
    pub formulation_bridge: Vec<FormulationClause>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marking_methods: Option<Vec<MarkingMethod>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagram_rubric: Option<DiagramRubric>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub penalties: Option<Vec<ExaminerPenalty>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub examiner_report: Option<TheoryExaminerReport>,
    pub includes_rubric: bool,
}

/// Payload sent by a candidate or app to evaluate an attempted solution.
#[derive(Clone, Debug, PartialEq, serde::Deserialize, utoipa::ToSchema)]
pub struct TheoryEvaluationRequest {
    pub selected_method_id: String,
    pub achieved_step_ids: Vec<String>,
    pub unit_included: bool,
    pub intermediate_rounding_avoided: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub incurred_penalty_types: Option<Vec<String>>,
}

/// Evaluation outcome applying official WAEC/NECO marking criteria.
#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct TheoryEvaluationResponse {
    pub question_id: String,
    pub selected_method_id: String,
    pub total_marks_possible: u32,
    pub awarded_marks: u32,
    pub percentage: f64,
    pub method_marks_awarded: u32,
    pub method_marks_possible: u32,
    pub accuracy_marks_awarded: u32,
    pub accuracy_marks_possible: u32,
    pub independent_marks_awarded: u32,
    pub independent_marks_possible: u32,
    pub penalties_applied: Vec<AppliedPenalty>,
    pub diagnostic_feedback: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, utoipa::ToSchema)]
pub struct AppliedPenalty {
    pub penalty_type: String,
    pub deduction: u32,
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_envelope_counts_whole_and_partial_pages() {
        let empty: Page<u8> = Page::new(vec![], 1, 50, 0, false);
        assert_eq!(empty.total_pages, 0, "an empty set has no pages");
        assert_eq!(empty.total_records, 0);

        let exact: Page<u8> = Page::new(vec![1], 1, 50, 100, false);
        assert_eq!(exact.total_pages, 2, "100 over 50 is exactly two pages");

        let partial: Page<u8> = Page::new(vec![1], 3, 50, 101, true);
        assert_eq!(partial.total_pages, 3, "101 over 50 rounds up to three");
        assert_eq!(partial.page, 3);
        assert!(partial.includes_explanation);
    }
}
