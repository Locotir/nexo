use super::*;

/// `[voice]`: what turns the recording of `/voice` into text, on this computer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceConfig {
    /// The speech model `whisper-cli` reads (a `ggml-*.bin` file of whisper.cpp).
    pub model: Option<String>,
    /// A shell command to use instead of `whisper-cli`: it finds the recording (16 kHz mono WAV) at
    /// `$NEXO_VOICE_FILE` and prints the text.
    pub command: Option<String>,
}
