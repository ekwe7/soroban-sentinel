//! Interactive dashboard runner for `sentinel scan --tui`.

use std::io::{self, Stdout};
use std::time::Duration;

use crossterm::cursor::Hide;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use sentinel_core::{RiskLevel, TTLReport, ThresholdConfig};

use crate::commands::scan::{EXIT_CRITICAL_OR_ARCHIVED, EXIT_OK, EXIT_RPC_FAILURE, EXIT_WARN};
use crate::formatters::JsonTTLReport;
use crate::tui::{draw, App};

/// Restores the terminal even if the event loop exits early or errors.
struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen, crossterm::cursor::Show);
    }
}

/// Exports the TTL report as JSON to a file.
fn export_json_report(report: &TTLReport, output_path: Option<&str>) -> Result<String, String> {
    let path = output_path.unwrap_or("ttl-report.json");
    let json_report = JsonTTLReport::from(report);
    let json = serde_json::to_string_pretty(&json_report)
        .map_err(|e| format!("Failed to serialize report: {}", e))?;
    std::fs::write(path, json)
        .map_err(|e| format!("Failed to write {}: {}", path, e))?;
    Ok(path.to_string())
}

/// Runs the interactive TUI and returns the CLI exit code for the scan result.
pub fn run_tui(report: TTLReport, thresholds: ThresholdConfig, network: &str) -> i32 {
    let status = report.overall_status;
    match run_tui_inner(report, thresholds, network) {
        Ok(()) => match status {
            RiskLevel::Ok => EXIT_OK,
            RiskLevel::Warn => EXIT_WARN,
            RiskLevel::Critical | RiskLevel::Archived => EXIT_CRITICAL_OR_ARCHIVED,
        },
        Err(error) => {
            eprintln!("Error: TUI failure: {}", error);
            EXIT_RPC_FAILURE
        }
    }
}

fn run_tui_inner(
    report: TTLReport,
    thresholds: ThresholdConfig,
    network: &str,
) -> Result<(), String> {
    enable_raw_mode().map_err(|error| format!("failed to enable raw mode: {error}"))?;
    let _guard = TerminalGuard;

    let mut stdout: Stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, Hide)
        .map_err(|error| format!("failed to enter alternate screen: {error}"))?;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)
        .map_err(|error| format!("failed to initialize terminal: {error}"))?;

    let mut app = App::new(report, thresholds, network);

    loop {
        terminal
            .draw(|frame| draw(frame, &mut app))
            .map_err(|error| format!("failed to draw TUI: {error}"))?;

        // Tick the export message countdown on each draw
        app.tick_export_message();

        if !event::poll(Duration::from_millis(250))
            .map_err(|error| format!("failed to poll terminal events: {error}"))?
        {
            continue;
        }

        match event::read().map_err(|error| format!("failed to read terminal event: {error}"))? {
            Event::Key(key) if key.kind == KeyEventKind::Press => {
                // Handle search input mode
                if app.search_active {
                    match key.code {
                        KeyCode::Char(c) => app.push_search_char(c),
                        KeyCode::Backspace => app.pop_search_char(),
                        KeyCode::Enter => app.exit_search(),
                        KeyCode::Esc => app.clear_search(),
                        _ => {}
                    }
                } else {
                    // Normal command mode
                    match key.code {
                        KeyCode::Char('q') => break,
                        KeyCode::Esc => {
                            if !app.search_query.is_empty() {
                                app.clear_search();
                            } else {
                                break;
                            }
                        }
                        KeyCode::Up => app.move_up(),
                        KeyCode::Down => app.move_down(),
                        KeyCode::PageUp => app.page_up(),
                        KeyCode::PageDown => app.page_down(),
                        KeyCode::Tab => app.toggle_panel(),
                        KeyCode::BackTab => app.toggle_panel(),
                        KeyCode::Left => app.previous_sort_column(),
                        KeyCode::Right => app.next_sort_column(),
                        KeyCode::Char('s') | KeyCode::Char('S') => app.toggle_sort_direction(),
                        KeyCode::Char('f') | KeyCode::Char('F') => app.cycle_filter(),
                        KeyCode::Char('/') => app.enter_search(),
                        KeyCode::Char('e') | KeyCode::Char('E') => {
                            // Export JSON
                            match export_json_report(&app.report, None) {
                                Ok(path) => app.set_export_message(format!("✓ Exported to {}", path)),
                                Err(error) => app.set_export_message(format!("✗ Export failed: {}", error)),
                            }
                        }
                        _ => {}
                    }
                }
            }
            // A redraw is enough to reflow widgets to the new terminal size.
            Event::Resize(_, _) => {}
            _ => {}
        }
    }

    Ok(())
}
