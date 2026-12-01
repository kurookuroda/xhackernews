//! 翻訳キュー。togetter リーダー (Python版) の translate_text と同じ方式:
//! Google 翻訳の無料エンドポイント (client=gtx) を1件ずつ叩く。
//!
//! 作法 (呼び出し側の指定どおり):
//! - 訳す順序はキューに入れた順。そのまま1件ずつ送り出す。
//! - 送信ごとにインターバル (既定1秒) を空ける。
//! - 失敗は原因で扱いを変える:
//!   * レート制限 (429): 以降は確実に失敗するので、再試行せず翻訳全体を
//!     打ち切る (訳せた分とキャッシュは残し、残りは空文字で返す)。
//!   * それ以外の HTTP エラー (400系) と応答の形の異常: その件だけ即失敗
//!     (送り直しても無駄)。
//!   * 切断などの通信エラーと 5xx: 再試行する。最大5回までで、待ち時間は
//!     回ごとに倍にする。5回とも失敗したら、その件は空文字で返す
//!     (本体の処理は止めない)。
//! - 同じ文は二度訳さない (キャッシュ)。キャッシュはファイルにも残す:
//!   $XDG_CACHE_HOME/hn_rs/translate_<言語>.jsonl (無ければ ~/.cache/hn_rs/)
//!   へ、訳せるたびに1行ずつ追記する。起動時に読み込むので、途中で止めても
//!   訳せた分は次回に使い回せる。訳せなかった件は保存しない。
//!   --no-cache を付けるとファイルを使わない。
//! - 長い文は段落・文の切れ目で分割してから送る (URL の長さ制限対策)。
//! - コードブロック (``` フェンスの中) は訳さない。本文の変換 (text.rs) が
//!   <pre><code> にフェンスを付けるので、ここではフェンスを境に切り分ける。
//! - 地の文の URL は、私用領域の文字で作った番兵に置き換えてから送り、
//!   訳文が返ったら元に戻す。番兵が消えたかけらは、URL が壊れるので
//!   訳さず原文のままにする。中国語への翻訳では閉じ側の U+E001 が
//!   U+E000 に化けて返ることがあるため、復元の判定は閉じ側がどちらの
//!   文字でもよい。
//! - 進み具合は stderr に出す (stdout の JSON を汚さない)。
//! - 並行処理は任意 (jobs、最大2)。既定は1件ずつの直列で、並行時も結果は
//!   入力順に組み直す。送信開始の間隔は全体で共有し、直列と同じ間隔を
//!   保つ。レート制限に当たったら新規の着手は止める。

use crate::api::{fetch_json_status, FetchError};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const GTX_BASE: &str = "https://translate.googleapis.com/translate_a/single";
/// 1回の送信で送る最大の長さ。文字数ではなく、URL エンコード後の長さで数える
/// (日本語1文字は %XX%XX%XX の9文字になるため、文字数で数えると URL が
///  サーバーの受付上限を超える)。固定パラメータ分を差し引いても 8KB に収まる値。
const ENCODED_LIMIT: usize = 3000;
/// 再試行の上限 (失敗したあと、最大でこの回数まで送り直す)
const MAX_RETRIES: u32 = 5;
/// 同時に送るリクエストの上限。増やしすぎるとレート制限を招くため2に固定。
const MAX_JOBS: usize = 2;

/// 送信係: URL を受け取り gtx の応答 JSON を返す。通常は api::fetch_json_status。
/// テストでは差し替えて、ネットワークなしで翻訳の動きを確かめる。
pub type Fetcher = Arc<dyn Fn(&str) -> Result<Value, FetchError> + Send + Sync>;

pub struct Translator {
    /// 訳出言語 (例: "zh-TW", "ja")
    lang: String,
    interval: Duration,
    cache: HashMap<String, String>,
    /// キャッシュファイル (None なら --no-cache で無効、または保存先が決まらない)
    cache_path: Option<std::path::PathBuf>,
    /// 実際に訳せた件数 (キャッシュ命中は数えない)
    pub translated: usize,
    /// 再試行しても訳せなかった件数
    pub failed: usize,
    /// キャッシュから当たった件数
    pub cache_hits: usize,
    /// レート制限 (429) で打ち切り済みかどうか
    aborted: AtomicBool,
    /// 同時に処理する件数 (1 = 直列、最大 MAX_JOBS)
    jobs: usize,
    /// 送信係 (通常は本物、テストでは差し替え)
    fetcher: Fetcher,
}

/// 訳文の部品列。コードブロック (``` フェンスの中) は訳さずそのまま、
/// それ以外 (地の文) は URL を番兵で守ってから訳す。
enum Piece {
    Code(String),
    Prose {
        /// 前後にあった改行 (翻訳で消えやすいので、切り離してそのまま残す)
        lead: String,
        /// 分割したかけらと、その後ろに付ける区切り (URL は番兵に置換済み)
        chunks: Vec<(String, String)>,
        /// 番兵の番号に対応する元の URL
        urls: Vec<String>,
        trail: String,
    },
}

struct Job {
    /// 戻り列の中の位置
    index: usize,
    pieces: Vec<Piece>,
}

impl Translator {
    pub fn new(lang: &str, interval_secs: f64, use_cache: bool) -> Self {
        let cache_path = if use_cache {
            cache_file_path(lang)
        } else {
            None
        };
        let mut cache = HashMap::new();
        if let Some(path) = &cache_path {
            load_cache_file(path, &mut cache);
        }
        Self {
            lang: lang.to_string(),
            interval: Duration::from_secs_f64(interval_secs.max(0.0)),
            cache,
            cache_path,
            translated: 0,
            failed: 0,
            cache_hits: 0,
            aborted: AtomicBool::new(false),
            jobs: 1,
            fetcher: Arc::new(|url| fetch_json_status(url)),
        }
    }

    /// 並行数を指定する (1..=MAX_JOBS に丸める)。既定は1 (直列)。
    pub fn with_jobs(mut self, jobs: usize) -> Self {
        self.jobs = jobs.clamp(1, MAX_JOBS);
        self
    }

    /// テスト用: 送信係を差し替える。
    #[cfg(test)]
    fn with_fetcher(mut self, fetcher: Fetcher) -> Self {
        self.fetcher = fetcher;
        self
    }

    /// 文の列をキューに詰め、順番に送り出して訳す。戻り値は入力と同順の訳文列。
    /// 空文字は訳さず空文字のまま返す。
    /// jobs が2以上なら並行版、それ以外は直列版に振り分ける。
    pub fn translate_all(&mut self, texts: &[String]) -> Vec<String> {
        if self.jobs > 1 && texts.len() > 1 {
            self.translate_all_parallel(texts)
        } else {
            self.translate_all_serial(texts)
        }
    }

    /// 1件の文を部品列に分ける (コードはそのまま、地の文は番兵保護＋分割)。
    fn build_pieces(text: &str) -> Vec<Piece> {
        let mut pieces = Vec::new();
        for seg in split_code_segments(text) {
            match seg {
                Segment::Code(c) => pieces.push(Piece::Code(c)),
                Segment::Prose(p) => {
                    let (protected, urls) = protect_urls(&p);
                    let (lead, core, trail) = split_lead_trail(&protected);
                    // 中身が改行だけの部品は送らない (lead + trail で元に戻る)
                    let chunks = if core.is_empty() {
                        Vec::new()
                    } else {
                        split_chunks(&core)
                    };
                    pieces.push(Piece::Prose {
                        lead,
                        chunks,
                        urls,
                        trail,
                    });
                }
            }
        }
        pieces
    }

    /// 直列版: キューを1件ずつ処理する (従来の経路)。
    fn translate_all_serial(&mut self, texts: &[String]) -> Vec<String> {
        let total = texts.iter().filter(|t| !t.trim().is_empty()).count();
        let mut results: Vec<String> = vec![String::new(); texts.len()];
        let mut queue: VecDeque<Job> = VecDeque::new();
        for (i, t) in texts.iter().enumerate() {
            if t.trim().is_empty() {
                continue;
            }
            if let Some(hit) = self.cache.get(t) {
                self.cache_hits += 1;
                results[i] = hit.clone();
                continue;
            }
            queue.push_back(Job {
                index: i,
                pieces: Self::build_pieces(t),
            });
        }
        let mut done = 0usize;
        let mut first_send = true;
        while let Some(job) = queue.pop_front() {
            let mut out = String::new();
            let mut ok = true;
            'pieces: for piece in &job.pieces {
                match piece {
                    Piece::Code(c) => out.push_str(c),
                    Piece::Prose {
                        lead,
                        chunks,
                        urls,
                        trail,
                    } => {
                        out.push_str(lead);
                        for (chunk, sep) in chunks {
                            if !first_send && !self.interval.is_zero() {
                                std::thread::sleep(self.interval);
                            }
                            first_send = false;
                            match self.translate_chunk(chunk) {
                                Some(t) => {
                                    // 番兵が全部残っていれば訳文を採用し、URL を戻す。
                                    // 消えたかけらは URL が壊れるので原文のまま使う。
                                    let restored = if sentinels_present(chunk, &t, urls.len()) {
                                        restore_urls(&t, urls)
                                    } else {
                                        restore_urls(chunk, urls)
                                    };
                                    out.push_str(&restored);
                                    out.push_str(sep);
                                }
                                None => {
                                    ok = false;
                                    break 'pieces;
                                }
                            }
                        }
                        out.push_str(trail);
                    }
                }
            }
            done += 1;
            if ok {
                self.translated += 1;
                self.cache.insert(texts[job.index].clone(), out.clone());
                // 訳せた分はその場でファイルへ追記する (途中で止まっても残る)。
                // 失敗した件は保存しない。
                if let Some(path) = &self.cache_path {
                    append_cache_file(path, &texts[job.index], &out);
                }
                results[job.index] = out;
            } else {
                self.failed += 1;
                if self.aborted.load(Ordering::SeqCst) {
                    eprintln!("[翻訳] レート制限 (429) のため翻訳を打ち切りました ({}/{} 件まで処理、残りは未翻訳)", done, total);
                    break;
                }
                eprintln!("[翻訳] {}/{} 件目: 再試行{}回でも失敗、空で返します", done, total, MAX_RETRIES);
            }
            if done % 10 == 0 || done == total {
                eprintln!("[翻訳] {}/{} 件 完了 (失敗 {} 件)", done, total, self.failed);
            }
        }
        results
    }

    /// 1つのかけらを訳す。失敗の扱いは原因で変える (モジュール冒頭の説明参照)。
    fn translate_chunk(&self, text: &str) -> Option<String> {
        Self::translate_chunk_impl(&self.lang, self.interval, &self.fetcher, &self.aborted, text)
    }

    /// translate_chunk の実体。直列・並行の両方から使う。
    fn translate_chunk_impl(
        lang: &str,
        interval: Duration,
        fetcher: &Fetcher,
        aborted: &AtomicBool,
        text: &str,
    ) -> Option<String> {
        if aborted.load(Ordering::SeqCst) {
            return None;
        }
        let url = format!(
            "{}?client=gtx&sl=auto&tl={}&dt=t&q={}",
            GTX_BASE,
            lang,
            url_encode(text)
        );
        let mut wait = interval.max(Duration::from_millis(200));
        for attempt in 0..=MAX_RETRIES {
            match fetcher(&url) {
                Ok(v) => {
                    if let Some(t) = parse_gtx(&v) {
                        return Some(t);
                    }
                    return None; // 応答の形が違う場合は送り直しても無駄
                }
                Err(FetchError::Status(429)) => {
                    // レート制限: 以降は確実に失敗するので全体を打ち切る。
                    aborted.store(true, Ordering::SeqCst);
                    return None;
                }
                Err(FetchError::Transport(_)) | Err(FetchError::Status(500..=599)) => {
                    if attempt == MAX_RETRIES {
                        return None;
                    }
                    std::thread::sleep(wait);
                    wait *= 2;
                }
                Err(FetchError::Status(_)) => return None,
            }
        }
        None
    }

    /// 並行版: ワーカーが番号カウンタで仕事を取り合い、結果は入力順に返す。
    /// 送信開始の間隔は全体で共有し、直列と同じ間隔を保つ。
    /// レート制限に当たったら新規の着手は止め、完了分だけ返す
    /// (未着手の件は空文字のまま = 直列版の打ち切り時と同じ)。
    fn translate_all_parallel(&mut self, texts: &[String]) -> Vec<String> {
        let total = texts.iter().filter(|t| !t.trim().is_empty()).count();
        let mut results: Vec<String> = vec![String::new(); texts.len()];
        // 事前処理は直列と同じ: 空は飛ばし、キャッシュ命中はその場で返す。
        let mut jobs: Vec<Job> = Vec::new();
        for (i, t) in texts.iter().enumerate() {
            if t.trim().is_empty() {
                continue;
            }
            if let Some(hit) = self.cache.get(t) {
                self.cache_hits += 1;
                results[i] = hit.clone();
                continue;
            }
            jobs.push(Job {
                index: i,
                pieces: Self::build_pieces(t),
            });
        }
        if jobs.is_empty() {
            return results;
        }

        // ワーカー間で共有する状態。キャッシュは所有権ごと預けて、終わったら戻す。
        struct Shared {
            cache: Mutex<HashMap<String, String>>,
            translated: AtomicUsize,
            failed: AtomicUsize,
            done: AtomicUsize,
            last_start: Mutex<Option<Instant>>,
            print_lock: Mutex<()>,
            abort_printed: AtomicBool,
        }
        let shared = Shared {
            cache: Mutex::new(std::mem::take(&mut self.cache)),
            translated: AtomicUsize::new(0),
            failed: AtomicUsize::new(0),
            done: AtomicUsize::new(0),
            last_start: Mutex::new(None),
            print_lock: Mutex::new(()),
            abort_printed: AtomicBool::new(false),
        };
        let cursor = AtomicUsize::new(0);
        let results = Mutex::new(results);
        let shared_ref = &shared;
        let cursor_ref = &cursor;
        let results_ref = &results;
        let jobs_ref = &jobs;
        let lang: &str = &self.lang;
        let interval = self.interval;
        let fetcher = self.fetcher.clone();
        let fetcher_ref = &fetcher;
        let cache_path = self.cache_path.clone();
        let cache_path_ref = &cache_path;
        let aborted = &self.aborted;

        std::thread::scope(|s| {
            for _ in 0..self.jobs {
                s.spawn(move || loop {
                    if aborted.load(Ordering::SeqCst) {
                        break;
                    }
                    let k = cursor_ref.fetch_add(1, Ordering::SeqCst);
                    if k >= jobs_ref.len() {
                        break;
                    }
                    let job = &jobs_ref[k];
                    let mut out = String::new();
                    let mut ok = true;
                    'pieces: for piece in &job.pieces {
                        match piece {
                            Piece::Code(c) => out.push_str(c),
                            Piece::Prose {
                                lead,
                                chunks,
                                urls,
                                trail,
                            } => {
                                out.push_str(lead);
                                for (chunk, sep) in chunks {
                                    // 送信開始の間隔は全体で共有する。
                                    {
                                        let mut last = shared_ref.last_start.lock().unwrap();
                                        if let Some(prev) = *last {
                                            let elapsed = prev.elapsed();
                                            if elapsed < interval {
                                                std::thread::sleep(interval - elapsed);
                                            }
                                        }
                                        *last = Some(Instant::now());
                                    }
                                    match Self::translate_chunk_impl(
                                        lang, interval, fetcher_ref, aborted, chunk,
                                    ) {
                                        Some(t) => {
                                            let restored =
                                                if sentinels_present(chunk, &t, urls.len()) {
                                                    restore_urls(&t, urls)
                                                } else {
                                                    restore_urls(chunk, urls)
                                                };
                                            out.push_str(&restored);
                                            out.push_str(sep);
                                        }
                                        None => {
                                            ok = false;
                                            break 'pieces;
                                        }
                                    }
                                }
                                out.push_str(trail);
                            }
                        }
                    }
                    let done = shared_ref.done.fetch_add(1, Ordering::SeqCst) + 1;
                    if ok {
                        shared_ref.translated.fetch_add(1, Ordering::SeqCst);
                        {
                            let mut cache = shared_ref.cache.lock().unwrap();
                            cache.insert(texts[job.index].clone(), out.clone());
                            if let Some(path) = cache_path_ref {
                                append_cache_file(path, &texts[job.index], &out);
                            }
                        }
                        results_ref.lock().unwrap()[job.index] = out;
                    } else {
                        shared_ref.failed.fetch_add(1, Ordering::SeqCst);
                        if aborted.load(Ordering::SeqCst) {
                            if !shared_ref.abort_printed.swap(true, Ordering::SeqCst) {
                                let _g = shared_ref.print_lock.lock().unwrap();
                                eprintln!("[翻訳] レート制限 (429) のため翻訳を打ち切りました ({}/{} 件まで処理、残りは未翻訳)", done, total);
                            }
                        } else {
                            let _g = shared_ref.print_lock.lock().unwrap();
                            eprintln!("[翻訳] {}/{} 件目: 再試行{}回でも失敗、空で返します", done, total, MAX_RETRIES);
                        }
                    }
                    if done % 10 == 0 || done == total {
                        let _g = shared_ref.print_lock.lock().unwrap();
                        eprintln!(
                            "[翻訳] {}/{} 件 完了 (失敗 {} 件)",
                            done,
                            total,
                            shared_ref.failed.load(Ordering::SeqCst)
                        );
                    }
                });
            }
        });

        // 共有していた状態を自分に戻す。
        self.cache = shared.cache.into_inner().unwrap_or_default();
        self.translated += shared.translated.load(Ordering::SeqCst);
        self.failed += shared.failed.load(Ordering::SeqCst);
        results.into_inner().unwrap_or_default()
    }
}

/// キャッシュファイルの置き場所:
/// $XDG_CACHE_HOME/hn_rs/translate_<言語>.jsonl、無ければ ~/.cache/hn_rs/ 以下。
/// どちらも決まらない場合は None (キャッシュ無効)。
fn cache_file_path(lang: &str) -> Option<std::path::PathBuf> {
    let base = match std::env::var("XDG_CACHE_HOME") {
        Ok(d) if !d.is_empty() => std::path::PathBuf::from(d),
        _ => std::path::PathBuf::from(std::env::var("HOME").ok()?).join(".cache"),
    };
    let safe_lang: String = lang
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    Some(base.join("hn_rs").join(format!("translate_{}.jsonl", safe_lang)))
}

/// キャッシュファイル (JSONL: 1行に {"src": 原文, "dst": 訳文}) を読み込む。
/// 壊れた行は飛ばす。同じ原文が複数あれば後の行が勝つ。
fn load_cache_file(path: &std::path::Path, cache: &mut HashMap<String, String>) {
    let content = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return,
    };
    for line in content.lines() {
        if let Ok(v) = serde_json::from_str::<Value>(line) {
            if let (Some(src), Some(dst)) = (
                v.get("src").and_then(|x| x.as_str()),
                v.get("dst").and_then(|x| x.as_str()),
            ) {
                cache.insert(src.to_string(), dst.to_string());
            }
        }
    }
}

/// 訳せた1件をキャッシュファイルへ追記する。書けなくても本体は止めない。
fn append_cache_file(path: &std::path::Path, src: &str, dst: &str) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let line = serde_json::json!({"src": src, "dst": dst}).to_string();
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{}", line);
    }
}

/// テキストの部品: コードブロックか地の文か。
enum Segment {
    Code(String),
    Prose(String),
}

/// ``` フェンスの行を境に、コードと地の文へ切り分ける。
/// 部品を全部つなぐと元のテキストに exactly 戻る。
fn split_code_segments(text: &str) -> Vec<Segment> {
    let mut segments: Vec<Segment> = Vec::new();
    let mut in_code = false;
    let mut cur = String::new();
    let mut cur_is_code = false;
    for part in text.split_inclusive('\n') {
        let is_fence = part.trim() == "```";
        let line_is_code = in_code || is_fence;
        if is_fence {
            in_code = !in_code;
        }
        if line_is_code != cur_is_code && !cur.is_empty() {
            let done = std::mem::take(&mut cur);
            segments.push(if cur_is_code {
                Segment::Code(done)
            } else {
                Segment::Prose(done)
            });
        }
        cur_is_code = line_is_code;
        cur.push_str(part);
    }
    if !cur.is_empty() {
        segments.push(if cur_is_code {
            Segment::Code(cur)
        } else {
            Segment::Prose(cur)
        });
    }
    segments
}

/// 文の前後の改行を (lead, 中身, trail) に切り分ける。
/// gtx は前後の改行を落とすことがあるので、改行は送らず手元で付け直す。
/// これでコードブロック前後の段落の区切りが翻訳後も保たれる。
fn split_lead_trail(s: &str) -> (String, String, String) {
    let lead_len = s.len() - s.trim_start_matches('\n').len();
    let trail_len = s.len() - s.trim_end_matches('\n').len();
    if lead_len + trail_len >= s.len() {
        // 全部が改行 (または空)
        return (s.to_string(), String::new(), String::new());
    }
    (
        s[..lead_len].to_string(),
        s[lead_len..s.len() - trail_len].to_string(),
        s[s.len() - trail_len..].to_string(),
    )
}

/// URL の番兵: 私用領域 (Private Use Area) の文字で番号をはさむ。
/// どの言語でも意味を持たず実文に現れないため、翻訳でそのまま残ることが多い。
/// URL 本体は送らないので、番兵さえ残れば URL は壊れない。
fn sentinel(i: usize) -> String {
    format!("\u{E000}{}\u{E001}", i)
}

/// 中国語などへの翻訳で gtx が閉じ側を U+E000 に変えて返した場合の番兵の姿。
fn sentinel_mangled(i: usize) -> String {
    format!("\u{E000}{}\u{E000}", i)
}

/// 地の文の中の URL を番兵に置き換える。戻り値は (置換後の文, 元の URL の列)。
/// URL の終わりは空白か ) " < > ] ' まで。末尾の句読点 (. , ; : ! ?) は含めない。
fn protect_urls(text: &str) -> (String, Vec<String>) {
    let mut urls: Vec<String> = Vec::new();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    loop {
        let start = match (rest.find("http://"), rest.find("https://")) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        let mut end = after.len();
        for (i, ch) in after.char_indices() {
            if ch.is_whitespace() || matches!(ch, ')' | '"' | '<' | '>' | ']' | '\'') {
                end = i;
                break;
            }
        }
        let mut url = &after[..end];
        while let Some(stripped) =
            url.strip_suffix(|c: char| matches!(c, '.' | ',' | ';' | ':' | '!' | '?'))
        {
            url = stripped;
        }
        out.push_str(&sentinel(urls.len()));
        urls.push(url.to_string());
        rest = &after[url.len()..];
    }
    out.push_str(rest);
    (out, urls)
}

/// 番兵を元の URL に戻す。閉じ側が U+E000 に化けた姿も戻す。
fn restore_urls(text: &str, urls: &[String]) -> String {
    let mut out = text.to_string();
    for (i, u) in urls.iter().enumerate() {
        out = out.replace(&sentinel(i), u);
        out = out.replace(&sentinel_mangled(i), u);
    }
    out
}

/// 元のかけらにあった番兵が、訳文にも全部残っているか。
/// 閉じ側が U+E000 に化けた姿も「残っている」とみなす。
fn sentinels_present(original_chunk: &str, translated_chunk: &str, url_count: usize) -> bool {
    (0..url_count).all(|i| {
        !original_chunk.contains(&sentinel(i))
            || translated_chunk.contains(&sentinel(i))
            || translated_chunk.contains(&sentinel_mangled(i))
    })
}

/// gtx の応答から訳文を取り出す: data[0] の各要素の [0] を連結する。
fn parse_gtx(v: &Value) -> Option<String> {
    let arr = v.get(0)?.as_array()?;
    let mut out = String::new();
    for item in arr {
        if let Some(s) = item.get(0).and_then(|x| x.as_str()) {
            out.push_str(s);
        }
    }
    Some(out)
}

/// URL エンコード後の長さ (バイト数)。url_encode と同じ規則:
/// 英数字と -_.~ は1、それ以外は %XX の3。
fn encoded_len(s: &str) -> usize {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => 1,
            _ => 3,
        })
        .sum()
}

/// 長い文を、エンコード後の長さが ENCODED_LIMIT 以下になるかけらに分ける。
/// まず段落 (\n\n) で分け、それでも長い段落は文末 (. ! ?) で、それも無ければ
/// 文字の切れ目で切る。各かけらには「後ろに付ける区切り」を持たせる。
fn split_chunks(text: &str) -> Vec<(String, String)> {
    if encoded_len(text) <= ENCODED_LIMIT {
        return vec![(text.to_string(), String::new())];
    }
    let mut chunks: Vec<(String, String)> = Vec::new();
    let paragraphs: Vec<&str> = text.split("\n\n").collect();
    for (pi, para) in paragraphs.iter().enumerate() {
        let sep_after = if pi + 1 < paragraphs.len() {
            "\n\n"
        } else {
            ""
        };
        if encoded_len(para) <= ENCODED_LIMIT {
            chunks.push((para.to_string(), sep_after.to_string()));
            continue;
        }
        // 段落が長い: 文単位にまとめて ENCODED_LIMIT ごとに詰める
        let mut cur = String::new();
        for sentence in split_sentences(para) {
            if encoded_len(&cur) + encoded_len(&sentence) > ENCODED_LIMIT && !cur.is_empty() {
                chunks.push((std::mem::take(&mut cur), String::new()));
            }
            if encoded_len(&sentence) > ENCODED_LIMIT {
                // 文自体が長い: エンコード後の長さが収まる文字の切れ目で切る
                let mut rest = sentence.as_str();
                while encoded_len(rest) > ENCODED_LIMIT {
                    let cut = cut_at_encoded_limit(rest);
                    chunks.push((rest[..cut].to_string(), String::new()));
                    rest = &rest[cut..];
                }
                cur.push_str(rest);
            } else {
                cur.push_str(&sentence);
            }
        }
        if !cur.is_empty() {
            chunks.push((cur, sep_after.to_string()));
        } else if let Some(last) = chunks.last_mut() {
            last.1 = sep_after.to_string();
        }
    }
    chunks
}

/// エンコード後の長さが ENCODED_LIMIT 以下になる、最大の文字境界の位置 (バイト)。
fn cut_at_encoded_limit(s: &str) -> usize {
    let mut len = 0usize;
    let mut cut = 0usize;
    for (i, ch) in s.char_indices() {
        let mut buf = [0u8; 4];
        let clen = encoded_len(ch.encode_utf8(&mut buf));
        if len + clen > ENCODED_LIMIT {
            break;
        }
        len += clen;
        cut = i + ch.len_utf8();
    }
    if cut == 0 {
        // 1文字も入らないことはないはずだが、無限ループ防止に最初の文字は取る
        s.chars().next().map(|c| c.len_utf8()).unwrap_or(s.len())
    } else {
        cut
    }
}

/// 文末記号 (. ! ? と日本語の 。！？) の後ろで切る。区切り自体は前の文に残す。
fn split_sentences(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        cur.push(c);
        if matches!(c, '.' | '!' | '?' | '。' | '！' | '？') {
            // 後ろの空白は次の文の頭ではなく区切りとしてここに含める
            while let Some(&n) = chars.peek() {
                if n == ' ' || n == '\n' {
                    cur.push(chars.next().unwrap());
                } else {
                    break;
                }
            }
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// api.rs と同じ最小限の URL エンコード (クエリ値用)。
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_gtx_joins_segments() {
        let v = json!([[["訳文その1", "src1"], ["訳文その2", "src2"]], null, "en"]);
        assert_eq!(parse_gtx(&v).unwrap(), "訳文その1訳文その2");
    }

    /// テスト用の偽 gtx: URL の q= を取り出して "[訳] " を付けて返す送信係。
    fn fake_echo_fetcher() -> Fetcher {
        Arc::new(|url: &str| {
            let q = url.split("&q=").nth(1).unwrap_or("");
            let text = percent_decode(q);
            Ok(json!([[[format!("[訳] {}", text), "src"]], null, "en"]))
        })
    }

    fn percent_decode(s: &str) -> String {
        let bytes = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("00");
                out.push(u8::from_str_radix(hex, 16).unwrap_or(0));
                i += 3;
            } else {
                out.push(bytes[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap_or_default()
    }

    fn test_translator(jobs: usize, fetcher: Fetcher) -> Translator {
        Translator::new("en", 0.0, false)
            .with_jobs(jobs)
            .with_fetcher(fetcher)
    }

    #[test]
    fn jobs_clamped_to_1_to_2() {
        assert_eq!(Translator::new("en", 0.0, false).jobs, 1);
        assert_eq!(Translator::new("en", 0.0, false).with_jobs(5).jobs, 2);
        assert_eq!(Translator::new("en", 0.0, false).with_jobs(0).jobs, 1);
        assert_eq!(Translator::new("en", 0.0, false).with_jobs(2).jobs, 2);
    }

    #[test]
    fn parallel_results_in_input_order() {
        let mut tr = test_translator(2, fake_echo_fetcher());
        let texts: Vec<String> = (1..=6).map(|n| format!("文その{}", n)).collect();
        let results = tr.translate_all(&texts);
        let expected: Vec<String> = texts.iter().map(|t| format!("[訳] {}", t)).collect();
        assert_eq!(results, expected);
        assert_eq!(tr.translated, 6);
        assert_eq!(tr.failed, 0);
    }

    #[test]
    fn parallel_max_concurrency_is_two() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_seen = Arc::new(AtomicUsize::new(0));
        let inf = in_flight.clone();
        let maxs = max_seen.clone();
        let fetcher: Fetcher = Arc::new(move |url: &str| {
            let now = inf.fetch_add(1, Ordering::SeqCst) + 1;
            maxs.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(50));
            inf.fetch_sub(1, Ordering::SeqCst);
            let q = url.split("&q=").nth(1).unwrap_or("");
            Ok(json!([[[format!("[訳] {}", percent_decode(q)), "src"]], null, "en"]))
        });
        let mut tr = test_translator(2, fetcher);
        let texts: Vec<String> = (1..=6).map(|n| format!("文その{}", n)).collect();
        let results = tr.translate_all(&texts);
        assert!(results.iter().all(|r| r.starts_with("[訳] ")));
        assert_eq!(max_seen.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn parallel_rate_limit_aborts_with_partial_results() {
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let fetcher: Fetcher = Arc::new(move |_url: &str| {
            c.fetch_add(1, Ordering::SeqCst);
            Err(FetchError::Status(429))
        });
        let mut tr = test_translator(2, fetcher);
        let texts: Vec<String> = (1..=4).map(|n| format!("文その{}", n)).collect();
        let results = tr.translate_all(&texts);
        assert!(results.iter().all(|r| r.is_empty()));
        assert_eq!(tr.translated, 0);
        assert!(tr.aborted.load(Ordering::SeqCst));
        // 同時実行中の分までで打ち止めになる (全件は送らない)
        assert!(calls.load(Ordering::SeqCst) <= 2);
    }

    #[test]
    fn parallel_content_failure_isolated_to_that_item() {
        let fetcher: Fetcher = Arc::new(|url: &str| {
            let q = percent_decode(url.split("&q=").nth(1).unwrap_or(""));
            if q.contains("ダメ") {
                return Err(FetchError::Status(400));
            }
            Ok(json!([[[format!("[訳] {}", q), "src"]], null, "en"]))
        });
        let mut tr = test_translator(2, fetcher);
        let texts: Vec<String> = vec![
            "良い文".to_string(),
            "ダメな文".to_string(),
            "別の良い文".to_string(),
        ];
        let results = tr.translate_all(&texts);
        assert_eq!(results[0], "[訳] 良い文");
        assert_eq!(results[1], "");
        assert_eq!(results[2], "[訳] 別の良い文");
        assert_eq!(tr.failed, 1);
        assert!(!tr.aborted.load(Ordering::SeqCst));
    }

    #[test]
    fn short_text_single_chunk() {
        let chunks = split_chunks("hello world");
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].0, "hello world");
    }

    #[test]
    fn long_text_split_and_rejoinable() {
        let para = "a".repeat(2000);
        let text = format!("{}\n\n{}", para, "b".repeat(2000));
        let chunks = split_chunks(&text);
        assert!(chunks.len() >= 2);
        for (c, _) in &chunks {
            assert!(encoded_len(c) <= ENCODED_LIMIT);
        }
        let joined: String = chunks.iter().map(|(c, s)| format!("{}{}", c, s)).collect();
        assert_eq!(joined, text);
    }

    #[test]
    fn encoded_len_counts_percent_encoding() {
        assert_eq!(encoded_len("a"), 1);
        assert_eq!(encoded_len(" "), 3);
        // 日本語1文字は UTF-8 で3バイト、各バイトが %XX になるので9
        assert_eq!(encoded_len("あ"), 9);
        assert_eq!(encoded_len("あ"), url_encode("あ").len());
    }

    #[test]
    fn japanese_long_text_split_by_encoded_length() {
        // 1200字の日本語はエンコードすると約10800文字になり、分割が必要
        let text = "あ".repeat(1200);
        assert!(encoded_len(&text) > ENCODED_LIMIT);
        let chunks = split_chunks(&text);
        assert!(chunks.len() >= 4);
        for (c, _) in &chunks {
            assert!(encoded_len(c) <= ENCODED_LIMIT);
            // 1件あたり最大でも333文字 (3000 / 9)
            assert!(c.chars().count() <= 333);
        }
        let joined: String = chunks.iter().map(|(c, s)| format!("{}{}", c, s)).collect();
        assert_eq!(joined, text);
    }

    #[test]
    fn japanese_short_text_not_split() {
        // 300字の日本語 (エンコード後2700) は1件に収まる
        let text = "あ".repeat(300);
        let chunks = split_chunks(&text);
        assert_eq!(chunks.len(), 1);
    }

    #[test]
    fn cache_file_round_trip_and_bad_lines() {
        let dir = std::env::temp_dir().join(format!("hn_rs_test_{}", std::process::id()));
        let path = dir.join("translate_ja.jsonl");
        append_cache_file(&path, "hello", "こんにちは");
        append_cache_file(&path, "multi\nline", "複数\n行");
        // 壊れた行を混ぜても読み込みで飛ばされること
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(f, "this is not json").unwrap();
        writeln!(f, "{{\"src\": 42}}").unwrap();
        drop(f);

        let mut cache = HashMap::new();
        load_cache_file(&path, &mut cache);
        assert_eq!(cache.get("hello").map(|s| s.as_str()), Some("こんにちは"));
        assert_eq!(cache.get("multi\nline").map(|s| s.as_str()), Some("複数\n行"));
        assert_eq!(cache.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn code_segments_split_and_rejoin() {
        let text = "before\n\n```\nlet x = 1;\n```\n\nafter";
        let segs = split_code_segments(text);
        assert_eq!(segs.len(), 3);
        let joined: String = segs
            .iter()
            .map(|s| match s {
                Segment::Code(c) => c.as_str(),
                Segment::Prose(p) => p.as_str(),
            })
            .collect();
        assert_eq!(joined, text);
        match &segs[1] {
            Segment::Code(c) => assert!(c.contains("let x = 1;")),
            _ => panic!("真ん中はコードのはず"),
        }
    }

    #[test]
    fn protect_and_restore_urls() {
        let text = "see https://example.com/a?b=1 and this (https://x.org/p). Also http://y.net/z, ok";
        let (protected, urls) = protect_urls(text);
        assert_eq!(
            urls,
            vec![
                "https://example.com/a?b=1".to_string(),
                "https://x.org/p".to_string(),
                "http://y.net/z".to_string()
            ]
        );
        assert!(!protected.contains("example.com"));
        assert!(protected.contains(&sentinel(0)));
        assert!(protected.contains(&sentinel(2)));
        // 末尾の句読点は URL の外に残る
        assert!(protected.contains(")."));
        assert_eq!(restore_urls(&protected, &urls), text);
        // 番兵が消えた訳文は不採用にできる
        assert!(sentinels_present(&protected, &protected, urls.len()));
        assert!(!sentinels_present(&protected, "番兵なしの訳文", urls.len()));
    }

    #[test]
    fn sentinel_mangled_closing_still_restores() {
        // 中国語訳で実際に起きる化け: 閉じ側の U+E001 が U+E000 になって返る
        let text = "see https://example.com/a ok";
        let (protected, urls) = protect_urls(text);
        let mangled = protected.replace('\u{E001}', "\u{E000}");
        assert!(sentinels_present(&protected, &mangled, urls.len()));
        assert_eq!(restore_urls(&mangled, &urls), text);
    }

    #[test]
    fn lead_trail_split() {
        assert_eq!(
            split_lead_trail("\n\nhello\n\n"),
            ("\n\n".to_string(), "hello".to_string(), "\n\n".to_string())
        );
        assert_eq!(
            split_lead_trail("hello"),
            ("".to_string(), "hello".to_string(), "".to_string())
        );
        // 改行だけの部品は中身が空になり、送られない
        let (lead, core, trail) = split_lead_trail("\n\n");
        assert_eq!(lead, "\n\n");
        assert!(core.is_empty());
        assert!(trail.is_empty());
    }
}
