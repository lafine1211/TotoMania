//! 通知の送り先(Telegram・LINE・Webhook)と、届かなかった通知の再送。RoamSwitch Server と同じ仕組み。
//!
//! - 送るのは、ふつうの `curl`。秘密(トークン、URL)は引数に置かず、curl の設定として標準入力で渡す。
//! - 結果は HTTP の状態で決める。2xx は送信済み。408・429・5xx・curl の失敗・応答なしは、あとで再送する。
//!   ほかの 4xx は、何度送っても変わらないので、再送せずに捨てて、数える。
//! - その場で最大 3 回(1 秒、5 秒あけて)試し、届かなかった通知はファイルに残して、300 秒から 3600 秒まで間隔を倍にしながら
//!   (±25% ずらす)再送する。24 時間か 36 回で終わり。再送の文面には「【遅延送信】」を付ける。
//! - 送信中の通知も、結果が決まるまでファイルに残す。落ちたあとの起動で、60 秒より古い送信中の通知は、重複するかもしれないものとして再送する。
//! - ファイルは 50 件まで(あふれたら古いものから押し出す)。押し出した通知、24 時間たっても送れなかった通知、拒否された通知は数えて、
//!   そのチャンネルが回復したら「N 件を T1 から T2 の間に送れなかった」と 1 通だけ知らせる。
//! - 送る前に文面をきれいにする。制御文字・ANSI エスケープ・双方向制御文字を除き、題名は 1 行、Telegram は 4096 字、LINE は 5000 字(UTF-16)に収める。
//!   Webhook の `text` は、`<!` を除いて `&` `<` `>` をエンティティにする。
//! - Webhook の送り先が内部のアドレス(ループバック・プライベート・リンクローカル・CGNAT など)を指すときは、既定で送らない。
//!   LAN の送り先は `webhook_allow_addresses` に足す。名前を引いたアドレスは、curl の設定に固定する。

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};

pub const MAX_PENDING: usize = 50;
pub const MAX_AGE_SECS: i64 = 24 * 3600;
pub const MAX_ATTEMPTS: u32 = 36;
pub const RETRY_BASE_SECS: u64 = 300;
pub const RETRY_CAP_SECS: u64 = 3600;
pub const RETRY_JITTER: f64 = 0.25;
pub const BACKOFF_SECS: [u64; 2] = [1, 5];
pub const INFLIGHT_STALE_SECS: i64 = 60;
pub const TELEGRAM_LIMIT_UNITS: usize = 4000;
pub const LINE_LIMIT_UNITS: usize = 4800;
pub const WEBHOOK_TEXT_MAX_BYTES: usize = 4000;
const DISCORD_CONTENT_MAX_CHARS: usize = 2000;
pub const DELAYED_PREFIX: &str = "【遅延送信】\n";

// ---------- 設定 ----------

/// 通知の設定(設定の画面で入れる。`~/.config/totomania/notify.json`、権限 0600)。空の欄は、その送り先を使わない。
#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct Config {
    #[serde(default)]
    pub telegram_token: String,
    #[serde(default)]
    pub telegram_chat_id: String,
    #[serde(default)]
    pub line_token: String,
    #[serde(default)]
    pub line_user_id: String,
    #[serde(default)]
    pub webhook_url: String,
    /// "auto"(ntfy の URL は文字だけ、ほかは JSON)・"json"・"text"。
    #[serde(default)]
    pub webhook_format: String,
    /// 内部のアドレスでも送ってよい送り先(IP か CIDR のリスト)。
    #[serde(default)]
    pub webhook_allow_addresses: Vec<String>,
}

pub fn config_path() -> PathBuf {
    crate::home_dir().join(".config/totomania/notify.json")
}

fn pending_path() -> PathBuf {
    crate::home_dir().join(".config/totomania/pending_deliveries.json")
}

fn ledger_path() -> PathBuf {
    crate::home_dir().join(".config/totomania/notify_drops.json")
}

impl Config {
    pub fn load() -> Config {
        std::fs::read(config_path()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        write_private(&config_path(), serde_json::to_string_pretty(self).unwrap_or_default().as_bytes())
    }

    /// 使う送り先(トークンと宛先がそろっているものだけ)。
    pub fn channels(&self) -> Vec<Channel> {
        let mut v = vec![];
        if !self.telegram_token.is_empty() && !self.telegram_chat_id.is_empty() {
            v.push(Channel::Telegram { token: self.telegram_token.clone(), chat_id: self.telegram_chat_id.clone() });
        }
        if !self.line_token.is_empty() && !self.line_user_id.is_empty() {
            v.push(Channel::Line { token: self.line_token.clone(), user_id: self.line_user_id.clone() });
        }
        if !self.webhook_url.is_empty() {
            v.push(Channel::Webhook { url: self.webhook_url.clone(), format: self.webhook_format.clone(), allow: self.webhook_allow_addresses.clone() });
        }
        v
    }
}

/// 0600 で書く(同じフォルダに書いてから置き換える)。
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

// ---------- 送り先と、その 1 回の送信 ----------

#[derive(Debug, Clone, PartialEq)]
pub enum Channel {
    Telegram { token: String, chat_id: String },
    Line { token: String, user_id: String },
    Webhook { url: String, format: String, allow: Vec<String> },
}

impl Channel {
    pub fn name(&self) -> &'static str {
        match self {
            Channel::Telegram { .. } => "telegram",
            Channel::Line { .. } => "line",
            Channel::Webhook { .. } => "webhook",
        }
    }

    fn secrets(&self) -> Vec<&str> {
        match self {
            Channel::Telegram { token, chat_id } => vec![token, chat_id],
            Channel::Line { token, user_id } => vec![token, user_id],
            Channel::Webhook { url, .. } => vec![url],
        }
    }
}

/// 画面に出す送り先の名前。
pub fn label(name: &str) -> &'static str {
    match name {
        "telegram" => "Telegram",
        "line" => "LINE",
        _ => "Webhook",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    /// あとで再送する。秘密を含まない短い理由。
    Retry(String),
    /// 何度送っても変わらない。
    Permanent(String),
}

/// ログや画面に出す文から、秘密を隠す。300 字まで。
pub fn redact(text: &str, secrets: &[&str]) -> String {
    let mut t = text.to_string();
    for s in secrets {
        if s.len() >= 4 {
            t = t.replace(s, "***");
        }
    }
    t = mask_after(&t, "api.telegram.org/bot", &['/', ' ', '"', '\'', '\n']);
    t = mask_after(&t, "Bearer ", &[' ', '"', '\'', '\n']);
    t.chars().take(300).collect()
}

fn mask_after(text: &str, marker: &str, stops: &[char]) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(marker) {
        let (head, tail) = rest.split_at(i + marker.len());
        out.push_str(head);
        let end = tail.find(|c| stops.contains(&c)).unwrap_or(tail.len());
        if end > 0 {
            out.push_str("***");
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

/// curl の設定の 1 行の値を、引用符でくくる。
fn quote(v: &str) -> String {
    let mut out = String::with_capacity(v.len() + 2);
    out.push('"');
    for c in v.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0B}' => out.push_str("\\v"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// POST の curl の設定。http と https だけ(リダイレクトは追わない)。
fn post_config(url: &str, directives: &[(&str, String)]) -> String {
    let mut cfg = format!("request = \"POST\"\nproto = \"=http,https\"\nurl = {}\n", quote(url));
    for (k, v) in directives {
        cfg.push_str(&format!("{k} = {}\n", quote(v)));
    }
    cfg
}

fn write_out() -> (&'static str, String) {
    ("write-out", "\n%{http_code}".to_string())
}

pub fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// `max_units` に収まるときはそのまま。超えるときは、文字の切れ目で切って、何文字省いたかを `\n…(+N)` で添える。
pub fn fit_to_limit(text: &str, max_units: usize) -> String {
    if utf16_len(text) <= max_units {
        return text.to_string();
    }
    let budget = max_units.saturating_sub(12);
    let (mut out, mut used, mut kept) = (String::new(), 0usize, 0usize);
    for c in text.chars() {
        let u = c.len_utf16();
        if used + u > budget {
            break;
        }
        out.push(c);
        used += u;
        kept += 1;
    }
    out.push_str(&format!("\n…(+{})", text.chars().count() - kept));
    out
}

/// UTF-8 で `max_bytes` 以内に収める。超えるときは、入る最後の改行で(なければ文字の切れ目で)切って、`…` で終える。
pub fn fit_to_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let room = max_bytes.saturating_sub('…'.len_utf8());
    let mut cut = room;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let head = &text[..cut];
    let head = head.rfind('\n').map(|i| &head[..i]).filter(|h| !h.is_empty()).unwrap_or(head);
    format!("{head}…")
}

/// Slack の書式で `<!channel` などが働かないよう、`<!` を除いて `& < >` をエンティティにする。
pub fn slack_escape(text: &str) -> String {
    text.replace("<!", "").replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn discord_content(text: &str) -> String {
    if text.chars().count() <= DISCORD_CONTENT_MAX_CHARS {
        return text.to_string();
    }
    let mut cut: String = text.chars().take(DISCORD_CONTENT_MAX_CHARS - 1).collect();
    cut.push('…');
    cut
}

fn webhook_payload(text: &str) -> String {
    serde_json::json!({
        "text": slack_escape(text),
        "content": discord_content(text),
        "allowed_mentions": {"parse": []},
        "source": "totomania",
    })
    .to_string()
}

/// ntfy のサーバーか(ntfy.sh、または名前のどこかが ntfy)。
fn is_ntfy_url(url: &str) -> bool {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map(|(_, h)| h).unwrap_or(host);
    let host = host.split(':').next().unwrap_or("").to_ascii_lowercase();
    host == "ntfy.sh" || host.ends_with(".ntfy.sh") || host.split(['.', '-']).any(|l| l == "ntfy")
}

/// Webhook の本文を、文字だけにするか。`auto` は、ntfy の URL だけ文字だけ(ntfy は本文をそのまま出す)。
fn webhook_is_text(format: &str, url: &str) -> bool {
    match format.trim().to_ascii_lowercase().as_str() {
        "text" => true,
        "json" => false,
        _ => is_ntfy_url(url),
    }
}

/// 文面をきれいにする: 制御文字・ANSI エスケープ・双方向制御文字を除く。
pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            // ESC [ ... 終端(@ から ~)まで
            if it.peek() == Some(&'[') {
                it.next();
                for d in it.by_ref() {
                    if ('@'..='~').contains(&d) {
                        break;
                    }
                }
            }
            continue;
        }
        let bidi = matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
        if bidi || (c.is_control() && c != '\n') {
            continue;
        }
        out.push(c);
    }
    out
}

/// 題名と本文から、送る文面を作る。題名は 1 行。
pub fn alert_text(title: &str, message: &str) -> String {
    let title = clean(title).split_whitespace().collect::<Vec<_>>().join(" ");
    let message = clean(message);
    let message = message.trim();
    if message.is_empty() {
        title
    } else {
        format!("{title}\n{message}")
    }
}

// ---------- Webhook の送り先の確認 ----------

/// 内部のアドレスの種類(なければ None)。
fn internal_kind(ip: IpAddr) -> Option<&'static str> {
    match ip {
        IpAddr::V4(a) => internal_v4(a),
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return internal_v4(v4);
            }
            let s = a.segments();
            if a.is_unspecified() {
                Some("未指定")
            } else if a.is_loopback() {
                Some("ループバック")
            } else if a.is_multicast() {
                Some("マルチキャスト")
            } else if s[0] & 0xfe00 == 0xfc00 {
                Some("ユニークローカル")
            } else if s[0] & 0xffc0 == 0xfe80 {
                Some("リンクローカル")
            } else {
                None
            }
        }
    }
}

fn internal_v4(a: Ipv4Addr) -> Option<&'static str> {
    let o = a.octets();
    if a.is_unspecified() {
        Some("未指定")
    } else if a.is_loopback() {
        Some("ループバック")
    } else if a.is_private() {
        Some("プライベート")
    } else if a.is_link_local() {
        Some("リンクローカル(クラウドのメタデータを含む)")
    } else if o[0] == 100 && (64..128).contains(&o[1]) {
        Some("CGNAT")
    } else if a.is_multicast() {
        Some("マルチキャスト")
    } else if a.is_broadcast() || o[0] >= 240 {
        Some("予約")
    } else {
        None
    }
}

fn parse_cidr(s: &str) -> Option<(IpAddr, u8)> {
    let s = s.trim();
    let (ip, bits) = match s.split_once('/') {
        Some((a, b)) => (a.trim().parse::<IpAddr>().ok()?, Some(b.trim().parse::<u8>().ok()?)),
        None => (s.parse::<IpAddr>().ok()?, None),
    };
    let max = if ip.is_ipv4() { 32 } else { 128 };
    let bits = bits.unwrap_or(max);
    (bits <= max).then_some((ip, bits))
}

fn to_u128(ip: IpAddr) -> (u128, u8) {
    match ip {
        IpAddr::V4(a) => (u32::from(a) as u128, 32),
        IpAddr::V6(a) => (u128::from(a), 128),
    }
}

fn allowed(ip: IpAddr, allow: &[String]) -> bool {
    allow.iter().filter_map(|c| parse_cidr(c)).any(|(net, bits)| {
        let (a, w1) = to_u128(ip);
        let (b, w2) = to_u128(net);
        if w1 != w2 {
            return false;
        }
        if bits == 0 {
            return true;
        }
        let shift = (w1 - bits) as u32;
        (a >> shift) == (b >> shift)
    })
}

/// URL を確かめて、curl の設定に足す行(名前を引いたアドレスの固定)を返す。内部のアドレスを指すときは、理由を返す。
fn guard_url(url: &str, allow: &[String]) -> Result<Option<String>, String> {
    let (scheme_port, rest) = if let Some(r) = url.strip_prefix("https://") {
        (443u16, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (80u16, r)
    } else {
        return Err("Webhook の URL は http:// か https:// で始めます".into());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.contains('@') {
        return Err("Webhook の URL に、ユーザー名やパスワードは入れられません".into());
    }
    let (host, port) = if let Some(r) = authority.strip_prefix('[') {
        let (h, after) = r.split_once(']').ok_or("Webhook の URL のホストが読めません")?;
        (h.to_string(), after.strip_prefix(':').and_then(|p| p.parse().ok()).unwrap_or(scheme_port))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().map_err(|_| "Webhook の URL のポートが読めません".to_string())?),
            None => (authority.to_string(), scheme_port),
        }
    };
    if host.is_empty() {
        return Err("Webhook の URL にホストがありません".into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match internal_kind(ip) {
            Some(kind) if !allowed(ip, allow) => Err(refusal(&host, &ip.to_string(), kind)),
            _ => Ok(None),
        };
    }
    let addrs: Vec<IpAddr> = (host.as_str(), port).to_socket_addrs().map_err(|_| format!("Webhook のホスト {host} の名前が引けません"))?.map(|a| a.ip()).collect();
    if addrs.is_empty() {
        return Err(format!("Webhook のホスト {host} の名前が引けません"));
    }
    for ip in &addrs {
        if let Some(kind) = internal_kind(*ip) {
            if !allowed(*ip, allow) {
                return Err(refusal(&host, &ip.to_string(), kind));
            }
        }
    }
    let list = addrs.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(",");
    Ok(Some(format!("{host}:{port}:{list}")))
}

fn refusal(host: &str, addr: &str, kind: &str) -> String {
    format!("Webhook の送り先 {host}({addr}、{kind})は、内部のアドレスなので送りません。LAN の送り先は、notify.json の webhook_allow_addresses に足します")
}

/// `channel` に `text` を送る curl の設定と、ログから隠す秘密。送れない設定(内部のアドレスなど)は理由。
pub fn config_for(channel: &Channel, text: &str) -> Result<String, String> {
    match channel {
        Channel::Telegram { token, chat_id } => {
            let text = fit_to_limit(text, TELEGRAM_LIMIT_UNITS);
            Ok(post_config(
                &format!("https://api.telegram.org/bot{token}/sendMessage"),
                &[("data", format!("chat_id={chat_id}")), ("data-urlencode", format!("text={text}")), write_out()],
            ))
        }
        Channel::Line { token, user_id } => {
            let text = fit_to_limit(text, LINE_LIMIT_UNITS);
            let payload = serde_json::json!({"to": user_id, "messages": [{"type": "text", "text": text}]}).to_string();
            Ok(post_config(
                "https://api.line.me/v2/bot/message/push",
                &[("header", format!("Authorization: Bearer {token}")), ("header", "Content-Type: application/json".to_string()), ("data", payload), write_out()],
            ))
        }
        Channel::Webhook { url, format, allow } => {
            let pin = guard_url(url, allow)?;
            // `data-raw`: 文面が `@` で始まっても、curl がファイルとして読まないように
            let (ctype, key, payload) = if webhook_is_text(format, url) {
                ("text/plain; charset=utf-8", "data-raw", fit_to_bytes(text, WEBHOOK_TEXT_MAX_BYTES))
            } else {
                ("application/json", "data", webhook_payload(text))
            };
            let mut d = vec![("header", format!("Content-Type: {ctype}")), (key, payload), write_out()];
            if let Some(p) = pin {
                d.push(("resolve", p));
            }
            Ok(post_config(url, &d))
        }
    }
}

/// curl の結果の意味。
pub fn classify(result: &std::io::Result<std::process::Output>, secrets: &[&str]) -> Outcome {
    let out = match result {
        Ok(o) => o,
        Err(e) => return Outcome::Retry(redact(&format!("curl を動かせません: {e}"), secrets)),
    };
    if !out.status.success() {
        let code = out.status.code().map_or("signal".to_string(), |c| c.to_string());
        return Outcome::Retry(format!("curl exit {code}"));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let code: Option<u16> = stdout.lines().last().and_then(|l| l.trim().parse().ok());
    let why = |c: u16| {
        let body = match stdout.trim_end().rsplit_once('\n') {
            Some((b, _)) => b.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect::<String>(),
            None => String::new(),
        };
        if body.is_empty() {
            format!("http {c}")
        } else {
            redact(&format!("http {c}: {body}"), secrets)
        }
    };
    match code {
        Some(200..=299) => Outcome::Sent,
        Some(c @ (408 | 429 | 500..=599)) => Outcome::Retry(why(c)),
        Some(0) => Outcome::Retry("応答がありません".to_string()),
        Some(c @ 400..=499) => Outcome::Permanent(why(c)),
        Some(c) => Outcome::Retry(why(c)),
        None => Outcome::Retry("状態が読めません".to_string()),
    }
}

/// 1 回送る(本物の curl)。
pub fn send_once(channel: &Channel, text: &str) -> Outcome {
    let cfg = match config_for(channel, text) {
        Ok(c) => c,
        Err(e) => return Outcome::Permanent(e),
    };
    let secrets = channel.secrets();
    let run = (|| -> std::io::Result<std::process::Output> {
        let mut child = std::process::Command::new("curl")
            .args(["-s", "-m", "15", "--config", "-"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(cfg.as_bytes())?;
        }
        child.wait_with_output()
    })();
    classify(&run, &secrets)
}

// ---------- 再送の待ち行列と、送れなかった数 ----------

/// 次の再送までの秒数。`failures` 回目(1 から)の失敗のあと: 300、600、1200、2400、3600。`unit`(0〜1)で ±25% ずらす。
pub fn retry_delay_secs(failures: u32, unit: f64) -> i64 {
    let k = failures.clamp(1, 30);
    let base = (RETRY_BASE_SECS << (k - 1).min(20)).min(RETRY_CAP_SECS) as f64;
    let u = if unit.is_finite() { unit.clamp(0.0, 1.0) } else { 0.5 };
    (base * (1.0 - RETRY_JITTER + 2.0 * RETRY_JITTER * u)).round() as i64
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Pending {
    pub id: u64,
    pub channel: String,
    pub text: String,
    pub created: i64,
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub next_at: i64,
    /// 送信中の印(その時刻から)。0 は、送信中ではない。
    #[serde(default)]
    pub inflight: i64,
    #[serde(default)]
    pub reason: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Drops {
    pub count: u32,
    pub first: i64,
    pub last: i64,
}

type Ledger = BTreeMap<String, Drops>;

pub struct Store {
    pub queue: PathBuf,
    pub ledger: PathBuf,
}

impl Store {
    pub fn standard() -> Store {
        Store { queue: pending_path(), ledger: ledger_path() }
    }

    fn read_queue(&self) -> Vec<Pending> {
        match std::fs::read(&self.queue) {
            Ok(b) => match serde_json::from_slice(&b) {
                Ok(v) => v,
                Err(_) => {
                    // 壊れているときは、空とは見なさずに脇へ退避する
                    let aside = self.queue.with_extension(format!("corrupt-{}", now_epoch()));
                    let _ = std::fs::rename(&self.queue, aside);
                    vec![]
                }
            },
            Err(_) => vec![],
        }
    }

    fn write_queue(&self, q: &[Pending]) {
        let _ = write_private(&self.queue, serde_json::to_string(q).unwrap_or_default().as_bytes());
    }

    fn read_ledger(&self) -> Ledger {
        std::fs::read(&self.ledger).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn write_ledger(&self, l: &Ledger) {
        if l.is_empty() {
            let _ = std::fs::remove_file(&self.ledger);
        } else {
            let _ = write_private(&self.ledger, serde_json::to_string(l).unwrap_or_default().as_bytes());
        }
    }

    #[cfg(test)]
    pub fn pending(&self) -> Vec<Pending> {
        self.read_queue()
    }

    fn drop_note(&self, channel: &str, now: i64) {
        let mut l = self.read_ledger();
        let e = l.entry(channel.to_string()).or_insert(Drops { count: 0, first: now, last: now });
        e.count += 1;
        e.last = now;
        self.write_ledger(&l);
    }

    /// 送信中の印をつけて、キューに入れる(あふれたら、古いものを押し出して数える)。
    fn enqueue(&self, mut p: Pending, now: i64) {
        let mut q = self.read_queue();
        p.inflight = now;
        q.push(p);
        while q.len() > MAX_PENDING {
            let old = q.remove(0);
            self.drop_note(&old.channel, now);
        }
        self.write_queue(&q);
    }

    fn remove(&self, id: u64) {
        let mut q = self.read_queue();
        q.retain(|p| p.id != id);
        self.write_queue(&q);
    }

    fn update(&self, id: u64, f: impl FnOnce(&mut Pending)) {
        let mut q = self.read_queue();
        if let Some(p) = q.iter_mut().find(|p| p.id == id) {
            f(p);
        }
        self.write_queue(&q);
    }
}

pub fn now_epoch() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// 日本時間の「月/日 時:分」。
pub fn jst_label(epoch: i64) -> String {
    let t = epoch + 9 * 3600;
    let (days, sod) = (t.div_euclid(86400), t.rem_euclid(86400));
    // 1970-01-01 からの日数を、年月日にする
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let _ = (era, yoe);
    format!("{:02}/{:02} {:02}:{:02}", m, d, sod / 3600, sod / 60 % 60)
}

/// 送れなかった通知を知らせる文。
pub fn loss_notice(d: &Drops) -> String {
    format!("【TotoMania】通知 {} 件を、{} から {} の間に送れませんでした(待ち行列があふれた、24 時間たっても送れなかった、送り先に拒否された、のどれかです)", d.count, jst_label(d.first), jst_label(d.last))
}

/// 送り先ごとの、最後の結果(設定の画面に出す)。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Last {
    pub at: i64,
    pub ok: bool,
    pub reason: String,
}

pub type Status = Arc<Mutex<BTreeMap<String, Last>>>;

fn note_status(st: &Status, channel: &str, ok: bool, reason: &str, now: i64) {
    if let Ok(mut m) = st.lock() {
        m.insert(channel.to_string(), Last { at: now, ok, reason: reason.to_string() });
    }
}

/// 1 通を 1 つの送り先へ。その場で最大 3 回(間をあけて)試し、届かなければ再送のキューに残す。
/// `send` と `sleep` は、試験で差し替えるために引数にしている。
pub fn deliver(store: &Store, status: &Status, channel: &Channel, text: &str, id: u64, send: &dyn Fn(&Channel, &str) -> Outcome, sleep: &dyn Fn(u64)) {
    let now = now_epoch();
    store.enqueue(Pending { id, channel: channel.name().into(), text: text.into(), created: now, attempts: 0, next_at: 0, inflight: 0, reason: String::new() }, now);
    let mut last = String::new();
    for k in 0..3 {
        if k > 0 {
            sleep(BACKOFF_SECS[k - 1]);
        }
        match send(channel, text) {
            Outcome::Sent => {
                store.remove(id);
                let t = now_epoch();
                note_status(status, channel.name(), true, "", t);
                recovered(store, channel, send);
                return;
            }
            Outcome::Permanent(why) => {
                store.remove(id);
                let t = now_epoch();
                store.drop_note(channel.name(), t);
                note_status(status, channel.name(), false, &why, t);
                return;
            }
            Outcome::Retry(why) => last = why,
        }
    }
    let t = now_epoch();
    note_status(status, channel.name(), false, &last, t);
    store.update(id, |p| {
        p.inflight = 0;
        p.attempts = 1;
        p.reason = last.clone();
        p.next_at = t + retry_delay_secs(1, jitter_unit());
    });
}

/// その送り先に送れなかった数があれば、回復したので 1 通だけ知らせる(届いたら数を消す)。
fn recovered(store: &Store, channel: &Channel, send: &dyn Fn(&Channel, &str) -> Outcome) {
    let l = store.read_ledger();
    if let Some(d) = l.get(channel.name()) {
        if send(channel, &loss_notice(d)) == Outcome::Sent {
            let mut l = store.read_ledger();
            l.remove(channel.name());
            store.write_ledger(&l);
        }
    }
}

fn jitter_unit() -> f64 {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    (n % 1000) as f64 / 1000.0
}

/// 時間が来た再送をする。`channels` は、今の設定の送り先(設定から消した送り先の分は捨てる)。
pub fn retry_pending(store: &Store, status: &Status, channels: &[Channel], now: i64, send: &dyn Fn(&Channel, &str) -> Outcome) {
    for p in store.read_queue() {
        let stale_inflight = p.inflight > 0 && now - p.inflight > INFLIGHT_STALE_SECS;
        let due = p.inflight == 0 && p.next_at <= now;
        if !(due || stale_inflight) {
            continue;
        }
        let Some(ch) = channels.iter().find(|c| c.name() == p.channel) else {
            // 送り先を設定から外した
            store.remove(p.id);
            continue;
        };
        if now - p.created > MAX_AGE_SECS || p.attempts >= MAX_ATTEMPTS {
            store.remove(p.id);
            store.drop_note(&p.channel, now);
            continue;
        }
        let text = if p.text.starts_with(DELAYED_PREFIX) { p.text.clone() } else { format!("{DELAYED_PREFIX}{}", p.text) };
        match send(ch, &text) {
            Outcome::Sent => {
                store.remove(p.id);
                note_status(status, &p.channel, true, "", now);
                recovered(store, ch, send);
            }
            Outcome::Permanent(why) => {
                store.remove(p.id);
                store.drop_note(&p.channel, now);
                note_status(status, &p.channel, false, &why, now);
            }
            Outcome::Retry(why) => {
                note_status(status, &p.channel, false, &why, now);
                let n = p.attempts + 1;
                store.update(p.id, |q| {
                    q.inflight = 0;
                    q.attempts = n;
                    q.reason = why.clone();
                    q.next_at = now + retry_delay_secs(n, jitter_unit());
                });
            }
        }
    }
}

// ---------- 画面の側から使う窓口 ----------

/// 送る係。通知は、別のスレッドが送る(画面を止めない)。
pub struct Notifier {
    tx: mpsc::Sender<Msg>,
    pub status: Status,
    cfg: Arc<Mutex<Config>>,
}

enum Msg {
    Send(String),
    Test,
}

impl Notifier {
    pub fn start() -> Notifier {
        let (tx, rx) = mpsc::channel::<Msg>();
        let status: Status = Arc::new(Mutex::new(BTreeMap::new()));
        let cfg = Arc::new(Mutex::new(Config::load()));
        let (st2, cfg2) = (status.clone(), cfg.clone());
        std::thread::spawn(move || {
            let store = Store::standard();
            let mut seq = now_epoch() as u64 * 1000;
            let send = |c: &Channel, t: &str| send_once(c, t);
            let sleep = |s: u64| std::thread::sleep(std::time::Duration::from_secs(s));
            loop {
                let channels = cfg2.lock().map(|c| c.channels()).unwrap_or_default();
                match rx.recv_timeout(std::time::Duration::from_secs(30)) {
                    Ok(Msg::Send(text)) => {
                        for ch in &channels {
                            seq += 1;
                            deliver(&store, &st2, ch, &text, seq, &send, &sleep);
                        }
                    }
                    Ok(Msg::Test) => {
                        let text = alert_text("【TotoMania】試験の通知", "この通知が届けば、通知先の設定は合っています。");
                        for ch in &channels {
                            seq += 1;
                            deliver(&store, &st2, ch, &text, seq, &send, &sleep);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
                retry_pending(&store, &st2, &channels, now_epoch(), &send);
            }
        });
        Notifier { tx, status, cfg }
    }

    /// 設定の画面で変えたあと、送る係に今の設定を渡す。
    pub fn set_config(&self, c: &Config) {
        if let Ok(mut g) = self.cfg.lock() {
            *g = c.clone();
        }
    }

    pub fn has_channels(&self) -> bool {
        self.cfg.lock().map(|c| !c.channels().is_empty()).unwrap_or(false)
    }

    /// 通知を送る(送り先がなければ何もしない)。題名と本文は、きれいにしてから送る。
    pub fn send(&self, title: &str, message: &str) {
        if self.has_channels() {
            let _ = self.tx.send(Msg::Send(alert_text(title, message)));
        }
    }

    pub fn test(&self) {
        let _ = self.tx.send(Msg::Test);
    }

    /// 送り先の、最後の結果の行(画面用)。
    pub fn last_line(&self, name: &str) -> String {
        match self.status.lock().ok().and_then(|m| m.get(name).cloned()) {
            Some(l) if l.ok => format!("{} 送信済み", jst_label(l.at)),
            Some(l) => format!("{} 失敗: {}", jst_label(l.at), l.reason),
            None => "まだ送っていません".into(),
        }
    }
}

/// 画面のない確認から使う。送り終わるか、再送の列に入れるまで待つ。
pub fn send_now(title: &str, message: &str) {
    let (store, status) = (Store::standard(), Status::default());
    let text = alert_text(title, message);
    let sleep = |s: u64| std::thread::sleep(std::time::Duration::from_secs(s));
    for (i, ch) in Config::load().channels().iter().enumerate() {
        deliver(&store, &status, ch, &text, now_epoch() as u64 * 1000 + i as u64, &|c: &Channel, t: &str| send_once(c, t), &sleep);
        // 続けて送る通知の番号が重ならないようにする
        sleep(1);
    }
}

/// 届かなかった通知のうち、送り直す時刻が来たものを送る。
pub fn retry_now() {
    retry_pending(&Store::standard(), &Status::default(), &Config::load().channels(), now_epoch(), &|c: &Channel, t: &str| send_once(c, t));
}

// ---------- 画面に出す値 ----------

/// 秘密の値の表示: 空は「未設定」、そのほかは末尾 4 文字だけ。
pub fn masked(v: &str) -> String {
    if v.is_empty() {
        "未設定".into()
    } else {
        let n = v.chars().count();
        let tail: String = v.chars().skip(n.saturating_sub(4)).collect();
        format!("****{tail}")
    }
}

/// URL の表示: 空は「未設定」、そのほかはホストだけ。
pub fn url_host(v: &str) -> String {
    if v.is_empty() {
        return "未設定".into();
    }
    let rest = v.split_once("://").map(|(_, r)| r).unwrap_or(v);
    rest.split(['/', '?', '#']).next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn tmp(name: &str) -> Store {
        let d = std::env::temp_dir().join(format!("km-notify-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Store { queue: d.join("pending.json"), ledger: d.join("drops.json") }
    }

    fn tg() -> Channel {
        Channel::Telegram { token: "123456:SECRET-TOKEN".into(), chat_id: "42".into() }
    }

    fn status() -> Status {
        Arc::new(Mutex::new(BTreeMap::new()))
    }

    #[test]
    fn the_secret_goes_into_the_config_and_never_into_the_text_of_a_reason() {
        let cfg = config_for(&tg(), "こんにちは").unwrap();
        assert!(cfg.contains("api.telegram.org/bot123456:SECRET-TOKEN/sendMessage"));
        assert!(cfg.contains("proto = \"=http,https\""));
        let why = redact("http://x/bot Bearer abcdefg 123456:SECRET-TOKEN", &["123456:SECRET-TOKEN"]);
        assert!(!why.contains("SECRET-TOKEN") && !why.contains("abcdefg"), "{why}");
        let why2 = redact("https://api.telegram.org/bot999:ZZZ/sendMessage failed", &[]);
        assert!(!why2.contains("ZZZ"), "{why2}");
    }

    #[test]
    fn retry_delays_double_up_to_an_hour_and_are_spread() {
        assert_eq!(retry_delay_secs(1, 0.5), 300);
        assert_eq!(retry_delay_secs(2, 0.5), 600);
        assert_eq!(retry_delay_secs(3, 0.5), 1200);
        assert_eq!(retry_delay_secs(4, 0.5), 2400);
        assert_eq!(retry_delay_secs(5, 0.5), 3600);
        assert_eq!(retry_delay_secs(30, 0.5), 3600);
        assert_eq!(retry_delay_secs(1, 0.0), 225);
        assert_eq!(retry_delay_secs(1, 1.0), 375);
    }

    #[test]
    fn text_is_cleaned_and_cut_to_what_a_channel_takes() {
        let t = alert_text("題名\n二行目\u{1b}[31m赤\u{1b}[0m", "本文\u{202E}evil\u{0007}\nもう一行");
        assert_eq!(t, "題名 二行目赤\n本文evil\nもう一行");
        let long = "あ".repeat(5000);
        let cut = fit_to_limit(&long, TELEGRAM_LIMIT_UNITS);
        assert!(utf16_len(&cut) <= TELEGRAM_LIMIT_UNITS);
        assert!(cut.contains("…(+"));
        assert_eq!(fit_to_limit("短い", 100), "短い");
        assert_eq!(slack_escape("<!channel> a&b <https://x|y>"), "channel&gt; a&amp;b &lt;https://x|y&gt;");
        assert!(fit_to_bytes(&"あ".repeat(2000), 4000).len() <= 4000);
    }

    #[test]
    fn ntfy_gets_plain_text_and_others_json() {
        assert!(webhook_is_text("auto", "https://ntfy.sh/topic"));
        assert!(!webhook_is_text("auto", "https://hooks.slack.com/services/x"));
        assert!(webhook_is_text("text", "https://example.com/h"));
        assert!(!webhook_is_text("json", "https://ntfy.sh/topic"));
        let c = Channel::Webhook { url: "https://8.8.8.8/hook".into(), format: "auto".into(), allow: vec![] };
        let cfg = config_for(&c, "@先頭の文字").unwrap();
        assert!(cfg.contains("\"allowed_mentions\"") || cfg.contains("allowed_mentions"));
    }

    #[test]
    fn internal_destinations_are_refused_unless_allowed() {
        for u in ["http://127.0.0.1/h", "http://10.0.0.5/h", "http://192.168.0.10:8080/h", "http://169.254.169.254/latest", "http://100.64.0.1/h", "http://[::1]/h", "http://[fd00::1]/h"] {
            assert!(guard_url(u, &[]).is_err(), "{u}");
        }
        assert!(guard_url("http://192.168.0.10/h", &["192.168.0.0/24".into()]).is_ok());
        assert!(guard_url("http://192.168.2.10/h", &["192.168.0.0/24".into()]).is_err());
        assert!(guard_url("http://10.1.2.3/h", &["10.1.2.3".into()]).is_ok());
        assert!(guard_url("https://8.8.8.8/h", &[]).is_ok());
        assert!(guard_url("ftp://example.com/h", &[]).is_err());
        assert!(guard_url("https://user:pw@example.com/h", &[]).is_err());
    }

    #[test]
    fn http_status_decides_the_outcome() {
        use std::os::unix::process::ExitStatusExt;
        let ok = |code: &str| -> std::io::Result<std::process::Output> {
            Ok(std::process::Output { status: std::process::ExitStatus::from_raw(0), stdout: format!("{{}}\n{code}").into_bytes(), stderr: vec![] })
        };
        assert_eq!(classify(&ok("200"), &[]), Outcome::Sent);
        assert!(matches!(classify(&ok("500"), &[]), Outcome::Retry(_)));
        assert!(matches!(classify(&ok("429"), &[]), Outcome::Retry(_)));
        assert!(matches!(classify(&ok("401"), &[]), Outcome::Permanent(_)));
        assert!(matches!(classify(&ok("000"), &[]), Outcome::Retry(_)));
        let failed = Ok(std::process::Output { status: std::process::ExitStatus::from_raw(7 << 8), stdout: vec![], stderr: vec![] });
        assert!(matches!(classify(&failed, &[]), Outcome::Retry(_)));
    }

    #[test]
    fn a_sent_alert_leaves_no_trace_in_the_queue() {
        let s = tmp("sent");
        deliver(&s, &status(), &tg(), "本文", 1, &|_, _| Outcome::Sent, &|_| {});
        assert!(s.pending().is_empty());
    }

    #[test]
    fn a_failed_alert_is_tried_three_times_then_kept_for_later() {
        let s = tmp("retry");
        let tries = RefCell::new(0);
        let waits = RefCell::new(vec![]);
        let st = status();
        deliver(&s, &st, &tg(), "本文", 7, &|_, _| { *tries.borrow_mut() += 1; Outcome::Retry("http 500".into()) }, &|w| waits.borrow_mut().push(w));
        assert_eq!(*tries.borrow(), 3);
        assert_eq!(*waits.borrow(), vec![1, 5]);
        let q = s.pending();
        assert_eq!(q.len(), 1);
        assert_eq!((q[0].attempts, q[0].inflight), (1, 0));
        assert!(q[0].next_at > now_epoch());
        assert!(!st.lock().unwrap()["telegram"].ok);
    }

    #[test]
    fn a_rejected_alert_is_dropped_and_counted() {
        let s = tmp("perm");
        deliver(&s, &status(), &tg(), "本文", 1, &|_, _| Outcome::Permanent("http 401".into()), &|_| {});
        assert!(s.pending().is_empty());
        assert_eq!(s.read_ledger()["telegram"].count, 1);
    }

    #[test]
    fn due_retries_carry_the_delayed_mark_and_a_recovery_notice_clears_the_count() {
        let s = tmp("due");
        let now = now_epoch();
        s.drop_note("telegram", now - 100);
        s.enqueue(Pending { id: 1, channel: "telegram".into(), text: "本文".into(), created: now - 1000, attempts: 1, next_at: now - 1, inflight: 0, reason: String::new() }, now - 1000);
        s.update(1, |p| p.inflight = 0);
        let sent = RefCell::new(vec![]);
        retry_pending(&s, &status(), &[tg()], now, &|_, t| { sent.borrow_mut().push(t.to_string()); Outcome::Sent });
        let sent = sent.into_inner();
        assert_eq!(sent[0], format!("{DELAYED_PREFIX}本文"));
        assert!(sent[1].contains("1 件") && sent[1].contains("送れませんでした"));
        assert!(s.pending().is_empty());
        assert!(s.read_ledger().is_empty(), "知らせが届いたので、数は消える");
    }

    #[test]
    fn not_yet_due_and_fresh_inflight_alerts_wait() {
        let s = tmp("wait");
        let now = now_epoch();
        s.enqueue(Pending { id: 1, channel: "telegram".into(), text: "a".into(), created: now, attempts: 1, next_at: now + 500, inflight: 0, reason: String::new() }, now);
        s.update(1, |p| p.inflight = 0);
        s.enqueue(Pending { id: 2, channel: "telegram".into(), text: "b".into(), created: now, attempts: 0, next_at: 0, inflight: 0, reason: String::new() }, now);
        let n = RefCell::new(0);
        retry_pending(&s, &status(), &[tg()], now, &|_, _| { *n.borrow_mut() += 1; Outcome::Sent });
        assert_eq!(*n.borrow(), 0);
        // 送信中のまま落ちて、60 秒より古くなったら、重複するかもしれないものとして再送する
        retry_pending(&s, &status(), &[tg()], now + 61, &|_, _| { *n.borrow_mut() += 1; Outcome::Sent });
        assert_eq!(*n.borrow(), 1);
        assert_eq!(s.pending().len(), 1);
    }

    #[test]
    fn old_alerts_and_alerts_for_removed_channels_leave_the_queue() {
        let s = tmp("old");
        let now = now_epoch();
        s.enqueue(Pending { id: 1, channel: "telegram".into(), text: "a".into(), created: now - MAX_AGE_SECS - 1, attempts: 3, next_at: now - 1, inflight: 0, reason: String::new() }, now);
        s.update(1, |p| p.inflight = 0);
        s.enqueue(Pending { id: 2, channel: "line".into(), text: "b".into(), created: now, attempts: 0, next_at: 0, inflight: 0, reason: String::new() }, now);
        s.update(2, |p| p.inflight = 0);
        retry_pending(&s, &status(), &[tg()], now, &|_, _| Outcome::Sent);
        assert!(s.pending().is_empty());
        assert_eq!(s.read_ledger()["telegram"].count, 1, "24 時間たった通知は数える");
        assert!(!s.read_ledger().contains_key("line"), "設定から外した送り先の分は数えない");
    }

    #[test]
    fn a_full_queue_pushes_out_the_oldest_and_counts_it() {
        let s = tmp("full");
        let now = now_epoch();
        for i in 0..(MAX_PENDING as u64 + 3) {
            s.enqueue(Pending { id: i, channel: "telegram".into(), text: "x".into(), created: now, attempts: 0, next_at: 0, inflight: 0, reason: String::new() }, now);
        }
        let q = s.pending();
        assert_eq!(q.len(), MAX_PENDING);
        assert_eq!(q[0].id, 3);
        assert_eq!(s.read_ledger()["telegram"].count, 3);
    }

    #[test]
    fn a_broken_queue_is_kept_aside_not_taken_for_empty() {
        let s = tmp("corrupt");
        std::fs::write(&s.queue, b"{broken").unwrap();
        assert!(s.pending().is_empty());
        let dir = s.queue.parent().unwrap();
        let aside = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).any(|e| e.file_name().to_string_lossy().contains("corrupt-"));
        assert!(aside);
    }

    #[test]
    fn config_roundtrip_is_private_and_only_complete_channels_count() {
        let mut c = Config::default();
        assert!(c.channels().is_empty());
        c.telegram_token = "t".into();
        assert!(c.channels().is_empty(), "宛先がなければ使わない");
        c.telegram_chat_id = "1".into();
        c.webhook_url = "https://example.com/h".into();
        assert_eq!(c.channels().iter().map(|x| x.name()).collect::<Vec<_>>(), ["telegram", "webhook"]);
        let p = std::env::temp_dir().join(format!("km-notify-cfg-{}.json", std::process::id()));
        write_private(&p, serde_json::to_string(&c).unwrap().as_bytes()).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        let back: Config = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(back, c);
        let _ = std::fs::remove_file(p);
    }

    /// 本物の curl で、手元の小さな HTTP サーバーへ送る(設定の渡し方、本文、結果の読み取りまで)。
    fn serve_once(status: &'static str) -> (u16, std::thread::JoinHandle<String>) {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 4096];
            // ヘッダーと本文が届くまで読む
            loop {
                let n = c.read(&mut buf).unwrap();
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got).to_string();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let want: usize = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse().ok())).unwrap_or(0);
                    if body.len() >= want {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let body = "{\"ok\":true}";
            let _ = write!(c, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            String::from_utf8_lossy(&got).to_string()
        });
        (port, h)
    }

    #[test]
    fn a_real_curl_sends_the_json_and_reads_the_status() {
        let (port, h) = serve_once("200 OK");
        let ch = Channel::Webhook { url: format!("http://127.0.0.1:{port}/hook"), format: "json".into(), allow: vec!["127.0.0.0/8".into()] };
        assert_eq!(send_once(&ch, "題名\n本文 <b>&"), Outcome::Sent);
        let req = h.join().unwrap();
        assert!(req.starts_with("POST /hook "), "{req}");
        assert!(req.to_ascii_lowercase().contains("content-type: application/json"));
        assert!(req.contains("\"source\":\"totomania\"") && req.contains("&lt;b&gt;&amp;"), "{req}");
    }

    #[test]
    fn a_real_curl_tells_a_refusal_from_a_server_error() {
        let (port, h) = serve_once("401 Unauthorized");
        let ch = Channel::Webhook { url: format!("http://127.0.0.1:{port}/hook"), format: "text".into(), allow: vec!["127.0.0.1".into()] };
        assert!(matches!(send_once(&ch, "本文"), Outcome::Permanent(w) if w.starts_with("http 401")));
        assert!(h.join().unwrap().contains("本文"), "text で本文がそのまま届く");
        let (port, h) = serve_once("503 Service Unavailable");
        let ch = Channel::Webhook { url: format!("http://127.0.0.1:{port}/hook"), format: "text".into(), allow: vec!["127.0.0.1".into()] };
        assert!(matches!(send_once(&ch, "本文"), Outcome::Retry(_)));
        let _ = h.join();
        // 内部のアドレスは、許可がなければ送らない(サーバーには届かない)
        let ch = Channel::Webhook { url: "http://127.0.0.1:9/hook".into(), format: "json".into(), allow: vec![] };
        assert!(matches!(send_once(&ch, "本文"), Outcome::Permanent(w) if w.contains("内部のアドレス")));
    }

    #[test]
    fn shown_values_hide_secrets() {
        assert_eq!(masked(""), "未設定");
        assert_eq!(masked("123456:ABCDEFG"), "****DEFG");
        assert_eq!(url_host("https://hooks.slack.com/services/T0/B0/xyz"), "hooks.slack.com");
        assert_eq!(url_host(""), "未設定");
    }

    #[test]
    fn jst_label_converts_epoch() {
        // 2026-12-20 15:30 JST = 06:30 UTC
        assert_eq!(jst_label(1_797_748_200), "12/20 15:30");
        // 日付をまたぐ: 2026-12-31 23:30 UTC = 2027-01-01 08:30 JST
        assert_eq!(jst_label(1_798_759_800), "01/01 08:30");
    }
}
