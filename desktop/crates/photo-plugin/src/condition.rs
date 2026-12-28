//! 声明式布尔条件表达式求值器（主线程零 IPC、零分配风格）。
//!
//! 语法支持：
//! - 逻辑运算：`||`（最低优先级）、`&&`、一元 `!`、括号 `(...)`；
//! - 上下文原子：`has_dir`、`writable_dir`、`has_items`、`has_photos`、`has_selection`、
//!   `single_selection`、`multi_selection`、`view_grid`、`view_preview`、
//!   `is_image`、`is_video`、`is_audio`、`has_active_filters`、`has_unrecognized`、
//!   `has_review_items`、`is_recognizing`、`has_image_taggers`、`true`、`false`；
//! - 能力原子：`has_extension:<point_or_prefix.*>`、`has_plugin:<id>`。

use crate::capabilities::EffectiveCapabilities;

/// 求值上下文快照（由宿主 `AppState` 在渲染或派发前现场组装）。
#[derive(Debug, Clone, Default)]
pub struct ConditionContext<'a> {
    pub has_dir: bool,
    pub writable_dir: bool,
    pub has_items: bool,
    pub selected_count: usize,
    pub has_target_photo: bool,
    pub view_grid: bool,
    pub view_preview: bool,
    pub is_image: bool,
    pub is_video: bool,
    pub is_audio: bool,
    pub has_active_filters: bool,
    pub has_unrecognized: bool,
    pub has_review_items: bool,
    pub is_recognizing: bool,
    pub capabilities: Option<&'a EffectiveCapabilities>,
}

/// 解析并求值 `visible_when` / `enable_when` 布尔表达式。
///
/// - 空串 / `None` 返回 `true`；
/// - 语法非法或包含未知原子时按 fail-closed 返回 `false`。
pub fn evaluate_condition(expr: Option<&str>, ctx: &ConditionContext<'_>) -> bool {
    let Some(raw) = expr.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let tokens = tokenize(raw);
    if tokens.is_empty() {
        return false;
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        ctx,
    };
    match parser.parse_or() {
        Some(res) if parser.pos == parser.tokens.len() => res.value,
        _ => false,
    }
}

/// 对 `enable_when` / `when` 求值并返回面向用户的简短不可用原因；满足条件或未配置返回 `None`。
pub fn evaluate_condition_reason(
    expr: Option<&str>,
    ctx: &ConditionContext<'_>,
) -> Option<&'static str> {
    let Some(raw) = expr.map(str::trim).filter(|s| !s.is_empty()) else {
        return None;
    };
    let tokens = tokenize(raw);
    if tokens.is_empty() {
        return Some("当前状态不可用");
    }
    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        ctx,
    };
    match parser.parse_or() {
        Some(res) if parser.pos == parser.tokens.len() => {
            if res.value {
                None
            } else {
                Some(res.reason.unwrap_or("当前状态不可用"))
            }
        }
        _ => Some("当前状态不可用"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token<'a> {
    Or,
    And,
    Not,
    LParen,
    RParen,
    Atom(&'a str),
}

fn tokenize(input: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'(' {
            tokens.push(Token::LParen);
            i += 1;
            continue;
        }
        if b == b')' {
            tokens.push(Token::RParen);
            i += 1;
            continue;
        }
        if b == b'!' {
            tokens.push(Token::Not);
            i += 1;
            continue;
        }
        if b == b'&' && bytes.get(i + 1) == Some(&b'&') {
            tokens.push(Token::And);
            i += 2;
            continue;
        }
        if b == b'|' && bytes.get(i + 1) == Some(&b'|') {
            tokens.push(Token::Or);
            i += 2;
            continue;
        }
        let start = i;
        while i < bytes.len() {
            let c = bytes[i];
            if c.is_ascii_whitespace() || matches!(c, b'(' | b')' | b'!' | b'&' | b'|') {
                break;
            }
            i += 1;
        }
        tokens.push(Token::Atom(&input[start..i]));
    }
    tokens
}

#[derive(Clone, Copy)]
struct EvalOutcome {
    value: bool,
    reason: Option<&'static str>,
}

struct Parser<'a, 't> {
    tokens: &'t [Token<'a>],
    pos: usize,
    ctx: &'t ConditionContext<'a>,
}

impl<'a, 't> Parser<'a, 't> {
    fn peek(&self) -> Option<&Token<'a>> {
        self.tokens.get(self.pos)
    }

    fn parse_or(&mut self) -> Option<EvalOutcome> {
        let mut lhs = self.parse_and()?;
        while matches!(self.peek(), Some(Token::Or)) {
            self.pos += 1;
            let rhs = self.parse_and()?;
            lhs = EvalOutcome {
                value: lhs.value || rhs.value,
                reason: if lhs.value || rhs.value {
                    None
                } else {
                    lhs.reason.or(rhs.reason)
                },
            };
        }
        Some(lhs)
    }

    fn parse_and(&mut self) -> Option<EvalOutcome> {
        let mut lhs = self.parse_unary()?;
        while matches!(self.peek(), Some(Token::And)) {
            self.pos += 1;
            let rhs = self.parse_unary()?;
            let ok = lhs.value && rhs.value;
            let reason = if ok {
                None
            } else if !lhs.value {
                lhs.reason
            } else {
                rhs.reason
            };
            lhs = EvalOutcome { value: ok, reason };
        }
        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<EvalOutcome> {
        if matches!(self.peek(), Some(Token::Not)) {
            self.pos += 1;
            let inner = self.parse_unary()?;
            return Some(EvalOutcome {
                value: !inner.value,
                reason: if !inner.value {
                    None
                } else {
                    Some("当前状态不可用")
                },
            });
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Option<EvalOutcome> {
        match self.peek()?.clone() {
            Token::LParen => {
                self.pos += 1;
                let inner = self.parse_or()?;
                if !matches!(self.peek(), Some(Token::RParen)) {
                    return None;
                }
                self.pos += 1;
                Some(inner)
            }
            Token::Atom(atom) => {
                self.pos += 1;
                eval_atom(atom, self.ctx)
            }
            _ => None,
        }
    }
}

fn eval_atom(atom: &str, ctx: &ConditionContext<'_>) -> Option<EvalOutcome> {
    if let Some(pattern) = atom.strip_prefix("has_extension:") {
        let ok = ctx
            .capabilities
            .is_some_and(|c| c.has_extension_pattern(pattern));
        return Some(EvalOutcome {
            value: ok,
            reason: (!ok).then_some("未启用所需扩展插件"),
        });
    }
    if let Some(pid) = atom.strip_prefix("has_plugin:") {
        let trimmed = pid.trim();
        let ok = !trimmed.is_empty() && ctx.capabilities.is_some_and(|c| c.is_enabled(trimmed));
        return Some(EvalOutcome {
            value: ok,
            reason: (!ok).then_some("未启用所需插件"),
        });
    }

    let (value, fail_reason) = match atom {
        "true" => (true, "当前状态不可用"),
        "false" => (false, "当前状态不可用"),
        "has_dir" => (ctx.has_dir, "未打开目录"),
        "writable_dir" => (
            ctx.has_dir && ctx.writable_dir,
            if !ctx.has_dir {
                "未打开目录"
            } else {
                "只读存储卡不可用"
            },
        ),
        "has_items" | "has_photos" => (ctx.has_items, "当前目录无照片"),
        "has_selection" => (ctx.has_target_photo || ctx.selected_count > 0, "需选中照片"),
        "single_selection" => (
            ctx.selected_count == 1 || (ctx.selected_count == 0 && ctx.has_target_photo),
            "需单选照片",
        ),
        "multi_selection" => (ctx.selected_count > 1, "需多选照片"),
        "view_grid" => (ctx.view_grid, "仅网格视图可用"),
        "view_preview" => (ctx.view_preview, "仅预览视图可用"),
        "is_image" => (ctx.is_image, "仅图片格式可用"),
        "is_video" => (ctx.is_video, "仅视频格式可用"),
        "is_audio" => (ctx.is_audio, "仅音频格式可用"),
        "has_active_filters" => (ctx.has_active_filters, "未启用筛选条件"),
        "has_unrecognized" => (ctx.has_unrecognized, "当前目录无未识别照片"),
        "has_review_items" => (ctx.has_review_items, "当前无待复核项目"),
        "is_recognizing" => (ctx.is_recognizing, "当前未在识别"),
        "has_image_taggers" => (
            ctx.capabilities.is_some_and(|c| c.has_image_taggers),
            "未启用图片标签器插件",
        ),
        _ => return None,
    };

    Some(EvalOutcome {
        value,
        reason: (!value).then_some(fail_reason),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::PluginManifest;

    fn sample_caps() -> EffectiveCapabilities {
        let src = r#"
schema = 1
id = "pitta.detector.test"
name = "Test Detector"
version = "1.0.0"
category = "recognition"
pitta_version = ">=0.2.0, <2.0.0"
license = "MIT"
commercial_ok = true

[process]
command = "bin/det"

[[extensions]]
point = "recognize.detector"
driver = "process"

[[extensions]]
point = "recognize.image_tagger"
driver = "process"
"#;
        let m = PluginManifest::from_toml_str(src).unwrap();
        EffectiveCapabilities::from_enabled_manifests([&m])
    }

    #[test]
    fn test_condition_boolean_logic_and_precedence() {
        let caps = sample_caps();
        let ctx = ConditionContext {
            has_dir: true,
            writable_dir: false,
            has_items: true,
            selected_count: 1,
            view_grid: true,
            is_image: true,
            is_recognizing: false,
            capabilities: Some(&caps),
            ..Default::default()
        };

        assert!(evaluate_condition(None, &ctx));
        assert!(evaluate_condition(Some("  "), &ctx));
        assert!(evaluate_condition(
            Some("has_items && !is_recognizing && has_extension:recognize.*"),
            &ctx
        ));
        assert!(evaluate_condition(
            Some("multi_selection || (single_selection && is_image)"),
            &ctx
        ));
        assert!(evaluate_condition(
            Some("has_plugin:pitta.detector.test && has_extension:recognize.detector"),
            &ctx
        ));
        assert!(!evaluate_condition(
            Some("writable_dir && has_selection"),
            &ctx
        ));
        assert_eq!(
            evaluate_condition_reason(Some("has_selection && writable_dir"), &ctx),
            Some("只读存储卡不可用")
        );
        assert_eq!(
            evaluate_condition_reason(Some("multi_selection"), &ctx),
            Some("需多选照片")
        );
        assert!(!evaluate_condition(Some("unknown_atom"), &ctx));
        assert!(!evaluate_condition(Some("(has_items"), &ctx));
        assert!(!evaluate_condition(Some("has_items &&"), &ctx));
    }
}
