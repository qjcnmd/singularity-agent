use protocol::{ModelSelection, ProviderApiProtocol, RedactedModel, RedactedModelCatalog, RedactedProvider};

use crate::state::copy::{CAPACITY_INVALID_ERROR, CAPACITY_ORDER_ERROR};

const REASONING_GRADES: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];
const EFFORT_ORDER: [&str; 10] = [
    "off", "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "on",
];

pub fn sort_reasoning_variants(variants: &[String]) -> Vec<&str> {
    let mut sorted: Vec<_> = variants.iter().map(String::as_str).collect();
    sorted.sort_by_key(|variant| {
        EFFORT_ORDER.iter().position(|known| known == variant).unwrap_or(EFFORT_ORDER.len())
    });
    sorted
}

pub(crate) fn model_choice(
    catalog: Option<&RedactedModelCatalog>,
    provider: String,
    model: String,
    previous: Option<&String>,
) -> ModelSelection {
    let mut next = ModelSelection { provider, model, reasoning: None };
    if let Some((_, model)) = catalog.and_then(|c| c.resolve_selection(&next))
        && let Some(variants) = &model.reasoning_variants
    {
        next.reasoning = previous
            .filter(|v| variants.contains(v))
            .or_else(|| variants.iter().find(|v| v.as_str() == "high"))
            .or_else(|| variants.iter().find(|v| v.as_str() == "medium"))
            .or_else(|| variants.first())
            .cloned();
    }
    next
}

pub struct SelectedModel<'a> {
    pub provider: &'a RedactedProvider,
    pub model: &'a RedactedModel,
    pub effort: Option<&'a str>,
}

impl SelectedModel<'_> {
    pub(crate) fn matches(&self, provider: &RedactedProvider, model: &RedactedModel) -> bool {
        self.provider.provider_id == provider.provider_id && self.model.model_id == model.model_id
    }

    pub(crate) fn effort_options(&self) -> (Vec<&str>, usize) {
        let variants = sort_reasoning_variants(self.model.reasoning_variants.as_deref().unwrap_or_default());
        let index = self.effort.and_then(|e| variants.iter().position(|v| *v == e)).unwrap_or(0);
        (variants, index)
    }
}

pub fn selected_model<'a>(
    catalog: Option<&'a RedactedModelCatalog>,
    selection: Option<&'a ModelSelection>,
) -> Option<SelectedModel<'a>> {
    let selection = selection?;
    let (provider, model) = catalog?.resolve_selection(selection)?;
    let effort = selection.reasoning.as_deref();
    Some(SelectedModel { provider, model, effort })
}

pub fn parse_capacity(value: &str) -> Option<u32> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    let last = trimmed.chars().last()?;
    let (number_part, multiplier) = match last {
        'k' | 'K' => (&trimmed[..trimmed.len() - last.len_utf8()], 1_000.0),
        'm' | 'M' => (&trimmed[..trimmed.len() - last.len_utf8()], 1_000_000.0),
        _ => (trimmed, 1.0),
    };
    let num_trimmed = number_part.trim_end();
    if num_trimmed.is_empty() {
        return None;
    }
    let mut dot_seen = false;
    for ch in num_trimmed.chars() {
        if ch.is_ascii_digit() {
            continue;
        }
        if ch == '.' && !dot_seen {
            dot_seen = true;
            continue;
        }
        return None;
    }
    if num_trimmed == "." || num_trimmed.starts_with('.') || num_trimmed.ends_with('.') {
        return None;
    }
    let parsed = num_trimmed.parse::<f64>().ok()? * multiplier;
    if !parsed.is_finite() || parsed <= 0.0 || parsed > f64::from(u32::MAX) || parsed.fract() != 0.0 {
        return None;
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "checked finite integer within 1..=u32::MAX"
    )]
    let value = parsed as u32;
    Some(value)
}

pub fn capacity_configuration_error(context: Option<u32>, output: Option<u32>) -> Option<&'static str> {
    let (Some(ctx), Some(out)) = (context, output) else {
        return Some(CAPACITY_INVALID_ERROR);
    };
    if ctx == 0 || out == 0 {
        return Some(CAPACITY_INVALID_ERROR);
    }
    if out >= ctx {
        return Some(CAPACITY_ORDER_ERROR);
    }
    None
}

pub fn format_capacity_input(value: Option<u32>) -> String {
    let Some(v) = value else {
        return String::new();
    };
    if v.is_multiple_of(1_000_000) {
        format!("{}M", v / 1_000_000)
    } else if v.is_multiple_of(1_000) {
        format!("{}K", v / 1_000)
    } else {
        v.to_string()
    }
}

pub const fn provider_protocol_label(protocol: ProviderApiProtocol) -> &'static str {
    match protocol {
        ProviderApiProtocol::Messages => "Messages",
        ProviderApiProtocol::Responses => "Responses",
    }
}

pub const fn provider_supports_thinking_toggle(protocol: ProviderApiProtocol) -> bool {
    match protocol {
        ProviderApiProtocol::Messages => true,
        ProviderApiProtocol::Responses => false,
    }
}

pub const PROVIDER_PROTOCOL_LIST: [ProviderApiProtocol; 2] =
    [ProviderApiProtocol::Messages, ProviderApiProtocol::Responses];

pub fn reasoning_options_for(variants: Option<&[String]>, protocol: ProviderApiProtocol) -> Vec<String> {
    let supports_toggle = provider_supports_thinking_toggle(protocol);
    let variants = variants.unwrap_or(&[]);
    let toggle = supports_toggle
        && variants.iter().any(|v| v == "on")
        && variants.iter().all(|v| v == "off" || v == "on");

    let mut out = Vec::new();
    let push_unique = |list: &mut Vec<String>, item: &str| {
        if !list.iter().any(|existing| existing == item) {
            list.push(item.to_owned());
        }
    };

    if toggle {
        push_unique(&mut out, "off");
        push_unique(&mut out, "on");
    } else {
        push_unique(&mut out, "off");
        for grade in REASONING_GRADES {
            push_unique(&mut out, grade);
        }
        if supports_toggle {
            push_unique(&mut out, "on");
        }
    }
    for variant in variants {
        push_unique(&mut out, variant);
    }
    out
}

#[cfg(test)]
mod tests;
