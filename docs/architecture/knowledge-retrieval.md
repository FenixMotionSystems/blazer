# Knowledge retrieval (RAG)

`knowledge_search` does not answer questions: it **returns leads**. The model uses
them to decide what to open next with `knowledge_read`. Everything below is built
around that: if the result is a batch meant to point at readings, what matters is
that the right chunk **is in the batch**, not that it ranks first. It is recall, not
precision.

The store is Blazer's own (`crates/blazer-rag`). LanceDB was removed on 2026-09-27:
Blazer's store matched it query for query on the quality bench (MRR 0.769) at
~25 ms per search instead of ~430, without the 257 crates it pulled in.

## One store, vectors only

There is **no lexical half**. LanceDB's BM25 was fused with the vectors through
reciprocal rank fusion, and the bench of 2026-09-19 measured that fusion *lowering*
MRR from 0.769 to 0.608 on a real corpus. It went with LanceDB, and
`VectorStore::query` still takes the query text: `query_text` is accepted and
ignored until a measurement says a lexical half earns its place. Do not read the
older design as current — there is no hybrid search to tune.

What a vector store does well, and where it fails:

| | gets it right | fails at |
|---|---|---|
| **Vectorial** | different vocabulary — "physical devices" finds a document that says "surfaces" | **rare tokens**: an identifier, a product name, a format; an embedding compresses it into everything else |

That is the honest trade. An identifier you already know is found faster with
`grep`; this tool is for when you do not know what the project calls the thing.

## On disk: segments and a manifest

One directory per index (`<root>/segstore/<table>/`):

```text
manifest.json     ← which segments exist and which sources are dead. Writing it IS the commit
seg-000001.bin    ← written once, never touched again
seg-000002.bin
```

- A write **adds a segment**, then commits a new manifest (temp file + rename,
  atomic on POSIX: a power cut leaves the old manifest, never half of one).
- Replacing or deleting a source writes a **tombstone** in the manifest: that
  source's chunks in every earlier segment are dead. Segments are never rewritten,
  so a re-ingest costs an append, not a rewrite.
- The vector dimension is fixed by the first write and checked on every write and
  query after it, so changing the embedding model fails loudly instead of silently
  comparing incompatible vectors.

Search is two-stage: a sweep over the **1-bit signs of the leading 256 dimensions**
(XOR + popcount, all in RAM) keeps 1,000 candidates, and exact distances rank those.
An index of 1,000 chunks or fewer skips the sweep and is scanned exactly.

## Isolation: `IndexKey(project, scope)`

One index per key, and the name carries a **stable FNV-1a hash of the exact
inputs**.

The raw slug is not an identity: `slugify` folds `"Fenix Mixer"`, `"Fénix-Mixer"`
and `"fenix.mixer"` onto the same `fenix-mixer`, and a host that is not the server
(a local one, keying by directory name) has no uniqueness guarantee at all. Two
projects sharing an index is the worst failure available: nothing raises, search
keeps working, and it answers with the other repository's documents.

FNV and not `DefaultHasher`, **on purpose**: the value ends up as a directory name
on disk, and `DefaultHasher`'s output is not stable across Rust versions — a
toolchain upgrade would orphan every index. A test pins the digit, so changing the
algorithm has to be deliberate.

**Scopes:** `knowledge` (the project's documentation) and `memory` (the agent's own
notes and decisions). They are separate because they answer different questions and
a loose note must never answer a question about the code. `knowledge_search` queries
**both in one call** — making the model guess which one to look at would cost it a
turn — but returns them in labelled sections, because what the model needs is
**provenance**. Memory gets a quarter of the batch (capped at 5): it should inform
the answer, not bury it.

`knowledge_search` returns 12 chunks unless the caller asks for another count
(at most 50). Deliberately generous: narrow questions are answered within the first
5 hits, but broad ones ("what kinds of X are planned") put the answering chunk at
rank 7-11, because overview tables and intros are abstract and lose to concrete
passages.

## Chunking

Cutting by byte budget splits words: `"hola"` arrives as `"ho"`. The cut walks down
a ladder of boundaries — **paragraph → line → sentence → clause → word** — and only
then cuts hard (base64, a minified line, a URL).

Each level has its own minimum fill, because a short chunk only pays if the boundary
buys something: a paragraph break is a real semantic unit and is worth taking at 25%
of the budget; a word boundary adds nothing and has to fall near the end.

Details that matter:

- **A sentence end needs a space after it**, or `v1.2` and `main.rs` read as the end
  of a sentence and the cut lands inside a version number.
- **Every window repeats its heading**, unless the heading would eat the budget it
  is meant to label. Otherwise a chunk recovered from the middle of a section
  arrives without saying where it came from.
- **A heading with no body merges into the section after it**, as a breadcrumb. On
  its own it became a chunk that scored high on any query about the topic (it is
  *all* title) and answered nothing: one retrieval slot wasted.

`truncate_on_boundary` applies the same ladder to any text trimmed before it reaches
the model. There the rule inverts: truncation happens **once and does not resume**,
so a short clean cut always beats a long broken one, and when the ladder runs out it
falls back to the last whole word.

## The embedder's ceiling

**What limits chunk size is the physical batch, not the context.** llama.cpp clamps
`n_ubatch` to `n_batch`, and `-b` defaults to **2048**:

```
input (7503 tokens) is too large to process.
increase the physical batch size (current batch size: 2048)
```

Measured against granite-embed: 2003 tokens pass, 2600 fail. Hence
`DEFAULT_MAX_CHUNK_TOKENS = 1024` — half the batch of an untouched server. Raise it
with `BLAZER_RAG_MAX_CHUNK_TOKENS` once the server runs with a matching `-b`/`-ub`,
but **carefully**: a bidirectional embedding model reserves a quadratic attention
buffer at `-ub`.

**A dense chunk no longer drops its whole document.** `CHARS_PER_TOKEN` is an
estimate and estimates fail at the tail — a table of numbers can be twice as dense as
prose. That error used to propagate and the document disappeared from the index
**silently**, because it stayed listed by name. Now the rejection is narrowed: chunks
are retried one at a time to find the offender, and only that one is trimmed. If the
embedder rejects even a small chunk, it still fails loudly — that is no longer a size
problem.

## Ingest cost

**It is linear in the number of documents, and it was not.** Every upsert deletes the
replaced source's rows, and a deletion scanned the whole table: with N documents, each
one paid for all the ones before it.

The manifest carries which sources each segment holds — seeded from the segment
itself the first time it is touched, so a freshly started process is never wrong — and
the delete is skipped when the source is not there. A scalar index over `source` was
tried first and did not help: rows added after the index exists do not enter it until
an `optimize`.

The store assumes **one writer per store**, which is what Blazer does. If that ever
stops being true, the price is duplicate rows of one source, which the next re-ingest
of that source clears.

## Tests

- `crates/blazer-rag/tests/retrieval_baseline.rs` — quality and cost of whatever
  store sits behind `VectorStore`, written to a report so two stores can be compared
  line by line.
- `crates/blazer-rag/tests/real_embedder.rs` — end-to-end against a real embedding
  server and a real corpus: the queries that are hard for embeddings (a rare tool
  name, a product name the corpus mentions once, a budget table).
  Both skip unless `BLAZER_RAG_E2E_URL` and `BLAZER_RAG_E2E_DOCS` are set.

## Where it lives

- `crates/blazer-rag/src/chunk.rs` — the cut ladder and truncation
- `crates/blazer-rag/src/segment_store.rs` — segments, manifest, tombstones, search
- `crates/blazer-rag/src/store.rs` — `IndexKey` and the FNV hash
- `crates/blazer-rag/src/vector_store.rs` — the `VectorStore` trait every store speaks
- `crates/blazer-rag/src/engine.rs` — chunk budget, ingest, tolerant re-ingest
- `crates/blazer-rag/src/embed.rs` — the HTTP embedder
- `crates/blazer-server/src/knowledge_search_impl.rs` — the labelled sections
- `crates/blazer-server/src/agentes.rs` — knowledge and memory backfills
