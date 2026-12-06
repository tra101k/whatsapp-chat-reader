//! Pure WhatsApp export parsing + HTML helpers (no browser APIs, unit-testable natively).

#[derive(Debug, Clone, PartialEq)]
pub struct Msg {
    pub d: String,
    pub t: String,
    pub s: Option<String>,
    pub b: String,
}

pub const INVIS: [char; 2] = ['\u{200e}', '\u{200f}'];

fn take_digits(chars: &[char], mut i: usize, min: usize, max: usize) -> Option<(String, usize)> {
    let st = i;
    while i < chars.len() && chars[i].is_ascii_digit() && i - st < max {
        i += 1;
    }
    if i - st >= min {
        Some((chars[st..i].iter().collect(), i))
    } else {
        None
    }
}

/// Parses "12/31/25, 9:05 PM - " / "[31.12.2025, 21:05:11] " headers.
fn parse_header(line: &str) -> Option<(String, String, String)> {
    let c: Vec<char> = line.chars().collect();
    let mut i = 0;
    if i < c.len() && INVIS.contains(&c[i]) {
        i += 1;
    }
    if i < c.len() && c[i] == '[' {
        i += 1;
    }
    let is_sep = |ch: char| matches!(ch, '/' | '.' | '-');
    let (a, j) = take_digits(&c, i, 1, 4)?;
    if j >= c.len() || !is_sep(c[j]) {
        return None;
    }
    let (b, j) = take_digits(&c, j + 1, 1, 2)?;
    if j >= c.len() || !is_sep(c[j]) {
        return None;
    }
    let (cc, mut j) = take_digits(&c, j + 1, 1, 4)?;
    let date = format!("{}{}{}{}{}", a, c[i + a.len()], b, c[i + a.len() + 1 + b.len()], cc);
    if j < c.len() && c[j] == ',' {
        j += 1;
    }
    let ws0 = j;
    while j < c.len() && c[j].is_whitespace() {
        j += 1;
    }
    if j == ws0 {
        return None;
    }
    let tstart = j;
    let (_, mut j2) = take_digits(&c, j, 1, 2)?;
    if j2 >= c.len() || !(c[j2] == ':' || c[j2] == '.') {
        return None;
    }
    let (_, k) = take_digits(&c, j2 + 1, 2, 2)?;
    j2 = k;
    if j2 < c.len() && c[j2] == ':' {
        if let Some((_, k)) = take_digits(&c, j2 + 1, 2, 2) {
            j2 = k;
        }
    }
    // optional AM/PM
    let mut k = j2;
    while k < c.len() && c[k].is_whitespace() {
        k += 1;
    }
    if k < c.len() && matches!(c[k], 'A' | 'a' | 'P' | 'p') {
        let mut m = k + 1;
        if m < c.len() && c[m] == '.' {
            m += 1;
        }
        if m < c.len() && matches!(c[m], 'M' | 'm') {
            m += 1;
            if m < c.len() && c[m] == '.' {
                m += 1;
            }
            j2 = m;
        }
    }
    let time: String = c[tstart..j2].iter().collect();
    j = j2;
    if j < c.len() && c[j] == ']' {
        j += 1;
    }
    while j < c.len() && c[j].is_whitespace() {
        j += 1;
    }
    if j + 1 < c.len() && (c[j] == '-' || c[j] == '–') && c[j + 1].is_whitespace() {
        j += 2;
    }
    let rest: String = c[j..].iter().collect();
    Some((date, time, rest))
}

pub fn parse(text: &str) -> Vec<Msg> {
    let mut out: Vec<Msg> = Vec::new();
    let text = text.trim_start_matches('\u{feff}');
    for raw in text.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some((d, t, body)) = parse_header(raw) {
            let mut body = body;
            let mut sender = None;
            if let Some(pos) = body.find(": ") {
                if pos > 0 && body[..pos].chars().count() < 60 {
                    let s = body[..pos]
                        .trim_start_matches(|ch: char| INVIS.contains(&ch) || ch == '~' || ch.is_whitespace())
                        .to_string();
                    sender = Some(s);
                    body = body[pos + 2..].to_string();
                }
            }
            out.push(Msg { d, t, s: sender, b: body });
        } else if let Some(last) = out.last_mut() {
            last.b.push('\n');
            last.b.push_str(raw);
        }
    }
    out
}

/// Signature used to re-find a message in a newer export of the same chat.
pub fn sig_of(m: &Msg) -> String {
    let u: Vec<u16> = m.b.encode_utf16().take(40).collect();
    format!("{}|{}|{}|{}", m.d, m.t, m.s.as_deref().unwrap_or(""), String::from_utf16_lossy(&u))
}

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            _ => o.push(ch),
        }
    }
    o
}

/// Escapes then turns http(s) URLs into links.
pub fn linkify(s: &str) -> String {
    let e = esc(s);
    let mut out = String::with_capacity(e.len() + 32);
    let mut rest = e.as_str();
    loop {
        let a = rest.find("http://");
        let b = rest.find("https://");
        let pos = match (a, b) {
            (Some(x), Some(y)) => x.min(y),
            (Some(x), None) => x,
            (None, Some(y)) => y,
            (None, None) => break,
        };
        out.push_str(&rest[..pos]);
        let tail = &rest[pos..];
        let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
        let url = &tail[..end];
        out.push_str(&format!("<a href=\"{u}\" target=\"_blank\" rel=\"noopener\">{u}</a>", u = url));
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

const EXT: [&str; 24] = [
    "jpg", "jpeg", "png", "webp", "gif", "opus", "ogg", "m4a", "mp3", "aac", "mp4", "3gp", "mov", "webm", "pdf",
    "doc", "docx", "xls", "xlsx", "ppt", "pptx", "zip", "apk", "vcf",
];

pub fn ext_of(name: &str) -> String {
    name.rsplit('.').next().unwrap_or("").to_ascii_lowercase()
}

/// First token in the message that looks like an attached file name.
pub fn find_media(b: &str) -> Option<String> {
    for tok in b.split(|c: char| c.is_whitespace() || matches!(c, ':' | '<' | '>' | '"')) {
        let tok = tok.trim_start_matches('(').trim_end_matches(|c: char| matches!(c, ')' | ',' | ';' | '!' | '?'));
        if let Some(pos) = tok.rfind('.') {
            if pos > 0 && EXT.contains(&tok[pos + 1..].to_ascii_lowercase().as_str()) {
                return Some(tok.to_string());
            }
        }
    }
    None
}

fn remove_ci(s: &str, pat: &str) -> String {
    let low = s.to_ascii_lowercase();
    match low.find(pat) {
        Some(p) => format!("{}{}", &s[..p], &s[p + pat.len()..]),
        None => s.to_string(),
    }
}

/// Text left over after removing the file name and "(file attached)" / "<attached: >" markers.
pub fn strip_attachment(clean: &str, name: &str) -> String {
    let mut r = clean.replacen(name, "", 1);
    r = remove_ci(&r, "(file attached)");
    loop {
        let low = r.to_ascii_lowercase();
        let Some(st) = low.find("<attached:") else { break };
        let Some(gt) = low[st..].find('>') else { break };
        let inner = &r[st + "<attached:".len()..st + gt];
        if inner.trim().is_empty() {
            r = format!("{}{}", &r[..st], &r[st + gt + 1..]);
        } else {
            break;
        }
    }
    r.trim().to_string()
}

pub fn mime_for(ext: &str) -> &'static str {
    match ext {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "opus" => "audio/ogg; codecs=opus",
        "ogg" => "audio/ogg",
        "m4a" => "audio/mp4",
        "mp3" => "audio/mpeg",
        "aac" => "audio/aac",
        "mp4" => "video/mp4",
        "3gp" => "video/3gpp",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "pdf" => "application/pdf",
        _ => "",
    }
}

pub fn nice_name(n: &str) -> String {
    let mut s = strip_ext_and_copy(n);
    for p in ["WhatsApp Chat with ", "WhatsApp Chat - "] {
        if s.len() >= p.len() && s[..p.len()].eq_ignore_ascii_case(p) {
            s = s[p.len()..].to_string();
        }
    }
    s.replace(INVIS, "").trim().to_string()
}

pub fn norm_key(n: &str) -> String {
    strip_ext_and_copy(n).replace(INVIS, "").trim().to_lowercase()
}

/// Removes ".zip"/".txt" and a trailing " (1)" copy counter.
fn strip_ext_and_copy(n: &str) -> String {
    let mut s = n.to_string();
    let low = s.to_ascii_lowercase();
    if low.ends_with(".zip") || low.ends_with(".txt") {
        s.truncate(s.len() - 4);
    }
    let t = s.trim_end();
    if t.ends_with(')') {
        if let Some(o) = t.rfind('(') {
            let inner = &t[o + 1..t.len() - 1];
            if !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit()) {
                return t[..o].trim_end().to_string();
            }
        }
    }
    s
}

pub fn color_for(s: &str) -> &'static str {
    const PAL: [&str; 8] = ["#ff7aa8", "#c084fc", "#fb923c", "#f472b6", "#a78bfa", "#fbbf24", "#34d399", "#60a5fa"];
    let mut h: i32 = 0;
    for u in s.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(u as i32);
    }
    PAL[(h.unsigned_abs() % 8) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_12h() {
        let v = parse("12/31/25, 9:05 PM - Junior: hey there\nsecond line\n12/31/25, 9:06 PM - Messages are end-to-end encrypted");
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].d, "12/31/25");
        assert_eq!(v[0].t, "9:05 PM");
        assert_eq!(v[0].s.as_deref(), Some("Junior"));
        assert_eq!(v[0].b, "hey there\nsecond line");
        assert_eq!(v[1].s, None);
    }

    #[test]
    fn ios_bracket() {
        let v = parse("[31.12.2025, 21:05:11] Me: \u{200e}<attached: 00000001-PHOTO-2025.jpg>");
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].t, "21:05:11");
        assert_eq!(v[0].s.as_deref(), Some("Me"));
        let clean = v[0].b.replace(INVIS, "");
        let m = find_media(&clean).unwrap();
        assert_eq!(m, "00000001-PHOTO-2025.jpg");
        assert_eq!(strip_attachment(&clean, &m), "");
    }

    #[test]
    fn narrow_nbsp_time() {
        let v = parse("1/2/26, 10:00\u{202f}pm - A: x");
        assert_eq!(v[0].t, "10:00\u{202f}pm");
    }

    #[test]
    fn media_and_links() {
        assert_eq!(find_media("IMG-20260101-WA0001.jpg (file attached)").unwrap(), "IMG-20260101-WA0001.jpg");
        assert_eq!(strip_attachment("IMG-1.jpg (file attached)", "IMG-1.jpg"), "");
        assert_eq!(linkify("see https://a.b/c?x=1&y=2 ok"), "see <a href=\"https://a.b/c?x=1&amp;y=2\" target=\"_blank\" rel=\"noopener\">https://a.b/c?x=1&amp;y=2</a> ok");
    }

    #[test]
    fn names() {
        assert_eq!(norm_key("WhatsApp Chat with Junior (1).zip"), "whatsapp chat with junior");
        assert_eq!(norm_key("WhatsApp Chat with Junior.zip"), "whatsapp chat with junior");
        assert_eq!(nice_name("WhatsApp Chat with Junior ♥ (2).zip"), "Junior ♥");
    }

    #[test]
    fn sig_stable() {
        let m = Msg { d: "1/1/26".into(), t: "10:00".into(), s: Some("A".into()), b: "hello".into() };
        assert_eq!(sig_of(&m), "1/1/26|10:00|A|hello");
    }
}
