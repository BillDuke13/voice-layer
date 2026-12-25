//! `vl` — VoiceLayer CLI and interactive terminal UI client.

mod doctor;
mod tui;

use std::io::{self, Read, Write};
use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use tokio::sync::mpsc;
use uuid::Uuid;
use voicelayer_core::{
    ComposeRequest, CompositionArchetype, CreatePresetRequest, CreateSnippetRequest,
    CreateVocabularyRequest, DaemonClient, HistoryQuery, InjectRequest, InjectTarget,
    LanguageProfile, LanguageStrategy, RewriteRequest, RewriteStyle, SegmentationMode,
    SelectionActionRequest, StartDictationRequest, StopDictationRequest, TranscribeRequest,
    TranslateRequest, TriggerKind, VoiceLayerConfig, WorkflowStreamDelta, config_path,
    default_socket_path,
};

#[derive(Debug, Parser)]
#[command(
    name = "vl",
    version,
    about = "VoiceLayer CLI & terminal dictation studio"
)]
struct Cli {
    /// Override daemon Unix domain socket path
    #[arg(long, global = true, env = "VOICELAYER_SOCKET")]
    socket: Option<PathBuf>,

    /// Emit raw JSON responses suitable for scripting
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Inspect daemon status, hardware accelerators, audio devices, host permissions, and providers
    Doctor,
    /// List registered ASR and LLM providers
    Providers,
    /// Manage downloadable local ASR, VAD, and LLM models
    Models {
        #[command(subcommand)]
        action: ModelsCmd,
    },
    /// Live microphone dictation & interactive terminal PTT studio
    Dictate {
        #[command(subcommand)]
        action: DictateCmd,
    },
    /// Transcribe an audio file (WAV, MP3, FLAC, OGG, M4A)
    Transcribe {
        file: PathBuf,
        #[arg(long)]
        language: Option<String>,
        #[arg(long)]
        translate: bool,
        #[arg(long)]
        provider: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        no_postprocess: bool,
    },
    /// Draft structured text from spoken notes (reads stdin if prompt omitted)
    Compose {
        prompt: Option<String>,
        #[arg(long, value_enum)]
        archetype: Option<ArchetypeArg>,
        #[arg(long)]
        preset: Option<String>,
        #[arg(long)]
        lang: Option<String>,
        #[arg(long)]
        no_stream: bool,
    },
    /// Rewrite text in a target tone or style (reads stdin if text omitted)
    Rewrite {
        text: Option<String>,
        #[arg(long, value_enum, default_value = "fix-grammar")]
        style: RewriteStyleArg,
        #[arg(long)]
        instruction: Option<String>,
        #[arg(long)]
        preset: Option<String>,
        #[arg(long)]
        lang: Option<String>,
        #[arg(long)]
        no_stream: bool,
    },
    /// Translate text into a target language (reads stdin if text omitted)
    Translate {
        text: Option<String>,
        #[arg(long)]
        to: String,
        #[arg(long)]
        preserve_formatting: bool,
        #[arg(long)]
        no_stream: bool,
    },
    /// Transform the currently selected text in the focused application
    QuickAction {
        instruction: String,
        #[arg(long)]
        source: Option<String>,
        #[arg(long)]
        lang: Option<String>,
        #[arg(long)]
        auto_inject: bool,
        #[arg(long)]
        no_stream: bool,
    },
    /// Plan or execute host text injection
    Inject {
        text: Option<String>,
        #[arg(long, value_enum, default_value = "auto")]
        target: TargetArg,
        #[arg(long)]
        target_id: Option<String>,
        /// Preview the InjectionPlan without mutating host state
        #[arg(long)]
        plan: bool,
        /// Explicitly allow terminal newline submission (off by default)
        #[arg(long)]
        auto_submit: bool,
    },
    /// Re-inject the most recent transcript or workflow output from history
    PasteLast,
    /// Search and manage local transcript history (SQLite + FTS5)
    History {
        #[command(subcommand)]
        action: HistoryCmd,
    },
    /// Manage personal vocabulary terms and aliases
    Vocab {
        #[command(subcommand)]
        action: VocabCmd,
    },
    /// Manage spoken phrase expansion snippets
    Snippets {
        #[command(subcommand)]
        action: SnippetsCmd,
    },
    /// Manage workflow prompt presets
    Presets {
        #[command(subcommand)]
        action: PresetsCmd,
    },
    /// Inspect or modify unified VoiceLayer configuration (`config.toml`)
    Config {
        #[command(subcommand)]
        action: ConfigCmd,
    },
}

#[derive(Debug, Subcommand)]
enum ModelsCmd {
    List,
    Pull { id: String },
    Use { id: String },
    Rm { id: String },
}

#[derive(Debug, Subcommand)]
enum DictateCmd {
    Start {
        #[arg(long, value_enum, default_value = "vad-stream")]
        mode: SegModeArg,
        #[arg(long)]
        language: Option<String>,
        #[arg(long)]
        auto_inject: bool,
        #[arg(long)]
        keep_audio: bool,
        #[arg(long)]
        provider: Option<String>,
    },
    Stop {
        session_id: Uuid,
        #[arg(long)]
        auto_inject: Option<bool>,
    },
    Cancel {
        session_id: Uuid,
    },
    /// Launch the interactive Ratatui dictation studio
    Ptt {
        #[arg(long, value_enum, default_value = "auto")]
        target: TargetArg,
        #[arg(long)]
        target_id: Option<String>,
        #[arg(long, value_enum, default_value = "vad-stream")]
        mode: SegModeArg,
    },
}

#[derive(Debug, Subcommand)]
enum HistoryCmd {
    List {
        #[arg(long, default_value_t = 20)]
        limit: u32,
        #[arg(long)]
        mode: Option<String>,
    },
    Search {
        query: String,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    Rm {
        id: Uuid,
    },
}

#[derive(Debug, Subcommand)]
enum VocabCmd {
    List,
    Add {
        term: String,
        #[arg(long = "alias")]
        aliases: Vec<String>,
        #[arg(long, default_value_t = 1.0)]
        boost: f32,
        #[arg(long)]
        app_scope: Option<String>,
    },
    Rm {
        id: Uuid,
    },
}

#[derive(Debug, Subcommand)]
enum SnippetsCmd {
    List,
    Add {
        trigger: String,
        expansion: String,
        #[arg(long)]
        description: Option<String>,
    },
    Rm {
        id: Uuid,
    },
}

#[derive(Debug, Subcommand)]
enum PresetsCmd {
    List,
    Add {
        name: String,
        kind: String,
        system_prompt: String,
    },
    Rm {
        id: String,
    },
}

#[derive(Debug, Subcommand)]
enum ConfigCmd {
    Path,
    Show,
    Init,
    Set { key: String, value: String },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum SegModeArg {
    OneShot,
    VadStream,
    Fixed,
}

impl From<SegModeArg> for SegmentationMode {
    fn from(v: SegModeArg) -> Self {
        match v {
            SegModeArg::OneShot => Self::OneShot,
            SegModeArg::VadStream => Self::VadStream,
            SegModeArg::Fixed => Self::Fixed { segment_secs: 10 },
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum TargetArg {
    Auto,
    GuiAccessible,
    GuiClipboard,
    ClipboardOnly,
    TerminalBracketedPaste,
    TerminalTmux,
    TerminalWezterm,
    TerminalKittyRemote,
}

impl From<TargetArg> for InjectTarget {
    fn from(v: TargetArg) -> Self {
        match v {
            TargetArg::Auto => Self::Auto,
            TargetArg::GuiAccessible => Self::GuiAccessible,
            TargetArg::GuiClipboard => Self::GuiClipboard,
            TargetArg::ClipboardOnly => Self::ClipboardOnly,
            TargetArg::TerminalBracketedPaste => Self::TerminalBracketedPaste,
            TargetArg::TerminalTmux => Self::TerminalTmux,
            TargetArg::TerminalWezterm => Self::TerminalWezterm,
            TargetArg::TerminalKittyRemote => Self::TerminalKittyRemote,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ArchetypeArg {
    Email,
    CoverLetter,
    DailyReport,
    Issue,
    PullRequest,
    Prompt,
    TechnicalSummary,
    Custom,
}

impl From<ArchetypeArg> for CompositionArchetype {
    fn from(v: ArchetypeArg) -> Self {
        match v {
            ArchetypeArg::Email => Self::Email,
            ArchetypeArg::CoverLetter => Self::CoverLetter,
            ArchetypeArg::DailyReport => Self::DailyReport,
            ArchetypeArg::Issue => Self::Issue,
            ArchetypeArg::PullRequest => Self::PullRequestDescription,
            ArchetypeArg::Prompt => Self::Prompt,
            ArchetypeArg::TechnicalSummary => Self::TechnicalSummary,
            ArchetypeArg::Custom => Self::Custom,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum RewriteStyleArg {
    MoreFormal,
    Shorter,
    Politer,
    MoreTechnical,
    FixGrammar,
    Translate,
    Custom,
}

impl From<RewriteStyleArg> for RewriteStyle {
    fn from(v: RewriteStyleArg) -> Self {
        match v {
            RewriteStyleArg::MoreFormal => Self::MoreFormal,
            RewriteStyleArg::Shorter => Self::Shorter,
            RewriteStyleArg::Politer => Self::Politer,
            RewriteStyleArg::MoreTechnical => Self::MoreTechnical,
            RewriteStyleArg::FixGrammar => Self::FixGrammar,
            RewriteStyleArg::Translate => Self::Translate,
            RewriteStyleArg::Custom => Self::Custom,
        }
    }
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if let Err(err) = run(cli).await {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<(), String> {
    if let Command::Config { action } = cli.command {
        return handle_config(action, cli.json);
    }

    let socket = cli.socket.unwrap_or_else(|| {
        config_path()
            .ok()
            .and_then(|p| VoiceLayerConfig::load_from(&p).ok())
            .map(|c| c.daemon.socket_path())
            .unwrap_or_else(default_socket_path)
    });
    let client = DaemonClient::new(socket);

    match cli.command {
        Command::Doctor => {
            let health = client.refresh_health().await.map_err(|e| e.to_string())?;
            let devices = client.audio_devices().await.unwrap_or_default();
            if cli.json {
                print_json(&serde_json::json!({ "health": health, "devices": devices }))?;
            } else {
                print!("{}", doctor::format_doctor_report(&health, &devices));
            }
        }
        Command::Providers => {
            let providers = client.providers().await.map_err(|e| e.to_string())?;
            if cli.json {
                print_json(&providers)?;
            } else {
                print!("{}", doctor::format_providers_table(&providers));
            }
        }
        Command::Models { action } => match action {
            ModelsCmd::List => {
                let models = client.list_models().await.map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&models)?;
                } else {
                    println!(
                        "ID                               KIND  ENGINE          STATE       NAME"
                    );
                    for m in models {
                        println!(
                            "{:<32} {:<5} {:<15} {:<11} {}",
                            m.id,
                            format!("{:?}", m.kind).to_ascii_lowercase(),
                            m.engine,
                            format!("{:?}", m.state).to_ascii_lowercase(),
                            m.display_name
                        );
                    }
                }
            }
            ModelsCmd::Pull { id } => {
                if !cli.json {
                    eprintln!("Downloading and verifying model `{id}`...");
                }
                let spec = client.pull_model(&id).await.map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&spec)?;
                } else {
                    println!(
                        "Installed `{}` -> {}",
                        spec.id,
                        spec.local_path.as_deref().unwrap_or("(unknown path)")
                    );
                }
            }
            ModelsCmd::Use { id } => {
                let spec = client
                    .activate_model(&id)
                    .await
                    .map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&spec)?;
                } else {
                    println!("Activated `{}` (engine: {})", spec.id, spec.engine);
                }
            }
            ModelsCmd::Rm { id } => {
                client.delete_model(&id).await.map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&serde_json::json!({ "deleted": true, "id": id }))?;
                } else {
                    println!("Removed model `{id}`");
                }
            }
        },
        Command::Dictate { action } => match action {
            DictateCmd::Start {
                mode,
                language,
                auto_inject,
                keep_audio,
                provider,
            } => {
                let profile = language.map(|lang| LanguageProfile {
                    strategy: LanguageStrategy::Locked,
                    input_languages: vec![lang],
                    output_language: None,
                });
                let session = client
                    .start_dictation(&StartDictationRequest {
                        trigger: TriggerKind::Cli,
                        language_profile: profile,
                        translate_to_english: false,
                        keep_audio,
                        auto_inject,
                        segmentation: mode.into(),
                        provider_id: provider,
                        model_id: None,
                        input_device: None,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&session)?;
                } else {
                    println!("{}", session.session_id);
                }
            }
            DictateCmd::Stop {
                session_id,
                auto_inject,
            } => {
                let res = client
                    .stop_dictation(session_id, &StopDictationRequest { auto_inject })
                    .await
                    .map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&res)?;
                } else {
                    println!("{}", res.transcription.text);
                }
            }
            DictateCmd::Cancel { session_id } => {
                client
                    .cancel_dictation(session_id)
                    .await
                    .map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(
                        &serde_json::json!({ "cancelled": true, "session_id": session_id }),
                    )?;
                } else {
                    println!("Cancelled session {session_id}");
                }
            }
            DictateCmd::Ptt {
                target,
                target_id,
                mode,
            } => {
                tui::run_ptt_tui(client, target.into(), target_id, mode.into()).await?;
            }
        },
        Command::Transcribe {
            file,
            language,
            translate,
            provider,
            model,
            no_postprocess,
        } => {
            let abs = std::fs::canonicalize(&file).unwrap_or(file);
            let res = client
                .transcribe(&TranscribeRequest {
                    audio_file: abs.display().to_string(),
                    language,
                    translate_to_english: translate,
                    provider_id: provider,
                    model_id: model,
                    apply_postprocess: Some(!no_postprocess),
                })
                .await
                .map_err(|e| e.to_string())?;
            if cli.json {
                print_json(&res)?;
            } else {
                println!("{}", res.text);
            }
        }
        Command::Compose {
            prompt,
            archetype,
            preset,
            lang,
            no_stream,
        } => {
            let spoken_prompt = read_arg_or_stdin(prompt)?;
            let req = ComposeRequest {
                spoken_prompt,
                archetype: archetype.map(Into::into),
                preset_id: preset,
                output_language: lang,
                stream: !no_stream && !cli.json,
            };
            if req.stream {
                stream_to_stdout(&client, "/v1/workflows/compose", &req).await?;
            } else {
                let res = client.compose(&req).await.map_err(|e| e.to_string())?;
                print_receipt(&res, cli.json)?;
            }
        }
        Command::Rewrite {
            text,
            style,
            instruction,
            preset,
            lang,
            no_stream,
        } => {
            let source_text = read_arg_or_stdin(text)?;
            let req = RewriteRequest {
                source_text,
                style: style.into(),
                instruction,
                preset_id: preset,
                output_language: lang,
                stream: !no_stream && !cli.json,
            };
            if req.stream {
                stream_to_stdout(&client, "/v1/workflows/rewrite", &req).await?;
            } else {
                let res = client.rewrite(&req).await.map_err(|e| e.to_string())?;
                print_receipt(&res, cli.json)?;
            }
        }
        Command::Translate {
            text,
            to,
            preserve_formatting,
            no_stream,
        } => {
            let source_text = read_arg_or_stdin(text)?;
            let req = TranslateRequest {
                source_text,
                target_language: to,
                preserve_formatting,
                stream: !no_stream && !cli.json,
            };
            if req.stream {
                stream_to_stdout(&client, "/v1/workflows/translate", &req).await?;
            } else {
                let res = client.translate(&req).await.map_err(|e| e.to_string())?;
                print_receipt(&res, cli.json)?;
            }
        }
        Command::QuickAction {
            instruction,
            source,
            lang,
            auto_inject,
            no_stream,
        } => {
            let req = SelectionActionRequest {
                instruction,
                source_text: source,
                output_language: lang,
                auto_inject,
                target: None,
                stream: !no_stream && !cli.json,
            };
            if req.stream {
                stream_to_stdout(&client, "/v1/workflows/selection-action", &req).await?;
            } else {
                let res = client
                    .selection_action(&req)
                    .await
                    .map_err(|e| e.to_string())?;
                print_receipt(&res, cli.json)?;
            }
        }
        Command::Inject {
            text,
            target,
            target_id,
            plan,
            auto_submit,
        } => {
            let text = read_arg_or_stdin(text)?;
            let req = InjectRequest {
                target: target.into(),
                text,
                target_id,
                auto_submit,
                restore_clipboard: None,
            };
            if plan {
                let res = client
                    .plan_injection(&req)
                    .await
                    .map_err(|e| e.to_string())?;
                print_json(&res)?;
            } else {
                let res = client
                    .execute_injection(&req)
                    .await
                    .map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&res)?;
                } else {
                    println!(
                        "Injected {} chars via {:?} (restored_clipboard={})",
                        res.chars_injected, res.method, res.clipboard_restored
                    );
                }
            }
        }
        Command::PasteLast => {
            let receipt = client.paste_last().await.map_err(|e| e.to_string())?;
            if cli.json {
                print_json(&receipt)?;
            } else {
                println!(
                    "Pasted last transcript ({} chars via {:?})",
                    receipt.chars_injected, receipt.method
                );
            }
        }
        Command::History { action } => match action {
            HistoryCmd::List { limit, mode } => {
                let rows = client
                    .list_history(&HistoryQuery {
                        q: None,
                        mode,
                        limit: Some(limit),
                        offset: None,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&rows)?;
                } else {
                    for row in rows {
                        println!("[{}] ({}) {}", row.id, row.mode, row.final_text);
                    }
                }
            }
            HistoryCmd::Search { query, limit } => {
                let rows = client
                    .list_history(&HistoryQuery {
                        q: Some(query),
                        mode: None,
                        limit: Some(limit),
                        offset: None,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&rows)?;
                } else {
                    for row in rows {
                        println!("[{}] ({}) {}", row.id, row.mode, row.final_text);
                    }
                }
            }
            HistoryCmd::Rm { id } => {
                client.delete_history(id).await.map_err(|e| e.to_string())?;
                println!("Deleted history entry {id}");
            }
        },
        Command::Vocab { action } => match action {
            VocabCmd::List => {
                let items = client.list_vocabulary().await.map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&items)?;
                } else {
                    for v in items {
                        println!(
                            "[{}] {} (aliases: {}, boost={:.1})",
                            v.id,
                            v.term,
                            v.aliases.join(", "),
                            v.boost
                        );
                    }
                }
            }
            VocabCmd::Add {
                term,
                aliases,
                boost,
                app_scope,
            } => {
                let entry = client
                    .add_vocabulary(&CreateVocabularyRequest {
                        term,
                        aliases,
                        boost,
                        app_scope,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&entry)?;
                } else {
                    println!("Added vocabulary `{}` ({})", entry.term, entry.id);
                }
            }
            VocabCmd::Rm { id } => {
                client
                    .delete_vocabulary(id)
                    .await
                    .map_err(|e| e.to_string())?;
                println!("Removed vocabulary entry {id}");
            }
        },
        Command::Snippets { action } => match action {
            SnippetsCmd::List => {
                let items = client.list_snippets().await.map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&items)?;
                } else {
                    for s in items {
                        println!("[{}] \"{}\" -> {}", s.id, s.trigger_phrase, s.expansion);
                    }
                }
            }
            SnippetsCmd::Add {
                trigger,
                expansion,
                description,
            } => {
                let item = client
                    .add_snippet(&CreateSnippetRequest {
                        trigger_phrase: trigger,
                        expansion,
                        description,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&item)?;
                } else {
                    println!("Added snippet `{}` ({})", item.trigger_phrase, item.id);
                }
            }
            SnippetsCmd::Rm { id } => {
                client.delete_snippet(id).await.map_err(|e| e.to_string())?;
                println!("Removed snippet {id}");
            }
        },
        Command::Presets { action } => match action {
            PresetsCmd::List => {
                let items = client.list_presets().await.map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&items)?;
                } else {
                    for p in items {
                        let tag = if p.is_builtin { "builtin" } else { "custom" };
                        println!("[{}] ({}/{}) {}", p.id, p.kind, tag, p.name);
                    }
                }
            }
            PresetsCmd::Add {
                name,
                kind,
                system_prompt,
            } => {
                let item = client
                    .add_preset(&CreatePresetRequest {
                        name,
                        kind,
                        system_prompt,
                    })
                    .await
                    .map_err(|e| e.to_string())?;
                if cli.json {
                    print_json(&item)?;
                } else {
                    println!("Added preset `{}` ({})", item.name, item.id);
                }
            }
            PresetsCmd::Rm { id } => {
                client.delete_preset(&id).await.map_err(|e| e.to_string())?;
                println!("Removed preset {id}");
            }
        },
        Command::Config { .. } => unreachable!(),
    }

    Ok(())
}

fn handle_config(action: ConfigCmd, as_json: bool) -> Result<(), String> {
    let path = config_path().map_err(|e| e.to_string())?;
    match action {
        ConfigCmd::Path => {
            println!("{}", path.display());
        }
        ConfigCmd::Show => {
            let cfg = VoiceLayerConfig::load_from(&path).map_err(|e| e.to_string())?;
            if as_json {
                print_json(&cfg)?;
            } else {
                let toml_text = cfg.to_toml_string().map_err(|e| e.to_string())?;
                print!("{toml_text}");
            }
        }
        ConfigCmd::Init => {
            let cfg = VoiceLayerConfig::load_file_only(&path).map_err(|e| e.to_string())?;
            cfg.save_to(&path).map_err(|e| e.to_string())?;
            println!("Wrote VoiceLayer config to {}", path.display());
        }
        ConfigCmd::Set { key, value } => {
            let mut cfg = VoiceLayerConfig::load_file_only(&path).map_err(|e| e.to_string())?;
            cfg.set_key(&key, &value).map_err(|e| e.to_string())?;
            cfg.save_to(&path).map_err(|e| e.to_string())?;
            println!("Updated {key} = {value} in {}", path.display());
        }
    }
    Ok(())
}

async fn stream_to_stdout<B: serde::Serialize>(
    client: &DaemonClient,
    path: &str,
    body: &B,
) -> Result<(), String> {
    let (tx, mut rx) = mpsc::unbounded_channel::<WorkflowStreamDelta>();
    let client_cl = client.clone();
    let path_owned = path.to_owned();
    let body_json = serde_json::to_value(body).map_err(|e| e.to_string())?;

    let handle =
        tokio::spawn(async move { client_cl.stream_workflow(&path_owned, &body_json, tx).await });

    let mut stdout = io::stdout();
    let mut printed_any = false;
    while let Some(frame) = rx.recv().await {
        if !frame.delta.is_empty() {
            printed_any = true;
            let _ = write!(stdout, "{}", frame.delta);
            let _ = stdout.flush();
        }
        if frame.done {
            if !printed_any && let Some(receipt) = frame.receipt {
                if let Some(generated) = receipt.preview.generated_text {
                    print!("{generated}");
                } else if let Some(note) = receipt.preview.notes.first() {
                    eprintln!("{note}");
                }
            }
            println!();
        }
    }
    handle
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

fn print_receipt(
    receipt: &voicelayer_core::CompositionReceipt,
    as_json: bool,
) -> Result<(), String> {
    if as_json {
        return print_json(receipt);
    }
    if let Some(text) = &receipt.preview.generated_text {
        println!("{text}");
    } else {
        for note in &receipt.preview.notes {
            eprintln!("{note}");
        }
    }
    Ok(())
}

fn read_arg_or_stdin(arg: Option<String>) -> Result<String, String> {
    if let Some(text) = arg {
        return Ok(text);
    }
    let mut buf = String::new();
    io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| format!("failed to read stdin: {e}"))?;
    let trimmed = buf.trim().to_owned();
    if trimmed.is_empty() {
        return Err("no input text provided via argument or stdin".to_owned());
    }
    Ok(trimmed)
}

fn print_json<T: serde::Serialize>(val: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(val).map_err(|e| e.to_string())?;
    println!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_subcommands_cleanly() {
        let cli = Cli::try_parse_from(["vl", "--json", "doctor"]).unwrap();
        assert!(cli.json);
        assert!(matches!(cli.command, Command::Doctor));

        let ptt = Cli::try_parse_from([
            "vl",
            "dictate",
            "ptt",
            "--target",
            "terminal-tmux",
            "--target-id",
            "%3",
        ])
        .unwrap();
        assert!(matches!(
            ptt.command,
            Command::Dictate {
                action: DictateCmd::Ptt { .. }
            }
        ));
    }
}
