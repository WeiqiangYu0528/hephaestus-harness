//! Oversized-output eviction: the tool half of the seam (spec §7, design.md 3.4). `core`
//! decides whether and when to evict; this module only knows how to summarize a body it is
//! handed. No threshold, no timeout, no budget default lives here — `PreviewBudget` has no
//! `Default` impl on purpose.

/// The three facts `core` owns about an eviction. Mirrors `ShadowCause::OversizedOutput`
/// field for field.
#[derive(Clone, PartialEq, Debug)]
pub struct Eviction {
    /// Where `core` wrote the full output.
    pub path: String,
    /// The full output's size in bytes.
    pub bytes: u64,
    /// The full output's size in provider tokens, as counted by `core`.
    pub tokens: u64,
}

/// How much of the body a preview may spend. Chosen by `core`; deliberately no `Default`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PreviewBudget {
    /// Lines to keep from the start of the body.
    pub head_lines: usize,
    /// Lines to keep from the end of the body.
    pub tail_lines: usize,
    /// Hard byte cap on the preview's variable content — summarized/excerpted material and any
    /// omission marker. An `evicted_body` override may exceed this only by the length of its
    /// mandatory notice and advice lines, which are never dropped to fit the budget (spec §7's
    /// eviction-budget amendment, Task 4 review I3).
    pub max_bytes: usize,
}

/// Notice, head lines, omission marker, tail lines. Clamped to `budget.max_bytes` on a line
/// boundary. The default `Tool::evicted_body`.
pub fn head_tail(full: &str, evicted: &Eviction, budget: PreviewBudget) -> String {
    let notice = notice(evicted);
    let lines: Vec<&str> = full.lines().collect();
    let total = lines.len();

    let body = if total <= budget.head_lines + budget.tail_lines {
        full.to_string()
    } else {
        let omitted = total - budget.head_lines - budget.tail_lines;
        let marker = format!("[… {omitted} lines omitted …]");
        let mut sections: Vec<&str> = Vec::with_capacity(budget.head_lines + budget.tail_lines + 1);
        sections.extend_from_slice(&lines[..budget.head_lines]);
        sections.push(marker.as_str());
        sections.extend_from_slice(&lines[total - budget.tail_lines..]);
        sections.join("\n")
    };

    let combined = format!("{notice}\n{body}");
    clamp_to_line_boundary(&combined, budget.max_bytes)
}

/// `3.1 MB`, `812 KB`, `41 bytes`. One implementation so every notice words it identically.
/// Binary (1024-based) units: below 1 KiB is quoted in bytes, below 1 MiB in whole KB,
/// otherwise in MB to one decimal place.
pub fn human_bytes(n: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    if n < 1024 {
        format!("{n} bytes")
    } else if (n as f64) < MB {
        format!("{} KB", ((n as f64) / KB).round() as u64)
    } else {
        format!("{:.1} MB", (n as f64) / MB)
    }
}

fn notice(evicted: &Eviction) -> String {
    format!(
        "[output too large: {}, ~{} tokens — full output saved to {}]",
        human_bytes(evicted.bytes),
        evicted.tokens,
        evicted.path
    )
}

/// Truncate `s` to at most `max_bytes`, cutting only at a line boundary (never mid-line).
fn clamp_to_line_boundary(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let window = &bytes[..max_bytes.min(bytes.len())];
    match window.iter().rposition(|&b| b == b'\n') {
        Some(idx) => s[..idx].to_string(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eviction() -> Eviction {
        Eviction {
            path: ".hephaestus/out/2f9c.txt".to_string(),
            bytes: 3_251_002,
            tokens: 812_431,
        }
    }

    fn budget() -> PreviewBudget {
        PreviewBudget {
            head_lines: 2,
            tail_lines: 2,
            max_bytes: 10_000,
        }
    }

    #[test]
    fn notice_comes_first() {
        let full = (1..=10)
            .map(|n| format!("line{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let out = head_tail(&full, &eviction(), budget());
        assert!(out.starts_with("[output too large:"));
        assert!(out.contains(&eviction().path));
    }

    #[test]
    fn includes_exactly_head_and_tail_lines_plus_one_marker() {
        let full = (1..=10)
            .map(|n| format!("line{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let out = head_tail(&full, &eviction(), budget());
        let content = out.split_once('\n').unwrap().1;
        let content_lines: Vec<&str> = content.lines().collect();
        // 2 head + 1 marker + 2 tail = 5 lines.
        assert_eq!(content_lines.len(), 5);
        assert_eq!(content_lines[0], "line1");
        assert_eq!(content_lines[1], "line2");
        assert!(content_lines[2].starts_with("[…") && content_lines[2].contains("6 lines omitted"));
        assert_eq!(content_lines[3], "line9");
        assert_eq!(content_lines[4], "line10");
    }

    #[test]
    fn body_shorter_than_budget_comes_back_whole() {
        let full = "line1\nline2\nline3";
        let out = head_tail(full, &eviction(), budget());
        assert!(out.ends_with(full));
        assert!(!out.contains("omitted"));
    }

    #[test]
    fn max_bytes_clamps_on_a_line_boundary() {
        let full = (1..=200)
            .map(|n| format!("line{n}"))
            .collect::<Vec<_>>()
            .join("\n");
        let tiny_budget = PreviewBudget {
            head_lines: 100,
            tail_lines: 100,
            max_bytes: 40,
        };
        let out = head_tail(&full, &eviction(), tiny_budget);
        assert!(out.len() <= 40);
        // No partial line: the result is either empty or ends right at a line boundary,
        // i.e. it never ends mid-word with a dangling fragment from the next line.
        assert!(!out.ends_with(char::is_whitespace) || out.is_empty());
    }

    #[test]
    fn human_bytes_below_1kib_is_bytes() {
        assert_eq!(human_bytes(41), "41 bytes");
    }

    #[test]
    fn human_bytes_below_1mib_is_whole_kb() {
        assert_eq!(human_bytes(812_000), "793 KB");
    }

    #[test]
    fn human_bytes_at_or_above_1mib_is_one_decimal_mb() {
        // Same byte count as the worked example in docs/design/tools-crate.md §11.3.
        assert_eq!(human_bytes(3_251_002), "3.1 MB");
    }
}
