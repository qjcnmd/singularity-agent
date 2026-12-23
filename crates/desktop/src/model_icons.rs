mod assets;

use rune::{Color, El, Icon, el, icon};

#[derive(Clone, Copy)]
pub struct ModelIconSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: &'static Icon,
}

pub const MODEL_ICONS: &[ModelIconSpec] = &[
    ModelIconSpec {
        id: "deepseek",
        label: "DeepSeek",
        icon: &assets::DEEPSEEK_ICON,
    },
    ModelIconSpec {
        id: "zhipu",
        label: "智谱 GLM",
        icon: &assets::ZHIPU_ICON,
    },
    ModelIconSpec {
        id: "kimi",
        label: "Kimi",
        icon: &assets::KIMI_ICON,
    },
    ModelIconSpec {
        id: "openai",
        label: "OpenAI",
        icon: &assets::OPENAI_ICON,
    },
    ModelIconSpec {
        id: "claude",
        label: "Claude",
        icon: &assets::CLAUDE_ICON,
    },
    ModelIconSpec {
        id: "gemini",
        label: "Gemini",
        icon: &assets::GEMINI_ICON,
    },
    ModelIconSpec {
        id: "qwen",
        label: "Qwen",
        icon: &assets::QWEN_ICON,
    },
    ModelIconSpec {
        id: "minimax",
        label: "MiniMax",
        icon: &assets::MINIMAX_ICON,
    },
    ModelIconSpec {
        id: "hunyuan",
        label: "混元",
        icon: &assets::HUNYUAN_ICON,
    },
    ModelIconSpec {
        id: "grok",
        label: "Grok",
        icon: &assets::GROK_ICON,
    },
    ModelIconSpec {
        id: "meta",
        label: "Meta",
        icon: &assets::META_ICON,
    },
    ModelIconSpec {
        id: "mistral",
        label: "Mistral",
        icon: &assets::MISTRAL_ICON,
    },
];

pub fn find_model_icon(id: &str) -> Option<&'static ModelIconSpec> {
    let normalized = id.trim();
    if normalized.is_empty() {
        return None;
    }
    MODEL_ICONS.iter().find(|spec| spec.id.eq_ignore_ascii_case(normalized))
}

#[inline]
pub fn render_model_icon(spec: &ModelIconSpec, size: f32, mono_color: Color) -> El {
    el().size(size, size)
        .shrink_by(0.0)
        .center()
        .child(icon(spec.icon, size).color(mono_color))
}
