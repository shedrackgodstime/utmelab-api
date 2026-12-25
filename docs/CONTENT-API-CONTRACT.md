# Content API contract

**Status: active replacement contract**

This is the contract between the external Content API and its clients. The
Content API owns reusable educational and exam content. It does not own
learners, study sessions, submitted answers, progress, scores, or
recommendations.

The contract is intentionally small:

```text
exam → subject → syllabus topic → lessons
exam question → syllabus topic
exam question ↔ lesson

## Curriculum order

Consumers use the published order fields as the default curriculum sequence:

`subject.order` → `topic.order` → `subtopic.order` → `lesson_ref.order`

The API owns the response ordering as well as exposing the fields. Subject rows
must carry a canonical order within an exam; topics and subtopics use their
existing syllabus order. Importers place lesson references at the authored
`order_index` position in the exam-owned topic or subtopic row. The API numbers
the final JSON array from that position and mirrors it in `lesson_ref.order`.
Consumers must not sort these records alphabetically or invent a second default
sequence. Learner progress belongs to the consumer's study engine and only
decides which ordered item comes next.
question → passage
```

Lessons are exam-neutral. Syllabus topics and questions are exam-specific.

This contract is implemented by the current API. Notes and textbook routes are
removed; lessons are the teaching-content surface.

## 1. Rules

1. Responses are JSON and use `snake_case`.
2. Objects have stable IDs or stable identifying paths.
3. References use IDs or stable slugs; related objects are not recursively
   embedded.
4. Missing content is represented by an empty list or `null`; content is never
   invented.
5. The Content API does not return learner state.
6. A lesson must not contain `exam`, `year`, `paper`, `weight`, or other
   exam-specific fields.
7. A question may contain exam-specific fields.
8. A passage is a reusable stimulus and may be referenced by many questions.
9. Topic-to-lesson and lesson-to-question relationships are many-to-many.
10. A lesson ID is a stable identity and identifies the current published
    payload. `content_hash` changes when the authored payload changes and is
    used for integrity and cache invalidation.
11. Consumers receive only published lessons. Draft and retired lessons are
    authoring states, not normal catalog content.

## 2. Common types

### Rich text

```json
{
  "text": "Newton’s Second Law is written as F = ma.",
  "inline": []
}
```

`inline` contains formatting or media anchors. Offsets are Unicode scalar
offsets, not byte offsets.

### Reference

```json
{
  "id": "lesson:newtons-second-law",
  "title": "Newton’s Second Law",
  "order": 1
}
```

The ID is authoritative. `title` is a display convenience. `order` is the
one-based position in the parent's ordered reference array.

### Provenance

```json
{
  "publisher": "OpenStax",
  "title": "College Physics 2e",
  "url": "https://example.org/source",
  "locator": "Section 4.2",
  "licence": "CC BY 4.0"
}
```

## 3. Exam catalogue

### Exam

```json
{
  "code": "JAMB",
  "name": "Joint Admissions and Matriculation Board",
  "status": "live"
}
```

### Subject

```json
{
  "exam": "JAMB",
  "slug": "physics",
  "name": "Physics",
  "is_compulsory": false
}
```

`syllabus_exam` and `syllabus_subject` appear only as a complete pair naming a
different offering. A subject that uses its own syllabus omits both, including
when the stored row names itself.

`GET /api/v1/subjects/{exam}/{subject}` returns the offering with its topics,
their subtopics, per-node question counts, and a summary in the same answer.
A borrowed syllabus resolves to the owner's tree there. The optional
`country` filter scopes topics and counts together. The subject list at
`GET /api/v1/exams/{exam}/subjects` stays lean and carries no topics.

### Syllabus

```json
{
  "exam": "JAMB",
  "subject": "physics",
  "topics": [
    {
      "slug": "mechanics",
      "name": "Mechanics",
      "order": 1,
      "weight": null,
      "objectives": ["Explain the relationship between force and motion."],
      "subtopics": [],
      "lesson_refs": [
        {"id": "lesson:newtons-second-law", "title": "Newton’s Second Law", "order": 1}
      ]
    }
  ]
}
```

`weight: null` means no verified syllabus weight is available; it does not
mean zero.

There is no syllabus table and no syllabus endpoint. A syllabus is a tree
assembled at read time from the `topics` and `subtopics` rows, with question
counts from the `questions` rows. It rides on the endpoints that name its
owners: subject detail carries the whole tree with counts and summary, and
`GET /api/v1/topics/{exam}/{subject}/{topic_slug}` returns one topic with its
countries, subtopics, per-node counts, and lesson refs. Coverage remains as
the counts-only shortcut for progress bars.

The topic is exam-owned. Its `lesson_refs` connect the syllabus topic to
exam-neutral lessons. One topic may reference many lessons, and one lesson may
be referenced by topics from many exams. The relationship lives on the topic
or subtopic row. Lessons carry no exam identity.

The subject and topic detail responses retain `subtopics` when the source
syllabus has them. They carry only the fields in this contract. Note content
lives in lessons and is reached through `lesson_refs`. Subtopics may also carry
`lesson_refs` when a lesson is placed more precisely than the parent topic.
`question_count` and `summary` counts may remain as catalogue metadata, but
they do not represent learner progress.

### Catalog snapshot

`GET /api/v1/catalog` returns the whole static curriculum in one answer. It is
the union of the exam, subject detail, and topic shapes, nested once:

```text
exam -> subjects -> topics -> subtopics
```

The parent key is the nesting, so a subject does not repeat `exam`, a topic
does not repeat `subject` or `exam`, and a subtopic does not repeat `topic`.
Optional empty arrays and null scalars are omitted. The required top-level
collections (`exams`, and each exam's `subjects`) are always present, even when
empty. `revision` is the replica bank version and changes only when the bank
does.

The snapshot excludes question rows and lesson bodies. Two batch options
extend it, each frozen at snapshot time and cached as its own variant with
its own ETag:

- `?include_lesson_refs=true` adds published lesson placements on the
  topics and subtopics that carry them, titles stamped from the lessons
  table and drafts filtered out.
- `?include_question_counts=true` adds a `question_count` on every topic
  and subtopic and a `summary` on every subject. A borrowed subject's
  summary counts under its syllabus owner, matching subject detail.

Lessons themselves remain separate content with their own lifecycle,
reached through the refs. Without either option, counts and refs stay off
the snapshot, so a question edit alone never changes its bytes.

When a subject borrows another offering's syllabus, its `syllabus_exam` and
`syllabus_subject` fields name the owner and its `topics` is absent. The owner
subject appears in the same snapshot, so the client follows one pointer instead
of receiving a second copy of the tree.

A subject whose stored mapping names itself, or names only half a pair, is
treated as having no mapping. The mapping fields are omitted and its own
syllabus is served. A complete pointer is reported as stored. If its owner is
absent from the snapshot, the subject carries no topics, matching the empty
tree subject detail serves for a missing owner.

The response carries a strong `ETag` over the exact bytes. The route caches the
built snapshot per bank version, so a matching `If-None-Match` returns `304`
without reading the database.

## 4. Lesson

A lesson is the primary teaching unit. It teaches one coherent idea, skill, or
connected group of ideas.

The `id` remains stable for the lesson. When its authored content changes, the
same row is replaced and its `content_hash` changes. This keeps bookmarks and
topic links stable while giving consumers a precise cache/integrity key.

```json
{
  "id": "lesson:newtons-second-law",
  "status": "published",
  "title": "Newton’s Second Law",
  "description": {
    "text": "How net force, mass, and acceleration are related.",
    "inline": []
  },
  "subject": "physics",
  "level": "secondary",
  "estimated_minutes": 25,
  "objectives": [
    {
      "id": "objective:force-mass-acceleration",
      "statement": "Explain the relationship between force, mass, and acceleration.",
      "bloom_level": "understand"
    }
  ],
  "content": [
    {
      "id": "block:introduction",
      "type": "explanation",
      "body": {"text": "Newton’s Second Law describes how force changes motion.", "inline": []}
    },
    {
      "id": "block:formula",
      "type": "formula",
      "expression": "F = ma",
      "caption": {"text": "Force equals mass multiplied by acceleration.", "inline": []}
    },
    {
      "id": "block:worked-example",
      "type": "example",
      "prompt": {"text": "A 2 kg object accelerates at 3 m/s². Find the force.", "inline": []},
      "steps": ["F = ma", "F = 2 × 3", "F = 6 N"],
      "answer": {"text": "6 N", "inline": []}
    }
  ],
  "checks": [
    {
      "id": "check:force-increases-acceleration",
      "after_block_id": "block:formula",
      "objective_id": "objective:force-mass-acceleration",
      "type": "multiple_choice",
      "prompt": {"text": "What happens when net force increases while mass stays constant?", "inline": []},
      "options": [
        {"id": "a", "text": {"text": "Acceleration increases", "inline": []}},
        {"id": "b", "text": {"text": "Mass disappears", "inline": []}}
      ],
      "answer": {"option_id": "a"},
      "feedback": {"text": "For constant mass, increasing net force increases acceleration.", "inline": []},
      "hint": null
    }
  ],
  "misconceptions": [
    {
      "id": "misconception:mass-is-weight",
      "claim": {"text": "Mass and weight are the same thing.", "inline": []},
      "correction": {"text": "Mass measures inertia; weight is a gravitational force.", "inline": []}
    }
  ],
  "summary": [
    {"text": "Net force causes acceleration.", "inline": []},
    {"text": "Acceleration depends on force and mass.", "inline": []}
  ],
  "example_question_refs": [
    {"id": "question:jamb-2024-physics-001", "title": "...", "order": 1}
  ],
  "provenance": {},
  "content_hash": "sha256:..."
}
```

Required lesson fields are `id`, `title`, `subject`, `content`, and
`provenance`. Objectives, misconceptions, and summaries may be empty when
the source does not provide them.

Imports are v2-only. Inline `example` and `question` content blocks and a
non-empty `checks` array are rejected: they carry answers inside the lesson
document, which is exactly what the reference contract removes. Every
question a lesson assesses must be a `lesson_questions` record placed by a
`question_ref` block, and every lesson must place at least one. The `checks`
array and `example`/`question` block types remain on the wire for reading
legacy rows, but no new import can produce them.

`worked_example` placements have one more rule: the target question must
carry a `worked_solution`, because the placement promises teaching the
record has to show. Import rejects a `worked_example` ref to a question
without one.

### Lesson questions and passages

A lesson may place exam-neutral question and passage records inside its
`content` flow. These records are authored for lessons: they carry no exam,
year, or paper identity, and they are distinct from the exam-owned `questions`
and `passages` of section 5 and 6.

Two content block types place them, in authored order:

```json
{"id": "block:stimulus", "type": "passage_ref", "passage_id": "lesson-passage:library"}
{"id": "block:q1", "type": "question_ref", "question_id": "lesson-question:when-open",
 "presentation": "worked_example"}
```

`question_ref.presentation` is optional. `worked_example` is the only defined
value today: it marks the placement as teaching, so the question's
`worked_solution` is part of the lesson. Absent `presentation` marks
practice. Import rejects any other value; the field stays a string on the
wire so a future value keeps serving rather than breaking deserialization.
The block carries only ids and position; the record body never lives inside
`content`.

`GET /api/v1/lessons/{id}` resolves every placed id into two maps on the
lesson response, keyed by record id:

```json
{
  "questions": {
    "lesson-question:when-open": {
      "id": "lesson-question:when-open",
      "kind": "multiple_choice",
      "prompt": {"text": "When was the library first open?", "inline": []},
      "options": [{"id": "a", "text": {"text": "Two until four", "inline": []}}],
      "answer": {"option_id": "a"},
      "passage_id": "lesson-passage:library",
      "worked_solution": {"answer": {"text": "...", "inline": []}}
    }
  },
  "passages": {
    "lesson-passage:library": {
      "id": "lesson-passage:library",
      "kind": "reading",
      "title": "Akinola Community Library",
      "text": {"text": "...", "inline": []}
    }
  }
}
```

A question's own `passage_id` resolves into the same `passages` map, so one
stimulus serves a `passage_ref` placement and every question that uses it.
Both maps are omitted when a lesson places no references. Consumers render
`content` in order and substitute each ref block with the record found under
its id in the matching map.

Lesson question `kind` is `multiple_choice`, `open_response`, or
`short_answer`. `answer` is either `{"option_id": "..."}` for a choice or
free `RichText` for a short answer; open responses carry `answer_guidance`
instead of a key. `worked_solution` holds the teaching walkthrough. Answers
and guidance are served with the record under the same rules as `checks`
today: the API returns the authored payload and consumers decide when to
reveal it.

Import validates every reference: a `question_ref` or `passage_ref` id, and a
question's `passage_id`, must name a record in the same bundle or an
already-stored lesson record. An unresolved id rejects the import; it is
never dropped or inlined.

Record ids are global, not lesson-scoped: any lesson may place any stored
record, and re-importing a record id redefines it for every lesson that
places it. Treat ids as publish-once identifiers — prefix them per authoring
unit — and never reuse an id for different content. Each import collects
records nothing places: a question or passage survives only while a lesson
references it, a question's `passage_id` names it, or the importing bundle
just authored it.

## 5. Questions

A question is exam-owned assessment content. It is tagged to the syllabus
topic it belongs to and may reference the lesson that teaches the tested idea.

```json
{
  "id": "question:jamb-2024-physics-001",
  "exam": "JAMB",
  "subject": "physics",
  "year": 2024,
  "topic_slug": "mechanics",
  "source": "past_paper",
  "text": {"text": "Which expression gives the net force?", "inline": []},
  "options": [
    {"id": "a", "text": {"text": "F = ma", "inline": []}},
    {"id": "b", "text": {"text": "F = m/a", "inline": []}}
  ],
  "answer": "a",
  "lesson_refs": [
    {"id": "lesson:newtons-second-law", "title": "Newton’s Second Law"}
  ],
  "passage_id": null,
  "explanation": null,
  "marks": 1,
  "difficulty": 2
}
```

`answer` is an option ID, never an array index or display label. Questions may
reference more than one lesson when they genuinely assess multiple ideas.

The default question response withholds `answer` and `explanation`. They are
returned only when `include_explanation=true`. `passage` is returned only when
`include_passage=true`; `passage_id` remains available when the question has a
passage.

## 6. Passages

A passage is a reusable stimulus. Questions carry only `passage_id`; clients
resolve the passage separately or through an explicitly expanded response.

```json
{
  "id": "passage:jamb-english-2024-001",
  "exam": "JAMB",
  "subject": "use-of-english",
  "year": 2024,
  "kind": "comprehension",
  "title": null,
  "author": null,
  "text": {"text": "Passage text...", "inline": []}
}
```

## 7. Relationships

```text
syllabus topic → lesson_refs
lesson → example_question_refs
lesson content → question_ref / passage_ref (exam-neutral records)
lesson question → passage_id (exam-neutral passage)
topic → questions
question → passage_id (exam-owned passage)
```

Lessons reference only the questions they intentionally demonstrate. A topic
owns the complete question set; consumers should use topic-based question
filters for independent practice. Lesson-placed questions and passages are
lesson-authored records resolved inside the lesson response; they never join
the exam-owned question or passage tables.

## 8. Endpoints

```text
GET /api/v1/exams
GET /api/v1/exams/{exam}/subjects
GET /api/v1/subjects/{exam}/{subject}
GET /api/v1/topics/{exam}/{subject}/{topic_slug}

GET /api/v1/lessons/{lesson_id}

GET /api/v1/questions
GET /api/v1/questions/{question_id}

GET /api/v1/passages?ids={id1},{id2}
GET /api/v1/passages/{passage_id}
```

Useful question filters are `exam`, `subject`, `topic_slug`, and `year`.
Filtering changes only the result set, not the question shape.

The current API already supports `topic`, `subtopic`, `exam`, `subject`,
`year`, `source`, `verified`, `country`, paging, `include_explanation`, and
`include_passage`. The replacement may rename `topic` to `topic_slug`, but it
must not remove the existing filtering capability without a versioned change.

## 9. Implementation status

The Content API implements this contract:

1. `GET /api/v1/lessons/{lesson_id}` returns the current published lesson.
2. Syllabus topics and subtopics expose `lesson_refs`, while topic detail door topic-level placements.
3. Note fields and note routes are absent from the replacement surface.
4. Question responses retain the existing exam,
   subject, year, source, subtopic, passage, verification, answer-withholding,
   and paging behavior.
5. Lesson-to-example-question and topic-to-lesson relationships are validated ID
   references; do not infer them from titles.
6. `site/openapi.json` is generated from the implemented routes and DTOs.
7. `GET /api/v1/catalog` returns the static curriculum tree with a bank-version
   revision and a strong `ETag`.

## 10. Out of scope

This contract does not include textbooks, chapters, sections, notes, learner
profiles, study plans, study sessions, submitted answers, attempts, scores,
mastery, streaks, recommendations, or client UI state.

The app may create a study session around a lesson, but that state stays in the
app and is never added to the lesson response.
