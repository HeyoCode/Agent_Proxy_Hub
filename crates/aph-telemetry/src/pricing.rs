//! 主流大模型百万 Token 单价目录（支持内置前缀匹配与用户自定义定价覆盖）。

use aph_core::telemetry_models::{ModelPricingRule, UsageLogEntry};
use std::sync::RwLock;

/// 默认内置 23 条主流大模型定价规则（美元 / 1M Tokens）
fn built_in_rules() -> Vec<ModelPricingRule> {
    vec![
        rule("claude-opus-4-5", "Claude Opus 4.5", 15.0, 75.0, 1.50, 18.75),
        rule("claude-sonnet-4-5", "Claude Sonnet 4.5", 3.0, 15.0, 0.30, 3.75),
        rule("claude-opus-4", "Claude Opus 4.x", 15.0, 75.0, 1.50, 18.75),
        rule("claude-sonnet-4", "Claude Sonnet 4.x", 3.0, 15.0, 0.30, 3.75),
        rule("claude-3-7-sonnet", "Claude 3.7 Sonnet", 3.0, 15.0, 0.30, 3.75),
        rule("claude-3-5-sonnet", "Claude 3.5 Sonnet", 3.0, 15.0, 0.30, 3.75),
        rule("claude-haiku", "Claude Haiku", 0.80, 4.0, 0.08, 1.00),
        rule("gpt-5", "OpenAI GPT-5 / Codex", 1.25, 10.0, 0.125, 0.0),
        rule("gpt-4.1-mini", "GPT-4.1 Mini", 0.40, 1.60, 0.10, 0.0),
        rule("gpt-4.1", "GPT-4.1", 2.00, 8.00, 0.50, 0.0),
        rule("gpt-4o-mini", "GPT-4o Mini", 0.15, 0.60, 0.075, 0.0),
        rule("gpt-4o", "GPT-4o", 2.50, 10.00, 1.25, 0.0),
        rule("o3-mini", "OpenAI o3-mini", 1.10, 4.40, 0.55, 0.0),
        rule("o3", "OpenAI o3", 2.00, 8.00, 0.50, 0.0),
        rule("o4-mini", "OpenAI o4-mini", 1.10, 4.40, 0.275, 0.0),
        rule("gemini-4-carbon", "Gemini 4 Carbon", 1.25, 10.00, 0.31, 0.0),
        rule("gemini-4-neon", "Gemini 4 Neon", 1.25, 10.00, 0.31, 0.0),
        rule("gemini-4", "Gemini 4.x", 0.50, 3.00, 0.125, 0.0),
        rule("gemini-3-5", "Gemini 3.5", 1.25, 10.00, 0.31, 0.0),
        rule("gemini-2.5-pro", "Gemini 2.5 Pro", 1.25, 10.00, 0.31, 0.0),
        rule("gemini-2.5-flash", "Gemini 2.5 Flash", 0.15, 0.60, 0.0375, 0.0),
        rule("deepseek-reasoner", "DeepSeek R1", 0.55, 2.19, 0.14, 0.0),
        rule("deepseek-chat", "DeepSeek Chat", 0.27, 1.10, 0.07, 0.0),
    ]
}

fn rule(
    pattern: &str,
    display_name: &str,
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
) -> ModelPricingRule {
    ModelPricingRule {
        pattern: pattern.to_string(),
        display_name: display_name.to_string(),
        input_per_million: input,
        output_per_million: output,
        cache_read_per_million: cache_read,
        cache_write_per_million: cache_write,
        is_custom: false,
    }
}

/// 主流大模型百万 Token 单价目录
pub struct ModelPricingCatalog {
    built_in: Vec<ModelPricingRule>,
    custom_rules: RwLock<Vec<ModelPricingRule>>,
}

impl Default for ModelPricingCatalog {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelPricingCatalog {
    pub fn new() -> Self {
        let mut built_in = built_in_rules();
        // 预先按 pattern 长度降序排好，确保更具体的前缀优先匹配（但保留原顺序用于展示）
        let _ = &mut built_in;
        Self {
            built_in,
            custom_rules: RwLock::new(Vec::new()),
        }
    }

    /// 更新用户自定义模型定价覆盖规则
    pub fn set_custom_rules(&self, rules: &[ModelPricingRule]) {
        let cleaned: Vec<ModelPricingRule> = rules
            .iter()
            .filter(|r| !r.pattern.trim().is_empty())
            .map(|r| {
                let pat = r.pattern.trim().to_string();
                let display = if r.display_name.trim().is_empty() {
                    pat.clone()
                } else {
                    r.display_name.trim().to_string()
                };
                ModelPricingRule {
                    pattern: pat,
                    display_name: display,
                    input_per_million: r.input_per_million,
                    output_per_million: r.output_per_million,
                    cache_read_per_million: r.cache_read_per_million,
                    cache_write_per_million: r.cache_write_per_million,
                    is_custom: true,
                }
            })
            .collect();

        if let Ok(mut guard) = self.custom_rules.write() {
            *guard = cleaned;
        }
    }

    /// 返回合并后的全部规则（自定义规则置前，同名模式覆盖内置规则）
    pub fn get_all_rules(&self) -> Vec<ModelPricingRule> {
        let custom = self
            .custom_rules
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let mut merged = custom;
        for b in &self.built_in {
            if !merged
                .iter()
                .any(|c| c.pattern.eq_ignore_ascii_case(&b.pattern))
            {
                merged.push(b.clone());
            }
        }
        merged
    }

    /// 按优先级匹配模型单价：自定义精确 -> 自定义最长包含 -> 内置最长包含
    pub fn match_rule(&self, model_name: &str) -> Option<ModelPricingRule> {
        let trimmed = model_name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let normalized = trimmed.to_ascii_lowercase();

        if let Ok(custom) = self.custom_rules.read() {
            if let Some(exact) = custom
                .iter()
                .find(|r| normalized == r.pattern.to_ascii_lowercase())
            {
                return Some(exact.clone());
            }
            let mut best_custom: Option<&ModelPricingRule> = None;
            for r in custom.iter() {
                if normalized.contains(&r.pattern.to_ascii_lowercase()) {
                    if best_custom.is_none_or(|b| r.pattern.len() > b.pattern.len()) {
                        best_custom = Some(r);
                    }
                }
            }
            if let Some(c) = best_custom {
                return Some(c.clone());
            }
        }

        let mut best_builtin: Option<&ModelPricingRule> = None;
        for r in &self.built_in {
            if normalized.contains(&r.pattern.to_ascii_lowercase()) {
                if best_builtin.is_none_or(|b| r.pattern.len() > b.pattern.len()) {
                    best_builtin = Some(r);
                }
            }
        }
        best_builtin.cloned()
    }

    /// 计算单条记录成本
    pub fn calculate_cost(&self, entry: &UsageLogEntry) -> (Option<f64>, bool) {
        let (cost, _, is_priced) = self.calculate_cost_and_savings(entry);
        (cost, is_priced)
    }

    /// 计算单条记录成本与缓存节省金额
    pub fn calculate_cost_and_savings(&self, entry: &UsageLogEntry) -> (Option<f64>, f64, bool) {
        let Some(rule) = self.match_rule(&entry.model) else {
            return (None, 0.0, false);
        };

        let cost = (entry.effective_input_tokens as f64 * rule.input_per_million
            + entry.output_tokens as f64 * rule.output_per_million
            + entry.cache_read_tokens as f64 * rule.cache_read_per_million
            + entry.cache_write_tokens as f64 * rule.cache_write_per_million)
            / 1_000_000.0;

        let saved = entry.cache_read_tokens as f64
            * (rule.input_per_million - rule.cache_read_per_million).max(0.0)
            / 1_000_000.0;

        (Some(cost), saved, true)
    }
}
