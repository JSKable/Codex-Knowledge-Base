//! AI engine. Uses Claude (Anthropic Messages API) when ANTHROPIC_API_KEY is set, and a
//! deterministic local engine (extractive summarization, retrieval QA, text→chart/flow
//! parsers) otherwise, so every AI feature works offline too.

use crate::S;
use codex_core::text::*;
use serde_json::{json, Value};
use std::collections::HashMap;

/// Call Claude. `max_tokens` is the response cap; requests are non-streaming.
pub async fn claude(st: &S, system: &str, prompt: &str, max_tokens: u32) -> Result<String, String> {
    let key = st.cfg.anthropic_key.clone().ok_or("no key")?;
    let body = json!({
        "model": st.cfg.ai_model,
        "max_tokens": max_tokens,
        "system": system,
        "output_config": { "effort": "low" },
        "fallbacks": "default",
        "messages": [{ "role": "user", "content": prompt }],
    });
    let res = st
        .http
        .post("https://api.anthropic.com/v1/messages")
        .header("x-api-key", key)
        .header("anthropic-version", "2026-10-21")
        .header("anthropic-beta", "server-side-fallback-2026-07-01")
        .header("content-type", "application/json")
        .json(&body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = res.status();
    let v: Value = res.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        return Err(v["error"]["message"].as_str().unwrap_or("Claude request failed").to_string());
    }
    if v["stop_reason"] == "refusal" {
        return Err("The model declined this request".into());
    }
    let text = v["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default();
    if text.trim().is_empty() {
        return Err("Empty response".into());
    }
    Ok(text)
}

/// Call Claude with streaming on: `on_text` gets each piece of text as it arrives, and the
/// whole answer is returned at the end.
pub async fn claude_stream(st: &S, system: &str, prompt: &str, max_tokens: u32, on_text: impl Fn(&str)) -> Result<String, String> {
    use futures::StreamExt;
    let key = st.cfg.anthropic_key.clone().ok_or("no key")?;
    let body = json!({
        "model": st.cfg.ai_model,
        "max_tokens": max_tokens,
        "system": system,
        "stream": true,
        "output_config": { "effort": "low" },
        "fallbacks": "default",
        "messages": [{ "role": "user", "content": prompt }],
    });
    let res = st
        .http
        .post("https://api.anthropic.com/v1/messages")
        .header("x-api-key", key)
        .header("anthropic-version", "2026-10-21")
        .header("anthropic-beta", "server-side-fallback-2026-07-01")
        .header("content-type", "application/json")
        .json(&body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        let v: Value = res.json().await.unwrap_or_default();
        return Err(v["error"]["message"].as_str().unwrap_or("Claude request failed").to_string());
    }
    let mut stream = res.bytes_stream();
    let (mut buf, mut text) = (Vec::<u8>::new(), String::new());
    while let Some(chunk) = stream.next().await {
        buf.extend_from_slice(&chunk.map_err(|e| e.to_string())?);
        while let Some(i) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=i).collect();
            let line = String::from_utf8_lossy(&line);
            let Some(data) = line.trim().strip_prefix("data:") else { continue };
            let Ok(ev) = serde_json::from_str::<Value>(data.trim()) else { continue };
            match ev["type"].as_str() {
                Some("content_block_delta") if ev["delta"]["type"] == "text_delta" => {
                    if let Some(t) = ev["delta"]["text"].as_str() {
                        text.push_str(t);
                        on_text(t);
                    }
                }
                Some("message_delta") if ev["delta"]["stop_reason"] == "refusal" => return Err("The model declined this request".into()),
                Some("error") => return Err(ev["error"]["message"].as_str().unwrap_or("Claude stream failed").to_string()),
                _ => {}
            }
        }
    }
    if text.trim().is_empty() {
        return Err("Empty response".into());
    }
    Ok(text)
}

pub fn sentences(text: &str) -> Vec<String> {
    let mut out = vec![];
    for line in text.lines() {
        let mut cur = String::new();
        let chars: Vec<char> = line.chars().collect();
        for (i, c) in chars.iter().enumerate() {
            cur.push(*c);
            if matches!(c, '.' | '!' | '?') && chars.get(i + 1).map(|n| n.is_whitespace()).unwrap_or(true) {
                let s = cur.trim().to_string();
                if s.len() > 2 {
                    out.push(s);
                }
                cur.clear();
            }
        }
        let s = cur.trim().to_string();
        if s.len() > 2 {
            out.push(s);
        }
    }
    out
}

fn word_freq(text: &str) -> HashMap<String, f64> {
    let mut f = HashMap::new();
    for w in tokens(text) {
        if !is_stopword(&w) && w.len() > 2 {
            *f.entry(w).or_insert(0.0) += 1.0;
        }
    }
    f
}

/// Extractive summary: top-n sentences by normalized term frequency, in original order.
pub fn summarize_local(text: &str, n: usize) -> String {
    let sents = sentences(text);
    if sents.len() <= n {
        return sents.join(" ");
    }
    let freq = word_freq(text);
    let max = freq.values().cloned().fold(1.0, f64::max);
    let mut scored: Vec<(usize, f64)> = sents
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let toks: Vec<String> = tokens(s).into_iter().filter(|w| !is_stopword(w)).collect();
            let score: f64 = toks.iter().map(|w| freq.get(w).cloned().unwrap_or(0.0) / max).sum::<f64>() / (toks.len() as f64).sqrt().max(1.0);
            // lead bias: early sentences tend to carry the point
            (i, score + if i < 2 { 0.3 } else { 0.0 })
        })
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut pick: Vec<usize> = scored.into_iter().take(n).map(|x| x.0).collect();
    pick.sort();
    pick.into_iter().map(|i| sents[i].clone()).collect::<Vec<_>>().join(" ")
}

/// Recursive summarization: summarize each section, then summarize the section summaries.
pub fn summarize_recursive(sections: &[(String, String)]) -> String {
    if sections.len() <= 1 {
        return summarize_local(&sections.first().map(|s| s.1.clone()).unwrap_or_default(), 3);
    }
    let mut parts = vec![];
    for (heading, body) in sections {
        let s = summarize_local(body, 1);
        if !s.is_empty() {
            parts.push(if heading.is_empty() { format!("• {s}") } else { format!("• {heading}: {s}") });
        }
    }
    let overall = summarize_local(&sections.iter().map(|s| s.1.clone()).collect::<Vec<_>>().join("\n"), 2);
    format!("{overall}\n\n{}", parts.join("\n"))
}

pub fn summarize_row_local(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    let parts: Vec<&str> = text.split("; ").collect();
    let mut s = parts.iter().take(4).cloned().collect::<Vec<_>>().join(" · ");
    if s.chars().count() > 140 {
        s = s.chars().take(137).collect::<String>() + "…";
    }
    s
}

/// Retrieval QA without a model: rank sentences from retrieved passages by query overlap.
pub fn answer_local(question: &str, passages: &[(String, String)]) -> (String, Vec<usize>) {
    let q: Vec<String> = tokens(question).into_iter().filter(|w| !is_stopword(w) && w.len() > 1).collect();
    let mut scored: Vec<(f64, usize, String)> = vec![];
    for (i, (_title, body)) in passages.iter().enumerate() {
        for s in sentences(body) {
            let st = tokens(&s);
            let hits = q.iter().filter(|w| st.iter().any(|t| t.starts_with(w.as_str()) || w.starts_with(t.as_str()) && t.len() > 3)).count();
            if hits > 0 {
                let score = hits as f64 / (q.len() as f64).max(1.0) + 0.1 / (i as f64 + 1.0);
                scored.push((score, i, s));
            }
        }
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut used = vec![];
    let mut lines = vec![];
    for (_, i, s) in scored.into_iter().take(4) {
        if lines.contains(&s) {
            continue;
        }
        if !used.contains(&i) {
            used.push(i);
        }
        let n = used.iter().position(|x| *x == i).unwrap() + 1;
        lines.push(format!("{s} [{n}]"));
    }
    if lines.is_empty() {
        return ("I couldn't find anything in the knowledge base that answers that. Try different keywords, or create a page to capture the answer.".into(), vec![]);
    }
    (format!("Here's what the knowledge base says:\n\n{}", lines.join("\n")), used)
}

pub fn draft_local(prompt: &str) -> String {
    let topic = prompt.trim().trim_end_matches('.');
    let title_case: String = topic.chars().take(1).flat_map(|c| c.to_uppercase()).chain(topic.chars().skip(1)).collect();
    let lower = topic.to_lowercase();
    let sections: Vec<&str> = if lower.contains("meeting") || lower.contains("agenda") {
        vec!["Goals", "Agenda", "Discussion", "Decisions", "Action items"]
    } else if lower.contains("incident") || lower.contains("postmortem") || lower.contains("outage") {
        vec!["Summary", "Impact", "Timeline", "Root cause", "Remediation", "Follow-ups"]
    } else if lower.contains("plan") || lower.contains("project") || lower.contains("launch") {
        vec!["Overview", "Goals", "Scope", "Milestones", "Risks", "Owners"]
    } else if lower.contains("how") || lower.contains("guide") || lower.contains("setup") {
        vec!["Overview", "Prerequisites", "Steps", "Troubleshooting"]
    } else {
        vec!["Overview", "Background", "Details", "Open questions", "Next steps"]
    };
    let mut out = format!("# {title_case}\n");
    for s in sections {
        out.push_str(&format!("## {s}\n"));
        match s {
            "Steps" | "Milestones" | "Timeline" | "Agenda" => {
                out.push_str("1. \n2. \n3. \n");
            }
            "Action items" | "Follow-ups" | "Next steps" => out.push_str("[ ] \n"),
            "Risks" | "Open questions" | "Prerequisites" => out.push_str("- \n"),
            _ => out.push_str(&format!("Describe the {} of {}.\n", s.to_lowercase(), lower)),
        }
    }
    out
}

pub fn improve_local(text: &str) -> String {
    let fillers = [" very ", " really ", " just ", " basically ", " actually ", " literally ", " kind of ", " sort of "];
    let mut t = format!(" {} ", text.trim());
    for f in fillers {
        while t.contains(f) {
            t = t.replacen(f, " ", 1);
        }
    }
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    sentences(&t)
        .into_iter()
        .map(|s| {
            let mut c = s.chars();
            let s: String = c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default();
            if s.ends_with(['.', '!', '?']) {
                s
            } else {
                format!("{s}.")
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Pull (label, number) pairs out of free text: "Q1: 120", "Sales — 4.2k", "EU | 30", "apples 12".
pub fn chart_from_text(text: &str) -> Value {
    let re = regex::Regex::new(r"([A-Za-z][\w &'()/.]{0,40}?)\s*(?:[:=|–—]|\s-\s|\s)\s*\$?(-?\d[\d,]*(?:\.\d+)?)\s*([kKmM%])?(?:[^A-Za-z]|$)").unwrap();
    let mut labels: Vec<String> = vec![];
    let mut values = vec![];
    let mut unit = String::new();
    for line in text.lines() {
        for c in re.captures_iter(line) {
            let label = c[1].trim().to_string();
            let mut v: f64 = c[2].trim_end_matches(',').replace(',', "").parse().unwrap_or(0.0);
            match c.get(3).map(|m| m.as_str().to_lowercase()) {
                Some(s) if s == "k" => v *= 1000.0,
                Some(s) if s == "m" => v *= 1_000_000.0,
                Some(s) if s == "%" => unit = "%".into(),
                _ => {}
            }
            if !label.is_empty() && labels.len() < 24 && !labels.contains(&label) {
                labels.push(label);
                values.push(v);
            }
        }
    }
    let sum: f64 = values.iter().sum();
    let kind = if unit == "%" && sum > 95.0 && sum < 105.0 { "pie" } else { "bar" };
    json!({ "type": kind, "labels": labels, "values": values, "unit": unit })
}

/// Turn steps / sentences into a process flow: nodes + edges, detecting decisions.
pub fn flow_from_text(text: &str) -> Value {
    let mut steps: Vec<String> = vec![];
    for line in text.lines() {
        let l = line.trim().trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ')' | '-' | '*' | '•' | ' ')).trim();
        if l.is_empty() {
            continue;
        }
        if text.lines().filter(|x| !x.trim().is_empty()).count() == 1 {
            for part in l.split(|c| c == '.' || c == ';').flat_map(|s| s.split(" then ")) {
                let p = part.trim().trim_start_matches("and ").trim();
                if !p.is_empty() {
                    steps.push(p.to_string());
                }
            }
        } else {
            steps.push(l.to_string());
        }
    }
    steps.truncate(16);
    let nodes: Vec<Value> = steps
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let lower = s.to_lowercase();
            let kind = if lower.starts_with("if ") || lower.ends_with('?') || lower.contains(" whether ") {
                "decision"
            } else if i == 0 || i == steps.len() - 1 {
                "terminal"
            } else {
                "process"
            };
            let label: String = s.chars().take(60).collect();
            json!({ "id": i, "label": label, "kind": kind })
        })
        .collect();
    let edges: Vec<Value> = (1..steps.len())
        .map(|i| {
            let from_dec = nodes[i - 1]["kind"] == "decision";
            json!([i - 1, i, if from_dec { "yes" } else { "" }])
        })
        .collect();
    json!({ "nodes": nodes, "edges": edges })
}

/// Detect "Full Name (ACR)" acronym definitions in text.
pub fn find_acronym(text: &str, acr: &str) -> Option<String> {
    let needle = format!("({acr})");
    let idx = text.find(&needle)?;
    let before: Vec<&str> = text[..idx].split_whitespace().collect();
    let n = acr.chars().count().min(before.len());
    let words = &before[before.len() - n..];
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect::<String>().to_uppercase();
    if initials == acr.to_uppercase() {
        Some(words.join(" "))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chart_parse() {
        let v = chart_from_text("Deploys per quarter — Q1: 182, Q2: 240\nQ3 - 90\napples 1.5k");
        assert_eq!(v["labels"], json!(["Q1", "Q2", "Q3", "apples"]));
        assert_eq!(v["values"], json!([182.0, 240.0, 90.0, 1500.0]));
    }
    #[test]
    fn flow_parse() {
        let v = flow_from_text("Draft the spec. Then review. If approved? then ship");
        assert!(v["nodes"].as_array().unwrap().len() >= 3);
    }
    #[test]
    fn acronym() {
        assert_eq!(find_acronym("our Service Level Objective (SLO) is", "SLO").as_deref(), Some("Service Level Objective"));
    }
}
