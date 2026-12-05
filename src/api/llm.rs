//! Writes a short comment with an OpenAI-compatible chat endpoint (Ollama, LM Studio, a cloud API).
use super::http;
use anyhow::{Context, Result};
use serde_json::json;

/// The returned text is one plain comment of at least `MIN_WORDS` words.
pub const MIN_WORDS: usize = 15;

pub fn write_comment(title: &str, channel: &str, description: &str, chapters: &[String]) -> Result<String> {
    let s = crate::store::settings_snapshot();
    anyhow::ensure!(!s.llm_model.trim().is_empty(), "No model name set");
    let url = format!("{}/chat/completions", s.llm_url.trim().trim_end_matches('/'));
    let prompt = format!(
        "Напиши один щирий дружній коментар до відео на YouTube від першої особи, як глядач, що додивився його. \
         Мова — така сама, як у назви відео (для українських каналів — українська). \
         Мінімум {MIN_WORDS} слів, 1–3 речення, без хештегів, без посилань, без емодзі-спаму, без лапок. \
         Коментар має бути по суті: назви конкретну тему, ідею чи розділ відео зі списку нижче, без загальних слів на кшталт «цікаве відео». \
         Не вигадуй фактів, яких немає в описі чи розділах. Поверни лише текст коментаря.\n\n\
         Назва: {title}\nКанал: {channel}\nРозділи: {}\nОпис: {}",
        chapters.iter().take(15).cloned().collect::<Vec<_>>().join("; "),
        description.chars().take(1500).collect::<String>()
    );
    let body = json!({
        "model": s.llm_model.trim(),
        "messages": [{ "role": "user", "content": prompt }],
        // no "temperature": newer models (e.g. Claude 5) reject it, and the default is fine
    });
    let auth = format!("Bearer {}", s.llm_key.trim());
    let headers: Vec<(&str, &str)> = if s.llm_key.trim().is_empty() { vec![] } else { vec![("Authorization", &auth)] };
    let resp = http::post_json(&url, &body, &headers)?;
    let text = resp.pointer("/choices/0/message/content").and_then(|v| v.as_str()).context("no text in the reply")?;
    clean(text)
}

fn clean(text: &str) -> Result<String> {
    // some models wrap the answer in quotes or a reasoning block
    let text = text.rsplit("</think>").next().unwrap_or(text).trim().trim_matches(['"', '«', '»']).trim().to_string();
    anyhow::ensure!(text.split_whitespace().count() >= MIN_WORDS, "The comment is too short");
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::clean;

    #[test]
    fn strips_quotes_and_thinking_and_checks_length() {
        let long = "один два три чотири п'ять шість сім вісім дев'ять десять одинадцять дванадцять тринадцять чотирнадцять п'ятнадцять";
        assert_eq!(clean(&format!("<think>x</think>\n«{long}»")).unwrap(), long);
        assert!(clean("надто коротко").is_err());
    }
}
