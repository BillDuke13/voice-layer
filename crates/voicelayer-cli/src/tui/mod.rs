//! Interactive Ratatui 0.30 terminal dictation UI (`vl dictate ptt`) with live SSE waveform.

use std::collections::VecDeque;
use std::io;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Sparkline, Wrap};
use ratatui::{Frame, Terminal};
use tokio::sync::mpsc;
use uuid::Uuid;
use voicelayer_core::{
    DaemonClient, DaemonEvent, EventEnvelope, InjectRequest, InjectTarget, SegmentationMode,
    StartDictationRequest, StopDictationRequest, TriggerKind,
};

const TARGET_CYCLE: &[InjectTarget] = &[
    InjectTarget::Auto,
    InjectTarget::TerminalTmux,
    InjectTarget::TerminalWezterm,
    InjectTarget::TerminalKittyRemote,
    InjectTarget::TerminalBracketedPaste,
    InjectTarget::ClipboardOnly,
];

/// Renderable state for the terminal dictation studio.
#[derive(Debug, Clone)]
pub struct TuiState {
    pub active_session: Option<Uuid>,
    pub speech_active: bool,
    pub rms: f32,
    pub peak_db: f32,
    pub bands: [f32; 8],
    pub waveform_history: VecDeque<u64>,
    pub transcript: String,
    pub status_line: String,
    pub target_index: usize,
    pub target_id: Option<String>,
    pub segmentation: SegmentationMode,
    pub no_color: bool,
}

impl TuiState {
    pub fn new(
        target: InjectTarget,
        target_id: Option<String>,
        segmentation: SegmentationMode,
    ) -> Self {
        let target_index = TARGET_CYCLE.iter().position(|t| t == &target).unwrap_or(0);
        let mut waveform_history = VecDeque::with_capacity(64);
        for _ in 0..48 {
            waveform_history.push_back(0);
        }
        Self {
            active_session: None,
            speech_active: false,
            rms: 0.0,
            peak_db: -60.0,
            bands: [0.0; 8],
            waveform_history,
            transcript: String::new(),
            status_line: "Press [Space] to start recording, [Tab] to switch target, [q] to quit."
                .to_owned(),
            target_index,
            target_id,
            segmentation,
            no_color: std::env::var_os("NO_COLOR").is_some(),
        }
    }

    pub fn current_target(&self) -> InjectTarget {
        TARGET_CYCLE[self.target_index].clone()
    }

    pub fn cycle_target(&mut self) {
        self.target_index = (self.target_index + 1) % TARGET_CYCLE.len();
        self.status_line = format!("Target switched to {:?}", self.current_target());
    }

    pub fn apply_event(&mut self, env: EventEnvelope) {
        match env.event {
            DaemonEvent::AudioLevel {
                session_id,
                rms,
                peak_db,
                bands,
                speech_active,
            } => {
                if self.active_session == Some(session_id) {
                    self.rms = rms;
                    self.peak_db = peak_db;
                    self.bands = bands;
                    self.speech_active = speech_active;
                    let level = ((rms * 240.0).clamp(0.0, 100.0)) as u64;
                    if self.waveform_history.len() >= 64 {
                        self.waveform_history.pop_front();
                    }
                    self.waveform_history.push_back(level);
                }
            }
            DaemonEvent::TranscriptDelta { chunk } => {
                if self.active_session == Some(chunk.session_id) {
                    if !self.transcript.is_empty() {
                        self.transcript.push(' ');
                    }
                    self.transcript.push_str(&chunk.text);
                }
            }
            DaemonEvent::DictationTranscribing { session_id } => {
                if self.active_session == Some(session_id) {
                    self.status_line = "Transcribing final audio...".to_owned();
                }
            }
            DaemonEvent::DictationCompleted {
                session_id, text, ..
            } => {
                if self.active_session == Some(session_id) {
                    self.transcript = text;
                    self.active_session = None;
                    self.speech_active = false;
                    self.status_line =
                        "Completed. Press [Enter] to inject, [Space] to dictate again, [q] to quit."
                            .to_owned();
                }
            }
            DaemonEvent::DictationFailed { session_id, detail }
                if self.active_session == Some(session_id) =>
            {
                self.active_session = None;
                self.speech_active = false;
                self.status_line = format!("Dictation error: {detail}");
            }
            _ => {}
        }
    }
}

/// Pure UI rendering function testable with `ratatui::backend::TestBackend`.
pub fn render_ui(frame: &mut Frame<'_>, state: &TuiState) {
    let accent = if state.no_color {
        Color::Reset
    } else if state.active_session.is_some() {
        if state.speech_active {
            Color::Green
        } else {
            Color::Cyan
        }
    } else {
        Color::Blue
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .margin(1)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(5),
            Constraint::Min(6),
            Constraint::Length(3),
        ])
        .split(frame.area());

    let mode_badge = if state.active_session.is_some() {
        if state.speech_active {
            "LISTENING [VOICE]"
        } else {
            "LISTENING [IDLE]"
        }
    } else {
        "READY"
    };

    let header = Paragraph::new(Line::from(vec![
        Span::styled(
            " VoiceLayer TUI ",
            Style::default().fg(accent).add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "| State: {mode_badge} | Target: {:?} | Level: {:.1} dB",
            state.current_target(),
            state.peak_db
        )),
    ]))
    .block(Block::default().borders(Borders::ALL).title("Status"));
    frame.render_widget(header, chunks[0]);

    let wave_data: Vec<u64> = state.waveform_history.iter().copied().collect();
    let spark = Sparkline::default()
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("Live Microphone Waveform"),
        )
        .data(&wave_data)
        .max(100)
        .style(Style::default().fg(accent));
    frame.render_widget(spark, chunks[1]);

    let body_text = if state.transcript.is_empty() {
        "(Live transcript will appear here as you speak...)"
    } else {
        state.transcript.as_str()
    };
    let transcript = Paragraph::new(body_text).wrap(Wrap { trim: false }).block(
        Block::default()
            .borders(Borders::ALL)
            .title("Transcript Preview"),
    );
    frame.render_widget(transcript, chunks[2]);

    let footer = Paragraph::new(Line::from(vec![
        Span::raw(&state.status_line),
        Span::raw("  |  [Space] Rec/Stop  [Enter] Inject  [Tab] Target  [c] Copy  [q] Quit"),
    ]))
    .block(Block::default().borders(Borders::ALL).title("Controls"));
    frame.render_widget(footer, chunks[3]);
}

/// Run the interactive terminal dictation UI connected to `voicelayerd`.
pub async fn run_ptt_tui(
    client: DaemonClient,
    target: InjectTarget,
    target_id: Option<String>,
    segmentation: SegmentationMode,
) -> Result<(), String> {
    let mut state = TuiState::new(target, target_id, segmentation);

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<EventEnvelope>();
    let sse_client = client.clone();
    let sse_handle = tokio::spawn(async move {
        let _ = sse_client.stream_events(ev_tx).await;
    });

    enable_raw_mode().map_err(|e| format!("failed to enable terminal raw mode: {e}"))?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)
        .map_err(|e| format!("failed to enter alternate screen: {e}"))?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal =
        Terminal::new(backend).map_err(|e| format!("failed to create terminal renderer: {e}"))?;

    let result = run_tui_loop(&mut terminal, &client, &mut state, &mut ev_rx).await;

    sse_handle.abort();
    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();

    result
}

async fn run_tui_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    client: &DaemonClient,
    state: &mut TuiState,
    ev_rx: &mut mpsc::UnboundedReceiver<EventEnvelope>,
) -> Result<(), String> {
    loop {
        while let Ok(env) = ev_rx.try_recv() {
            state.apply_event(env);
        }

        terminal
            .draw(|frame| render_ui(frame, state))
            .map_err(|e| format!("TUI draw error: {e}"))?;

        if event::poll(Duration::from_millis(33)).unwrap_or(false)
            && let Ok(Event::Key(key)) = event::read()
            && key.kind == KeyEventKind::Press
        {
            match (key.code, key.modifiers) {
                (KeyCode::Char('q'), _)
                | (KeyCode::Esc, _)
                | (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
                    if let Some(sid) = state.active_session.take() {
                        let _ = client.cancel_dictation(sid).await;
                    }
                    break;
                }
                (KeyCode::Tab, _) => {
                    state.cycle_target();
                }
                (KeyCode::Char(' '), _) => {
                    if let Some(sid) = state.active_session {
                        state.status_line = "Stopping and finalizing transcript...".to_owned();
                        match client
                            .stop_dictation(
                                sid,
                                &StopDictationRequest {
                                    auto_inject: Some(false),
                                },
                            )
                            .await
                        {
                            Ok(done) => {
                                state.transcript = done.transcription.text;
                                state.active_session = None;
                                state.speech_active = false;
                                state.status_line =
                                    "Dictation stopped. Press [Enter] to inject or [c] to copy."
                                        .to_owned();
                            }
                            Err(err) => {
                                state.active_session = None;
                                state.status_line = format!("Stop failed: {err}");
                            }
                        }
                    } else {
                        state.transcript.clear();
                        let req = StartDictationRequest {
                            trigger: TriggerKind::Tui,
                            segmentation: state.segmentation.clone(),
                            auto_inject: false,
                            ..StartDictationRequest::default()
                        };
                        match client.start_dictation(&req).await {
                            Ok(session) => {
                                state.active_session = Some(session.session_id);
                                state.status_line =
                                    "Recording... Press [Space] to stop.".to_owned();
                            }
                            Err(err) => {
                                state.status_line = format!("Start failed: {err}");
                            }
                        }
                    }
                }
                (KeyCode::Enter, _) => {
                    if let Some(sid) = state.active_session {
                        match client
                            .stop_dictation(
                                sid,
                                &StopDictationRequest {
                                    auto_inject: Some(false),
                                },
                            )
                            .await
                        {
                            Ok(done) => {
                                state.transcript = done.transcription.text;
                                state.active_session = None;
                                state.speech_active = false;
                            }
                            Err(err) => {
                                state.status_line = format!("Stop failed: {err}");
                                continue;
                            }
                        }
                    }
                    if !state.transcript.trim().is_empty() {
                        let req = InjectRequest {
                            target: state.current_target(),
                            text: state.transcript.clone(),
                            target_id: state.target_id.clone(),
                            auto_submit: false,
                            restore_clipboard: None,
                        };
                        match client.execute_injection(&req).await {
                            Ok(receipt) => {
                                state.status_line = format!(
                                    "Injected {} chars via {:?}",
                                    receipt.chars_injected, receipt.method
                                );
                            }
                            Err(err) => {
                                state.status_line = format!("Inject failed: {err}");
                            }
                        }
                    }
                }
                (KeyCode::Char('c'), _) if !state.transcript.trim().is_empty() => {
                    let req = InjectRequest {
                        target: InjectTarget::ClipboardOnly,
                        text: state.transcript.clone(),
                        target_id: None,
                        auto_submit: false,
                        restore_clipboard: Some(false),
                    };
                    match client.execute_injection(&req).await {
                        Ok(_) => state.status_line = "Copied transcript to clipboard.".to_owned(),
                        Err(err) => state.status_line = format!("Copy failed: {err}"),
                    }
                }
                _ => {}
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use ratatui::backend::TestBackend;

    use super::*;

    #[test]
    fn tui_renders_live_waveform_and_transcript_on_test_backend() {
        let mut state = TuiState::new(
            InjectTarget::TerminalTmux,
            Some("%2".to_owned()),
            SegmentationMode::VadStream,
        );
        let sid = Uuid::new_v4();
        state.active_session = Some(sid);
        state.apply_event(EventEnvelope::new(DaemonEvent::AudioLevel {
            session_id: sid,
            rms: 0.3,
            peak_db: -10.5,
            bands: [0.2; 8],
            speech_active: true,
        }));
        state.apply_event(EventEnvelope::new(DaemonEvent::TranscriptDelta {
            chunk: voicelayer_core::TranscriptChunk {
                session_id: sid,
                segment_index: 0,
                text: "Hello from VoiceLayer TUI".to_owned(),
                is_final: true,
                language: Some("en".to_owned()),
                start_ms: Some(0),
                end_ms: Some(1200),
            },
        }));

        let backend = TestBackend::new(90, 22);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render_ui(f, &state)).unwrap();

        let rendered: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("VoiceLayer TUI"));
        assert!(rendered.contains("LISTENING [VOICE]"));
        assert!(rendered.contains("Hello from VoiceLayer TUI"));
    }
}
