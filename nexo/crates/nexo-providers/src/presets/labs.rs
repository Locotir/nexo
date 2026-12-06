//! The presets of the model labs that serve their own models: OpenAI, Anthropic, Google, DeepSeek, xAI.

use nexo_core::{LongTier, Pricing};

use super::Preset;
use crate::{anthropic, gemini, openai_chat, openai_responses};

pub(super) const LABS: &[Preset] = &[
    Preset {
        name: "openai",
        protocol: openai_chat::ID,
        base_url: "https://api.openai.com/v1",
        models: &[
            (
                "gpt-5",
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
                "gpt-5-mini",
                Pricing {
                    input: 0.25,
                    output: 2.0,
                    cache_read: 0.025,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                400_000,
            ),
            (
                "gpt-4.1",
                Pricing { input: 2.0, output: 8.0, cache_read: 0.5, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                1_047_576,
            ),
            (
                "o3",
                Pricing { input: 2.0, output: 8.0, cache_read: 0.5, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                200_000,
            ),
            (
                "o4-mini",
                Pricing {
                    input: 1.1,
                    output: 4.4,
                    cache_read: 0.275,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                200_000,
            ),
        ],
        headers: &[],
    },
    Preset {
        name: "anthropic",
        protocol: anthropic::ID,
        base_url: "https://api.anthropic.com",
        models: &[
            // 5.5 line: 1M window, 128K reply; cache write is the 5-minute rate (the 1-hour one is not kept);
            // Haiku 5.5 is the rate for prompts up to 100K tokens (above it: 0.50 / 2.50 / 0.05 / 0.625)
            (
                "claude-sonnet-5-5",
                Pricing {
                    input: 2.0,
                    output: 10.0,
                    cache_read: 0.10,
                    cache_write: 2.50,
                    cache_write_1h: 0.0,
                    long: None,
                },
                1_000_000,
            ),
            (
                "claude-opus-5-5",
                Pricing {
                    input: 4.0,
                    output: 20.0,
                    cache_read: 0.20,
                    cache_write: 5.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                1_000_000,
            ),
            (
                "claude-haiku-5-5",
                Pricing {
                    input: 0.10,
                    output: 0.50,
                    cache_read: 0.01,
                    cache_write: 0.125,
                    cache_write_1h: 0.0,
                    long: Some(LongTier {
                        above: 100_000,
                        input: 0.50,
                        output: 2.50,
                        cache_read: 0.05,
                        cache_write: 0.625,
                    }),
                },
                1_000_000,
            ),
            (
                "claude-fable-5-2",
                Pricing {
                    input: 8.0,
                    output: 40.0,
                    cache_read: 0.20,
                    cache_write: 10.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                1_000_000,
            ),
            (
                "claude-sonnet-4-5",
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
                "claude-haiku-4-5",
                Pricing {
                    input: 1.0,
                    output: 5.0,
                    cache_read: 0.1,
                    cache_write: 1.25,
                    cache_write_1h: 0.0,
                    long: None,
                },
                200_000,
            ),
        ],
        headers: &[],
    },
    Preset {
        name: "gemini",
        protocol: gemini::ID,
        base_url: "https://generativelanguage.googleapis.com",
        models: &[
            (
                "gemini-2.5-pro",
                Pricing {
                    input: 1.25,
                    output: 10.0,
                    cache_read: 0.31,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                1_048_576,
            ),
            (
                "gemini-2.5-flash",
                Pricing {
                    input: 0.3,
                    output: 2.5,
                    cache_read: 0.075,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                1_048_576,
            ),
        ],
        headers: &[],
    },
    Preset {
        name: "deepseek",
        protocol: openai_chat::ID,
        base_url: "https://api.deepseek.com",
        // List prices outside DeepSeek's off-peak hours (off-peak is half). `deepseek-chat` and
        // `deepseek-reasoner` are the older names: their replies stop at 8192 tokens.
        models: &[
            (
                "deepseek-flash",
                Pricing {
                    input: 0.3,
                    output: 1.2,
                    cache_read: 0.006,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                1_048_576,
            ),
            (
                "deepseek-v4-pro",
                Pricing {
                    input: 1.32,
                    output: 3.96,
                    cache_read: 0.044,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                1_048_576,
            ),
            (
                "deepseek-chat",
                Pricing {
                    input: 0.28,
                    output: 0.42,
                    cache_read: 0.028,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                128_000,
            ),
            (
                "deepseek-reasoner",
                Pricing {
                    input: 0.28,
                    output: 0.42,
                    cache_read: 0.028,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                128_000,
            ),
        ],
        headers: &[],
    },
    // xAI lists Chat Completions as deprecated and returns no reasoning there; on Responses grok returns
    // its reasoning encrypted and nexo sends it back each round.
    Preset {
        name: "xai",
        protocol: openai_responses::ID,
        base_url: "https://api.x.ai/v1",
        models: &[
            (
                "grok-4.7",
                Pricing { input: 2.0, output: 6.0, cache_read: 0.5, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                500_000,
            ),
            (
                "grok-build-0.1",
                Pricing { input: 1.0, output: 2.0, cache_read: 0.2, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                256_000,
            ),
            (
                "grok-4.6",
                Pricing { input: 2.0, output: 6.0, cache_read: 0.5, cache_write: 0.0, cache_write_1h: 0.0, long: None },
                500_000,
            ),
            (
                "grok-4.3",
                Pricing {
                    input: 1.25,
                    output: 2.5,
                    cache_read: 0.2,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                1_000_000,
            ),
            (
                "grok-4.20-0309-reasoning",
                Pricing {
                    input: 1.25,
                    output: 2.5,
                    cache_read: 0.2,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                1_000_000,
            ),
            (
                "grok-4.20-0309-non-reasoning",
                Pricing {
                    input: 1.25,
                    output: 2.5,
                    cache_read: 0.2,
                    cache_write: 0.0,
                    cache_write_1h: 0.0,
                    long: None,
                },
                1_000_000,
            ),
        ],
        headers: &[],
    },
];
