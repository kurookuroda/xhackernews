//! Hacker News の公式 API へのアクセス。
//! - 一覧とアイテム: Firebase API (https://hacker-news.firebaseio.com/v0/)
//! - 検索: Algolia HN Search API (https://hn.algolia.com/api/v1/)

use crate::models::Item;
use serde_json::Value;

pub const API_BASE: &str = "https://hacker-news.firebaseio.com/v0";
pub const ALGOLIA_BASE: &str = "https://hn.algolia.com/api/v1";

pub type ApiResult<T> = Result<T, String>;

fn build_agent(use_proxy: bool) -> ureq::Agent {
    let tls = native_tls::TlsConnector::new().expect("TLSコネクタの初期化に失敗");
    let mut builder = ureq::AgentBuilder::new()
        .tls_connector(std::sync::Arc::new(tls))
        .timeout(std::time::Duration::from_secs(30))
        .user_agent("hn_rs/0.1 (terminal Hacker News reader)");
    if use_proxy {
        // 環境変数のプロキシがあれば使う (curl 等と同じ流儀)
        for var in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
            if let Ok(p) = std::env::var(var) {
                if !p.is_empty() {
                    if let Ok(proxy) = ureq::Proxy::new(&p) {
                        builder = builder.proxy(proxy);
                    }
                    break;
                }
            }
        }
    }
    builder.build()
}

/// プロキシ経由のエージェント (プロキシ未設定なら直接接続と同じ)。
fn agent() -> ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| build_agent(true)).clone()
}

/// 直接接続のエージェント。プロキシ側で失敗したときの予備。
fn agent_direct() -> ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT.get_or_init(|| build_agent(false)).clone()
}

fn has_proxy_env() -> bool {
    ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"]
        .iter()
        .any(|v| std::env::var(v).map(|p| !p.is_empty()).unwrap_or(false))
}

fn get_json(url: &str) -> ApiResult<Value> {
    match fetch_json_status(url) {
        Ok(v) => Ok(v),
        Err(FetchError::Status(code)) => Err(format!(
            "リクエストに失敗しました: {} (HTTP {})",
            url, code
        )),
        Err(FetchError::Transport(e)) => Err(e),
    }
}

/// HTTP の失敗を「ステータスコード」と「輸送エラー」に分けて返す版。
/// 翻訳のように再試行方針を呼び出し側で決めたい場合に使う。
pub enum FetchError {
    Status(u16),
    Transport(String),
}

pub fn fetch_json_status(url: &str) -> Result<Value, FetchError> {
    // まず通常経路 (プロキシ設定があればプロキシ経由)。
    // 輸送エラーなら、プロキシ設定がある環境では直接接続も試す。
    match get_json_with(&agent(), url) {
        Ok(v) => Ok(v),
        Err(FetchError::Status(code)) => Err(FetchError::Status(code)),
        Err(e) => {
            if has_proxy_env() {
                match get_json_with(&agent_direct(), url) {
                    Ok(v) => Ok(v),
                    Err(FetchError::Status(code)) => Err(FetchError::Status(code)),
                    Err(_) => Err(e),
                }
            } else {
                Err(e)
            }
        }
    }
}

fn get_json_with(agent: &ureq::Agent, url: &str) -> Result<Value, FetchError> {
    let resp = agent.get(url).call().map_err(|e| match e {
        ureq::Error::Status(code, _) => FetchError::Status(code),
        t => FetchError::Transport(format!("リクエストに失敗しました: {} ({})", url, t)),
    })?;
    let body = resp
        .into_string()
        .map_err(|e| FetchError::Transport(format!("応答の読み取りに失敗しました: {}", e)))?;
    serde_json::from_str(&body)
        .map_err(|e| FetchError::Transport(format!("JSON の解析に失敗しました: {}", e)))
}

/// 一覧 (topstories / newstories / beststories / askstories / showstories / jobstories) の ID 列。
pub fn list_ids(kind: &str) -> ApiResult<Vec<u64>> {
    let v = get_json(&format!("{}/{}.json", API_BASE, kind))?;
    let arr = v
        .as_array()
        .ok_or_else(|| format!("{} の応答が配列ではありません", kind))?;
    Ok(arr.iter().filter_map(|x| x.as_u64()).collect())
}

/// アイテムを1件取る。存在しない場合は None。
pub fn item(id: u64) -> ApiResult<Option<Item>> {
    let v = get_json(&format!("{}/item/{}.json", API_BASE, id))?;
    if v.is_null() {
        return Ok(None);
    }
    serde_json::from_value(v)
        .map(Some)
        .map_err(|e| format!("アイテム {} の解析に失敗しました: {}", id, e))
}

/// 複数アイテムを並行に取る。入力の順序を保ち、取れなかった所は None。
pub fn items_parallel(ids: &[u64]) -> Vec<Option<Item>> {
    let mut out: Vec<Option<Item>> = Vec::with_capacity(ids.len());
    let mut slots: Vec<(usize, Item)> = Vec::new();
    // 32件ずつスレッドで取りに行く
    for chunk in ids.chunks(32) {
        let base = out.len();
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for (off, &id) in chunk.iter().enumerate() {
                handles.push((base + off, scope.spawn(move || item(id))));
            }
            for (idx, h) in handles {
                if let Ok(Ok(Some(it))) = h.join() {
                    slots.push((idx, it));
                }
            }
        });
        out.resize_with(base + chunk.len(), || None);
    }
    for (idx, it) in slots {
        out[idx] = Some(it);
    }
    out
}

/// コメント木を幅優先でまとめて取る (並行取得)。hard_cap 件で打ち切る。
/// 戻り値: (id -> Item の表, 打ち切ったかどうか)
pub fn fetch_tree(
    root_kids: &[u64],
    hard_cap: usize,
) -> (std::collections::HashMap<u64, Item>, bool) {
    let mut map: std::collections::HashMap<u64, Item> = std::collections::HashMap::new();
    let mut frontier: Vec<u64> = root_kids.to_vec();
    let mut cut = false;
    while !frontier.is_empty() {
        if map.len() + frontier.len() > hard_cap {
            frontier.truncate(hard_cap.saturating_sub(map.len()));
            cut = true;
            if frontier.is_empty() {
                break;
            }
        }
        let fetched = items_parallel(&frontier);
        let mut next: Vec<u64> = Vec::new();
        for it in fetched.into_iter().flatten() {
            next.extend(it.kids.iter().copied());
            map.insert(it.id, it);
        }
        frontier = next;
    }
    (map, cut)
}

/// Algolia でスレタイ・本文を検索する (tags=story)。
/// sort: "relevance" (関連順) | "date" (新しい順)。戻り値は objectID の列。
pub fn search_ids(keyword: &str, sort: &str, limit: usize) -> ApiResult<Vec<u64>> {
    let endpoint = if sort == "date" {
        "search_by_date"
    } else {
        "search"
    };
    let q = url_encode(keyword);
    let url = format!(
        "{}/{}?query={}&tags=story&hitsPerPage={}",
        ALGOLIA_BASE, endpoint, q, limit
    );
    let v = get_json(&url)?;
    let hits = v
        .get("hits")
        .and_then(|h| h.as_array())
        .ok_or_else(|| "検索の応答に hits がありません".to_string())?;
    Ok(hits
        .iter()
        .filter_map(|h| h.get("objectID").and_then(|o| o.as_str()))
        .filter_map(|s| s.parse::<u64>().ok())
        .collect())
}

/// 最小限の URL エンコード (クエリ値用)。
fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}
