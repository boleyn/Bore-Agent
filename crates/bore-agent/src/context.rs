use super::{Host, checkpoint};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::ops::Range;

pub struct Limits {
    pub output: usize,
    pub input: usize,
}
impl Limits {
    pub fn new(context: usize) -> Result<Self, String> {
        if !(1024..=100_000_000).contains(&context) {
            return Err("invalid_model_context_limit".into());
        }
        let output = (context * 15 / 100).min(8192);
        Ok(Self {
            input: context - output - (context / 20).max(256),
            output,
        })
    }

    // All results in a round are protected together. Share the observation
    // budget among them so a large Read cannot crowd out the next model call.
    pub fn observation_chars(&self, calls: usize) -> usize {
        (self.input / calls.max(1) / 4).clamp(512, 12_000)
    }
}

// Budget estimate, reserving extra space for multibyte content and framing.
// Provider-reported usage (not this estimate) drives user-visible counters.
pub(super) fn cost(text: &str) -> usize {
    let ascii = text.as_bytes().iter().filter(|c| c.is_ascii()).count();
    ascii.div_ceil(3) + (text.len() - ascii).div_ceil(2) + 12
}

// A request must never contain an orphaned tool result, a duplicate call ID
// or an assistant call with one of its corresponding results missing.
pub fn groups(messages: &[Value]) -> Result<Vec<Range<usize>>, String> {
    let mut out = Vec::new();
    let mut end = 0;
    while end < messages.len() {
        let start = end;
        let m = &messages[start];
        end += 1;
        if m["role"] == "tool" {
            return Err("context_orphan_tool_result".into());
        }
        if m["role"] == "assistant"
            && let Some(calls) = m["tool_calls"].as_array()
        {
            let mut ids = HashSet::new();
            for call in calls {
                let id = call["id"].as_str().ok_or("context_invalid_tool_call")?;
                if !ids.insert(id) {
                    return Err("context_duplicate_tool_call".into());
                }
            }
            while !ids.is_empty() {
                let result = messages.get(end).ok_or("context_incomplete_tool_round")?;
                if result["role"] != "tool"
                    || !ids.remove(result["tool_call_id"].as_str().unwrap_or(""))
                {
                    return Err("context_incomplete_tool_round".into());
                }
                end += 1;
            }
        }
        out.push(start..end);
    }
    Ok(out)
}

#[derive(PartialEq)]
pub enum Compaction {
    Unchanged,
    Archived,
    Summarized(u64),
}

// Reclaim completed discovery results under pressure. Never touch a tool
// round that still belongs to the latest user request.
async fn reclaim<H: Host + ?Sized>(host: &H, history: &mut [Value]) -> Result<bool, String> {
    let mut ids = HashSet::new();
    let mut changed = false;
    for message in history {
        if message["role"] == "assistant" {
            for call in message["tool_calls"].as_array().into_iter().flatten() {
                if matches!(
                    call["function"]["name"].as_str(),
                    Some("Skill" | "search_tools")
                ) {
                    ids.insert(call["id"].clone());
                }
            }
        } else if message["role"] == "tool"
            && ids.remove(&message["tool_call_id"])
            && let Some(content) = message["content"].as_str()
            && content.chars().count() > 2_000
        {
            let path = host.archive(content.to_owned()).await?;
            message["content"] = json!(format!(
                "Earlier discovery result archived at {path}. Read it by range or repeat discovery."
            ));
            changed = true;
        }
    }
    Ok(changed)
}

fn group_cost(messages: &[Value]) -> usize {
    messages.iter().map(|m| cost(&m.to_string())).sum()
}

// When protected text alone is too large, leave its original JSON line in
// the archive and keep both ends. Do not rewrite tool IDs or arguments.
fn shorten(message: &mut Value, archive: &str, line: usize, limit: usize) {
    if !matches!(
        message["role"].as_str(),
        Some("user" | "tool" | "assistant")
    ) {
        return;
    }
    let Some(content) = message["content"].as_str() else {
        return;
    };
    if content.chars().count() <= limit {
        return;
    }
    let head = content.chars().take(limit / 2).collect::<String>();
    let tail = &content[content.char_indices().rev().nth(limit / 2 - 1).unwrap().0..];
    message["content"] = json!(format!(
        "{head}\n[Middle archived at {archive}, JSON line {line}. Read it before relying on omitted details.]\n{tail}"
    ));
}

pub async fn trim<H: Host + ?Sized>(
    host: &H,
    messages: &mut Vec<Value>,
    system: &str,
    tools: &[Value],
    limits: &Limits,
    model: &str,
) -> Result<Compaction, String> {
    let grouped = groups(messages)?;
    let fixed = cost(system) + cost(&serde_json::to_string(tools).unwrap()) + 128;
    let target = limits.input * 7 / 10;
    let lines: Vec<_> = messages.iter().map(Value::to_string).collect();
    let initial = fixed + lines.iter().map(|line| cost(line)).sum::<usize>();
    if initial <= target {
        return Ok(Compaction::Unchanged);
    }
    if fixed >= limits.input {
        return Err("context_budget_exceeded: instructions too large".into());
    }
    let last_user = grouped
        .iter()
        .rposition(|r| messages[r.start]["role"] == "user");
    let prior = last_user.map_or(0, |i| grouped[i].start);
    let reclaimed = reclaim(host, &mut messages[..prior]).await?;
    if initial <= limits.input || reclaimed && fixed + group_cost(messages) <= limits.input {
        return Ok(if reclaimed {
            Compaction::Archived
        } else {
            Compaction::Unchanged
        });
    }

    let archive = host.archive(lines.join("\n")).await?;
    let mut marker = checkpoint::marker(&archive, &messages[..prior], limits.input);
    let mut keep: Vec<bool> = grouped
        .iter()
        .enumerate()
        .map(|(i, range)| {
            Some(i) == last_user
                || i + 1 == grouped.len()
                || matches!(
                    messages[range.start]["role"].as_str(),
                    Some("system" | "developer")
                )
        })
        .collect();
    let protected: Vec<_> = grouped
        .iter()
        .zip(&keep)
        .filter_map(|(range, yes)| yes.then_some(range.clone()))
        .flatten()
        .collect();
    let protected_cost = |messages: &[Value]| {
        fixed
            + cost(&marker.to_string())
            + protected
                .iter()
                .map(|&i| cost(&messages[i].to_string()))
                .sum::<usize>()
    };
    let mut used = protected_cost(messages);
    if used > limits.input {
        let limit = (limits.input / protected.len().max(1) / 4).clamp(64, 4_000);
        for &i in &protected {
            shorten(&mut messages[i], &archive, i + 1, limit);
        }
        used = protected_cost(messages);
        if used > limits.input {
            return Err("context_budget_exceeded: protected turn or instructions too large".into());
        }
    }
    for (i, range) in grouped.iter().enumerate().rev() {
        if keep[i] {
            continue;
        }
        let size = group_cost(&messages[range.clone()]);
        if used + size > target {
            break;
        }
        used += size;
        keep[i] = true;
    }
    // If an older request did not fit, exclude its reply too. Otherwise the
    // model might attribute that reply to the archive marker or current user.
    let mut included_request = false;
    for (i, range) in grouped[..last_user.unwrap_or(0)].iter().enumerate() {
        match messages[range.start]["role"].as_str() {
            Some("user") => included_request = keep[i],
            Some("assistant") if !included_request => keep[i] = false,
            _ => {}
        }
    }

    let omitted: Vec<_> = grouped
        .iter()
        .zip(&keep)
        .filter(|(_, yes)| !**yes)
        .flat_map(|(range, _)| lines[range.clone()].iter().map(String::as_str))
        .collect();
    let mut result = Compaction::Archived;
    if !omitted.is_empty()
        && limits.input - used > 128
        && let Ok((notes, tokens)) = checkpoint::summarize(host, model, limits, &omitted).await
    {
        checkpoint::add_notes(&mut marker, &notes, limits.input - used);
        result = Compaction::Summarized(tokens);
    }
    let mut compact = vec![marker];
    for (range, yes) in grouped.into_iter().zip(keep) {
        if yes {
            compact.extend(messages[range].iter_mut().map(Value::take));
        }
    }
    *messages = compact;
    Ok(result)
}

pub async fn cap_observation<H: Host + ?Sized>(
    host: &H,
    content: &str,
    max_chars: usize,
) -> String {
    let n = content.chars().count();
    if n <= max_chars {
        return content.to_owned();
    }
    let note = match host.archive(content.to_owned()).await {
        Ok(path) => format!("Full observation saved: {path}. Read by range."),
        Err(_) => "OUTPUT_ARCHIVE_FAILED: the omitted middle is unavailable.".into(),
    };
    let preview = (max_chars.saturating_sub(300) / 2).max(1);
    let prefix: String = content.chars().take(preview).collect();
    let suffix = &content[content.char_indices().rev().nth(preview - 1).unwrap().0..];
    format!(
        "{note} The tool already returned. Do not repeat a mutation to recover output.\n\n{prefix}\n\n[Middle omitted]\n\n{suffix}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_tool_rounds_atomic() {
        let call = json!({"role":"assistant","tool_calls":[{"id":"one"},{"id":"two"}]});
        let reply = json!({"role":"tool","tool_call_id":"two"});
        assert!(groups(std::slice::from_ref(&reply)).is_err());
        assert!(groups(&[call.clone(), reply.clone()]).is_err());
        assert_eq!(
            groups(&[
                call,
                reply,
                json!({"role":"tool","tool_call_id":"one"}),
                json!({"role":"user"})
            ])
            .unwrap(),
            vec![0..3, 3..4]
        );
    }
}
