//! Native WinRT OCR abstraction, CJK space collapsing, and `|` OR / fuzzy text matching.

pub mod preprocess;
pub mod winrt;

pub use winrt::WinRtOcr;

use cu_core::capture::RawFrame;

use crate::error::PerceptionResult;
use crate::types::TextMatch;

/// Pluggable OCR engine trait (P1: WinRT; P1.5: optional pure-Rust fallback).
pub trait OcrEngine: Send {
    fn recognize(&mut self, frame: &RawFrame) -> PerceptionResult<Vec<TextMatch>>;
    fn name(&self) -> &'static str;
}

#[inline]
fn is_cjk(c: char) -> bool {
    matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3000}'..='\u{303F}' | '\u{FF00}'..='\u{FFEF}')
}

/// Collapse extraneous spaces inserted by WinRT OCR between adjacent CJK characters.
pub fn collapse_cjk_spaces(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            let prev_cjk = out.chars().last().map(is_cjk).unwrap_or(false);
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            let next_cjk = chars.get(j).copied().map(is_cjk).unwrap_or(false);
            if !(prev_cjk && next_cjk) {
                out.push(' ');
            }
            i = j;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out.trim().to_string()
}

fn char_dice_similarity(a: &str, b: &str) -> f32 {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    if ac.is_empty() || bc.is_empty() {
        return 0.0;
    }
    let mut used = vec![false; bc.len()];
    let mut matches = 0usize;
    for &ch in &ac {
        if let Some(pos) = bc
            .iter()
            .enumerate()
            .position(|(idx, &c)| !used[idx] && c == ch)
        {
            used[pos] = true;
            matches += 1;
        }
    }
    (2.0 * matches as f32) / (ac.len() + bc.len()) as f32
}

/// Filter `lines` by `query` supporting `|` OR alternatives (e.g. `"运行|确定"`) and optional
/// sliding-window fuzzy fallback for 3+ character queries.
pub fn filter_text_matches(lines: &[TextMatch], query: &str, fuzzy: bool) -> Vec<TextMatch> {
    let alts: Vec<String> = query
        .split('|')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if alts.is_empty() {
        return lines.to_vec();
    }

    // Pass 1: exact substring match
    let mut exact = Vec::new();
    for item in lines {
        let hay = item.text.to_lowercase();
        if alts.iter().any(|q| hay.contains(q)) {
            let mut m = item.clone();
            m.confidence = 1.0;
            exact.push(m);
        }
    }
    if !exact.is_empty() || !fuzzy {
        return exact;
    }

    // Pass 2: sliding-window fuzzy fallback for 3+ char queries
    let mut approx = Vec::new();
    for item in lines {
        let hay_chars: Vec<char> = item.text.to_lowercase().chars().collect();
        let mut best = 0.0f32;
        for q in &alts {
            let qlen = q.chars().count();
            if qlen < 3 {
                continue;
            }
            if hay_chars.len() <= qlen {
                let hay_str: String = hay_chars.iter().collect();
                best = best.max(char_dice_similarity(&hay_str, q));
            } else {
                for win in hay_chars.windows(qlen) {
                    let sub: String = win.iter().collect();
                    best = best.max(char_dice_similarity(&sub, q));
                }
            }
        }
        if best >= 0.72 {
            let mut m = item.clone();
            m.confidence = best;
            approx.push(m);
        }
    }
    approx.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    approx
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::MatchSource;
    use cu_core::geometry::{Point, Rect};

    #[test]
    fn cjk_space_collapse_preserves_latin_spaces() {
        assert_eq!(collapse_cjk_spaces("保 存 文 件"), "保存文件");
        assert_eq!(
            collapse_cjk_spaces("Hello World 测 试 3D"),
            "Hello World 测试 3D"
        );
    }

    #[test]
    fn or_query_and_fuzzy_fallback() {
        let lines = vec![
            TextMatch {
                text: "确认保存".into(),
                line_text: "确认保存".into(),
                rect: Rect::new(0, 0, 50, 20),
                screen_center: Point::new(25, 10),
                source: MatchSource::Ocr,
                confidence: 1.0,
            },
            TextMatch {
                text: "地图一3D视图".into(),
                line_text: "地图一3D视图".into(),
                rect: Rect::new(0, 30, 80, 50),
                screen_center: Point::new(40, 40),
                source: MatchSource::Ocr,
                confidence: 1.0,
            },
        ];

        let exact = filter_text_matches(&lines, "取消|确认", false);
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].text, "确认保存");

        let fuzzy = filter_text_matches(&lines, "地图_3D", true);
        assert_eq!(fuzzy.len(), 1);
        assert_eq!(fuzzy[0].text, "地图一3D视图");
        assert!(fuzzy[0].confidence >= 0.72);
    }
}
