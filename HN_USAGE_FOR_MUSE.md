# hn_rs — Usage Guide (for an AI assistant operating the binary)

You have a compiled executable named `hn_rs`. It is a command-line reader
for Hacker News (news.ycombinator.com): it lists stories, reads a story
together with its full comment tree, searches past stories, and exports a
thread as structured JSON. It talks to the official Hacker News APIs
(Firebase API for items/lists, Algolia HN Search for search). Everything
below was verified against the actual binary and the live APIs.

## 1. Runtime requirements

- Linux, x86_64, glibc.
- The binary dynamically links OpenSSL 3 (`libssl.so.3`, `libcrypto.so.3`).
  It will not start on systems without OpenSSL 3, nor on musl-based systems
  (e.g. plain Alpine), macOS, or Windows.
- Internet access to `hacker-news.firebaseio.com` and `hn.algolia.com`.
- If the environment variables `HTTPS_PROXY` / `https_proxy` / `HTTP_PROXY` /
  `http_proxy` are set, the binary uses that proxy (like curl). If a request
  fails through the proxy, it automatically retries with a direct
  connection.
- No configuration files and no account are needed. All commands are
  read-only; the tool never posts, votes, or logs in.

## 2. Golden rules

1. **There is no `--help`.** An unknown command prints
   `{"ok": false, "error": "不明なコマンド: <name>", ...}` to stderr and
   exits 1. Running with no arguments prints a short usage summary to
   stderr and exits 1 (nothing else happens — there is no demo mode).
2. Always check the JSON field `"ok"` first. On success the result JSON is
   printed to **stdout** (pretty-printed) and the exit code is 0. On
   failure, `{"ok": false, "error": "...", "error_type": "other"}` is
   printed to **stderr** and the exit code is 1.
3. All timestamps in output are JST (UTC+9) ISO 8601 in `posted_at` /
   `created_at`, plus the raw UNIX seconds in `time`.
4. Story and comment IDs are the numeric Hacker News item IDs (the `id=`
   in `https://news.ycombinator.com/item?id=<id>`).

## 3. Commands

### 3.1 Story lists

```
hn_rs top  [--limit N]     # front page stories (default limit 30)
hn_rs new  [--limit N]     # newest stories
hn_rs best [--limit N]     # best stories
hn_rs ask  [--limit N]     # Ask HN
hn_rs show [--limit N]     # Show HN
hn_rs job  [--limit N]     # job postings
```

Output:

```json
{"ok": true, "list": "topstories", "results": [
  {"id": 50695539, "type": "story", "title": "...", "url": "https://...",
   "hn_url": "https://news.ycombinator.com/item?id=50695539",
   "by": "author", "score": 159, "comments": 69,
   "time": 1796010588, "posted_at": "2026-11-30T12:49:48+09:00"}
]}
```

`url` is empty for text posts (Ask HN etc.) — use `hn_url` then.
`comments` is the total comment count at fetch time.

### 3.2 read — a story with its comment tree

```
hn_rs read <id> [--max-comments N] [--depth N]
```

- `--max-comments` defaults to 500. `--depth` defaults to unlimited.
- Output:

```json
{"ok": true,
 "story": {"id": ..., "type": "story", "by": "...", "title": "...",
           "text": "...", "url": "...", "hn_url": "...", "score": 159,
           "comments": 69, "kids": [ ... ], "parent": null,
           "time": ..., "posted_at": "..."},
 "comments": [
   {"id": ..., "by": "...", "depth": 0, "parent": <story id>,
    "time": ..., "posted_at": "...", "text": "..."}
 ],
 "comment_count": 69, "truncated": false}
```

- `comments` is a **flat list in display order** (depth-first, matching the
  site). `depth` is the nesting level (0 = top-level reply); indent by
  `depth` to render the tree. `parent` is the item each comment replies to.
- Comment `text` is already converted from HTML to plain text: paragraphs
  become blank lines, links appear as `text (URL)`, entities are decoded.
  Code blocks (`<pre><code>`) are wrapped in ``` fences so they stay
  recognizable as code.
- Deleted/dead comments are omitted, but their children are still included
  (same as the site).
- If the story is a **poll**, `story` also carries `"options"`:
  `[{"id": ..., "text": <choice>, "score": <votes>}, ...]` in the poll's
  declared order (a pollopt's score is its vote count). In `md` they
  render as a `## Options` list between the story text and the comments.
- `truncated: true` means `--max-comments` or `--depth` cut the tree;
  raise the limits and re-run if you need the rest.
- Fetching is parallel, but a large thread (hundreds of comments) still
  takes seconds to tens of seconds depending on the network.

### 3.3 item — one item, on its own

```
hn_rs item <id>
```

Returns `{"ok": true, "item": {...}}` with the same fields as `story`
above (works for comments and jobs too). A nonexistent ID is an error.
For a poll, the item also carries the resolved `"options"` (same shape
as in `read`).

### 3.4 search — search past stories (Algolia)

```
hn_rs search <keyword> [--sort relevance|date] [--limit N]
```

- Searches story titles and text via the Algolia HN Search API
  (`tags=story`). Default `--limit` is 30.
- `--sort relevance` (default): best matches first.
  `--sort date`: newest first.
- Output is the same `results` shape as the list commands (§3.1), plus
  `"backend": "algolia"` and the `sort` used.
- Matching is loose: partial matches rank in, so check titles yourself
  before treating a hit as on-topic. Multi-word keywords are joined with
  spaces and sent as one query.

### 3.5 export — archive format

```
hn_rs export <id> [--max-comments N]
```

Same thread as `read`, reshaped for archiving:

```json
{"ok": true, "source": "https://news.ycombinator.com/item?id=...",
 "thread": {"external_id": ..., "title": "...", "post_count": 6,
            "board_name": "hackernews", "created_at": "..."},
 "posts": [
   {"external_id": ..., "num": 0, "author_name_display": "...",
    "posted_at": "...", "body_raw": "...", "title": "...", "url": "..."},
   {"external_id": ..., "num": 1, "depth": 0, "reply_to": ...,
    "author_name_display": "...", "posted_at": "...", "body_raw": "..."}
 ]}
```

`posts[0]` (num 0) is the story itself; comments follow with `num`
starting at 1, each carrying its `depth` and `reply_to` (parent item ID).

## 4. Output format (`--format`)

All commands accept `--format json|md` (default `json`).

- `json`: the envelope format described in §2–§3.
- `md`: the **same fetched (and, if requested, translated) data** rendered
  as human-readable Markdown instead of JSON. There is no `{"ok": ...}`
  envelope in this mode; errors still go to stderr as JSON with exit 1.
  - Lists/search: a numbered list of linked titles with by/score/comments
    lines. When a title was translated, the translation is the link text
    and the original title is noted under it as `原題: ...`.
  - `read`/`export`: `# <title>`, a metadata block, the story text, then
    `## Comments` as a nested bullet list indented by depth. Translated
    text is preferred over the original when present.
  - `item`: heading + metadata + text.
  - In list links, `\`, `[`, `]` in titles are backslash-escaped and
    spaces/parentheses in link URLs are percent-encoded, so titles like
    `... [video]` and URLs with `(...)` do not break the link syntax.
    Comment bodies are passed through as-is on purpose (quotes and code
    fences keep their meaning).

## 5. Translation (`--translate`)

List, `search`, `read`, `export`, and `item` accept:

```
--translate <lang>    e.g. zh-TW, ja, en
--interval <seconds>  pause between translation requests (default 1.0)
--jobs <n>            items translated concurrently (default 1, max 2)
```

Behavior:

- Translation uses the free Google Translate endpoint
  (`translate.googleapis.com/translate_a/single?client=gtx`), the same
  method as the togetter reader. Source language is auto-detected.
- Requests are **queued and sent in order**, with the
  interval between sends. For `read`/`export` the order is: story title
  first, then the story text, then (for a poll) its options, then
  comments one by one in display order. With `--jobs 2`, two items are
  in flight at once (results still come back in the same order, and
  the interval between send starts is shared, so sends do not bunch
  up); values above 2 are treated as 2.
- Failures are handled by cause. A **rate limit (HTTP 429)** is not
  retried: everything after it would fail anyway, so translation stops
  there — items already translated (and the cache) are kept, the rest
  are left untranslated, and the command still succeeds. Other HTTP
  errors (4xx) and malformed responses fail only that item, with no
  retry. Disconnects and 5xx errors are retried up to **5 times** with
  doubling waits; if an item still fails, its translated field is left
  empty and the rest continues — translation problems never fail the
  whole command.
- Identical texts are translated only once. The cache is also kept on
  disk: `$XDG_CACHE_HOME/hn_rs/translate_<lang>.jsonl` (or
  `~/.cache/hn_rs/...`), one `{"src": ..., "dst": ...}` JSON object per
  line, appended as each translation succeeds and loaded at startup.
  Failed items are never written. `--no-cache` disables reading and
  writing the file. The summary counts file/memory hits as `cache_hits`.
- Long texts are split at paragraph/sentence boundaries so that each
  request's URL-encoded length stays within 3000 characters (counted
  after percent-encoding, so non-English text is split sooner), then
  rejoined.
- Code blocks (``` fences) are never sent for translation; they pass
  through unchanged. In prose, URLs are replaced by sentinel markers
  (private-use-area characters around an index) before sending and
  restored afterwards, so links cannot be mangled. When translating
  into Chinese, the endpoint may return the closing marker character
  changed (U+E001 → U+E000); both forms are accepted when restoring.
  If a marker is lost in a returned chunk, that chunk is kept in the
  original language instead of risking a broken URL.
- Progress is printed to **stderr** (`[翻訳] n/total 件 完了 ...`), so
  stdout stays clean JSON.
- Output gains `title_translated` (lists/search/story), `text_translated`
  (story and each comment in `read`), or `body_translated` (each post in
  `export`), plus a top-level summary:
  `"translation": {"lang": "zh-TW", "translated": 12, "failed": 1, "cache_hits": 3}`.
- Expect it to be slow by design: with the default 1-second interval,
  a 100-comment thread takes at least ~100 seconds of translation time,
  plus retry waits when requests fail transiently. The endpoint is
  rate-sensitive; sustained heavy use from one IP can be refused
  (HTTP 429) for a while — in that case translation stops early, as
  described above, and re-running later resumes from the cache.

## 6. Working patterns

- **Catch up on the front page**: `top --limit 30`, then `read <id>` for
  the stories that matter.
- **Find past discussion of a topic**: `search <keyword> --sort date` for
  recent threads, `--sort relevance` for the most-discussed ones, then
  `read` the hits. Remember search covers titles and story text; a topic
  discussed only inside comments needs a broad search plus reading the
  candidate threads and grepping their `comments[].text`.
- **Verify numbers yourself**: `comments` in a summary is a snapshot from
  list time. If an exact count matters, `read` the thread and count
  `comment_count` (and note `truncated`).
- **Errors are usually network-side**: a failed request is retried once
  automatically (including a direct-connection fallback when a proxy is
  configured). If a command still fails, wait and retry once rather than
  looping.
