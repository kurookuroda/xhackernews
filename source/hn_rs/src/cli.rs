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

fn opt_f64(args: &[String], name: &str, default: f64) -> f64 {
    for i in 0..args.len() {
        if args[i] == name {
            if let Some(v) = args.get(i + 1) {
                if let Ok(n) = v.parse::<f64>() {
                    return n;
                }
            }
        }
        if let Some(rest) = args[i].strip_prefix(&format!("{}=", name)) {
            if let Ok(n) = rest.parse::<f64>() {
                return n;
            }
        }
    }
    default
}

/// --jobs <n> (並行数、既定1)。--jobs=n 形式も受ける。
fn jobs_of(args: &[String]) -> usize {
    for i in 0..args.len() {
        if args[i] == "--jobs" {
            if let Some(n) = args.get(i + 1) {
                return n.parse().unwrap_or(1);
            }
        }
        if let Some(n) = args[i].strip_prefix("--jobs=") {
            return n.parse().unwrap_or(1);
        }
    }
    1
}

/// --translate <lang> があれば Translator を作る。--interval は送信間隔 (秒)。
fn translator(args: &[String]) -> Option<crate::translate::Translator> {
    for i in 0..args.len() {
        if args[i] == "--translate" {
            if let Some(lang) = args.get(i + 1) {
                let interval = opt_f64(args, "--interval", 1.0);
                let use_cache = !args.iter().any(|a| a == "--no-cache");
                return Some(crate::translate::Translator::new(lang, interval, use_cache).with_jobs(jobs_of(args)));
            }
        }
        if let Some(lang) = args[i].strip_prefix("--translate=") {
            let interval = opt_f64(args, "--interval", 1.0);
            let use_cache = !args.iter().any(|a| a == "--no-cache");
            return Some(crate::translate::Translator::new(lang, interval, use_cache).with_jobs(jobs_of(args)));
        }
    }
    None
}

/// --format json|md (既定 json)。それ以外はエラー。
fn format_of(args: &[String]) -> &'static str {
    let f = opt_str(args, "--format", "json");
    match f {
        "json" => "json",
        "md" => "md",
        _ => fail("--format は json か md を指定してください"),
    }
}

/// results の各要素の title を順に訳し、title_translated を足す。
fn translate_titles(results: &mut [Value], tr: &mut crate::translate::Translator) {
    let titles: Vec<String> = results
        .iter()
        .map(|r| {
            r.get("title")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string()
        })
        .collect();
    let translated = tr.translate_all(&titles);
    for (r, t) in results.iter_mut().zip(translated) {
        if let Some(obj) = r.as_object_mut() {
            obj.insert("title_translated".to_string(), json!(t));
        }
    }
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
    let mut results: Vec<Value> = items
        .iter()
        .flatten()
        .filter(|it| !it.deleted && !it.dead)
        .map(|it| it.to_summary())
        .collect();
    let mut out = json!({"ok": true, "list": kind, "results": []});
    if let Some(mut tr) = translator(args) {
        translate_titles(&mut results, &mut tr);
        out["translation"] = json!({"lang": tr_lang(args), "translated": tr.translated, "failed": tr.failed, "cache_hits": tr.cache_hits});
    }
    out["results"] = json!(results);
    if format_of(args) == "md" {
        let label = match kind {
            "topstories" => "top",
            "newstories" => "new",
            "beststories" => "best",
            "askstories" => "ask",
            "showstories" => "show",
            "jobstories" => "job",
            _ => kind,
        };
        print!("{}", crate::md::list_md(&format!("Hacker News — {}", label), &results));
    } else {
        print_ok(out);
    }
}

fn tr_lang(args: &[String]) -> String {
    opt_str(args, "--translate", "").to_string()
}

/// アイテムを1件、そのままに近い形で出す。--translate も他のコマンドと同様に使える。
pub fn cmd_item(args: &[String]) {
    let pos = positional(args, &["--translate", "--interval", "--jobs", "--format"]);
    let id: u64 = match pos.first().and_then(|s| s.parse().ok()) {
        Some(n) => n,
        None => usage_fail("item", "<id>"),
    };
    match api::item(id) {
        Ok(Some(it)) => {
            let mut v = item_full(&it);
            let mut options_v: Vec<Value> = if it.kind == "poll" {
                poll_options(&it)
            } else {
                Vec::new()
            };
            let mut out = json!({"ok": true, "item": {}});
            if let Some(mut tr) = translator(args) {
                // 順序は read と同じ: 題名、本文、(poll なら) 選択肢
                let mut texts = vec![
                    v["title"].as_str().unwrap_or("").to_string(),
                    v["text"].as_str().unwrap_or("").to_string(),
                ];
                for o in &options_v {
                    texts.push(o["text"].as_str().unwrap_or("").to_string());
                }
                let translated = tr.translate_all(&texts);
                if let Some(obj) = v.as_object_mut() {
                    obj.insert("title_translated".to_string(), json!(translated[0]));
                    obj.insert("text_translated".to_string(), json!(translated[1]));
                }
                for (o, t) in options_v.iter_mut().zip(translated.iter().skip(2)) {
                    if let Some(obj) = o.as_object_mut() {
                        obj.insert("text_translated".to_string(), json!(t));
                    }
                }
                out["translation"] = json!({"lang": tr_lang(args), "translated": tr.translated, "failed": tr.failed, "cache_hits": tr.cache_hits});
            }
            if it.kind == "poll" {
                v["options"] = json!(options_v);
            }
            out["item"] = v;
            if format_of(args) == "md" {
                print!("{}", crate::md::item_md(&out["item"]));
            } else {
                print_ok(out);
            }
        }
        Ok(None) => fail(&format!("アイテム {} は存在しません", id)),
        Err(e) => fail(&e),
    }
}

/// poll の選択肢 (parts) を解決する。並びは poll の宣言順、削除済み・dead は除く。
/// score がそのまま得票数。
fn poll_options(it: &Item) -> Vec<Value> {
    if it.parts.is_empty() {
        return Vec::new();
    }
    api::items_parallel(&it.parts)
        .iter()
        .flatten()
        .filter(|o| !o.deleted && !o.dead)
        .map(|o| {
            json!({
                "id": o.id,
                "text": o.text.as_deref().map(html_to_text).unwrap_or_default(),
                "score": o.score.unwrap_or(0),
            })
        })
        .collect()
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
    let pos = positional(args, &["--max-comments", "--depth", "--translate", "--interval", "--jobs", "--format"]);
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

    let mut story_v = item_full(&root);
    let mut options_v: Vec<Value> = if root.kind == "poll" {
        poll_options(&root)
    } else {
        Vec::new()
    };
    let mut comments_v = comments;
    let mut out = json!({
        "ok": true,
        "story": {},
        "comments": [],
        "comment_count": comments_v.len(),
        "truncated": truncated,
    });
    if let Some(mut tr) = translator(args) {
        // 順序: まずスレッドの題名、次に本文、(poll なら) 選択肢、最後にコメントを1件ずつ
        let mut texts: Vec<String> = Vec::new();
        texts.push(
            story_v["title"].as_str().unwrap_or("").to_string(),
        );
        texts.push(story_v["text"].as_str().unwrap_or("").to_string());
        for o in &options_v {
            texts.push(o["text"].as_str().unwrap_or("").to_string());
        }
        for c in &comments_v {
            texts.push(c["text"].as_str().unwrap_or("").to_string());
        }
        let translated = tr.translate_all(&texts);
        if let Some(obj) = story_v.as_object_mut() {
            obj.insert("title_translated".to_string(), json!(translated[0]));
            obj.insert("text_translated".to_string(), json!(translated[1]));
        }
        let n_options = options_v.len();
        for (o, t) in options_v
            .iter_mut()
            .zip(translated.iter().skip(2).take(n_options))
        {
            if let Some(obj) = o.as_object_mut() {
                obj.insert("text_translated".to_string(), json!(t));
            }
        }
        for (c, t) in comments_v
            .iter_mut()
            .zip(translated.iter().skip(2 + n_options))
        {
            if let Some(obj) = c.as_object_mut() {
                obj.insert("text_translated".to_string(), json!(t));
            }
        }
        out["translation"] =
            json!({"lang": tr_lang(args), "translated": tr.translated, "failed": tr.failed, "cache_hits": tr.cache_hits});
    }
    if root.kind == "poll" {
        story_v["options"] = json!(options_v);
    }
    out["story"] = story_v;
    out["comments"] = json!(comments_v);
    if format_of(args) == "md" {
        let story_ref = out["story"].clone();
        print!(
            "{}",
            crate::md::read_md(&story_ref, &comments_v, truncated)
        );
    } else {
        print_ok(out);
    }
}

/// 検索 (Algolia)。--sort relevance (既定) | date。
pub fn cmd_search(args: &[String]) {
    let pos = positional(args, &["--limit", "--sort", "--translate", "--interval", "--jobs", "--format"]);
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
    let mut results: Vec<Value> = items
        .iter()
        .flatten()
        .filter(|it| !it.deleted && !it.dead)
        .map(|it| it.to_summary())
        .collect();
    let mut out = json!({"ok": true, "backend": "algolia", "sort": sort, "results": []});
    if let Some(mut tr) = translator(args) {
        translate_titles(&mut results, &mut tr);
        out["translation"] = json!({"lang": tr_lang(args), "translated": tr.translated, "failed": tr.failed, "cache_hits": tr.cache_hits});
    }
    out["results"] = json!(results);
    if format_of(args) == "md" {
        print!(
            "{}",
            crate::md::list_md(
                &format!("Hacker News — search: {} ({})", keyword, sort),
                &results
            )
        );
    } else {
        print_ok(out);
    }
}

/// export: read と同じ内容をアーカイブ向けの形で出す (フィールド名を汎用化)。
pub fn cmd_export(args: &[String]) {
    let pos = positional(args, &["--max-comments", "--translate", "--interval", "--jobs", "--format"]);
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
    let mut out = json!({
        "ok": true,
        "source": root.hn_url(),
        "thread": {
            "external_id": root.id,
            "title": root.title.clone().unwrap_or_default(),
            "post_count": posts.len(),
            "board_name": "hackernews",
            "created_at": root.time.map(iso_jst).unwrap_or_default(),
        },
        "posts": [],
    });
    if let Some(mut tr) = translator(args) {
        // 順序: 題名、本文、コメントの順にキューへ
        let mut texts: Vec<String> = Vec::new();
        texts.push(root.title.clone().unwrap_or_default());
        for p in &posts {
            texts.push(p["body_raw"].as_str().unwrap_or("").to_string());
        }
        let translated = tr.translate_all(&texts);
        if let Some(obj) = posts[0].as_object_mut() {
            obj.insert("title_translated".to_string(), json!(translated[0]));
        }
        for (p, t) in posts.iter_mut().zip(translated.iter().skip(1)) {
            if let Some(obj) = p.as_object_mut() {
                obj.insert("body_translated".to_string(), json!(t));
            }
        }
        out["translation"] =
            json!({"lang": tr_lang(args), "translated": tr.translated, "failed": tr.failed, "cache_hits": tr.cache_hits});
    }
    out["posts"] = json!(posts);
    if format_of(args) == "md" {
        // export の posts を read と同じ形に寄せてから整形する
        let mut story_v = item_full(&root);
        if let Some(obj) = story_v.as_object_mut() {
            if let Some(t) = posts[0].get("title_translated") {
                obj.insert("title_translated".to_string(), t.clone());
            }
            if let Some(t) = posts[0].get("body_translated") {
                obj.insert("text_translated".to_string(), t.clone());
            }
        }
        let comments_v: Vec<Value> = posts[1..]
            .iter()
            .map(|p| {
                json!({
                    "by": p["author_name_display"],
                    "depth": p["depth"],
                    "posted_at": p["posted_at"],
                    "text": p["body_raw"],
                    "text_translated": p.get("body_translated").cloned().unwrap_or(json!("")),
                })
            })
            .collect();
        print!("{}", crate::md::read_md(&story_v, &comments_v, false));
    } else {
        print_ok(out);
    }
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
