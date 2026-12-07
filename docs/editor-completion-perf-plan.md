# Explorer autocomplete: speed and language filtering (plan, target 1.16.1)

> Status: **implemented on `wp/explorer-completion-perf` (1.16.1).**
> Benchmark: `cargo test --release -p bebok-core --lib complete_bench --
> --ignored --nocapture` — first answer 1.47 s → 50 ms, warm p50
> 9–26 ms → 0.3–3.7 ms. Follow-up to the Lapce-style
> completion shipped in 1.16.0 (`docs/editor-completion.md`). User feedback
> on 1.16.0: *works badly and slowly; must start faster; the suggestion base
> must be pre-filtered by programming language.*

## 1. Diagnosis (what is slow / wrong today)

Engine path per keystroke: `POST /fs/complete` →
`routes/fs.rs::fs_complete` → `spawn_blocking` →
`agent/complete.rs::complete` → `agent/symbol_index.rs::SymbolIndex`.

| # | Problem | Where | Effect |
|---|---------|-------|--------|
| P1 | **Cold start in the request path.** The index is built lazily by the first `complete` call: walks up to 20 000 files and tree-sitter-parses all of them synchronously. | `symbol_index.rs::refresh`, called from `complete.rs` | First popup after opening a project takes seconds. |
| P2 | **Periodic walk in the request path.** Every 5 s (`REFRESH_EVERY`) a keystroke request stats the whole tree before answering. | `refresh` | Random 100 ms – 1 s stalls while typing. |
| P3 | **No language filter.** Project symbols of every language (Rust, TS, PHP, Go, Python) are candidates in every file. | `index.fuzzy(&key, ..)` in `complete.rs` | TS symbols in a `.rs` file, noise pushes good hits off the 50-item cap, more work to score. |
| P4 | **Full scan + allocations per keystroke.** `fuzzy()` lowercases every symbol name (`to_lowercase()` → new `String`) and clones every hit; then `complete` runs the O(n·m²) `fuzzy_score` DP over up to `limit * 8` items plus file symbols. | `symbol_index.rs::fuzzy`, `complete.rs::fuzzy_score` | CPU grows with project size; lock held during the scan. |
| P5 | **Buffer parsed twice.** `visible_locals` and `goto_definition::symbols_in_file` each build a tree-sitter parser and parse the whole unsaved buffer. | `complete.rs` | Large files (2–5k lines) cost 2 full parses per keystroke. |
| P6 | **Client never shows answers while you type.** A response is dropped when `area.value !== text`; with continuous typing every response is stale, so the popup appears only after a pause. Requests are not aborted, so they queue in the engine (and serialize on the index mutex). | `explorer.ts::requestCompletion` | Feels "slow" even when the engine is fast. |
| P7 | **Whole buffer sent each request** (JSON, UTF-8 offset recomputed over the full text). | `explorer.ts`, `explorer-complete.ts::utf8Offset` | Small, but measurable on big files. |
| P8 | **Member mode too noisy.** After `.` / `->` every function/field of the whole project (all languages) is offered. | `complete.rs` `member_ok` | Bad suggestions ("works badly"). |

Measure first (step 0) — the table is the hypothesis, the numbers decide the order.

## 2. Plan

### Step 0 — measure (15 min)

- Add `tracing::debug!` timings in `complete()`: refresh, locals, file symbols,
  project query, scoring, total; plus candidate counts. Run on `E:\bebok`
  (Rust + TS, ~large) and a PHP project.
- Test: open a `.rs` file in Explorer, type `fzsc`, `req.`, `gtUsr`; record
  cold (first request) and warm p50/p95. Target: **warm < 15 ms engine time,
  cold first popup < 300 ms** (index may still be filling — see Step 1).

### Step 1 — index off the request path (P1, P2)

- `SymbolIndex::warm(root)` spawned on a background thread when the instance
  is created / Explorer opens a project (hook: `get_or_create_instance` or
  first `GET /fs/tree`; keep it cheap: one `std::thread` per instance, guarded
  by an `AtomicBool building`).
- `complete()` must **never** call the blocking `refresh`; replace with
  `index.refresh_if_due_async(root)` that only *schedules* a background walk
  (same 5 s throttle) and returns immediately. Answer from whatever is indexed;
  while the first build runs, answer with locals + file symbols + keywords only.
- Keep `invalidate(rel)` on save; additionally re-index the single saved file
  synchronously (cheap) instead of forcing a full walk.
- Optional later: `notify` watcher instead of periodic walks (only if Step 0
  shows walks still hurt).

### Step 2 — language-partitioned index (P3, P4, P8)

- Group by language family, reusing `goto_definition::Lang::family_exts()`
  (Rust | TS/TSX/JS/JSX | PHP | Go | Python):
  `State { files: HashMap<String, Entry>, by_lang: HashMap<LangFamily, Vec<NameEntry>> }`.
- `NameEntry { name: Arc<str>, lower: Box<[char]> (or lowercase String), first: char,
  hit: Arc<SymbolHit> }` — lowercase computed **once at index time**, hits shared
  via `Arc` (no clones per keystroke).
- Rebuild `by_lang` only for families whose files changed in a refresh.
- New query `SymbolIndex::complete_candidates(family, query, skip_rel, limit)`:
  1. only the bucket of the current file's family (pre-filter by language);
  2. cheap pre-filter: subsequence check on `lower` (fast char loop), and
     require the first query char to match a word start for queries ≥ 3 chars
     (Lapce-like, cuts most candidates);
  3. score survivors with `fuzzy_score`, keep top-K with a bounded heap
     (`BinaryHeap` of size `limit`) instead of sort-all.
- `fuzzy_score`: swap the O(n·m²) inner `for k in 0..j` for the standard
  O(n·m) DP (track best-so-far `max(prev[k] - gap(k,j))` with the gap capped at
  8 → only look back 9 positions plus a running max beyond). Keep the client
  `fuzzyMatch` weights identical (the client copy stays O(n·m²) — lists are ≤ 50).
- Member mode (`.` / `->` / `::`): same family only; rank same-file members
  first; Rust `.` → functions with `self` receiver + fields; PHP `->` →
  methods/properties, `::` → static/const/class. Use `SymbolHit.kind`/`snippet`
  (e.g. snippet contains `self` / `static`) — still syntactic, no LSP.
- Keywords: already per language — keep.
- `Go to Symbol` (`fuzzy()`) stays all-languages; do not break it
  (`fuzzy_matches_camel_humps_and_ranks_prefix_first` test).

### Step 3 — parse the buffer once (P5)

- In `complete()` parse the buffer once (`tree_sitter::Parser` for `lang`) and
  pass the `Tree` to both locals and file-symbol extraction (add
  `definitions_in_tree(lang, &tree, text)` next to `definitions_matching` in
  `goto_definition.rs`).
- Cache per `(rel, text hash)` the last parse result in `SymbolIndex`
  (one-entry LRU): repeated requests with an unchanged buffer, e.g. after a
  caret move, are free. With `tree.edit` incremental parsing as a later option.

### Step 4 — client responsiveness (P6, P7)

- `explorer.ts::requestCompletion`:
  - abort the in-flight request (`AbortController` → `engine.fsComplete(..., { signal })`;
    check `engine-client.service.ts::fsComplete` signature);
  - accept a stale response if the **word start is the same** and the new
    prefix still extends/shortens it: re-rank the response locally with
    `rankCompletions(res.items, currentPrefix)` instead of dropping it;
  - first keystroke of a word: request immediately (debounce 0), then 80 ms
    debounce for the following ones; member trigger (`.`, `->`, `::`):
    immediate.
- Ask for `limit: 100` so local re-ranking has material while typing.
- P7 only if Step 0 shows it matters: send a window of the buffer
  (e.g. ±2000 lines around the caret) — skip otherwise.

### Step 5 — tests

- Engine (`complete.rs` / `symbol_index.rs` tests):
  - a `.rs` request never returns symbols from a `.ts`/`.php` file of the
    same project (and vice versa);
  - `complete()` on a cold index returns locals/file items without blocking
    (index with a fake slow walk, or assert no walk happened);
  - `fuzzy_score` O(n·m) gives the same results as the old version on a
    table of cases (copy the current tests);
  - member mode: same-file members first.
- Simple bench test (`#[ignore]`) over `E:\bebok` printing warm p50/p95.
- Client spec: stale response with same word start is re-ranked, not dropped;
  AbortController called on a new request.
- Manual: `npm run full-build-dev -- --no-auth --port 8797 --client-port 4317`,
  open Explorer, type in `.rs`, `.ts`, `.php` files; check the popup appears
  while typing, contains only same-language symbols, and the first popup after
  opening a project is quick. (Browser tools were missing last session — if
  still missing, ask the user to check the popup visually.)

## 3. Release as 1.16.1 (patch)

All changes are user-visible corrections → **`fix:` commits only** (no `feat:`,
otherwise the release script suggests 1.17.0).

1. Branch from current `main`:
   `git checkout main && git pull --ff-only && git checkout -b wp/explorer-completion-perf`.
2. Implement Steps 0–5. Before each commit:
   `cd engine && cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test -p bebok-core --lib agent::complete agent::symbol_index`;
   `npm run check:windows` (engine changed);
   `cd client && npm run build` and explorer specs
   (`npx ng test --watch=false --browsers=ChromeHeadless --include='src/views/explorer/**/*.spec.ts'`).
   Keep LF line endings (repo uses `core.autocrlf=input`; Python/sed edits on
   Windows produced CRLF last time — strip `\r` before committing).
3. Commits, e.g.:
   - `fix(explorer): build the completion index in the background`
   - `fix(explorer): limit completion to symbols of the file's language`
   - `fix(explorer): show completion results while typing`
4. `CHANGELOG.md` → `## Unreleased` → `### Fixes`, written for users, e.g.:
   - "Explorer autocomplete opens much faster: the project index is built in
     the background and typing no longer waits for it."
   - "Explorer autocomplete only suggests symbols from the same programming
     language as the open file."
   - "The suggestion list now updates while you type instead of after a pause."
   Update `docs/editor-completion.md` (status + design) and mark this plan done.
5. PR to `main`, wait for CI (`gh pr checks <n> --watch`), merge (user asked
   for the whole flow last time — confirm again in the new session).
6. Wait for CI on `main`, then:
   `npm run release:check` → `npm run release -- 1.16.1 --yes` (non-interactive;
   the script refuses / warns if commits imply a different bump — check its
   suggested version is 1.16.1). It opens PR `release/1.16.1`.
7. Per `AGENTS.md` the agent does **not** merge the release PR unless the user
   explicitly says so in that session ("wypchnij to" was the explicit OK for
   1.16.0). After the merge: watch the `Release` workflow (macOS x64 leg takes
   ~17 min) with `gh run watch <id> --exit-status` in the background, then
   `npm run release:status -- 1.16.1` → Tag exists, Release published,
   `latest.json` → 1.16.1.

## 4. Leftovers to remember

- A dev-server child process (PID 15428) could not be killed last session
  (access denied); check `netstat -ano | findstr "8797 4317"` before starting
  dev servers on those ports.
- `POST /fs/complete?directory=E:\bebok` (backslashes) returned 500
  "os error 123"; forward slashes work. The client sends what it gets from
  the project registry — check whether real users can hit this (separate
  `fix:` if yes).
