//! BM25 scoring over visible tool metadata. An exact identifier always ranks
//! first. Chinese capability hints bridge short queries to English schemas.
use super::Tool;
use std::collections::{HashMap, HashSet};

const HINTS: &[(&[&str], &str)] = &[
    (
        &["定时", "提醒", "每周", "每天"],
        "schedules schedule task reminder",
    ),
    (
        &["文件", "读取", "写入", "修改", "目录"],
        "file read write edit glob grep",
    ),
    (&["网页", "网站", "联网"], "web fetch search"),
    (&["计划", "规划", "待办"], "plan todo"),
    (&["技能"], "skill"),
    (&["发票", "开票"], "invoice finance"),
    (&["客户", "商机"], "customer crm leads"),
    (&["子任务", "子智能体", "委派"], "agent delegate"),
    (&["记忆", "偏好"], "memory"),
];

fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut previous_lower = false;
    for c in text.chars() {
        let ascii = c.is_ascii_alphanumeric();
        if !word.is_empty() && (!ascii || previous_lower && c.is_ascii_uppercase()) {
            out.push(std::mem::take(&mut word));
        }
        if ascii {
            word.push(c.to_ascii_lowercase())
        } else if matches!(c as u32, 0x3400..=0x4dbf|0x4e00..=0x9fff|0xf900..=0xfaff|0x20000..=0x2fa1f|0x30000..=0x3347f)
        {
            out.push(c.to_string());
        }
        previous_lower = c.is_ascii_lowercase();
    }
    if !word.is_empty() {
        out.push(word)
    }
    out
}

pub(super) fn rank(tools: &[&Tool], query: &str) -> Vec<usize> {
    let mut terms: HashSet<_> = tokens(query).into_iter().collect();
    for (hints, en) in HINTS {
        if hints.iter().any(|h| query.contains(h)) {
            terms.extend(tokens(en));
        }
    }
    let mut frequency = HashMap::new();
    let mut total = 0;
    let docs: Vec<_> = tools
        .iter()
        .map(|tool| {
            let mut words = tokens(&tool.document());
            words.extend(tokens(&tool.instruction_skills.join(" ")));
            let length = words.len();
            total += length;
            let mut counts = HashMap::new();
            for word in words {
                if let Some(term) = terms.get(&word) {
                    *counts.entry(term).or_insert(0usize) += 1;
                }
            }
            for &key in counts.keys() {
                *frequency.entry(key).or_insert(0usize) += 1;
            }
            (length, counts)
        })
        .collect();
    let average = (total as f64 / tools.len().max(1) as f64).max(1.0);
    let mut scored = Vec::new();
    for (i, (len, counts)) in docs.into_iter().enumerate() {
        let tool = tools[i];
        let exact = tool.name.eq_ignore_ascii_case(query);
        if counts.is_empty() && !exact {
            continue;
        }
        let name = tokens(&tool.name);
        let mut score = 0.0_f64;
        // Sum terms in fixed order for reproducibility across processes.
        let mut hits = counts.into_iter().collect::<Vec<_>>();
        hits.sort_unstable_by_key(|&(term, _)| term);
        for (term, tf) in hits {
            let df = frequency[term];
            let idf = (1.0 + ((tools.len() - df) as f64 + 0.5) / (df as f64 + 0.5)).ln();
            let tf = tf as f64;
            score += idf * tf * 2.2 / (tf + 1.2 * (0.25 + 0.75 * len as f64 / average));
            if name.contains(term) {
                score += 2.0
            }
        }
        scored.push((i, exact, score));
    }
    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.total_cmp(&a.2))
            .then_with(|| tools[a.0].name.cmp(&tools[b.0].name))
    });
    scored.into_iter().map(|(i, _, _)| i).collect()
}
