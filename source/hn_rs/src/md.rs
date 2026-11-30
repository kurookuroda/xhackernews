//! Markdown 整形。JSON の元データ (serde_json::Value) をそのまま受けて、
//! 人が読むための Markdown に出す。データの取得・翻訳は cli 側で済んでいる前提。
//! 訳文がある項目は訳文を主にし、題名だけ原題も併記する。

use serde_json::Value;

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("")
}

fn n(v: &Value, key: &str) -> i64 {
    v.get(key).and_then(|x| x.as_i64()).unwrap_or(0)
}

/// 表示用の本文: 訳文があれば訳文、無ければ原文。
fn display<'a>(v: &'a Value, orig_key: &str, tr_key: &str) -> &'a str {
    let tr = s(v, tr_key);
    if !tr.is_empty() {
        tr
    } else {
        s(v, orig_key)
    }
}

/// リンク文字列用エスケープ: \ [ ] の前に \ を付ける。
/// 題名に [ ] が入るとリンクが壊れるため (例: "Foo [bar]")。
fn escape_link_text(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    for ch in t.chars() {
        if matches!(ch, '\\' | '[' | ']') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// リンク先用エスケープ: 空白・括弧・山括弧・\ を % 記法にする。
/// URL に ) が入るとリンクが途中で切れるため (例: Wikipedia の曖昧さ回避ページ)。
fn escape_link_url(u: &str) -> String {
    let mut out = String::with_capacity(u.len());
    for ch in u.chars() {
        match ch {
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '\\' => out.push_str("%5C"),
            _ => out.push(ch),
        }
    }
    out
}

/// 一覧 (top/new/best/ask/show/job) と検索の Markdown。
pub fn list_md(heading: &str, results: &[Value]) -> String {
    let mut out = format!("# {}\n\n", heading);
    for (i, r) in results.iter().enumerate() {
        let title = display(r, "title", "title_translated");
        let url = s(r, "url");
        let link = if url.is_empty() { s(r, "hn_url") } else { url };
        out.push_str(&format!(
            "{}. [{}]({})\n",
            i + 1,
            escape_link_text(title),
            escape_link_url(link)
        ));
        if !s(r, "title_translated").is_empty() && s(r, "title_translated") != s(r, "title") {
            out.push_str(&format!("   - 原題: {}\n", s(r, "title")));
        }
        out.push_str(&format!(
            "   - by {} / {} pts / {} comments / {} / [HN]({})\n",
            s(r, "by"),
            n(r, "score"),
            n(r, "comments"),
            s(r, "posted_at"),
            escape_link_url(s(r, "hn_url"))
        ));
    }
    out
}

/// poll の選択肢一覧 (## Options)。story / item の "options" があれば出す。
fn options_md(v: &Value, out: &mut String) {
    if let Some(opts) = v.get("options").and_then(|o| o.as_array()) {
        if !opts.is_empty() {
            out.push_str("\n## Options\n\n");
            for o in opts {
                out.push_str(&format!(
                    "- {} — {} votes\n",
                    display(o, "text", "text_translated"),
                    n(o, "score")
                ));
            }
        }
    }
}

/// read の Markdown: 見出し+メタ、本文、コメント木 (深さで字下げした箇条書き)。
pub fn read_md(story: &Value, comments: &[Value], truncated: bool) -> String {
    let mut out = String::new();
    let title = display(story, "title", "title_translated");
    out.push_str(&format!("# {}\n\n", title));
    if !s(story, "title_translated").is_empty() && s(story, "title_translated") != s(story, "title")
    {
        out.push_str(&format!("原題: {}\n\n", s(story, "title")));
    }
    out.push_str(&format!(
        "- by {} / {} pts / {} comments / {}\n",
        s(story, "by"),
        n(story, "score"),
        n(story, "comments"),
        s(story, "posted_at")
    ));
    if !s(story, "url").is_empty() {
        out.push_str(&format!("- {}\n", s(story, "url")));
    }
    out.push_str(&format!("- HN: {}\n", s(story, "hn_url")));

    let body = display(story, "text", "text_translated");
    if !body.is_empty() {
        out.push_str(&format!("\n{}\n", body));
    }
    options_md(story, &mut out);

    out.push_str("\n## Comments\n\n");
    if truncated {
        out.push_str("(コメントは上限で打ち切られています)\n\n");
    }
    for c in comments {
        let depth = n(c, "depth") as usize;
        let indent = "  ".repeat(depth);
        let text = display(c, "text", "text_translated");
        let mut lines = text.lines();
        let first = lines.next().unwrap_or("");
        out.push_str(&format!(
            "{}- **{}** ({}): {}\n",
            indent,
            s(c, "by"),
            s(c, "posted_at"),
            first
        ));
        for line in lines {
            if line.is_empty() {
                out.push('\n');
            } else {
                out.push_str(&format!("{}  {}\n", indent, line));
            }
        }
    }
    out
}

/// item 1件の Markdown。
pub fn item_md(item: &Value) -> String {
    let mut out = String::new();
    let title = display(item, "title", "title_translated");
    if !title.is_empty() {
        out.push_str(&format!("# {}\n\n", title));
    }
    out.push_str(&format!(
        "- by {} / {} pts / {}\n- HN: {}\n",
        s(item, "by"),
        n(item, "score"),
        s(item, "posted_at"),
        s(item, "hn_url")
    ));
    if !s(item, "url").is_empty() {
        out.push_str(&format!("- {}\n", s(item, "url")));
    }
    let body = display(item, "text", "text_translated");
    if !body.is_empty() {
        out.push_str(&format!("\n{}\n", body));
    }
    options_md(item, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn list_prefers_translation_and_notes_original() {
        let results = vec![json!({
            "title": "Sudoku's Hidden Rule", "title_translated": "数独の隠されたルール",
            "url": "https://example.com", "hn_url": "https://news.ycombinator.com/item?id=1",
            "by": "a", "score": 10, "comments": 3, "posted_at": "2026-11-30T12:49:48+09:00"
        })];
        let md = list_md("Hacker News — top", &results);
        assert!(md.contains("[数独の隠されたルール](https://example.com)"));
        assert!(md.contains("原題: Sudoku's Hidden Rule"));
    }

    #[test]
    fn bracket_title_and_paren_url_escaped() {
        let results = vec![json!({
            "title": "Foo [bar] \\ baz", "title_translated": "",
            "url": "https://en.wikipedia.org/wiki/X_(disambiguation)", "hn_url": "https://news.ycombinator.com/item?id=2",
            "by": "a", "score": 1, "comments": 0, "posted_at": "2026-11-30T00:00:00+09:00"
        })];
        let md = list_md("Hacker News — top", &results);
        assert!(
            md.contains("[Foo \\[bar\\] \\\\ baz](https://en.wikipedia.org/wiki/X_%28disambiguation%29)"),
            "got: {}",
            md
        );
    }

    #[test]
    fn read_shows_poll_options() {
        let story = json!({"title": "Poll: Best?", "by": "op", "score": 5, "comments": 0,
            "posted_at": "2026-11-30T00:00:00+09:00", "url": "", "hn_url": "https://news.ycombinator.com/item?id=9", "text": "",
            "options": [
                {"id": 1, "text": "Yes", "score": 10},
                {"id": 2, "text": "No", "text_translated": "いいえ", "score": 3}
            ]});
        let md = read_md(&story, &[], false);
        assert!(md.contains("## Options"));
        assert!(md.contains("- Yes — 10 votes"));
        // 訳文があれば選択肢も訳文を優先する
        assert!(md.contains("- いいえ — 3 votes"));
    }

    #[test]
    fn read_nests_comments_by_depth() {
        let story = json!({"title": "T", "by": "op", "score": 5, "comments": 2,
            "posted_at": "2026-11-30T00:00:00+09:00", "url": "", "hn_url": "https://news.ycombinator.com/item?id=9", "text": ""});
        let comments = vec![
            json!({"by": "x", "depth": 0, "posted_at": "2026-11-30T01:00:00+09:00", "text": "first\nsecond line"}),
            json!({"by": "y", "depth": 1, "posted_at": "2026-11-30T02:00:00+09:00", "text": "reply"}),
        ];
        let md = read_md(&story, &comments, false);
        assert!(md.contains("- **x**"));
        assert!(md.contains("  second line"));
        assert!(md.contains("  - **y**"));
    }
}
