use protocol::{
    ModelConfigurationInput, ModelSelection, ProviderApiProtocol, RedactedModel, RedactedModelCatalog,
    RedactedProvider,
};

use crate::state::copy::{CAPACITY_INVALID_ERROR, CAPACITY_ORDER_ERROR};

const REASONING_GRADES: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];
const EFFORT_ORDER: [&str; 10] = [
    "off", "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra", "on",
];

pub fn sort_reasoning_variants(variants: Option<&[String]>) -> Vec<String> {
    let mut sorted: Vec<String> = variants.map(<[String]>::to_vec).unwrap_or_default();
    sorted.sort_by_key(|variant| {
        EFFORT_ORDER
            .iter()
            .position(|known| *known == variant.as_str())
            .unwrap_or(EFFORT_ORDER.len())
    });
    sorted
}

pub struct SelectedModel<'a> {
    pub provider: &'a RedactedProvider,
    pub model: &'a RedactedModel,
    pub effort: Option<&'a str>,
}

pub fn selected_model<'a>(
    catalog: Option<&'a RedactedModelCatalog>,
    selection: Option<&'a ModelSelection>,
) -> Option<SelectedModel<'a>> {
    let selection = selection?;
    let provider = catalog?.providers.iter().find(|p| p.provider_id == selection.provider)?;
    let model = provider.models.iter().find(|m| m.model_id == selection.model)?;
    let effort = selection.reasoning.as_deref();
    if let Some(effort_id) = effort
        && !model
            .reasoning_variants
            .as_deref()
            .is_some_and(|variants| variants.iter().any(|v| v == effort_id))
    {
        return None;
    }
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
    Some(parsed as u32)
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
    matches!(protocol, ProviderApiProtocol::Messages)
}

pub const PROVIDER_PROTOCOL_LIST: [ProviderApiProtocol; 2] =
    [ProviderApiProtocol::Messages, ProviderApiProtocol::Responses];

pub fn blank_model() -> ModelConfigurationInput {
    ModelConfigurationInput {
        model_id: String::new(),
        max_context_tokens: None,
        max_output_tokens: None,
        reasoning_variants: None,
    }
}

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
mod tests {
    use super::*;

    #[test]
    fn capacity_parsing_and_formatting_match_ts() {
        assert_eq!(parse_capacity("200K"), Some(200_000));
        assert_eq!(parse_capacity("1.5m"), Some(1_500_000));
        assert_eq!(parse_capacity("16384"), Some(16_384));
        assert_eq!(parse_capacity("0"), None);
        assert_eq!(parse_capacity("1.23"), None);
        assert_eq!(format_capacity_input(Some(200_000)), "200K");
        assert_eq!(format_capacity_input(Some(1_000_000)), "1M");
        assert_eq!(format_capacity_input(Some(16_384)), "16384");
        assert_eq!(capacity_configuration_error(Some(100), Some(100)), Some(CAPACITY_ORDER_ERROR));
        assert_eq!(capacity_configuration_error(Some(200), Some(100)), None);
    }

    #[test]
    fn reasoning_sort_and_options() {
        let sorted =
            sort_reasoning_variants(Some(&["max".into(), "custom".into(), "off".into(), "low".into()]));
        assert_eq!(sorted, vec!["off", "low", "max", "custom"]);
        let toggle = reasoning_options_for(Some(&["off".into(), "on".into()]), ProviderApiProtocol::Messages);
        assert_eq!(toggle, vec!["off", "on"]);
    }
}
