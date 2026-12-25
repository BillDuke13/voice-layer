//! Built-in ASR engines (supervised whisper-server, OpenAI-compatible HTTP, and feature-gated native engines).

pub mod native;
pub mod openai_http;
pub mod whisper_server;

pub use native::{NativeOnnxAsrEngine, NativeWhisperAsrEngine};
pub use openai_http::OpenAiHttpAsrEngine;
pub use whisper_server::WhisperServerAsrEngine;
