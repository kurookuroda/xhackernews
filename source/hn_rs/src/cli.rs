//! コマンドラインの解釈と各コマンドの実行。
//! 出力の流儀は x5ch のブラウザと揃える: 成功は stdout に {"ok": true, ...}、
//! 失敗は stderr に {"ok": false, "error": ...} を出して終了コード 1。

use crate::api;
use crate::models::{iso_jst, Item};
use crate::text::html_to_text;
use serde_json::{json, Value};

fn print_ok(v: Value) {
    println!("{}", serde_json::to_string_pretty(&v).unwrap());
}

pub fn fail(msg: &str) -> ! {
    eprintln!(
        "{}",
        json!({"ok": false, "error": msg, "error_type": "other"})
    );
    std::process::exit(1);
}

fn usage_fail(cmd: &str, usage: &str) -> ! {
    fail(&format!("使い方: hn_rs {} {}", cmd, usage))
}

/// --limit N / --max-comments N のような数値オプションを拾う。
fn opt_usize(args: &[String], name: &str, default: usize) -> usize {
    for i in 0..args.len() {
        if args[i] == name {
            if let Some(v) = args.get(i + 1) {
                if let Ok(n) = v.parse::<usize>() {
                    return n;
                }
            }
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{}=", name)) {
            if let Ok(n) = rest.parse::<usize>() {
                return n;
            }
        }
    }
    default
}

fn opt_str<'a>(args: &'a [String], name: &str, default: &'a str) -> &'a str {
    for i in 0..args.len() {
        if args[i] == name {
            if let Some(v) = args.get(i + 1) {
                return v;
            }
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{}=", name)) {
            return rest;
        }
    }
    default
}

fn positional<'a>(args: &'a [String], skip_flags: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if skip_flags.contains(&a.as_str()) {
            i += 2;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        out.push(a.as_str());
        i += 1;
    }
    out
}

/// top / new / best / ask / show / job 共通の一覧コマンド。
pub fn cmd_list(kind: &str, args: &[String]) {
    let limit = opt_usize(args, "--limit", 30);
    let ids = match api::list_ids(kind) {
        Ok(v) => v,
        Err(e) => fail(&e),
    };
    let picked: Vec<u64> = ids.into_iter().take(limit).collect();
    let items = api::items_parallel(&picked);
    let results: Vec<Value> = items
        .iter()
        .flatten()
        .filter(|it| !it.deleted && !it.dead)
        .map(|it| it.to_summary())
        .collect();
    print_ok(json!({"ok": true, "list": kind, "results": results}));
}

/// アイテムを1件、そのままに近い形で出す。
pub fn cmd_item(args: &[String]) {
    let pos = positional(args, &[]);
    let id: u64 = match pos.first().and_then(|s| s.parse().ok()) {
        Some(n) => n,
        None => usage_fail("item", "<id>"),
    };
    match api::item(id) {
        Ok(Some(it)) => print_ok(json!({"ok": true, "item": item_full(&it)})),
        Ok(None) => fail(&format!("アイテム {} は存在しません", id)),
        Err(e) => fail(&e),
    }
}

fn item_full(it: &Item) -> Value {
    json!({
        "id": it.id,
        "type": it.kind,
        "by": it.by.clone().unwrap_or_default(),
        "title": it.title.clone().unwrap_or_default(),
        "text": it.text.as_deref().map(html_to_text).unwrap_or_default(),
        "url": it.url.clone().unwrap_or_default(),
        "hn_url": it.hn_url(),
        "score": it.score.unwrap_or(0),
        "comments": it.descendants.unwrap_or(0),
        "kids": it.kids,
        "parent": it.parent,
        "time": it.time.unwrap_or(0),
        "posted_at": it.time.map(iso_jst).unwrap_or_default(),
    })
}

/// スレッド (story + コメント木) を読む。
/// コメントは深さつきの平らな列で返し、表示は受け取り側で組み立てる。
pub fn cmd_read(args: &[String]) {
    let pos = positional(args, &["--max-comments", "--depth"]);
    let id: u64 = match pos.first().and_then(|s| s.parse().ok()) {
        Some(n) => n,
        None => usage_fail("read", "<id> [--max-comments N] [--depth N]"),
    };
    let max_comments = opt_usize(args, "--max-comments", 500);
    let max_depth = opt_usize(args, "--depth", 999);

    let root = match api::item(id) {
        Ok(Some(it)) => it,
        Ok(None) => fail(&format!("アイテム {} は存在しません", id)),
        Err(e) => fail(&e),
    };

    // 木全体を並行に取ってから、手元で深さ優先に平らにする。
    // 削除済みコメントも子をたどるために表には入れる。
    let (tree, fetch_cut) = api::fetch_tree(&root.kids, max_comments * 2 + 64);
    let mut comments: Vec<Value> = Vec::new();
    let mut truncated = fetch_cut;
    // (id, depth) のスタック。kids の順序を保つため逆順に入れる。
    let mut stack: Vec<(u64, usize)> = root
        .kids
        .iter()
        .rev()
        .map(|&k| (k, 0usize))
        .collect();
    while let Some((cid, depth)) = stack.pop() {
        let it = match tree.get(&cid) {
            Some(it) => it,
            None => continue,
        };
        if depth > max_depth {
            truncated = true;
            continue;
        }
        if !it.deleted && !it.dead {
            if comments.len() >= max_comments {
                truncated = true;
                continue;
            }
            comments.push(json!({
                "id": it.id,
                "by": it.by.clone().unwrap_or_default(),
                "depth": depth,
                "parent": it.parent.unwrap_or(0),
                "time": it.time.unwrap_or(0),
                "posted_at": it.time.map(iso_jst).unwrap_or_default(),
                "text": it.text.as_deref().map(html_to_text).unwrap_or_default(),
            }));
        }
        for &k in it.kids.iter().rev() {
            stack.push((k, depth + 1));
        }
    }

    print_ok(json!({
        "ok": true,
        "story": item_full(&root),
        "comments": comments,
        "comment_count": comments_len(&comments),
        "truncated": truncated,
    }));
}

fn comments_len(v: &[Value]) -> usize {
    v.len()
}

/// 検索 (Algolia)。--sort relevance (既定) | date。
pub fn cmd_search(args: &[String]) {
    let pos = positional(args, &["--limit", "--sort"]);
    if pos.is_empty() {
        usage_fail("search", "<keyword> [--sort relevance|date] [--limit N]");
    }
    let keyword = pos.join(" ");
    let sort = opt_str(args, "--sort", "relevance");
    if sort != "relevance" && sort != "date" {
        fail("--sort は relevance か date を指定してください");
    }
    let limit = opt_usize(args, "--limit", 30);
    let ids = match api::search_ids(&keyword, sort, limit) {
        Ok(v) => v,
        Err(e) => fail(&e),
    };
    let items = api::items_parallel(&ids);
    let results: Vec<Value> = items
        .iter()
        .flatten()
        .filter(|it| !it.deleted && !it.dead)
        .map(|it| it.to_summary())
        .collect();
    print_ok(json!({"ok": true, "backend": "algolia", "sort": sort, "results": results}));
}

/// export: read と同じ内容をアーカイブ向けの形で出す (フィールド名を汎用化)。
pub fn cmd_export(args: &[String]) {
    let pos = positional(args, &["--max-comments"]);
    let id: u64 = match pos.first().and_then(|s| s.parse().ok()) {
        Some(n) => n,
        None => usage_fail("export", "<id> [--max-comments N]"),
    };
    // read の結果を作って名前だけ付け替える代わりに、同じ手順で組み立てる
    let max_comments = opt_usize(args, "--max-comments", 500);
    let root = match api::item(id) {
        Ok(Some(it)) => it,
        Ok(None) => fail(&format!("アイテム {} は存在しません", id)),
        Err(e) => fail(&e),
    };
    let mut posts: Vec<Value> = Vec::new();
    posts.push(json!({
        "external_id": root.id,
        "num": 0,
        "author_name_display": root.by.clone().unwrap_or_default(),
        "posted_at": root.time.map(iso_jst).unwrap_or_default(),
        "body_raw": root.text.as_deref().map(html_to_text).unwrap_or_default(),
        "title": root.title.clone().unwrap_or_default(),
        "url": root.url.clone().unwrap_or_default(),
    }));
    let (tree, _) = api::fetch_tree(&root.kids, max_comments * 2 + 64);
    let mut stack: Vec<(u64, usize)> = root
        .kids
        .iter()
        .rev()
        .map(|&k| (k, 0usize))
        .collect();
    let mut num = 0usize;
    while let Some((cid, depth)) = stack.pop() {
        if num >= max_comments {
            break;
        }
        let it = match tree.get(&cid) {
            Some(it) => it,
            None => continue,
        };
        for &k in it.kids.iter().rev() {
            stack.push((k, depth + 1));
        }
        if it.deleted || it.dead {
            continue;
        }
        num += 1;
        posts.push(json!({
            "external_id": it.id,
            "num": num,
            "depth": depth,
            "reply_to": it.parent.unwrap_or(0),
            "author_name_display": it.by.clone().unwrap_or_default(),
            "posted_at": it.time.map(iso_jst).unwrap_or_default(),
            "body_raw": it.text.as_deref().map(html_to_text).unwrap_or_default(),
        }));
    }
    print_ok(json!({
        "ok": true,
        "source": root.hn_url(),
        "thread": {
            "external_id": root.id,
            "title": root.title.clone().unwrap_or_default(),
            "post_count": posts.len(),
            "board_name": "hackernews",
            "created_at": root.time.map(iso_jst).unwrap_or_default(),
        },
        "posts": posts,
    }));
}

pub fn dispatch(argv: &[String]) {
    let (cmd, rest) = match argv.split_first() {
        Some((c, r)) => (c.as_str(), r),
        None => {
            // 引数なしは使い方を出す (x5ch と違い、デモは走らせない)
            eprintln!("使い方: hn_rs <top|new|best|ask|show|job|read|item|search|export> ...");
            eprintln!("例: hn_rs top --limit 10 / hn_rs read 50695539 / hn_rs search rust --sort date");
            std::process::exit(1);
        }
    };
    match cmd {
        "top" => cmd_list("topstories", rest),
        "new" => cmd_list("newstories", rest),
        "best" => cmd_list("beststories", rest),
        "ask" => cmd_list("askstories", rest),
        "show" => cmd_list("showstories", rest),
        "job" => cmd_list("jobstories", rest),
        "read" => cmd_read(rest),
        "item" => cmd_item(rest),
        "search" => cmd_search(rest),
        "export" => cmd_export(rest),
        _ => fail(&format!("不明なコマンド: {}", cmd)),
    }
}
