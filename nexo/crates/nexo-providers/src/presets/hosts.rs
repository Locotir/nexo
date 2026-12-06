//! The presets of hosts that serve open models, and of local servers.

use nexo_core::Pricing;

use super::Preset;
use crate::openai_chat;

pub(super) const HOSTS: &[Preset] = &[
    Preset {
        name: "groq",
        protocol: openai_chat::ID,
        base_url: "https://api.groq.com/openai/v1",
        models: &[
            (
                "openai/gpt-oss-120b",
                Pricing {
                    input: 0.15,
                    output: 0.75,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                131_072,
            ),
            (
                "moonshotai/kimi-k2-instruct",
                Pricing { input: 1.0, output: 3.0, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                131_072,
            ),
            (
                "llama-3.3-70b-versatile",
                Pricing {
                    input: 0.59,
                    output: 0.79,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                131_072,
            ),
        ],
        headers: &[],
    },
    Preset {
        name: "mistral",
        protocol: openai_chat::ID,
        base_url: "https://api.mistral.ai/v1",
        models: &[
            (
                "mistral-large-latest",
                Pricing { input: 2.0, output: 6.0, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                128_000,
            ),
            (
                "devstral-medium-latest",
                Pricing { input: 0.4, output: 2.0, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                128_000,
            ),
            (
                "codestral-latest",
                Pricing { input: 0.3, output: 0.9, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                256_000,
            ),
        ],
        headers: &[],
    },
    Preset {
        name: "openrouter",
        protocol: openai_chat::ID,
        base_url: "https://openrouter.ai/api/v1",
        models: &[
            (
                "anthropic/claude-sonnet-4.5",
                Pricing {
                    input: 3.0,
                    output: 15.0,
                    cache_read: 0.3,
                    cache_write: 3.75,
                    cache_write_1h: 0.0,
                    long: None,
                },
                200_000,
            ),
            (
                "openai/gpt-5",
                Pricing {
                    input: 1.25,
                    output: 10.0,
                    cache_read: 0.125,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                400_000,
            ),
            (
                "deepseek/deepseek-chat-v3.1",
                Pricing { input: 0.0, output: 0.0, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                128_000,
            ),
            (
                "qwen/qwen3-coder",
                Pricing { input: 0.0, output: 0.0, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                262_144,
            ),
        ],
        headers: &[("HTTP-Referer", "https://github.com/Locotir/nexo"), ("X-Title", "nexo")],
    },
    Preset {
        name: "together",
        protocol: openai_chat::ID,
        base_url: "https://api.together.xyz/v1",
        models: &[
            (
                "deepseek-ai/DeepSeek-V3.1",
                Pricing { input: 0.6, output: 1.7, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                128_000,
            ),
            (
                "Qwen/Qwen3-Coder-480B-A35B-Instruct-FP8",
                Pricing { input: 2.0, output: 2.0, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                262_144,
            ),
            (
                "meta-llama/Llama-3.3-70B-Instruct-Turbo",
                Pricing {
                    input: 0.88,
                    output: 0.88,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                131_072,
            ),
        ],
        headers: &[],
    },
    Preset {
        name: "fireworks",
        protocol: openai_chat::ID,
        base_url: "https://api.fireworks.ai/inference/v1",
        models: &[
            (
                "accounts/fireworks/models/kimi-k2-instruct-0905",
                Pricing { input: 0.6, output: 2.5, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                262_144,
            ),
            (
                "accounts/fireworks/models/deepseek-v3p1",
                Pricing {
                    input: 0.56,
                    output: 1.68,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                163_840,
            ),
            (
                "accounts/fireworks/models/qwen3-coder-480b-a35b-instruct",
                Pricing {
                    input: 0.45,
                    output: 1.8,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                262_144,
            ),
        ],
        headers: &[],
    },
    Preset {
        name: "cerebras",
        protocol: openai_chat::ID,
        base_url: "https://api.cerebras.ai/v1",
        models: &[
            (
                "gpt-oss-120b",
                Pricing {
                    input: 0.25,
                    output: 0.69,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                131_072,
            ),
            (
                "qwen-3-235b-a22b-instruct-2507",
                Pricing { input: 0.6, output: 1.2, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                131_072,
            ),
            (
                "llama-3.3-70b",
                Pricing {
                    input: 0.85,
                    output: 1.2,
                    cache_read: 0.0,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                131_072,
            ),
        ],
        headers: &[],
    },
    Preset {
        name: "moonshot",
        protocol: openai_chat::ID,
        base_url: "https://api.moonshot.ai/v1",
        models: &[
            (
                "kimi-k2-0905-preview",
                Pricing {
                    input: 0.6,
                    output: 2.5,
                    cache_read: 0.15,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                262_144,
            ),
            (
                "kimi-k2-turbo-preview",
                Pricing {
                    input: 1.15,
                    output: 8.0,
                    cache_read: 0.15,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                262_144,
            ),
        ],
        headers: &[],
    },
    Preset {
        name: "qwen",
        protocol: openai_chat::ID,
        base_url: "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        models: &[
            (
                "qwen3-coder-plus",
                Pricing { input: 1.0, output: 5.0, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                1_000_000,
            ),
            (
                "qwen-plus",
                Pricing { input: 0.4, output: 1.2, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                131_072,
            ),
            (
                "qwen-max",
                Pricing { input: 1.6, output: 6.4, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                32_768,
            ),
        ],
        headers: &[],
    },
    Preset {
        name: "zhipu",
        protocol: openai_chat::ID,
        base_url: "https://api.z.ai/api/paas/v4",
        models: &[
            (
                "glm-4.6",
                Pricing {
                    input: 0.6,
                    output: 2.2,
                    cache_read: 0.11,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                200_000,
            ),
            (
                "glm-4.5-air",
                Pricing {
                    input: 0.2,
                    output: 1.1,
                    cache_read: 0.03,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                128_000,
            ),
        ],
        headers: &[],
    },
    Preset {
        name: "minimax",
        protocol: openai_chat::ID,
        base_url: "https://api.minimax.io/v1",
        models: &[(
            "MiniMax-M2",
            Pricing { input: 0.3, output: 1.2, cache_read: 0.0, cache_write: 0.0, cache_write_1h: 0.0, long: None },
            204_800,
        )],
        headers: &[],
    },
    Preset {
        name: "ollama",
        protocol: openai_chat::ID,
        base_url: "http://localhost:11434/v1",
        models: &[],
        headers: &[],
    },
    Preset {
        name: "lmstudio",
        protocol: openai_chat::ID,
        base_url: "http://localhost:1234/v1",
        models: &[],
        headers: &[],
    },
    Preset { name: "vllm", protocol: openai_chat::ID, base_url: "http://localhost:8000/v1", models: &[], headers: &[] },
    Preset {
        name: "llamacpp",
        protocol: openai_chat::ID,
        base_url: "http://localhost:8080/v1",
        models: &[],
        headers: &[],
    },
];
