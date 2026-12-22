//! Layered decision router — the fast, local layers.
//!
//! L0 deterministic rules (< 5 ms): a small grammar for common commands.
//! L1 label matching (10–100 ms): exact / contained match over the AX tree
//! labels collected by `observe`. Everything else is left to the caller
//! (`needs_planner`) or the local vision model (L2, see `decider`).

use crate::protocol::Label;

#[derive(Debug, Clone, PartialEq)]
pub enum L0Command {
    Open(String),
    ClickLabel(String),
    Key(String),
    Type(String),
    Scroll { direction: String, pages: f64 },
    Wait { ms: u64 },
}

fn strip_quotes(s: &str) -> String {
    let t = s.trim();
    for q in ['"', '\'', '“', '”', '「', '」'] {
        if t.starts_with(q) {
            if let Some(end) = t[1..].find(q) {
                return t[1..1 + end].to_string();
            }
        }
    }
    t.to_string()
}

/// Parse a short command into a deterministic action. No model involved.
pub fn parse_command(text: &str) -> Option<L0Command> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    let (verb, rest) = match t.split_once(char::is_whitespace) {
        Some((v, r)) => (v.to_ascii_lowercase(), r.trim()),
        None => (t.to_ascii_lowercase(), ""),
    };
    match verb.as_str() {
        "open" | "打开" if !rest.is_empty() => Some(L0Command::Open(rest.to_string())),
        "click" | "点击" if !rest.is_empty() => {
            let mut target = strip_quotes(rest);
            let lower = target.to_ascii_lowercase();
            if lower.starts_with("the ") {
                target = target[4..].to_string();
            }
            Some(L0Command::ClickLabel(target))
        }
        "key" | "press" | "按键" if !rest.is_empty() => Some(L0Command::Key(rest.to_string())),
        "type" | "输入" if !rest.is_empty() => Some(L0Command::Type(strip_quotes(rest))),
        "scroll" | "滚动" => {
            let mut parts = rest.split_whitespace();
            let direction = parts.next().unwrap_or("down").to_ascii_lowercase();
            let pages = parts
                .next()
                .and_then(|p| p.parse::<f64>().ok())
                .unwrap_or(1.0);
            Some(L0Command::Scroll { direction, pages })
        }
        "wait" | "等待" => {
            let raw = rest.trim();
            let (num, unit) = if let Some(n) = raw.strip_suffix("ms") {
                (n, "ms")
            } else if let Some(n) = raw.strip_suffix('s') {
                (n, "s")
            } else {
                (raw, "ms")
            };
            let value = num.trim().parse::<f64>().ok()?;
            let ms = if unit == "s" { value * 1000.0 } else { value };
            Some(L0Command::Wait {
                ms: ms.max(0.0) as u64,
            })
        }
        _ => None,
    }
}

fn is_interactive(role: &str) -> bool {
    matches!(
        role,
        "AXButton"
            | "AXLink"
            | "AXTextField"
            | "AXTextArea"
            | "AXCheckBox"
            | "AXRadioButton"
            | "AXPopUpButton"
            | "AXMenuItem"
            | "AXTabGroup"
            | "AXComboBox"
            | "AXSlider"
            | "AXSwitch"
            | "AXToggle"
            | "AXSearchField"
    )
}

fn normalize(s: &str) -> String {
    s.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

/// Match a target phrase against the labels of an observation.
///
/// Scores: exact = 1.0, containment (when the shorter side has >= 3 chars)
/// = 0.8, word-subset = 0.76. Only the unique best candidate at or above
/// `min_score` is returned; ties are treated as ambiguous (None).
pub fn match_label<'a>(
    target: &str,
    labels: &'a [Label],
    min_score: f64,
) -> Option<(&'a Label, f64)> {
    let needle = normalize(target);
    if needle.is_empty() {
        return None;
    }
    let mut scored: Vec<(&Label, f64)> = Vec::new();
    for label in labels {
        let name = normalize(label.name());
        if name.is_empty() {
            continue;
        }
        let score = if name == needle {
            1.0
        } else if (name.contains(&needle) || needle.contains(&name))
            && name.len().min(needle.len()) >= 3
        {
            0.8
        } else {
            let nt: Vec<&str> = needle.split(' ').collect();
            let name_tokens: Vec<&str> = name.split(' ').collect();
            if nt.len() > 1 && nt.iter().all(|w| name_tokens.contains(w)) {
                0.76
            } else {
                0.0
            }
        };
        if score > 0.0 {
            scored.push((label, score));
        }
    }
    scored.retain(|(_, s)| *s >= min_score);
    // Highest score first; on a tie prefer an interactive control over a
    // container (e.g. AXWindow "MyProjects" vs AXRadioButton "MyProjects").
    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| is_interactive(&b.0.role).cmp(&is_interactive(&a.0.role)))
    });
    match scored.as_slice() {
        [] => None,
        [one] => Some(*one),
        [first, second, ..]
            if first.1 > second.1
                || (first.1 == second.1
                    && is_interactive(&first.0.role)
                    && !is_interactive(&second.0.role)) =>
        {
            Some(*first)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(i: usize, title: &str) -> Label {
        Label {
            index: i,
            role: "AXButton".into(),
            title: title.into(),
            description: None,
            identifier: None,
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            enabled: true,
        }
    }

    #[test]
    fn parses_l0_commands() {
        assert_eq!(
            parse_command("open Safari"),
            Some(L0Command::Open("Safari".into()))
        );
        assert_eq!(
            parse_command("click \"Save\""),
            Some(L0Command::ClickLabel("Save".into()))
        );
        assert_eq!(
            parse_command("click the Save button"),
            Some(L0Command::ClickLabel("Save button".into()))
        );
        assert_eq!(
            parse_command("type hello"),
            Some(L0Command::Type("hello".into()))
        );
        assert_eq!(
            parse_command("key cmd+l"),
            Some(L0Command::Key("cmd+l".into()))
        );
        assert_eq!(
            parse_command("scroll down 2"),
            Some(L0Command::Scroll {
                direction: "down".into(),
                pages: 2.0
            })
        );
        assert_eq!(
            parse_command("wait 500ms"),
            Some(L0Command::Wait { ms: 500 })
        );
        assert_eq!(parse_command("wait 2s"), Some(L0Command::Wait { ms: 2000 }));
        assert_eq!(parse_command("do something"), None);
    }

    #[test]
    fn exact_label_wins() {
        let labels = vec![label(0, "Save"), label(1, "Save As…")];
        let (found, score) = match_label("Save", &labels, 0.8).unwrap();
        assert_eq!(found.index, 0);
        assert_eq!(score, 1.0);
    }

    #[test]
    fn ambiguous_contains_returns_none() {
        let labels = vec![label(0, "Submit order"), label(1, "Submit review")];
        assert!(match_label("Submit", &labels, 0.8).is_none());
    }

    #[test]
    fn interactive_wins_tie_over_window() {
        let mut window = label(0, "MyProjects");
        window.role = "AXWindow".into();
        let mut side = label(1, "MyProjects");
        side.role = "AXRadioButton".into();
        let labels = vec![window, side];
        let (found, _) = match_label("MyProjects", &labels, 0.8).unwrap();
        assert_eq!(found.index, 1);
    }

    #[test]
    fn containment_matches_single_candidate() {
        let labels = vec![label(0, "Address and search bar"), label(1, "Reload")];
        let (found, _) = match_label("address", &labels, 0.8).unwrap();
        assert_eq!(found.index, 0);
    }
}
