//! Voice-over translation from Yandex's video translation service, the way the
//! voice-over-translation userscript (github.com/ilyhalight/voice-over-translation,
//! protocol from github.com/FOSWLY/vot.js) does it, through its public proxy
//! worker: Yandex's own host is blocked in some countries (Ukraine among them).
use crate::api::types::{StreamFormat, StreamInfo};
use anyhow::{anyhow, bail, Result};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::time::{Duration, Instant};

// ponytail: values from vot.js's config; Yandex bumps the component version now and
// then, update these three together from packages/shared/src/data/config.ts
const WORKER: &str = "https://vot-worker.vtrans.eu.cc";
const HMAC_KEY: &[u8] = b"bt8xH3VOlb4mqf0nqAibnDOoiPlXsisf";
const COMPONENT_VERSION: &str = "26.11.1.1124";
const YANDEX_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/154.0.0.0 YaBrowser/26.11.0.0 Safari/537.36";
/// Yandex's audio host is blocked where its API is; the worker proxies it.
const AUDIO_SOURCE: &str = "https://vtrans.s3-private.mds.yandex.net/tts/prod/";
const AUDIO_PROXY: &str = "/video-translation/audio-proxy/";
/// The upload chunk size the userscript uses.
const CHUNK: u64 = 4 * 1024 * 1024;

/// The languages Yandex voices translations in: code and English name.
pub const LANGUAGES: &[(&str, &str)] = &[("ru", "Russian"), ("en", "English"), ("kk", "Kazakh")];
/// How loud (%) the original voice can stay under the translation, quietest first.
pub const ORIGINAL_VOLUMES: &[(u32, &str)] = &[(0, "0%"), (10, "10%"), (20, "20%"), (35, "35%"), (50, "50%")];

pub enum Poll {
    /// the translated audio's URL
    Ready(String),
    /// not ready yet: ask again after this many seconds
    Wait(u64),
}

/// The translation status in Yandex's reply (field 4).
mod status {
    pub const FINISHED: u64 = 1;
    pub const WAITING: u64 = 2;
    pub const LONG_WAITING: u64 = 3;
    /// the first part only: the rest comes later, the URL stays the same
    pub const PART_READY: u64 = 5;
    /// Yandex can't fetch YouTube's audio itself and asks for it
    pub const AUDIO_REQUESTED: u64 = 6;
    pub const SIGN_IN_REQUIRED: u64 = 7;
}

/// Seconds to wait when Yandex doesn't say how long.
const DEFAULT_WAIT: u64 = 10;
/// Yandex's suggested wait is kept in this range: not too often, not too long.
const MIN_WAIT: u64 = 3;
const MAX_WAIT: u64 = 30;
/// Seconds to wait after sending the audio, before asking again.
const WAIT_AFTER_UPLOAD: u64 = 5;

/// One step of translating a video into `to`: call it again after a `Wait`.
/// `first` is true only for a video's first request.
pub fn translate(info: &StreamInfo, to: &str, first: bool) -> Result<Poll> {
    let url = format!("https://youtu.be/{}", info.id);
    let r = decode(&signed("/video-translation/translate", &translate_request(info, &url, to, first), false)?);
    match r.int(4).unwrap_or(0) {
        status::FINISHED | status::PART_READY => {
            let audio = r.str(1).ok_or_else(|| anyhow!("no audio link in the reply"))?;
            Ok(Poll::Ready(audio.replacen(AUDIO_SOURCE, &format!("{WORKER}{AUDIO_PROXY}"), 1)))
        }
        status::WAITING | status::LONG_WAITING => Ok(Poll::Wait(r.int(5).unwrap_or(DEFAULT_WAIT).clamp(MIN_WAIT, MAX_WAIT))),
        // send the audio, as the userscript does
        status::AUDIO_REQUESTED => {
            upload_audio_once(info, &url, &r.str(7).unwrap_or_default())?;
            Ok(Poll::Wait(WAIT_AFTER_UPLOAD))
        }
        status::SIGN_IN_REQUIRED => bail!("Yandex wants a signed-in account for this video"),
        _ => bail!("{}", r.str(9).unwrap_or_else(|| "Yandex couldn't translate this video".into())),
    }
}

/// The protobuf body of a translate request.
fn translate_request(info: &StreamInfo, url: &str, to: &str, first: bool) -> Vec<u8> {
    let mut body = Vec::new();
    put_str(&mut body, 3, url);
    put_int(&mut body, 5, first as u64);
    put_f64(&mut body, 6, info.length_secs.max(1) as f64); // duration
    put_int(&mut body, 7, 1); // 7, 15 and 16: fixed values the userscript sends
    put_str(&mut body, 8, &source_lang(info));
    put_str(&mut body, 14, to);
    put_int(&mut body, 15, 1);
    put_int(&mut body, 16, 2);
    put_str(&mut body, 19, &info.title);
    body
}

/// Uploads the audio for translation `id` unless an earlier step already did;
/// a failed upload is tried again next time.
fn upload_audio_once(info: &StreamInfo, url: &str, id: &str) -> Result<()> {
    static SENT: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    let fresh = SENT.lock().get_or_insert_with(HashSet::new).insert(id.to_string());
    if fresh {
        if let Err(e) = upload_audio(info, url, id) {
            SENT.lock().get_or_insert_with(HashSet::new).remove(id);
            return Err(e);
        }
    }
    Ok(())
}

/// True when the video has no way to be heard in the user's language: the original
/// isn't in it and no dubbed track is (checks both the language and the HLS code).
pub fn lacks_dub(info: &StreamInfo, prefs: &[String], vot_lang: &str) -> bool {
    let targets: Vec<String> = if prefs.is_empty() { vec![vot_lang.to_lowercase()] } else { prefs.to_vec() };
    let is = |s: &str| targets.iter().any(|t| s.to_lowercase().starts_with(t.as_str()));
    !is(&source_lang(info)) && !info.audio.iter().any(|a| a.audio_language.as_deref().is_some_and(is) || is(&a.quality_label))
}

/// Videos in these languages play as they are, never with a voice-over.
const PLAY_AS_IS: [&str; 3] = ["ru", "uk", "be"];

/// True when the video is spoken in Russian, Ukrainian or Belarusian.
pub fn plays_as_is(info: &StreamInfo) -> bool {
    PLAY_AS_IS.contains(&source_lang(info).as_str())
}

/// The video's spoken language for Yandex ("en" from "en-US"). When YouTube doesn't say,
/// the automatic captions' language, then the script of the title and description; else English.
fn source_lang(info: &StreamInfo) -> String {
    let tag = info
        .original_language
        .clone()
        .or_else(|| info.audio.iter().find(|a| a.audio_default).and_then(|a| a.audio_language.clone()))
        .or_else(|| info.captions.iter().find(|c| c.auto).map(|c| c.lang.clone()))
        .or_else(|| text_lang(&format!("{} {}", info.title, info.description)).map(str::to_string))
        .unwrap_or_else(|| "en".into());
    tag.split(['-', '_', '.']).next().unwrap_or("en").to_lowercase()
}

/// "uk" or "ru" when the text is mostly Cyrillic (Ukrainian when it has і, ї, є or ґ).
fn text_lang(text: &str) -> Option<&'static str> {
    let (mut cyr, mut lat, mut uk) = (0, 0, 0);
    for ch in text.chars().take(600) {
        match ch {
            'і' | 'ї' | 'є' | 'ґ' | 'І' | 'Ї' | 'Є' | 'Ґ' => (cyr, uk) = (cyr + 1, uk + 1),
            '\u{0400}'..='\u{04FF}' => cyr += 1,
            'a'..='z' | 'A'..='Z' => lat += 1,
            _ => {}
        }
    }
    (cyr > lat).then_some(if uk > 0 { "uk" } else { "ru" })
}

/// The smallest audio stream of known size, in the original language when there is one.
fn smallest_original_audio(info: &StreamInfo) -> Result<&StreamFormat> {
    let sized = || info.audio.iter().filter(|a| a.content_length.is_some());
    sized()
        .filter(|a| a.audio_default || a.audio_language.is_none())
        .min_by_key(|a| a.content_length)
        .or_else(|| sized().min_by_key(|a| a.content_length))
        .ok_or_else(|| anyhow!("no audio stream to send to Yandex"))
}

/// Downloads the smallest original-language audio stream and uploads it in chunks.
fn upload_audio(info: &StreamInfo, url: &str, translation_id: &str) -> Result<()> {
    let audio = smallest_original_audio(info)?;
    let len = audio.content_length.unwrap_or(0);
    let parts = len.div_ceil(CHUNK).max(1);
    let file_id = format!("random-web_abr-{:032x}", rand::random::<u128>());
    for i in 0..parts {
        let (start, end) = (i * CHUNK, ((i + 1) * CHUNK).min(len).saturating_sub(1));
        let mut resp = crate::player::proxy::agent(&audio.url)
            .get(&audio.url)
            .header("User-Agent", crate::api::http::BROWSER_UA)
            .header("Range", &format!("bytes={start}-{end}"))
            .call()?;
        if resp.status().as_u16() >= 400 {
            bail!("YouTube audio HTTP {}", resp.status());
        }
        let data = resp.body_mut().with_config().limit(CHUNK + 1024).read_to_vec()?;
        signed("/video-translation/audio", &audio_part_request(translation_id, url, &file_id, i, parts, &data), true)?;
    }
    Ok(())
}

/// The protobuf body that uploads chunk `i` of `parts`; only the last one carries the count.
fn audio_part_request(translation_id: &str, url: &str, file_id: &str, i: u64, parts: u64, data: &[u8]) -> Vec<u8> {
    let mut buffer = Vec::new();
    put_int(&mut buffer, 1, i);
    put_bytes(&mut buffer, 2, data);
    let mut part = Vec::new();
    put_bytes(&mut part, 1, &buffer);
    if i + 1 == parts {
        put_int(&mut part, 2, parts);
    }
    put_str(&mut part, 3, file_id);
    put_int(&mut part, 4, 1);
    let mut body = Vec::new();
    put_str(&mut body, 1, translation_id);
    put_str(&mut body, 2, url);
    put_bytes(&mut body, 4, &part);
    body
}

// ───────────────────────── requests ─────────────────────────

struct Session {
    uuid: String,
    key: String,
    until: Instant,
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

fn session() -> Result<(String, String)> {
    if let Some(s) = SESSION.lock().as_ref().filter(|s| s.until > Instant::now()) {
        return Ok((s.uuid.clone(), s.key.clone()));
    }
    let uuid = format!("{:032X}", rand::random::<u128>());
    let mut body = Vec::new();
    put_str(&mut body, 1, &uuid);
    put_str(&mut body, 2, "video-translation");
    let sign = hex(&hmac_sha256(&body));
    let r = decode(&send("/session/create", &body, &[("Vtrans-Signature", sign)], false)?);
    let key = r.str(1).ok_or_else(|| anyhow!("no translation session"))?;
    let expires = r.int(2).unwrap_or(3600).saturating_sub(60);
    *SESSION.lock() = Some(Session { uuid: uuid.clone(), key: key.clone(), until: Instant::now() + Duration::from_secs(expires) });
    Ok((uuid, key))
}

/// A request signed with the session, as Yandex Browser sends it.
fn signed(path: &str, body: &[u8], put: bool) -> Result<Vec<u8>> {
    let (uuid, key) = session()?;
    let token = format!("{uuid}:{path}:{COMPONENT_VERSION}");
    let headers = [
        ("Vtrans-Signature", hex(&hmac_sha256(body))),
        ("Sec-Vtrans-Sk", key),
        ("Sec-Vtrans-Token", format!("{}:{token}", hex(&hmac_sha256(token.as_bytes())))),
    ];
    send(path, body, &headers, put)
}

/// The worker takes Yandex's headers and the protobuf body as JSON.
fn send(path: &str, body: &[u8], extra: &[(&str, String)], put: bool) -> Result<Vec<u8>> {
    let mut headers = json!({
        "User-Agent": YANDEX_UA,
        "Accept": "application/x-protobuf",
        "Accept-Language": "en",
        "Content-Type": "application/x-protobuf",
        "Pragma": "no-cache",
        "Cache-Control": "no-cache",
    });
    for (k, v) in extra {
        headers[*k] = Value::String(v.clone());
    }
    let payload = json!({ "headers": headers, "body": body });
    let (status, bytes) = crate::api::http::send_json_bytes(put, &format!("{WORKER}{path}"), &payload, &[("User-Agent", "vot.js/3.2.5")])?;
    if status != 200 {
        if status == 401 || status == 403 {
            *SESSION.lock() = None;
        }
        bail!("translation server HTTP {status}");
    }
    Ok(bytes)
}

fn hmac_sha256(data: &[u8]) -> Vec<u8> {
    let mut key = [0u8; 64];
    key[..HMAC_KEY.len()].copy_from_slice(HMAC_KEY);
    let pad = |b: u8| key.iter().map(|k| k ^ b).collect::<Vec<_>>();
    let inner = Sha256::new().chain_update(pad(0x36)).chain_update(data).finalize();
    Sha256::new().chain_update(pad(0x5c)).chain_update(inner).finalize().to_vec()
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

// ───────────────────────── protobuf, just enough of it ─────────────────────────

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn put_int(out: &mut Vec<u8>, field: u64, v: u64) {
    if v != 0 {
        put_varint(out, field << 3);
        put_varint(out, v);
    }
}

fn put_bytes(out: &mut Vec<u8>, field: u64, v: &[u8]) {
    if !v.is_empty() {
        put_varint(out, field << 3 | 2);
        put_varint(out, v.len() as u64);
        out.extend_from_slice(v);
    }
}

fn put_str(out: &mut Vec<u8>, field: u64, v: &str) {
    put_bytes(out, field, v.as_bytes());
}

fn put_f64(out: &mut Vec<u8>, field: u64, v: f64) {
    put_varint(out, field << 3 | 1);
    out.extend_from_slice(&v.to_le_bytes());
}

enum Field {
    Int(u64),
    Bytes(Vec<u8>),
}

struct Message(Vec<(u64, Field)>);

impl Message {
    fn int(&self, no: u64) -> Option<u64> {
        self.0.iter().find_map(|(n, f)| match f {
            Field::Int(v) if *n == no => Some(*v),
            _ => None,
        })
    }

    fn str(&self, no: u64) -> Option<String> {
        self.0.iter().find_map(|(n, f)| match f {
            Field::Bytes(v) if *n == no => Some(String::from_utf8_lossy(v).into_owned()),
            _ => None,
        })
    }
}

fn decode(buf: &[u8]) -> Message {
    fn varint(buf: &[u8], i: &mut usize) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let b = *buf.get(*i)?;
            *i += 1;
            v |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Some(v);
            }
        }
        None
    }
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(key) = varint(buf, &mut i) {
        let (no, wire) = (key >> 3, key & 7);
        let field = match wire {
            0 => Field::Int(varint(buf, &mut i).unwrap_or(0)),
            1 => {
                i += 8;
                continue;
            }
            2 => {
                let Some(len) = varint(buf, &mut i) else { break };
                let Some(bytes) = buf.get(i..i + len as usize) else { break };
                i += len as usize;
                Field::Bytes(bytes.to_vec())
            }
            5 => {
                i += 4;
                continue;
            }
            _ => break,
        };
        out.push((no, field));
    }
    Message(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_and_protobuf() {
        // reference value from Python: hmac.new(key, b"abc", hashlib.sha256)
        assert_eq!(hex(&hmac_sha256(b"abc")), "862721d1b256f70876957242541d0bbcd7b623725993f749a76452f88143b9ef");
        let mut b = Vec::new();
        put_int(&mut b, 4, 1);
        put_str(&mut b, 1, "https://a/b.mp3");
        put_int(&mut b, 5, 300);
        let m = decode(&b);
        assert_eq!(m.int(4), Some(1));
        assert_eq!(m.int(5), Some(300));
        assert_eq!(m.str(1).as_deref(), Some("https://a/b.mp3"));
    }

    #[test]
    fn slavic_videos_play_as_is() {
        let ru = StreamInfo { title: "Как устроен кэш процессора".into(), ..Default::default() };
        let uk = StreamInfo { title: "Як влаштований кеш процесора і пам'ять".into(), ..Default::default() };
        let en = StreamInfo { title: "How a CPU cache works".into(), ..Default::default() };
        let tagged = StreamInfo { title: "Как устроен кэш".into(), original_language: Some("en-US".into()), ..Default::default() };
        assert!(plays_as_is(&ru) && plays_as_is(&uk));
        assert!(!plays_as_is(&en) && !plays_as_is(&tagged));
    }

    /// cargo test vot -- --ignored  (needs the network)
    #[test]
    #[ignore]
    fn live_translates_a_known_video() {
        let info = StreamInfo { id: "dQw4w9WgXcQ".into(), length_secs: 212, original_language: Some("en".into()), ..Default::default() };
        let mut first = true;
        for _ in 0..20 {
            match translate(&info, "ru", first).expect("translate") {
                Poll::Ready(url) => {
                    assert!(url.starts_with(WORKER), "{url}");
                    return;
                }
                Poll::Wait(s) => std::thread::sleep(Duration::from_secs(s)),
            }
            first = false;
        }
        panic!("no translation");
    }
}
