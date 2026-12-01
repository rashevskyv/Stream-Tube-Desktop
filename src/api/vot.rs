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

pub enum Poll {
    /// the translated audio's URL
    Ready(String),
    /// not ready yet: ask again after this many seconds
    Wait(u64),
}

/// One step of translating a video into `to`: call it again after a `Wait`.
/// `first` is true only for a video's first request.
pub fn translate(info: &StreamInfo, to: &str, first: bool) -> Result<Poll> {
    let url = format!("https://youtu.be/{}", info.id);
    let from = source_lang(info);
    let mut body = Vec::new();
    put_str(&mut body, 3, &url);
    put_int(&mut body, 5, first as u64);
    put_f64(&mut body, 6, info.length_secs.max(1) as f64);
    put_int(&mut body, 7, 1);
    put_str(&mut body, 8, &from);
    put_str(&mut body, 14, to);
    put_int(&mut body, 15, 1);
    put_int(&mut body, 16, 2);
    put_str(&mut body, 19, &info.title);
    let r = decode(&signed("/video-translation/translate", &body, false)?);
    let status = r.int(4).unwrap_or(0);
    let wait = r.int(5).unwrap_or(10).clamp(3, 30);
    match status {
        // 1 finished, 5 the first part only (the rest comes later; the URL stays the same)
        1 | 5 => {
            let audio = r.str(1).ok_or_else(|| anyhow!("no audio link in the reply"))?;
            Ok(Poll::Ready(audio.replacen(AUDIO_SOURCE, &format!("{WORKER}{AUDIO_PROXY}"), 1)))
        }
        2 | 3 => Ok(Poll::Wait(wait)),
        // Yandex can't fetch YouTube's audio itself: send it, as the userscript does
        6 => {
            let id = r.str(7).unwrap_or_default();
            static SENT: Mutex<Option<HashSet<String>>> = Mutex::new(None);
            let fresh = SENT.lock().get_or_insert_with(HashSet::new).insert(id.clone());
            if fresh {
                if let Err(e) = upload_audio(info, &url, &id) {
                    SENT.lock().get_or_insert_with(HashSet::new).remove(&id);
                    return Err(e);
                }
            }
            Ok(Poll::Wait(5))
        }
        7 => bail!("Yandex wants a signed-in account for this video"),
        _ => bail!("{}", r.str(9).unwrap_or_else(|| "Yandex couldn't translate this video".into())),
    }
}

/// True when the video has no way to be heard in the user's language: the original
/// isn't in it and no dubbed track is (checks both the language and the HLS code).
pub fn lacks_dub(info: &StreamInfo, prefs: &[String], vot_lang: &str) -> bool {
    let targets: Vec<String> = if prefs.is_empty() { vec![vot_lang.to_lowercase()] } else { prefs.to_vec() };
    let is = |s: &str| targets.iter().any(|t| s.to_lowercase().starts_with(t.as_str()));
    !is(&source_lang(info)) && !info.audio.iter().any(|a| a.audio_language.as_deref().is_some_and(is) || is(&a.quality_label))
}

/// The video's spoken language for Yandex ("en" from "en-US"); English when YouTube doesn't say.
fn source_lang(info: &StreamInfo) -> String {
    let tag = info
        .original_language
        .clone()
        .or_else(|| info.audio.iter().find(|a| a.audio_default).and_then(|a| a.audio_language.clone()))
        .unwrap_or_else(|| "en".into());
    tag.split(['-', '_', '.']).next().unwrap_or("en").to_lowercase()
}

/// Downloads the smallest original-language audio stream and uploads it in chunks.
fn upload_audio(info: &StreamInfo, url: &str, translation_id: &str) -> Result<()> {
    let audio: &StreamFormat = info
        .audio
        .iter()
        .filter(|a| a.content_length.is_some() && (a.audio_default || a.audio_language.is_none()))
        .min_by_key(|a| a.content_length)
        .or_else(|| info.audio.iter().filter(|a| a.content_length.is_some()).min_by_key(|a| a.content_length))
        .ok_or_else(|| anyhow!("no audio stream to send to Yandex"))?;
    let len = audio.content_length.unwrap_or(0);
    let parts = len.div_ceil(CHUNK).max(1);
    let file_id = format!("random-web_abr-{:032x}", rand::random::<u128>());
    for i in 0..parts {
        let (start, end) = (i * CHUNK, ((i + 1) * CHUNK).min(len) - 1);
        let mut resp = crate::player::proxy::agent(&audio.url)
            .get(&audio.url)
            .header("User-Agent", crate::api::http::BROWSER_UA)
            .header("Range", &format!("bytes={start}-{end}"))
            .call()?;
        if resp.status().as_u16() >= 400 {
            bail!("YouTube audio HTTP {}", resp.status());
        }
        let data = resp.body_mut().with_config().limit(CHUNK + 1024).read_to_vec()?;
        let mut buffer = Vec::new();
        put_int(&mut buffer, 1, i);
        put_bytes(&mut buffer, 2, &data);
        let mut part = Vec::new();
        put_bytes(&mut part, 1, &buffer);
        if i + 1 == parts {
            put_int(&mut part, 2, parts);
        }
        put_str(&mut part, 3, &file_id);
        put_int(&mut part, 4, 1);
        let mut body = Vec::new();
        put_str(&mut body, 1, translation_id);
        put_str(&mut body, 2, url);
        put_bytes(&mut body, 4, &part);
        signed("/video-translation/audio", &body, true)?;
    }
    Ok(())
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
