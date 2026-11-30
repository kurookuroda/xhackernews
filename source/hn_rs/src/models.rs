//! Hacker News のアイテム (story / comment / job / poll など) のモデル。
//! 公式 Firebase API の JSON をそのまま受ける形にし、出力用に整形する。

use serde::Deserialize;
use serde_json::{json, Value};

/// Firebase API の item。そのままの形で受ける。
#[derive(Debug, Clone, Deserialize)]
pub struct Item {
    pub id: u64,
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub by: Option<String>,
    /// UNIX 秒 (UTC)
    #[serde(default)]
    pub time: Option<u64>,
    #[serde(default)]
    pub title: Option<String>,
    /// 本文 (HTML)。story の自己投稿と comment の両方で使われる。
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub score: Option<i64>,
    /// コメント総数 (story のみ)
    #[serde(default)]
    pub descendants: Option<u64>,
    #[serde(default)]
    pub kids: Vec<u64>,
    #[serde(default)]
    pub parent: Option<u64>,
    /// poll の選択肢 (pollopt) の ID 列。poll 以外では空。
    #[serde(default)]
    pub parts: Vec<u64>,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub dead: bool,
}

/// UNIX 秒を JST (UTC+9) の ISO 8601 文字列にする。例: 2026-11-30T17:03:00+09:00
pub fn iso_jst(unix: u64) -> String {
    let t = unix as i64 + 9 * 3600;
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+09:00",
        y,
        m,
        d,
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

/// Howard Hinnant の civil-from-days アルゴリズム。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

impl Item {
    pub fn hn_url(&self) -> String {
        format!("https://news.ycombinator.com/item?id={}", self.id)
    }

    /// 一覧表示用の形 (top / new / best / search の results の要素)。
    pub fn to_summary(&self) -> Value {
        json!({
            "id": self.id,
            "type": self.kind,
            "title": self.title.clone().unwrap_or_default(),
            "url": self.url.clone().unwrap_or_default(),
            "hn_url": self.hn_url(),
            "by": self.by.clone().unwrap_or_default(),
            "score": self.score.unwrap_or(0),
            "comments": self.descendants.unwrap_or(0),
            "time": self.time.unwrap_or(0),
            "posted_at": self.time.map(iso_jst).unwrap_or_default(),
        })
    }
}
