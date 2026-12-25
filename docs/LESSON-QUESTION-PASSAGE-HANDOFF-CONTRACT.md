# Handoff contract: lessons, questions, and passages

**Purpose:** Give the API implementation worker a concrete statement of the lesson-content defect and the behavior the fix must provide. This document describes the product/API contract; the worker owns the implementation design.

**Scope:** Lesson content containing authored questions, worked question examples, and passages; their IDs, storage/import, and HTTP presentation. This does not authorize importing new content or publishing a content batch.

## Product model

Lessons are general, reusable teaching notes. They are not owned by JAMB, WAEC, an exam year, or a paper. An exam syllabus topic may point to a lesson, and more than one exam topic may reuse the same lesson.

A passage and a question each have their own identity and content. They are not prose fragments owned by a lesson:

```text
exam syllabus topic ── lesson reference ──> exam-neutral lesson
lesson ordered content ── question reference ──> question record
lesson ordered content ── passage reference ──> passage record
question record ── passage_id ──> passage record
```

A lesson may place a question or passage between teaching blocks. A question may use a passage. One passage may be reused by multiple questions and may also appear as a passage placement in a lesson. The reference does not make the lesson exam-specific.

Questions in lessons must remain usable as questions. This includes a check, an exercise, or a question used in a worked example. The question prompt and response form belong to the question record. If the teaching note provides a worked solution, its steps/answer must remain available in the example presentation and associated with the referenced question; do not flatten the prompt into ordinary lesson prose or lose the worked-example structure.

Lesson-authored questions and passages can be exam-neutral. Do not require a JAMB/WAEC exam, year, paper, or past-paper source merely to make them fit the current exam-question bank. Existing exam-owned questions and passages retain their exam provenance. The API must be able to present both kinds as question or passage content without conflating their ownership.

## Consumer behavior required

A consumer reading a lesson must be able to render its content in authored order and identify the kind of every item. In particular:

- A question placement is represented and served as a question object with a stable question ID and the question's own fields (prompt, response kind, options where applicable, authored answer/feedback or worked solution under the applicable reveal rules). It must not arrive only as a string, an ordinary paragraph, or an unresolved ID.
- A passage placement is represented and served as a passage object with a stable passage ID and its own passage fields and rich text. It must not arrive only as flattened prose or an unresolved ID.
- A question that has `passage_id` still has that relationship. When the passage is expanded for a consumer, it is the same passage object returned by the passage surface, not a copied or rewritten passage body.
- Question and passage placements keep their exact position among lesson teaching blocks. Their order must not be reconstructed from filenames, question IDs, titles, or a separate alphabetic sort.
- Existing question answer/explanation withholding rules remain explicit and consistent. Lesson question presentation must not accidentally expose an answer before its intended reveal, nor omit an authored worked answer from a teaching example.
- Rich text, inline media, diagrams, captions/alt text, and worked steps survive the import and response path.

The wire format may use typed, resolved content blocks or typed placement references plus a companion object map, provided a consumer gets the correct first-class object and can render it at the exact authored position without another guess. The worker should document the chosen response shape and its answer-reveal behavior in the API schema/OpenAPI docs.

## Current implementation and mismatch

The following describes the inspected code at handoff time; it is not a proposed new design:

1. `GET /api/v1/lessons/{id}` reads and returns the stored `Lesson`. It resolves rich text/media in `description` and `content`, but does not resolve question or passage references.
2. `Lesson` has `content`, a separate `checks` array, and a separate `example_question_refs` array. `example_question_refs` are IDs/titles/orders outside the ordered `content` stream; the endpoint returns those references, not question objects.
3. `StudyCheck` is a separate inline DTO (currently multiple choice only). It has prompt/options/answer/feedback but is not the API `Question` record, does not have the general question response shape, and is returned under `checks`, not as a question placed in lesson content.
4. `ContentBlock::Question` is an inline question shape with question text/options/answer. It does not refer to a question ID and is not the independent question record. The `ContentBlock` enum has no typed question-reference or passage-reference variant.
5. Lesson import accepts `example_question_links` and writes them into `lessons.example_question_refs`. It validates the referenced question exists and the subject matches, but it does not insert the reference into `content` or expand it on lesson reads.
6. The exam question response already has `passage_id` and can expand a companion passage via `include_passage=true` (single question: `passage`; list: `passages` map and per-question `passage`). That behavior is a useful relationship/presentation precedent, but it currently serves exam-bank records, not exam-neutral lesson-authored records.
7. Passage records currently require exam/subject/year. The existing exam `Question` shape likewise requires exam/subject/year/source and is assessment-bank oriented. That shape cannot simply be imposed on neutral lesson-authored assets without inventing exam ownership.

Relevant code/doc entry points: `src/core/models/domain.rs` (`Lesson`, `ContentBlock`, `StudyCheck`, `Question`, `Passage`); `src/store/lessons.rs` (`LessonBundle`, import and `example_question_links`); `src/api/v1/lessons.rs`; `src/api/v1/questions.rs`; `src/api/v1/passages.rs`; `src/store/schema.rs`; `docs/CONTENT-API-CONTRACT.md`.

## Required resolution

The worker should implement one coherent contract across authored JSON, validation/import, storage, and served responses:

1. Lesson JSON can place stable references to independent questions and passages in the ordered lesson content stream. Question and passage bodies are authored once in their own collections/records.
2. Import validates every referenced ID and relationship before committing. Missing or wrong-type references must produce a clear import error; the importer must not silently drop a reference or replace it with inline text.
3. Question-to-passage links use `passage_id`, consistent with the existing question relationship. Lesson-to-passage links are separate lesson placements; they do not turn the passage into lesson prose.
4. Lesson response presentation returns first-class typed question and passage content in the authored order. Existing question endpoints, exam provenance, filtering, and answer withholding are preserved unless the worker documents a necessary versioned contract change.
5. General authored questions/passages stay exam-neutral. If the implementation shares storage or wire types with exam-owned questions/passages, optionality or a compatible neutral record type must preserve that distinction rather than fabricate board/year/source metadata.
6. Worked examples preserve both the identity of their referenced question and their instructional solution structure. A learner can distinguish the prompt/question from the explanation/steps/answer.
7. Topic-to-lesson links remain owned by exam-specific syllabus topics. The fix must not make a reusable lesson JAMB- or WAEC-specific or duplicate a lesson for each exam.

## Acceptance criteria for the worker

- A lesson fixture can interleave a teaching paragraph, a referenced question, a passage placement, a worked example tied to a referenced question, and more teaching content; the GET response keeps that exact order and returns distinct typed objects.
- A question can point to the same passage through `passage_id`; the expanded passage is identified by the same stable ID and contains the same authored rich text as the passage endpoint.
- The same exam-neutral lesson, question, or passage can be reused where the product model allows it without creating duplicate content records or fake exam ownership.
- A missing question/passage reference, a passage ID that does not resolve, and an invalid question-to-passage reference are rejected during import with actionable errors.
- Tests cover ordered mixed lesson content; first-class question shape; first-class passage shape; question/passage reuse; answer hiding/reveal; preservation of rich text/media and worked steps; and no silent loss of invalid references.
- OpenAPI/endpoint docs and the main Content API contract describe the implemented wire shape and answer-reveal behavior. Import examples/fixtures use the same shape.
- The pre-existing syllabus topic → lesson behavior remains intact for multiple exam syllabi pointing to the same exam-neutral lesson.

## Non-goals and boundaries

- Do not rewrite lesson teaching content as exam preparation or add JAMB/WAEC identity to lessons.
- Do not change the independent exam syllabus topic → lesson ownership model.
- Do not collapse all questions into paragraphs or replace standalone questions with lesson-local string IDs that clients must interpret themselves.
- Do not duplicate passage text inside every question or lesson placement.
- Do not invent missing question answers, worked steps, passage text, or exam provenance.
- Do not publish/import the staged authoring batch as part of this implementation handoff. Content import and release are a separate, deliberate step.

## Existing documentation conflict to resolve

`docs/CONTENT-API-CONTRACT.md` currently says references are not recursively embedded and that lesson checks are not exam questions; it also documents `lesson → example_question_refs`. Those statements describe the current shape but do not satisfy the product behavior above for question/passage placements inside a lesson. The worker should update that document after choosing the wire format, explicitly distinguishing:

- exam-owned question-bank records from exam-neutral lesson-authored question records;
- inline formative check/question content from lesson placement of a first-class question;
- lesson passage placements from a question's `passage_id` relationship; and
- reference identity/order from the expanded object consumers render.

Do not quietly leave the old and new contracts in conflict. Record compatibility/versioning consequences if a public response shape changes.

## Authoring fixture note

The authoring workspace has a separate source contract at `../../study-sample-lesson/deliverables/lesson-authoring-json-contract.md` and staged JSON under `../../study-sample-lesson/authoring/v2/`. That source contract now treats a worked example with a prompt and answer as a first-class question with a `worked_example` placement and a `worked_solution` payload. The staging workspace currently has 48 question-based worked examples extracted as independent question records, with ordered worked-example placements and solution steps retained. The API still does not resolve this v2 reference shape; the content is not ready for import/publish until the worker implements and validates the serving/import contract.
