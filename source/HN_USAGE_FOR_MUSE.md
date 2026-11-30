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
- Deleted/dead comments are omitted, but their children are still included
  (same as the site).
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

## 4. Working patterns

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
