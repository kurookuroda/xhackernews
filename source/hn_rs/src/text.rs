//! HN の本文 HTML を平文へ直す。
//! HN の text は <p> 区切りと <a href="...">...</a>、実体参照を含む素朴な HTML。

/// HTML を平文にする。<p> は空行、リンクは「表示文字列 (URL)」の形に残す。
pub fn html_to_text(html: &str) -> String {
    let mut s = html.to_string();
    // コードブロックは ``` フェンスで囲んで印を残す (翻訳時に中を訳さないため)
    s = fence_code_blocks(&s);
    // <p> は段落区切り
    s = s.replace("<p>", "\n\n");
    // リンクは URL を残す
    s = expand_links(&s);
    // 残りのタグを落とす
    s = strip_tags(&s);
    // 実体参照を戻す
    let decoded = html_escape::decode_html_entities(&s).into_owned();
    // 行末の空白と3つ以上の改行を整える
    let mut out = String::new();
    let mut blank_run = 0;
    for line in decoded.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank_run += 1;
            if blank_run <= 1 {
                out.push('\n');
            }
        } else {
            blank_run = 0;
            out.push_str(line);
            out.push('\n');
        }
    }
    out.trim().to_string()
}

/// <pre><code>...</code></pre> (または <pre>...</pre>) を ``` フェンスで囲む。
/// 中身はそのまま残す (実体参照は後段で戻る)。前後に空行を入れ、段落として独立させる。
/// フェンスが「コードの印」になり、翻訳では中を訳さず、md ではコードとして読める。
fn fence_code_blocks(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    loop {
        let with_code = rest
            .find("<pre><code>")
            .map(|i| (i, i + "<pre><code>".len(), "</code></pre>"));
        let plain = rest.find("<pre>").map(|i| (i, i + "<pre>".len(), "</pre>"));
        let found = match (with_code, plain) {
            (Some(a), Some(b)) => {
                if a.0 <= b.0 {
                    Some(a)
                } else {
                    Some(b)
                }
            }
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let (start, body_start, close) = match found {
            Some(v) => v,
            None => break,
        };
        let body_end = match rest[body_start..].find(close) {
            Some(rel) => body_start + rel,
            None => break,
        };
        out.push_str(&rest[..start]);
        let code = rest[body_start..body_end].trim_end();
        out.push_str("\n\n```\n");
        out.push_str(code);
        out.push_str("\n```\n\n");
        rest = &rest[body_end + close.len()..];
    }
    out.push_str(rest);
    out
}

/// <a href="URL" ...>TEXT</a> を TEXT (URL) にする。TEXT と URL が同じなら URL のみ。
fn expand_links(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if s[i..].starts_with("<a ") || s[i..].starts_with("<a>") {
            if let Some(end) = s[i..].find('>') {
                let open_tag = &s[i..i + end + 1];
                let href = extract_href(open_tag);
                let body_start = i + end + 1;
                if let Some(close_rel) = s[body_start..].find("</a>") {
                    let text = &s[body_start..body_start + close_rel];
                    match href {
                        Some(url) if url != text => {
                            out.push_str(text);
                            out.push_str(" (");
                            out.push_str(&url);
                            out.push(')');
                        }
                        _ => out.push_str(text),
                    }
                    i = body_start + close_rel + 4;
                    continue;
                }
            }
        }
        // 1バイトずつではなく文字単位で進める (UTF-8 を壊さない)
        let ch_len = utf8_len(bytes[i]);
        out.push_str(&s[i..i + ch_len]);
        i += ch_len;
    }
    out
}

fn extract_href(tag: &str) -> Option<String> {
    let start = tag.find("href=\"")? + 6;
    let rest = &tag[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// <...> を取り除く。
fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ => {
                if !in_tag {
                    out.push(ch);
                }
            }
        }
    }
    out
}

fn utf8_len(b: u8) -> usize {
    if b < 0x80 {
        1
    } else if b >> 5 == 0b110 {
        2
    } else if b >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraph_and_link() {
        let html = "first<p>second <a href=\"https://example.com\" rel=\"nofollow\">link</a> &amp; more";
        let text = html_to_text(html);
        assert!(text.contains("first\n\nsecond"));
        assert!(text.contains("link (https://example.com)"));
        assert!(text.contains("& more"));
    }

    #[test]
    fn italic_tag_dropped() {
        assert_eq!(html_to_text("a <i>b</i> c"), "a b c");
    }

    #[test]
    fn pre_code_becomes_fence() {
        let html = "intro<p><pre><code>let x = 1;\nlet y = 2;\n</code></pre><p>outro";
        let text = html_to_text(html);
        assert!(text.contains("```\nlet x = 1;\nlet y = 2;\n```"), "got: {}", text);
        assert!(text.starts_with("intro"));
        assert!(text.ends_with("outro"));
    }
}
