//! `orbit top` — Lightweight operator live monitor (`ratatui` + `crossterm`).

use std::io;
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use orbit_core::TaskState;
use orbit_protocol::{
    HealthResponse, ListTasksResponse, ListWorkersResponse, MetricsSnapshotResponse,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table};
use ratatui::Terminal;
use serde::Serialize;

use crate::client::OrbitHttpClient;

#[derive(Serialize)]
struct TopSnapshot {
    health: HealthResponse,
    tasks: ListTasksResponse,
    workers: ListWorkersResponse,
    metrics: MetricsSnapshotResponse,
}

struct TerminalGuard;

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = execute!(io::stdout(), LeaveAlternateScreen);
    }
}

async fn fetch_snapshot(client: &OrbitHttpClient) -> anyhow::Result<TopSnapshot> {
    let (health, tasks, workers, metrics) = tokio::try_join!(
        client.health(),
        client.list_tasks(None),
        client.list_workers(),
        client.get_metrics(),
    )?;
    Ok(TopSnapshot {
        health,
        tasks,
        workers,
        metrics,
    })
}

pub async fn run_top(
    client: &OrbitHttpClient,
    interval_ms: u64,
    once: bool,
    json_output: bool,
) -> anyhow::Result<()> {
    if once {
        let snap = fetch_snapshot(client).await?;
        if json_output {
            println!("{}", serde_json::to_string_pretty(&snap)?);
        } else {
            println!(
                "ORBIT {} | SQLite {} (WAL={}) | Active={} Queue={}",
                snap.health.status,
                snap.health.sqlite_version,
                snap.health.wal_enabled,
                snap.health.active_concurrency,
                snap.health.queued_count
            );
            println!(
                "Tasks: total={} completed={} paused={} failed={} queue_depth={} backpressure={} | Measured={}in/{}out (${:.6}) | Estimated={}in/{}out | Overhead p50={:.3}ms p95={:.3}ms",
                snap.metrics.tasks_total,
                snap.metrics.tasks_completed,
                snap.metrics.tasks_paused,
                snap.metrics.tasks_failed,
                snap.metrics.queue_depth,
                snap.metrics.backpressure_rejections_total,
                snap.metrics.measured_input_tokens,
                snap.metrics.measured_output_tokens,
                snap.metrics.measured_cost_nano_usd as f64 / 1_000_000_000.0,
                snap.metrics.estimated_input_tokens,
                snap.metrics.estimated_output_tokens,
                snap.metrics.gateway_overhead_median_ms,
                snap.metrics.gateway_overhead_p95_ms
            );
            println!(
                "Workers: {} | Recent tasks: {}",
                snap.workers.workers.len(),
                snap.tasks.tasks.len()
            );
        }
        return Ok(());
    }

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let _guard = TerminalGuard;

    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;
    let tick = Duration::from_millis(interval_ms.max(100));

    loop {
        let snap = fetch_snapshot(client).await?;
        terminal.draw(|f| render_ui(f, &snap))?;

        if event::poll(tick)? {
            if let Event::Key(key) = event::read()? {
                if key.code == KeyCode::Char('q')
                    || key.code == KeyCode::Esc
                    || (key.code == KeyCode::Char('c')
                        && key.modifiers.contains(KeyModifiers::CONTROL))
                {
                    break;
                }
            }
        }
    }

    Ok(())
}

fn render_ui(f: &mut ratatui::Frame<'_>, snap: &TopSnapshot) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(8),
            Constraint::Min(8),
        ])
        .split(f.area());

    let header_text = format!(
        " Status: {} | SQLite {} (WAL={}) | Active: {} | Queue: {} | [q / Ctrl+C to quit]",
        snap.health.status,
        snap.health.sqlite_version,
        snap.health.wal_enabled,
        snap.health.active_concurrency,
        snap.health.queued_count
    );
    let header = Paragraph::new(header_text).block(
        Block::default()
            .title("ORBIT Kernel Monitor")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(Color::Cyan)),
    );
    f.render_widget(header, chunks[0]);

    let mid = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(chunks[1]);

    let m = &snap.metrics;
    let metrics_text = format!(
        "Tasks: total={} completed={} paused={} failed={} (success={:.1}%)\n\
         Measured:  in={} out={} cost=${:.6}\n\
         Estimated: in={} out={} cost=${:.6} (replay_avoided=${:.6})\n\
         LLM calls: {} (replayed={}) | Tool calls: {} (replayed={})\n\
         Gateway overhead: p50={:.3}ms p95={:.3}ms",
        m.tasks_total,
        m.tasks_completed,
        m.tasks_paused,
        m.tasks_failed,
        m.task_success_rate * 100.0,
        m.measured_input_tokens,
        m.measured_output_tokens,
        m.measured_cost_nano_usd as f64 / 1_000_000_000.0,
        m.estimated_input_tokens,
        m.estimated_output_tokens,
        m.estimated_cost_nano_usd as f64 / 1_000_000_000.0,
        m.replay_avoided_cost_nano_usd as f64 / 1_000_000_000.0,
        m.llm_calls_total,
        m.llm_calls_replayed,
        m.tool_calls_total,
        m.tool_calls_replayed,
        m.gateway_overhead_median_ms,
        m.gateway_overhead_p95_ms
    );
    let metrics_widget = Paragraph::new(metrics_text).block(
        Block::default()
            .title("Metrics & Cost (Measured vs. Estimated)")
            .borders(Borders::ALL),
    );
    f.render_widget(metrics_widget, mid[0]);

    let worker_rows: Vec<Row<'_>> = snap
        .workers
        .workers
        .iter()
        .take(5)
        .map(|w| {
            Row::new(vec![
                Cell::from(w.worker_id.to_string()[..8].to_string()),
                Cell::from(w.runtime.clone()),
                Cell::from(w.pid.to_string()),
                Cell::from(format!("{:?}", w.status)),
            ])
        })
        .collect();
    let workers_table = Table::new(
        worker_rows,
        [
            Constraint::Length(10),
            Constraint::Length(10),
            Constraint::Length(8),
            Constraint::Min(10),
        ],
    )
    .header(
        Row::new(["WORKER", "RUNTIME", "PID", "STATUS"])
            .style(Style::default().add_modifier(Modifier::BOLD)),
    )
    .block(
        Block::default()
            .title(format!("Workers ({})", snap.workers.workers.len()))
            .borders(Borders::ALL),
    );
    f.render_widget(workers_table, mid[1]);

    let task_rows: Vec<Row<'_>> = snap
        .tasks
        .tasks
        .iter()
        .take(12)
        .map(|t| {
            let state_style = match t.state {
                TaskState::Completed => Style::default().fg(Color::Green),
                TaskState::Failed | TaskState::Cancelled => Style::default().fg(Color::Red),
                TaskState::Paused => Style::default().fg(Color::Yellow),
                TaskState::Running => Style::default().fg(Color::Cyan),
                _ => Style::default(),
            };
            Row::new(vec![
                Cell::from(t.task_id.to_string()),
                Cell::from(format!("{}", t.state)).style(state_style),
                Cell::from(t.attempt_epoch.as_u64().to_string()),
                Cell::from(format!("{:?}", t.priority)),
            ])
        })
        .collect();
    let tasks_table = Table::new(
        task_rows,
        [
            Constraint::Length(38),
            Constraint::Length(14),
            Constraint::Length(7),
            Constraint::Min(10),
        ],
    )
    .header(
        Row::new(["TASK_ID", "STATE", "EPOCH", "PRIORITY"])
            .style(Style::default().add_modifier(Modifier::BOLD)),
    )
    .block(
        Block::default()
            .title(format!("Recent Tasks ({})", snap.tasks.tasks.len()))
            .borders(Borders::ALL),
    );
    f.render_widget(tasks_table, chunks[2]);
}
