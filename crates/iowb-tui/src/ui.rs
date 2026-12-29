use chrono::{DateTime, Utc};
use iowb_protocol::{
    ChatMessage, InteractionAction, InteractionFieldKind, InteractionRequest, InteractionStatus,
    MessageRole, TerminalPaneLayout, TerminalSplitDirection, TerminalWorkspaceTab,
};
use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, List, ListItem, ListState, Paragraph, Wrap},
};
use unicode_width::UnicodeWidthStr;

use crate::{
    activity::{self, Part, Tool},
    app::{App, Chat, HeadersEditor, LoginForm, QueuedPromptInfo, Rewind, Screen},
    icons, markdown,
    sections::Section,
    switcher::{Load, Row, Switcher},
    text::{truncate, wrap},
    toolview::{self, View},
    workspace::{safe_json_text, workspace_items},
};

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const MAX_INPUT_LINES: usize = 6;
const MESSAGE_LINES: usize = 3;
const INTERACTION_DETAIL_LINES_PER_PAGE: usize = 6;

pub fn draw(frame: &mut Frame, app: &App) {
    match app.screen {
        Screen::Login => {
            draw_login(frame, app);
            if let Some(editor) = &app.login.editor {
                draw_headers_editor(frame, editor);
            }
        }
        Screen::Chat if app.section == Section::Projects && app.projects_panel_open => {
            draw_workspace(frame, app)
        }
        Screen::Chat if app.section == Section::Projects => draw_chat(frame, app),
        Screen::Chat if app.section == Section::Terminal => draw_terminal(frame, app),
        Screen::Chat => draw_workspace(frame, app),
    }
    if let Some(switcher) = &app.switcher {
        draw_switcher(frame, app, switcher);
    }
    if let Some(rewind) = &app.rewind {
        draw_rewind(frame, rewind);
    }
    if app.help_open {
        draw_help(frame, app);
    }
    if let Some(prompt) = &app.workspace_prompt {
        draw_workspace_prompt(frame, prompt);
    }
    if let Some(confirm) = &app.workspace_confirm {
        draw_workspace_confirm(frame, &confirm.label);
    } else if let Some(confirm) = &app.gateway_confirm {
        draw_workspace_confirm(frame, &confirm.label);
    }
}

fn draw_terminal(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let [header_area, tabs_area, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);
    let header = Line::from(vec![
        Span::styled(
            " Alt+2 Terminal ",
            Style::new().bold().fg(Color::Black).bg(Color::Cyan),
        ),
        Span::raw("  Ctrl+Shift+F1 Help · Alt+1..7 Sections"),
    ]);
    frame.render_widget(Paragraph::new(header), header_area);

    let tabs = app.terminal.all_tabs();
    let tab_line = if tabs.is_empty() {
        Line::from(" No terminal tabs · Ctrl+Shift+F2 create a tab ").dim()
    } else {
        let mut spans = Vec::new();
        for (index, tab) in tabs.iter().enumerate() {
            let active = index == app.terminal.selected_tab;
            let text = format!(" {} {} ", index + 1, tab.title);
            spans.push(if active {
                Span::styled(text, Style::new().bold().fg(Color::Black).bg(Color::Yellow))
            } else {
                Span::styled(text, Style::new().dim())
            });
        }
        Line::from(spans)
    };
    frame.render_widget(Paragraph::new(tab_line), tabs_area);

    if app.terminal.loading && tabs.is_empty() {
        frame.render_widget(Paragraph::new("Loading terminal workspace…"), body);
    } else if let Some(error) = &app.terminal.error {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from("Terminal request failed").bold().red(),
                Line::from(error.clone()),
            ])
            .wrap(Wrap { trim: true }),
            body,
        );
    } else if let Some(tab) = app.terminal.active_tab() {
        draw_terminal_layout(frame, body, tab, app, &tab.layout);
    } else {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from("No saved terminal tabs").bold(),
                Line::from(
                    "Press Ctrl+Shift+F2 to create a tab. Its shell starts in the selected project's folder.",
                ),
                Line::from("Use Alt+1–Alt+7 to switch sections without losing this workspace."),
            ])
            .alignment(Alignment::Center)
            .block(Block::bordered().title(" Terminal ")),
            body,
        );
    }
    let terminal_help = "Ctrl+Shift+Fn controls · Ctrl+Shift+F1 Help · Alt+1..7 Sections";
    frame.render_widget(Paragraph::new(terminal_help).dim(), footer);

    if let Some(prompt) = &app.terminal.prompt {
        let prompt_area = centered(area, 72, 7);
        frame.render_widget(Clear, prompt_area);
        let inner = Block::bordered()
            .title(format!(" {} ", prompt.label()))
            .inner(prompt_area);
        frame.render_widget(
            Block::bordered().title(format!(" {} ", prompt.label())),
            prompt_area,
        );
        frame.render_widget(
            Paragraph::new(prompt.input.text())
                .block(Block::bordered().title(" Value "))
                .wrap(Wrap { trim: false }),
            inner,
        );
        let layout = prompt.input.layout(inner.width.saturating_sub(2) as usize);
        frame.set_cursor_position((inner.x + 1 + layout.cursor_col as u16, inner.y));
    }
}

fn draw_terminal_layout(
    frame: &mut Frame,
    area: Rect,
    tab: &TerminalWorkspaceTab,
    app: &App,
    layout: &TerminalPaneLayout,
) {
    match layout {
        TerminalPaneLayout::Pane { pane_id } => {
            let Some(pane) = tab.panes.iter().find(|pane| pane.id == *pane_id) else {
                frame.render_widget(Paragraph::new("Pane metadata is missing").red(), area);
                return;
            };
            let focused = app
                .terminal
                .active_pane()
                .is_some_and(|active| active.id == pane.id);
            let view = app.terminal.view(&pane.id);
            let status = if view.is_some_and(|view| view.gap) {
                "Needs attention · output gap"
            } else if !app.ws_connected {
                "Disconnected"
            } else if view.is_some_and(|view| view.attach_pending) {
                "Reconnecting"
            } else if pane.running {
                "Running"
            } else {
                "Stopped"
            };
            let pane_number = tab
                .panes
                .iter()
                .position(|candidate| candidate.id == pane.id)
                .map_or(1, |index| index + 1);
            let cwd_label = std::path::Path::new(&pane.cwd)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| pane.cwd.clone());
            let title = format!(
                " P{pane_number} · {status} · {} ",
                truncate(&cwd_label, area.width.saturating_sub(28) as usize),
            );
            let block = Block::bordered()
                .title(truncate(&title, area.width as usize))
                .border_style(if focused {
                    Style::new().fg(Color::Cyan).bold()
                } else {
                    Style::default()
                });
            let inner = block.inner(area);
            frame.render_widget(block, area);
            if let Some(view) = view {
                let screen = view.parser.screen();
                let (rows, cols) = screen.size();
                for row in 0..rows.get().min(inner.height) {
                    for col in 0..cols.get().min(inner.width) {
                        let Some(cell) = screen.cell(row, col) else {
                            continue;
                        };
                        if cell.is_wide_continuation() {
                            continue;
                        }
                        let mut fg = terminal_color(cell.fgcolor());
                        let mut bg = terminal_color(cell.bgcolor());
                        if cell.inverse() {
                            std::mem::swap(&mut fg, &mut bg);
                        }
                        let mut style = Style::default().fg(fg).bg(bg);
                        let mut modifiers = Modifier::empty();
                        if cell.bold() {
                            modifiers |= Modifier::BOLD;
                        }
                        if cell.dim() {
                            modifiers |= Modifier::DIM;
                        }
                        if cell.italic() {
                            modifiers |= Modifier::ITALIC;
                        }
                        if cell.underline() {
                            modifiers |= Modifier::UNDERLINED;
                        }
                        style = style.add_modifier(modifiers);
                        let text = if cell.contents().is_empty() {
                            " "
                        } else {
                            cell.contents()
                        };
                        frame.buffer_mut().set_stringn(
                            inner.x + col,
                            inner.y + row,
                            text,
                            inner.width.saturating_sub(col) as usize,
                            style,
                        );
                    }
                }
                if focused && !screen.hide_cursor() {
                    let (row, col) = screen.cursor_position();
                    if row < inner.height && col < inner.width {
                        frame.set_cursor_position((inner.x + col, inner.y + row));
                    }
                }
                if let Some(error) = &view.error {
                    let line = Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1);
                    frame.render_widget(
                        Paragraph::new(truncate(error, line.width as usize)).red(),
                        line,
                    );
                }
            } else {
                let message = if pane.running {
                    "Attaching to terminal…"
                } else {
                    "Stopped · Ctrl+Shift+F8 restart"
                };
                frame.render_widget(Paragraph::new(message).dim(), inner);
            }
        }
        TerminalPaneLayout::Split {
            direction,
            ratio,
            first,
            second,
        } => {
            let percent = (ratio.clamp(0.15, 0.85) * 100.0).round() as u16;
            let constraints = [
                Constraint::Percentage(percent),
                Constraint::Percentage(100 - percent),
            ];
            let areas = match direction {
                TerminalSplitDirection::Vertical => {
                    Layout::horizontal(constraints).areas::<2>(area)
                }
                TerminalSplitDirection::Horizontal => {
                    Layout::vertical(constraints).areas::<2>(area)
                }
            };
            draw_terminal_layout(frame, areas[0], tab, app, first);
            draw_terminal_layout(frame, areas[1], tab, app, second);
        }
    }
}

fn terminal_color(color: vt100::Color) -> Color {
    match color {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(index) => Color::Indexed(index),
        vt100::Color::Rgb(red, green, blue) => Color::Rgb(red, green, blue),
    }
}

fn draw_workspace(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(2),
        Constraint::Length(1),
    ])
    .areas(area);
    let compact = app.appearance.compact_navigation || header.width < 128;
    let unread = app
        .workspace
        .page(Section::Notifications)
        .data
        .as_ref()
        .and_then(|data| data.get("unread"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let nav = Section::ALL
        .iter()
        .enumerate()
        .map(|(index, section)| {
            let short = match section {
                Section::Projects => "Proj",
                Section::Terminal => "Term",
                Section::Database => "DB",
                Section::IoGateway => "Gateway",
                Section::Settings => "Settings",
                Section::Schedule => "Sched",
                Section::Notifications => "Inbox",
            };
            let label = if compact {
                if *section == Section::Notifications && unread > 0 {
                    format!("{}{}({unread})", index + 1, short)
                } else {
                    format!("{}{short}", index + 1)
                }
            } else if *section == Section::Notifications && unread > 0 {
                format!("{} {} ({unread})", section.shortcut(), section.title())
            } else {
                format!("{} {}", section.shortcut(), section.title())
            };
            if *section == app.section {
                Span::styled(
                    format!(" {label} "),
                    Style::new()
                        .bold()
                        .fg(Color::Black)
                        .bg(appearance_accent(app)),
                )
            } else {
                Span::styled(format!(" {label} "), Style::new().dim())
            }
        })
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(Line::from(nav)), header);
    let [list_area, detail_area] =
        Layout::horizontal([Constraint::Percentage(38), Constraint::Percentage(62)]).areas(body);
    let page = app.workspace.page(app.section);
    let documentation_detail = app.section == Section::Settings
        && page.detail_title.as_deref().is_some_and(|title| {
            crate::workspace::documentation_topics()
                .iter()
                .any(|topic| topic.get("title").and_then(serde_json::Value::as_str) == Some(title))
        });
    let active_data = if documentation_detail || app.section == Section::IoGateway {
        page.data.as_ref()
    } else {
        page.detail.as_ref().or(page.data.as_ref())
    };
    let rows = workspace_items(app.section, active_data);
    let list_items = rows
        .iter()
        .map(|(title, detail)| {
            let text = if detail.is_empty() {
                title.clone()
            } else {
                format!("{title}\n  {detail}")
            };
            ListItem::new(text)
        })
        .collect::<Vec<_>>();
    let mut list_state = ListState::default();
    if !list_items.is_empty() {
        list_state.select(Some(page.selected.min(list_items.len() - 1)));
    }
    frame.render_stateful_widget(
        List::new(list_items)
            .highlight_style(
                Style::new()
                    .bold()
                    .fg(Color::Black)
                    .bg(appearance_accent(app)),
            )
            .block(Block::bordered().title(format!(" {} ", app.section.title()))),
        list_area,
        &mut list_state,
    );
    let detail = if page.loading {
        vec![Line::from("Loading…")]
    } else if let Some(error) = &page.error {
        vec![
            Line::from("Request failed").bold().red(),
            Line::from(error.clone()),
        ]
    } else if let Some(data) = &page.detail {
        let body = if page.detail_title.as_deref() == Some("New API key · copy now") {
            data.get("apiKey")
                .and_then(|key| key.get("api_key"))
                .and_then(serde_json::Value::as_str)
                .map(|key| {
                    format!("Copy this key now. The server will not show it again.\n\n{key}")
                })
                .unwrap_or_else(|| safe_json_text(data))
        } else if page.detail_title.as_deref() == Some("Row view") {
            data.get("data")
                .and_then(|table| table.get("rows"))
                .and_then(serde_json::Value::as_array)
                .and_then(|rows| rows.get(page.selected))
                .map(safe_json_text)
                .unwrap_or_else(|| "No row is selected.".into())
        } else if page.detail_title.as_deref() == Some("Query result")
            || page
                .detail_title
                .as_deref()
                .is_some_and(|title| title.starts_with("Table data"))
        {
            database_result_text(
                data,
                detail_area.width.saturating_sub(4) as usize,
                page.selected,
            )
        } else if page
            .detail_title
            .as_deref()
            .is_some_and(|title| title.starts_with("File ·"))
        {
            data.get("content")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("This file has no UTF-8 text preview.")
                .to_string()
        } else if matches!(
            page.detail_title.as_deref(),
            Some("New API key · copy now" | "New IO-Gateway API key · copy now")
        ) {
            serde_json::to_string_pretty(data).unwrap_or_else(|_| "{}".into())
        } else {
            safe_json_text(data)
        };
        let mut lines = vec![Line::from(page.detail_title.as_deref().unwrap_or("Details")).bold()];
        lines.extend(body.lines().map(|line| Line::from(line.to_string())));
        lines
    } else if let Some((title, summary)) = rows.get(page.selected) {
        vec![
            Line::from(title.clone()).bold(),
            Line::from(summary.clone()),
            Line::from(""),
            Line::from(if app.section == Section::IoGateway {
                "This request uses the separate IO-Gateway client and session."
            } else {
                "This list is connected to the Workbench API."
            }),
            Line::from("Use ↑/↓ to select · r to refresh · Alt+1–Alt+7 to switch."),
        ]
    } else if !page.loaded {
        vec![Line::from("Loading section data…")]
    } else if app.section == Section::IoGateway {
        vec![
            Line::from("IO-Gateway is a separate admin service.").bold(),
            Line::from("Its session and credentials are not sent to Workbench."),
            Line::from("Configure the service endpoint before connecting."),
        ]
    } else {
        vec![
            Line::from("Nothing here yet").bold(),
            Line::from("No items were returned by the server."),
            Line::from("Press r to refresh or F1 for shortcut help."),
        ]
    };
    frame.render_widget(
        Paragraph::new(detail)
            .wrap(Wrap { trim: true })
            .scroll((page.detail_scroll.min(u16::MAX as usize) as u16, 0))
            .block(Block::bordered().title(" Details ")),
        detail_area,
    );
    let help = match app.section {
        Section::Projects
            if app
                .workspace
                .page(Section::Projects)
                .detail_title
                .as_deref()
                .is_some_and(|title| title.starts_with("Files")) =>
        {
            "Enter open · / filter · n new · m move · c copy · e edit · u upload · v download · d delete"
        }
        Section::Projects
            if app
                .workspace
                .page(Section::Projects)
                .detail_title
                .as_deref()
                .is_some_and(|title| title.starts_with("File ·")) =>
        {
            "e edit · Ctrl+F replace · Ctrl+G go to line · Esc back"
        }
        Section::Projects
            if app
                .workspace
                .page(Section::Projects)
                .detail_title
                .as_deref()
                == Some("Branches") =>
        {
            "c check out · n create and check out · e rename · d delete · r refresh"
        }
        Section::Projects
            if app
                .workspace
                .page(Section::Projects)
                .detail_title
                .as_deref()
                == Some("Git status") =>
        {
            "s stage · u unstage · x discard · c commit · b branches · h history · T tags · S stashes · R remotes · o conflicts · O operation state · a Git operation"
        }
        Section::Projects => {
            "Enter sessions · f files · g Git · n add · c clone · e rename · d remove · Ctrl+P chat"
        }
        Section::Database if page.detail_title.as_deref() == Some("Query result") => {
            "PgUp/PgDn scroll results · q new query · Esc back"
        }
        Section::Database
            if page
                .detail_title
                .as_deref()
                .is_some_and(|title| title.starts_with("Table data")) =>
        {
            "Enter row · n add · e edit · d delete · f filter/sort · PgUp/PgDn page"
        }
        Section::Database => {
            "Enter explorer · q SQL · n connection · t test/open table data · j jobs · e edit · d delete"
        }
        Section::IoGateway => {
            "Enter inspect/action · n URL · l sign in · a API request · x sign out · r refresh"
        }
        Section::Settings => match app
            .workspace
            .page(Section::Settings)
            .detail_title
            .as_deref()
        {
            Some("Server status") => "p profiles · l local runtime · r refresh status",
            Some("Server profiles") => "Enter switch · n add · e edit · d remove · p status",
            Some("Local runtime") => "s start · x stop managed process · r status",
            Some("Appearance · local TUI settings") => {
                "a accent · c compact navigation · saved locally"
            }
            Some("Documentation") => "/ or e search · Enter read topic",
            Some(title) if title.starts_with("Agent accounts") => {
                "p cycle provider · e edit permissions/settings"
            }
            _ => "Enter page · e edit · r refresh",
        },
        Section::Schedule => "Enter runs · n new · e edit · Space pause · r run · d delete",
        Section::Notifications => {
            "Enter report/read · m read · R read-all · d delete · p desktop alerts"
        }
        Section::Terminal => "Ctrl+Shift+Fn controls · Ctrl+Shift+F1 help",
    };
    let footer_text = if footer.width < 112 {
        if footer.width < 60 {
            "↑↓ select · Enter · F1 help · Alt+1..7 · Esc".to_string()
        } else {
            "↑/↓ select · Enter open · F1 [?] help · Alt+1..7 switch · Esc back · Ctrl+Q quit"
                .to_string()
        }
    } else {
        format!("↑/↓ select · {help} · Esc back · F1 [?] Help · Ctrl+Q Quit")
    };
    frame.render_widget(Paragraph::new(footer_text).dim(), footer);
}

fn database_result_text(data: &serde_json::Value, width: usize, selected: usize) -> String {
    let result = data
        .get("result")
        .or_else(|| data.get("data"))
        .unwrap_or(data);
    let Some(columns) = result.get("columns").and_then(serde_json::Value::as_array) else {
        return safe_json_text(data);
    };
    let rows = result
        .get("rows")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    let names = columns
        .iter()
        .filter_map(|column| column.get("name").and_then(serde_json::Value::as_str))
        .map(str::to_string)
        .collect::<Vec<_>>();
    if names.is_empty() {
        return if rows.is_empty() {
            "Query completed with no rows.".into()
        } else {
            format!(
                "{} row(s) returned; no column metadata was provided.",
                rows.len()
            )
        };
    }

    let reported_count = result
        .get("totalRowCount")
        .or_else(|| result.get("rowCount"))
        .or_else(|| result.get("returnedRowCount"))
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(rows.len() as u64);
    let mut output = vec![format!(
        "{} shown · {} reported · {} ms",
        rows.len(),
        reported_count,
        result
            .get("durationMs")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
    )];
    if result
        .get("resultTruncated")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        output.push("Result was truncated by the server.".into());
    }

    let width = width.max(12);
    let cell_text = |row: &serde_json::Value, name: &str| {
        row.get(name)
            .map(|value| match value {
                serde_json::Value::Null => "NULL".into(),
                serde_json::Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .unwrap_or_else(|| "∅".into())
    };
    if width < 50 || names.len() > width / 10 {
        for (index, row) in rows.iter().enumerate() {
            output.push(format!(
                "{}Row {}{}",
                if index == selected { "› " } else { "  " },
                index + 1,
                if index == selected {
                    " · selected"
                } else {
                    ""
                }
            ));
            for name in &names {
                let entry = format!("  {name}: {}", cell_text(row, name));
                output.extend(crate::text::wrap(&entry, width));
            }
        }
    } else {
        let separator = " │ ";
        let total_separator_width = separator
            .width()
            .saturating_mul(names.len().saturating_sub(1));
        let content_width = width.saturating_sub(2);
        let cell_width = content_width
            .saturating_sub(total_separator_width)
            .checked_div(names.len())
            .unwrap_or(1)
            .max(1);
        let header = names
            .iter()
            .map(|name| crate::text::truncate(name, cell_width))
            .map(|name| {
                format!(
                    "{name}{}",
                    " ".repeat(cell_width.saturating_sub(name.width()))
                )
            })
            .collect::<Vec<_>>()
            .join(separator);
        output.push(header);
        output.push("─".repeat(width.min(cell_width * names.len() + total_separator_width)));
        for (index, row) in rows.iter().enumerate() {
            let values = names
                .iter()
                .map(|name| crate::text::truncate(&cell_text(row, name), cell_width))
                .map(|value| {
                    format!(
                        "{value}{}",
                        " ".repeat(cell_width.saturating_sub(value.width()))
                    )
                })
                .collect::<Vec<_>>()
                .join(separator);
            output.push(format!(
                "{}{}",
                if index == selected { "› " } else { "  " },
                values
            ));
        }
    }

    if let Some(notices) = result.get("notices").and_then(serde_json::Value::as_array)
        && !notices.is_empty()
    {
        output.push(String::new());
        output.push("Notices".into());
        output.extend(
            notices
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string),
        );
    }
    output.join("\n")
}

fn appearance_accent(app: &App) -> Color {
    match app.appearance.accent.as_str() {
        "blue" => Color::Blue,
        "green" => Color::Green,
        "yellow" => Color::Yellow,
        "magenta" => Color::Magenta,
        _ => Color::Cyan,
    }
}

fn draw_workspace_prompt(frame: &mut Frame, prompt: &crate::app::WorkspacePrompt) {
    let area = centered(frame.area(), 88, 14);
    frame.render_widget(Clear, area);
    let [help, input_area, footer] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(3),
        Constraint::Length(1),
    ])
    .areas(
        Block::bordered()
            .title(format!(" {} ", prompt.title))
            .inner(area),
    );
    frame.render_widget(
        Paragraph::new(prompt.help.clone())
            .wrap(Wrap { trim: true })
            .dim(),
        help,
    );
    frame.render_widget(
        Paragraph::new(prompt.input.text())
            .block(Block::bordered().title(" Input "))
            .wrap(Wrap { trim: false }),
        input_area,
    );
    let layout = prompt
        .input
        .layout(input_area.width.saturating_sub(2) as usize);
    frame.set_cursor_position((
        input_area.x + 1 + layout.cursor_col as u16,
        input_area.y + layout.cursor_row as u16,
    ));
    let footer_text = if prompt.title.starts_with("Edit ") {
        "Enter save · Ctrl+J newline · Ctrl+F replace · Ctrl+G go to line · Esc cancel · F1 help"
    } else {
        "Enter submit · Ctrl+J newline · Ctrl+U clear · Esc cancel · F1 help"
    };
    frame.render_widget(Paragraph::new(footer_text).dim(), footer);
    frame.render_widget(Block::bordered().title(format!(" {} ", prompt.title)), area);
}

fn draw_workspace_confirm(frame: &mut Frame, label: &str) {
    let area = centered(frame.area(), 68, 7);
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(label).bold(),
            Line::from("This can’t be undone. Press y to continue, n or Esc to cancel."),
        ])
        .wrap(Wrap { trim: true })
        .block(Block::bordered().title(" Confirm mutation ")),
        area,
    );
}

fn draw_help(frame: &mut Frame, app: &App) {
    let area = centered(frame.area(), 78, 24);
    frame.render_widget(Clear, area);
    let mut lines = vec![
        Line::from("Global navigation").bold(),
        Line::from("Alt+1  Projects (Chat, Files, Git, project management)"),
        Line::from("Alt+2  Terminal"),
        Line::from("Alt+3  Database"),
        Line::from("Alt+4  IO-Gateway"),
        Line::from("Alt+5  Settings"),
        Line::from("Alt+6  Schedule"),
        Line::from("Alt+7  Notifications"),
        Line::from(""),
        Line::from(format!("{} section", app.section.title())).bold(),
    ];
    match app.section {
        Section::Projects
            if app
                .workspace
                .page(Section::Projects)
                .detail_title
                .as_deref()
                .is_some_and(|title| title.starts_with("Files")) =>
        {
            lines.extend([
                Line::from("Enter open folder/file · / filter names · n create"),
                Line::from("m rename/move · c copy · e edit · u upload · v download · d delete"),
                Line::from("r refresh this folder · Esc back to projects"),
            ])
        }
        Section::Projects
            if app
                .workspace
                .page(Section::Projects)
                .detail_title
                .as_deref()
                .is_some_and(|title| title.starts_with("File ·")) =>
        {
            lines.extend([
                Line::from("e edit the text file"),
                Line::from("In the editor: Ctrl+F search/replace · Ctrl+G go to line"),
                Line::from("Enter saves · Esc leaves the buffer without saving"),
            ])
        }
        Section::Projects
            if app
                .workspace
                .page(Section::Projects)
                .detail_title
                .as_deref()
                == Some("Branches") =>
        {
            lines.extend([
                Line::from("↑/↓ select a local or remote branch"),
                Line::from("c check out · n create and check out · e rename local · d delete local"),
                Line::from("Remote checkout creates or switches to a local tracking branch."),
                Line::from("r refresh · Esc back to projects"),
            ])
        }
        Section::Projects
            if app
                .workspace
                .page(Section::Projects)
                .detail_title
                .as_deref()
                == Some("Git status") =>
        {
            lines.extend([
                Line::from("s stage · u unstage · x discard selected file · c commit"),
                Line::from("b branches · h history · T tags · S stashes · R remotes · o conflicts · O operation state"),
                Line::from("a    Run any server Git route as a reviewed JSON request"),
                Line::from("Enter inspect diff · r refresh status"),
            ])
        }
        Section::Projects => lines.extend([
            Line::from("Ctrl+K  Project and session switcher"),
            Line::from("f      Browse Files · g open Git status"),
            Line::from("n      Add project · c clone workspace · e rename · d remove"),
            Line::from("Esc    Close menus · F1 / ? close this help"),
            Line::from("Question marks remain ordinary chat text; F1 opens help here."),
        ]),
        Section::Database
            if app
                .workspace
                .page(Section::Database)
                .detail_title
                .as_deref()
                .is_some_and(|title| title.starts_with("Table data")) =>
        {
            lines.extend([
                Line::from("↑/↓ select row · Enter inspect row · PgUp/PgDn or [/] page"),
                Line::from("f filter/sort · n add · e edit · d delete · p paste rows"),
                Line::from("x export · T transfer · r reload · Esc back to explorer"),
                Line::from("In an editor: Ctrl+J newline · Enter submit · Esc cancel"),
                Line::from("F1 opens help; `?` stays literal while an editor owns input."),
            ])
        }
        Section::Database
            if app
                .workspace
                .page(Section::Database)
                .detail_title
                .as_deref()
                == Some("Row view") =>
        {
            lines.extend([
                Line::from("PgUp/PgDn scroll the row details · Esc returns to table data"),
                Line::from("F1 opens help; `?` stays literal while an editor owns input."),
            ])
        }
        Section::Database => lines.extend([
            Line::from("↑/↓ select · Enter explore connection/schema/table or open result"),
            Line::from("n new connection · e edit · d delete · t test connection or open selected table data"),
            Line::from("q SQL query · j transfer jobs · i import portable table"),
            Line::from("a edit an advanced database API request · r refresh"),
            Line::from("In the SQL editor: Ctrl+J newline · Enter run · Esc cancel"),
            Line::from("F1 opens help; `?` stays literal while an editor owns input."),
        ]),
        Section::Terminal => lines.extend([
            Line::from("Terminal controls use direct chords with no prefix. Bare shell keys pass through."),
            Line::from("Ctrl+Shift+F2       Create tab · enter a name and working directory"),
            Line::from("Ctrl+Shift+F3/F4    Next / previous tab"),
            Line::from("Ctrl+Shift+F5/F6    Split side by side / top and bottom"),
            Line::from("Ctrl+Shift+F7       Close focused pane (asks for confirmation)"),
            Line::from("Ctrl+Shift+F8       Restart focused shell in its saved directory"),
            Line::from("Ctrl+Shift+F9/F10   Rename tab / close tab (asks for confirmation)"),
            Line::from("Ctrl+Shift+←/→      Focus previous / next pane"),
            Line::from("Ctrl+Shift+↑/↓      Previous / next tab"),
            Line::from("Ctrl+Shift+F12      Change focused pane working directory"),
            Line::from("Ctrl+Shift+PgUp/PgDn or mouse wheel  Scroll terminal history"),
            Line::from("Ctrl+Shift+F1 opens help. Bare F1–F12, `?`, Alt+D, and PgUp/PgDn go to the shell."),
        ]),
        Section::IoGateway => lines.extend([
            Line::from("Enter  Open a dashboard endpoint or an editable management request"),
            Line::from("n      Configure the gateway base URL (saved locally)"),
            Line::from("l      Sign in with an OTP and optional admin API key"),
            Line::from("a      Edit any same-host request; writes require confirmation"),
            Line::from("Provider sign-in, credentials, routing, filtered usage, reset policies, and key/model actions are listed."),
            Line::from("x      Clear the in-memory cookie and admin API key"),
            Line::from("Gateway credentials stay separate from the Workbench bearer token."),
        ]),
        Section::Schedule => lines.extend([
            Line::from("Enter  Open recent runs · Esc returns to schedule list"),
            Line::from("n      Create schedule · e edit · Space pause/resume"),
            Line::from("r      Run now after confirmation · d delete after confirmation"),
            Line::from("a      Allow a blocked tool from the selected recent run"),
        ]),
        Section::Notifications => lines.extend([
            Line::from("Enter  Open the report and mark it read"),
            Line::from("m      Mark selected read · R mark all read · d delete"),
            Line::from("p      Toggle OS desktop alerts when an adapter is available"),
            Line::from("Inbox changes refresh live from the Workbench WebSocket."),
        ]),
        Section::Settings => lines.extend([
            Line::from("Enter  Open a settings page · e edit its settings"),
            Line::from("Server status: p saved profiles · l local runtime (loopback only)"),
            Line::from("Profiles: Enter switch · n add · e edit · d remove"),
            Line::from("Appearance: a change accent · c toggle compact navigation"),
            Line::from("Agents: p cycle provider · e edit provider settings"),
            Line::from("Documentation: / or e search · Enter read a topic"),
        ]),
    }
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .scroll((app.help_scroll, 0))
            .block(Block::bordered().title(" ? Shortcuts · ↑↓/PgUpDn scroll · Esc/F1 ")),
        area,
    );
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    )
}

/// The last `width` columns of `text`, so a long value shows what is being typed.
fn tail(text: &str, width: usize) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    while chars.iter().collect::<String>().width() > width && !chars.is_empty() {
        chars.remove(0);
    }
    chars.into_iter().collect()
}

pub fn relative_time(now: DateTime<Utc>, then: DateTime<Utc>) -> String {
    let seconds = (now - then).num_seconds().max(0);
    match seconds {
        0..=59 => "now".into(),
        60..=3_599 => format!("{}m", seconds / 60),
        3_600..=86_399 => format!("{}h", seconds / 3_600),
        86_400..=8_639_999 => format!("{}d", seconds / 86_400),
        _ => then.format("%Y-%m-%d").to_string(),
    }
}

// ---- login ------------------------------------------------------------------

fn draw_login(frame: &mut Frame, app: &App) {
    let area = centered(frame.area(), 64, 15);
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" io-workbench ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let login = &app.login;
    let label_width = 10;
    let value_width = (inner.width as usize).saturating_sub(label_width + 1);
    // Only the names: header values are secrets and are shown in the editor alone.
    let header_names = if login.headers.is_empty() {
        "none".to_string()
    } else {
        login
            .headers
            .iter()
            .map(|header| header.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let fields = [
        ("Server", login.server.clone()),
        ("Username", login.username.clone()),
        ("Password", "•".repeat(login.password.chars().count())),
        ("Headers", truncate(&header_names, value_width)),
    ];

    let mut lines = vec![
        Line::from("Sign in to your io-workbench server").bold(),
        Line::default(),
    ];
    for (index, (label, value)) in fields.iter().enumerate() {
        let focused = index == login.focus && !login.busy;
        let label_style = if focused {
            Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::new().add_modifier(Modifier::DIM)
        };
        let value_style = if focused {
            Style::new().add_modifier(Modifier::UNDERLINED)
        } else {
            Style::new()
        };
        lines.push(Line::from(vec![
            ratatui::text::Span::styled(format!("{label:<label_width$}"), label_style),
            ratatui::text::Span::styled(tail(value, value_width), value_style),
        ]));
    }
    lines.push(Line::default());
    // Messages such as a proxy redirect are long, so they wrap over up to three lines.
    let message = match (&login.error, &login.status) {
        (Some(error), _) => Some((error, Color::Red)),
        (None, Some(status)) => Some((status, Color::Yellow)),
        (None, None) => None,
    };
    let mut shown = 0;
    if let Some((text, color)) = message {
        let wrapped = wrap(text, inner.width as usize);
        let cut = wrapped.len() > MESSAGE_LINES;
        for (index, line) in wrapped.into_iter().take(MESSAGE_LINES).enumerate() {
            let line = if cut && index == MESSAGE_LINES - 1 {
                format!(
                    "{}…",
                    truncate(&line, (inner.width as usize).saturating_sub(1))
                )
            } else {
                line
            };
            lines.push(Line::from(line).fg(color));
            shown += 1;
        }
    }
    lines.extend((shown..MESSAGE_LINES).map(|_| Line::default()));
    lines.push(Line::default());
    let hint = if login.focus == LoginForm::HEADERS {
        "Tab next field · Enter edit headers · Esc quit"
    } else {
        "Tab next field · Enter sign in · Esc quit"
    };
    lines.push(Line::from(hint).dim());
    frame.render_widget(Paragraph::new(lines), inner);

    if !login.busy && login.focus < LoginForm::HEADERS {
        let shown = tail(&fields[login.focus].1, value_width);
        frame.set_cursor_position((
            inner.x + (label_width + shown.width()) as u16,
            inner.y + 2 + login.focus as u16,
        ));
    }
}

fn draw_headers_editor(frame: &mut Frame, editor: &HeadersEditor) {
    let area = centered(frame.area(), 76, 16);
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Custom headers ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [intro, list, error, hints] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(2),
    ])
    .areas(inner);

    frame.render_widget(
        Paragraph::new(
            "Sent with every request to the server, for example the service token of an access proxy.",
        )
        .wrap(Wrap { trim: true })
        .dim(),
        intro,
    );

    let name_width = 28;
    let value_width = (list.width as usize).saturating_sub(2 + name_width + 2);
    let visible = (list.height as usize).max(1);
    let first = (editor.row + 1).saturating_sub(visible);
    let cell = |text: &str, placeholder: &str, width: usize, focused: bool| {
        let style = if focused {
            Style::new()
                .fg(Color::Cyan)
                .add_modifier(Modifier::UNDERLINED)
        } else {
            Style::new()
        };
        let (shown, style) = if text.is_empty() {
            (
                placeholder.to_string(),
                Style::new().add_modifier(Modifier::DIM),
            )
        } else {
            (tail(text, width), style)
        };
        let padding = " ".repeat(width.saturating_sub(shown.width()));
        ratatui::text::Span::styled(format!("{shown}{padding}"), style)
    };
    let lines: Vec<Line> = editor
        .rows
        .iter()
        .enumerate()
        .skip(first)
        .take(visible)
        .map(|(index, row)| {
            let current = index == editor.row;
            Line::from(vec![
                ratatui::text::Span::raw(if current { "▸ " } else { "  " }),
                cell(
                    &row.name,
                    "Header name",
                    name_width,
                    current && !editor.on_value,
                ),
                ratatui::text::Span::raw("  "),
                cell(
                    &row.value,
                    "Header value",
                    value_width,
                    current && editor.on_value,
                ),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), list);

    if let Some(message) = &editor.error {
        frame.render_widget(
            Paragraph::new(Line::from(truncate(message, error.width as usize)).red()),
            error,
        );
    }
    frame.render_widget(
        Paragraph::new(vec![
            Line::from("Tab name/value · ↑/↓ row · Ctrl+N add · Ctrl+D remove").dim(),
            Line::from("Ctrl+F Cloudflare Access · Enter save · Esc cancel").dim(),
        ]),
        hints,
    );

    let (text, offset) = match editor.rows.get(editor.row) {
        Some(row) if editor.on_value => (row.value.as_str(), 2 + name_width + 2),
        Some(row) => (row.name.as_str(), 2),
        None => ("", 2),
    };
    let width = if editor.on_value {
        value_width
    } else {
        name_width
    };
    let typed = tail(text, width).width();
    frame.set_cursor_position((
        list.x + (offset + typed) as u16,
        list.y + (editor.row - first) as u16,
    ));
}

// ---- chat -------------------------------------------------------------------

fn draw_chat(frame: &mut Frame, app: &App) {
    let area = frame.area();
    let chat = &app.chat;
    let input_width = (area.width as usize).saturating_sub(2).max(1);
    let active_input = if app.answering_interaction_id.is_some() {
        &app.interaction_answer_input
    } else {
        &chat.input
    };
    let input_lines = active_input
        .layout(input_width)
        .rows
        .len()
        .clamp(1, MAX_INPUT_LINES) as u16;
    let queue_lines = visible_queue_status_entries(&chat.queued_prompts)
        .count()
        .min(3) as u16;
    let interaction_lines = interaction_display_lines(app, area.width.saturating_sub(2) as usize);
    let reserved = 1u16
        .saturating_add(3)
        .saturating_add(queue_lines)
        .saturating_add(input_lines + 2)
        .saturating_add(1);
    let interaction_height = if interaction_lines.is_empty() {
        0
    } else {
        (area.height.saturating_sub(reserved + 3) as usize)
            .min(interaction_lines.len().saturating_add(2)) as u16
    };
    let [header, body, interactions, queue, input, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(interaction_height),
        Constraint::Length(queue_lines),
        Constraint::Length(input_lines + 2),
        Constraint::Length(1),
    ])
    .areas(area);

    draw_header(frame, app, header);
    draw_messages(frame, app, body);
    draw_interaction_status(frame, interactions, interaction_lines);
    draw_queue_status(frame, app, queue);
    draw_input(frame, app, input);
    draw_footer(frame, app, footer);
    let commands = app.command_matches();
    if app.command_ui.models.is_some() || !commands.is_empty() {
        let lines: Vec<Line> = if let Some(models) = &app.command_ui.models {
            if models.is_empty() {
                vec![Line::from("Loading models…")]
            } else {
                models
                    .iter()
                    .enumerate()
                    .map(|(index, model)| {
                        let label = if model.is_empty() {
                            "CLI default"
                        } else {
                            model
                        };
                        let line = Line::from(format!(" {label}"));
                        if index == app.command_ui.selected {
                            line.reversed()
                        } else {
                            line
                        }
                    })
                    .collect()
            }
        } else {
            commands
                .iter()
                .enumerate()
                .map(|(index, command)| {
                    let line = Line::from(format!(
                        " /{} {} — {} · {}",
                        command.name,
                        command.argument_hint,
                        command.reason.as_deref().unwrap_or(&command.description),
                        command.source
                    ));
                    if index == app.command_ui.selected.min(commands.len() - 1) {
                        line.reversed()
                    } else if !command.available {
                        line.dim()
                    } else {
                        line
                    }
                })
                .collect()
        };
        let height = (lines.len() as u16 + 2).min(12).min(body.height);
        let menu = Rect::new(area.x, input.y.saturating_sub(height), area.width, height);
        frame.render_widget(Clear, menu);
        frame.render_widget(
            Paragraph::new(lines)
                .scroll((
                    app.command_ui
                        .selected
                        .saturating_sub(height.saturating_sub(3) as usize)
                        as u16,
                    0,
                ))
                .block(
                    Block::bordered()
                        .title(" Commands · ↑↓ choose · Tab/Enter select · Esc close "),
                ),
            menu,
        );
    }
}

fn safe_interaction_text(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            let code = character as u32;
            if (character.is_control() && !matches!(character, '\n' | '\t'))
                || matches!(code, 0x061c | 0x200e..=0x200f | 0x202a..=0x202e | 0x2066..=0x2069)
            {
                '\u{fffd}'
            } else {
                character
            }
        })
        .collect()
}

fn interaction_status_label(status: InteractionStatus) -> &'static str {
    match status {
        InteractionStatus::Pending => "pending",
        InteractionStatus::Answering => "sending decision",
        InteractionStatus::Approved => "approved once",
        InteractionStatus::Denied => "denied",
        InteractionStatus::Answered => "answer sent",
        InteractionStatus::Expired => "expired",
        InteractionStatus::Cancelled => "cancelled",
        InteractionStatus::Uncertain => "unconfirmed — no action allowed",
        InteractionStatus::Unsupported => "unsupported — no action allowed",
    }
}

pub(crate) fn interaction_detail_page_count(request: &InteractionRequest, width: usize) -> usize {
    interaction_detail_lines(request, width)
        .len()
        .div_ceil(INTERACTION_DETAIL_LINES_PER_PAGE)
        .max(1)
}

fn interaction_detail_lines(request: &InteractionRequest, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    for (label, value) in [
        ("Title", Some(request.title.as_str())),
        ("Command", request.command.as_deref()),
        ("Working directory", request.cwd.as_deref()),
        ("Details", request.detail.as_deref()),
        ("Proposed change", request.diff.as_deref()),
    ] {
        let Some(value) = value else { continue };
        lines.extend(
            wrap(
                &format!("{label}: {}", safe_interaction_text(value)),
                width.max(1),
            )
            .into_iter()
            .map(Line::from),
        );
    }
    for question in &request.questions {
        lines.extend(
            wrap(
                &format!(
                    "{} ({}): {}",
                    safe_interaction_text(&question.header),
                    safe_interaction_text(&question.id),
                    safe_interaction_text(&question.question),
                ),
                width.max(1),
            )
            .into_iter()
            .map(Line::from),
        );
        if !question.options.is_empty() {
            let options = question
                .options
                .iter()
                .map(|choice| {
                    format!(
                        "{} ({})",
                        safe_interaction_text(&choice.label),
                        safe_interaction_text(&choice.value)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            lines.extend(
                wrap(&format!("Choices: {options}"), width.max(1))
                    .into_iter()
                    .map(Line::from),
            );
        }
        if question.multi_select {
            lines.push(Line::from("Choose one or more options.").dim());
        }
        if question.allow_other {
            lines.push(Line::from(if question.multi_select {
                "Other is available; JSON answer: {\"options\":[...],\"other\":\"text\",\"otherSelected\":true}."
            } else {
                "Other is available; enter its text as the answer."
            }).dim());
        }
    }
    for field in &request.fields {
        let kind = match field.kind {
            InteractionFieldKind::Text => "text",
            InteractionFieldKind::Secret => "secret text",
            InteractionFieldKind::Boolean => "boolean",
            InteractionFieldKind::Number => "number",
            InteractionFieldKind::SingleChoice => "single choice",
            InteractionFieldKind::MultiChoice => "multiple choice",
        };
        lines.extend(
            wrap(
                &format!(
                    "{} ({}) · {}{}",
                    safe_interaction_text(&field.label),
                    safe_interaction_text(&field.id),
                    kind,
                    if field.required {
                        " · required"
                    } else {
                        " · optional"
                    },
                ),
                width.max(1),
            )
            .into_iter()
            .map(Line::from),
        );
        if !field.choices.is_empty() {
            let options = field
                .choices
                .iter()
                .map(|choice| {
                    format!(
                        "{} ({})",
                        safe_interaction_text(&choice.label),
                        safe_interaction_text(&choice.value)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            lines.extend(
                wrap(&format!("Choices: {options}"), width.max(1))
                    .into_iter()
                    .map(Line::from),
            );
        }
    }
    lines
}

fn interaction_display_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let Some(interaction) = app.selected_interaction() else {
        return Vec::new();
    };
    let indices = app.current_interaction_indices();
    let prefix = format!(
        "Request {}/{} · {}",
        app.selected_interaction.saturating_add(1),
        indices.len(),
        interaction_status_label(interaction.status),
    );
    let mut lines = vec![Line::from(prefix).yellow().bold()];
    if let Some(request) = &interaction.request {
        lines.push(Line::from(truncate(&safe_interaction_text(&request.title), width)).bold());
        if request.review_incomplete {
            lines.push(
                Line::from("Request details are incomplete; allowing or answering is disabled.")
                    .red(),
            );
        }
        if app.expanded_interaction {
            let details = interaction_detail_lines(request, width);
            let page_count = interaction_detail_page_count(request, width);
            let page = if app.interaction_detail_request_id.as_deref()
                == Some(interaction.interaction_id.as_str())
            {
                app.interaction_detail_page
                    .min(page_count.saturating_sub(1))
            } else {
                0
            };
            let start = page.saturating_mul(INTERACTION_DETAIL_LINES_PER_PAGE);
            lines.extend(
                details
                    .into_iter()
                    .skip(start)
                    .take(INTERACTION_DETAIL_LINES_PER_PAGE),
            );
            if page_count > 1 {
                lines.push(
                    Line::from(format!(
                        "Details page {}/{} · Alt+U/D scroll",
                        page + 1,
                        page_count,
                    ))
                    .dim(),
                );
            }
        }
    } else {
        lines.push(Line::from("Request details are not available yet."));
    }
    if let Some(message) = &interaction.message {
        lines.push(Line::from(safe_interaction_text(message)).yellow());
    }
    let can_answer = interaction.status == InteractionStatus::Pending
        && interaction.request.as_ref().is_some_and(|request| {
            !request.review_incomplete && request.actions.contains(&InteractionAction::Answer)
        });
    let mut controls = Vec::new();
    if let Some(request) = interaction.request.as_ref() {
        if interaction.status == InteractionStatus::Pending {
            if request.actions.contains(&InteractionAction::Allow) {
                controls.push(if app.selected_interaction_allow_is_displayable() {
                    "Alt+Y allow once"
                } else {
                    "Allow in web/mobile after inspecting full details"
                });
            }
            if request.actions.contains(&InteractionAction::Deny) {
                controls.push("Alt+N deny");
            }
            if request.actions.contains(&InteractionAction::Cancel) {
                controls.push("Alt+X cancel");
            }
            if can_answer {
                controls.push("Alt+R answer JSON");
            }
        }
    }
    controls.push("Alt+J/K switch");
    controls.push("Alt+I details");
    lines.push(Line::from(controls.join(" · ")).dim());
    let maximum = if app.expanded_interaction { 12 } else { 4 };
    lines.into_iter().take(maximum).collect()
}

fn draw_interaction_status(frame: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    if area.height == 0 || lines.is_empty() {
        return;
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Agent request ")
        .border_style(Style::new().fg(Color::Yellow));
    frame.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: true }).block(block),
        area,
    );
}

fn draw_queue_status(frame: &mut Frame, app: &App, area: Rect) {
    let entries = visible_queue_status_entries(&app.chat.queued_prompts).collect::<Vec<_>>();
    let first_visible = entries.len().saturating_sub(area.height as usize);
    let lines = entries[first_visible..]
        .iter()
        .map(|entry| {
            let label = match (entry.action.as_str(), entry.status.as_str()) {
                ("steer", "steering") => "Steering",
                ("steer", "steered") => "Steered",
                ("steer", "failed") => "Could not steer",
                ("steer", "uncertain") => "Steer unconfirmed",
                ("queue", "queued") => "Queued",
                ("queue", "dispatching") => "Sending",
                ("queue", "delivered") => "Delivered",
                ("queue", "failed") => "Not delivered",
                _ => "Delivery unconfirmed",
            };
            let detail = entry.error.as_deref().unwrap_or(&entry.prompt);
            Line::from(format!(
                "{label} · {}",
                truncate(detail, area.width.saturating_sub(12) as usize)
            ))
            .dim()
        })
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(lines), area);
}

fn visible_queue_status_entries(
    entries: &[QueuedPromptInfo],
) -> impl DoubleEndedIterator<Item = &QueuedPromptInfo> {
    entries
        .iter()
        .filter(|entry| !matches!(entry.status.as_str(), "delivered" | "steered"))
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
    let chat = &app.chat;
    let text = match &chat.session {
        Some(session) => {
            let title = if session.title.is_empty() {
                &session.id
            } else {
                &session.title
            };
            // What the reader must not miss comes first; the rest is cut off on narrow terminals.
            let mut parts = vec![title.to_string()];
            parts.push(match chat.phase() {
                Some(phase) => format!("{} {phase}", SPINNER[app.tick % SPINNER.len()]),
                None => "idle".to_string(),
            });
            if chat.scroll > 0 {
                parts.push("scrolled, Ctrl+End for latest".into());
            }
            parts.push(session.provider.as_str().to_string());
            parts.extend(
                [&session.model, &session.effort, &session.mode]
                    .into_iter()
                    .flatten()
                    .filter(|value| !value.is_empty())
                    .cloned(),
            );
            parts.push(format!("{} msgs", chat.total_count));
            format!(" {}", parts.join("  ·  "))
        }
        None if chat.loading => " Opening chat…".to_string(),
        None => " No chat open — press Ctrl+K to choose one".to_string(),
    };
    let width = area.width as usize;
    let padded = format!("{:<width$}", truncate(&text, width));
    frame.render_widget(Paragraph::new(Line::from(padded).reversed()), area);
}

/// What a message you sent looks like: light text on a grey band the width of the
/// chat. The band takes the place of a "you" label, and the assistant's replies
/// need no label either, since they are the text that is not on a band.
fn user_style() -> Style {
    Style::new().fg(Color::Indexed(252)).bg(Color::Indexed(237))
}

fn user_block(content: &str, width: usize) -> Vec<Line<'static>> {
    wrap(content, width.saturating_sub(4).max(1))
        .into_iter()
        .map(|line| {
            let padding = width.saturating_sub(2 + line.width());
            Line::from(format!("  {line}{}", " ".repeat(padding))).style(user_style())
        })
        .collect()
}

fn push_message(lines: &mut Vec<Line<'static>>, message: &ChatMessage, width: usize) {
    match message.role {
        MessageRole::User => lines.extend(user_block(&message.content, width)),
        MessageRole::Assistant => lines.extend(markdown_lines(&message.content, width, false)),
        _ => {
            for line in wrap(&message.content, width.saturating_sub(2)) {
                lines.push(Line::from(format!("  {line}")).yellow());
            }
        }
    }
    lines.push(Line::default());
}

/// Tool calls the way the Claude Code and Codex terminals show them, each result
/// next to the call it answers. `running` means the last call may still be waiting.
fn tool_blocks(
    tools: Vec<Tool>,
    width: usize,
    chat: &Chat,
    tick: usize,
    running: bool,
) -> Vec<Line<'static>> {
    let blocks = activity::pair(tools);
    let last = blocks.len().saturating_sub(1);
    let spinner = SPINNER[tick % SPINNER.len()];
    blocks
        .iter()
        .enumerate()
        .flat_map(|(index, block)| {
            let view = View {
                width,
                expanded: chat.show_tools,
                running: running && index == last,
                spinner,
            };
            toolview::render(block, &view)
        })
        .collect()
}

/// One empty line before the next kind of content, unless there already is one.
fn separate(lines: &mut Vec<Line<'static>>) {
    let blank = |line: &Line<'static>| line.spans.iter().all(|span| span.content.trim().is_empty());
    if lines.last().is_some_and(|line| !blank(line)) {
        lines.push(Line::default());
    }
}

/// A reply that is still arriving: its text as Markdown and its tool sections as
/// tool blocks, in the order they came.
fn live_lines(text: &str, width: usize, chat: &Chat, tick: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut tools: Vec<Tool> = Vec::new();
    for part in activity::split_live(text) {
        match part {
            Part::Tool(tool) => tools.push(tool),
            Part::Prose(prose) => {
                if !tools.is_empty() {
                    separate(&mut lines);
                    lines.extend(tool_blocks(
                        std::mem::take(&mut tools),
                        width,
                        chat,
                        tick,
                        false,
                    ));
                }
                separate(&mut lines);
                lines.extend(markdown_lines(&prose, width, true));
            }
        }
    }
    if !tools.is_empty() {
        separate(&mut lines);
        lines.extend(tool_blocks(tools, width, chat, tick, chat.running));
    }
    lines
}

/// Replies are Markdown (with Mermaid diagrams), shown under the role label.
fn markdown_lines(text: &str, width: usize, streaming: bool) -> Vec<Line<'static>> {
    markdown::render(text, width.saturating_sub(2), streaming)
        .into_iter()
        .map(|mut line| {
            line.spans.insert(0, Span::raw("  "));
            line
        })
        .collect()
}

/// A prompt the user sent, and the line of the chat where it starts.
struct Prompt {
    line: usize,
    text: String,
}

/// The first line of a prompt, marked when there is more of it.
fn prompt_summary(content: &str) -> String {
    let mut lines = content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let first = lines.next().unwrap_or("").to_string();
    if lines.next().is_some() {
        format!("{first} …")
    } else {
        first
    }
}

struct ChatView {
    lines: Vec<Line<'static>>,
    prompts: Vec<Prompt>,
}

/// Servers start a streamed reply with the provider's name on a line of its own
/// (the stored message does not have it). The header already says who is talking.
fn without_provider_header(text: &str) -> &str {
    let is_header = |line: &str| {
        matches!(
            line.trim().to_lowercase().as_str(),
            "claude" | "codex" | "gemini" | "assistant" | "response"
        )
    };
    match text.split_once('\n') {
        Some((first, rest)) if is_header(first) => rest,
        None if is_header(text) => "",
        _ => text,
    }
}

fn chat_view(chat: &Chat, width: usize, tick: usize) -> ChatView {
    let mut lines = Vec::new();
    let mut prompts = Vec::new();
    if chat.older_count() > 0 {
        lines.push(
            Line::from(format!(
                "{} {} older messages — press o to load",
                icons::OLDER,
                chat.older_count()
            ))
            .dim(),
        );
        lines.push(Line::default());
    }
    let mut index = 0;
    while index < chat.messages.len() {
        let message = &chat.messages[index];
        if message.role == MessageRole::Tool {
            let run = chat.messages[index..]
                .iter()
                .take_while(|next| next.role == MessageRole::Tool)
                .count();
            let tools = chat.messages[index..index + run]
                .iter()
                .map(|tool| Tool::from_message(&tool.content, &tool.metadata))
                .collect();
            separate(&mut lines);
            lines.extend(tool_blocks(tools, width, chat, tick, false));
            index += run;
            continue;
        }
        if message.role == MessageRole::User {
            prompts.push(Prompt {
                line: lines.len(),
                text: prompt_summary(&message.content),
            });
        }
        push_message(&mut lines, message, width);
        index += 1;
    }
    let live = without_provider_header(&chat.live);
    if chat.running || !live.is_empty() {
        if live.is_empty() {
            let phase = chat.phase().unwrap_or("Processing");
            lines.push(Line::from(format!("  {} {phase}…", SPINNER[tick % SPINNER.len()])).dim());
        } else {
            lines.extend(live_lines(live, width, chat, tick));
        }
    } else if chat.messages.is_empty() && chat.session.is_some() && !chat.loading {
        lines.push(Line::from("No messages yet — write one below.").dim());
    }
    ChatView { lines, prompts }
}

fn draw_messages(frame: &mut Frame, app: &App, area: Rect) {
    let chat = &app.chat;
    let strip = area;
    let area = Rect::new(
        area.x + 1,
        area.y,
        area.width.saturating_sub(2),
        area.height,
    );
    let ChatView { lines, prompts } = chat_view(chat, area.width as usize, app.tick);
    let view = area.height as usize;
    let max_scroll = lines.len().saturating_sub(view);
    chat.max_scroll.set(max_scroll);
    chat.view_height.set(view);
    let end = lines.len() - chat.scroll.min(max_scroll);
    let start = end.saturating_sub(view);

    // Once a prompt has scrolled off the top, it stays pinned there so the text
    // below it is always read against the question it answers. It changes as the
    // view moves past each earlier prompt. When a prompt's own line is the top
    // line it is already on screen, so nothing is pinned.
    let pinned = if prompts.iter().any(|prompt| prompt.line == start) {
        None
    } else {
        prompts.iter().rev().find(|prompt| prompt.line < start)
    };
    match pinned {
        Some(prompt) if area.height >= 3 => {
            let width = strip.width as usize;
            let text = truncate(&format!(" {} {}", icons::PIN, prompt.text), width);
            let bar = Line::from(format!("{text:<width$}")).style(user_style());
            let bar_area = Rect::new(strip.x, area.y, strip.width, 1);
            frame.render_widget(Paragraph::new(bar), bar_area);
            // The pinned bar takes the place of the top line.
            let rest = Rect::new(area.x, area.y + 1, area.width, area.height - 1);
            frame.render_widget(Paragraph::new(lines[start + 1..end].to_vec()), rest);
        }
        _ => frame.render_widget(Paragraph::new(lines[start..end].to_vec()), area),
    }
}

fn draw_input(frame: &mut Frame, app: &App, area: Rect) {
    let chat = &app.chat;
    let answer_mode = app.answering_interaction_id.is_some();
    let input = if answer_mode {
        &app.interaction_answer_input
    } else {
        &chat.input
    };
    let title = if answer_mode {
        " structured answer · JSON object · Enter submit · Esc keep draft "
    } else if chat.running {
        " message — Enter queue next · Alt+S steer active turn · Esc stop "
    } else {
        " message — Enter send · Alt+Enter newline "
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(title)
        .border_style(Style::new().fg(Color::Cyan));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if answer_mode {
        app.interaction_answer_width.set(inner.width as usize);
    } else {
        chat.input_width.set(inner.width as usize);
    }
    let layout = input.layout(inner.width.max(1) as usize);
    // When the text is taller than the box, show the rows around the cursor.
    let visible = (inner.height as usize).max(1);
    let first = (layout.cursor_row + 1).saturating_sub(visible);
    let body: Vec<Line> = if input.is_empty() {
        vec![
            Line::from(if answer_mode {
                "{\"field\": \"answer\"}"
            } else {
                "Write a message…"
            })
            .dim(),
        ]
    } else {
        layout
            .rows
            .iter()
            .skip(first)
            .take(visible)
            .map(|(_, row)| Line::from(row.clone()))
            .collect()
    };
    frame.render_widget(Paragraph::new(body), inner);
    if app.switcher.is_none() && app.rewind.is_none() {
        let x = (layout.cursor_col as u16).min(inner.width.saturating_sub(1));
        frame.set_cursor_position((inner.x + x, inner.y + (layout.cursor_row - first) as u16));
    }
}

fn draw_footer(frame: &mut Frame, app: &App, area: Rect) {
    let (status, color) = if app.ws_connected {
        (format!("{} connected", icons::CONNECTED), Color::Green)
    } else if app.ws_detail.is_empty() {
        (format!("{} connecting…", icons::DISCONNECTED), Color::Red)
    } else {
        (
            format!(
                "{} reconnecting — {}",
                icons::DISCONNECTED,
                truncate(&app.ws_detail, 40)
            ),
            Color::Red,
        )
    };
    let room = (area.width as usize).saturating_sub(status.width() + 2);
    let left = match &app.notice {
        Some((text, _)) => Line::from(truncate(text, room)).yellow(),
        None => {
            let hints = if app.chat.running {
                "F1 [?] Help · Alt+1..7 Sections · Esc stop · Ctrl+O tools · Ctrl+K chats"
            } else {
                "F1 [?] Help · Alt+1..7 Sections · Esc Esc rewind · Ctrl+O tools · Ctrl+K chats"
            };
            Line::from(truncate(hints, room)).dim()
        }
    };
    frame.render_widget(Paragraph::new(left), area);
    frame.render_widget(
        Paragraph::new(Line::from(status).style(Style::new().fg(color)))
            .alignment(Alignment::Right),
        area,
    );
}

// ---- switcher ---------------------------------------------------------------

fn row_item(app: &App, switcher: &Switcher, row: &Row, width: usize) -> ListItem<'static> {
    let now = Utc::now();
    let line = match row {
        Row::Header(name) => {
            return ListItem::new(Line::from(name.to_string()).bold());
        }
        Row::Note(text) => {
            return ListItem::new(Line::from(format!("    {text}")).dim().italic());
        }
        Row::Pinned(index) => match &switcher.pinned {
            Load::Ready(pinned) => {
                let entry = &pinned[*index];
                let title = if entry.title.is_empty() {
                    &entry.session_id
                } else {
                    &entry.title
                };
                let context = [entry.project.as_str(), entry.provider.as_str()]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · ");
                format!("  {} {title}  {context}", icons::PIN)
            }
            _ => String::new(),
        },
        Row::Project(index) => match switcher.nodes() {
            Some(nodes) => {
                let node = &nodes[*index];
                let folder = if node.expanded {
                    icons::FOLDER_OPEN
                } else {
                    icons::FOLDER
                };
                let count = if node.loaded {
                    format!(" ({})", node.total)
                } else {
                    String::new()
                };
                let busy = if node.loading { " …" } else { "" };
                format!("  {folder} {}{count}{busy}", node.project.name)
            }
            None => String::new(),
        },
        Row::Session(project, session) => match switcher.nodes() {
            Some(nodes) => {
                let session = &nodes[*project].sessions[*session];
                let marker = if app.chat.current_id.as_deref() == Some(session.id.as_str()) {
                    icons::CHAT_CURRENT
                } else {
                    icons::CHAT
                };
                let title = if session.title.is_empty() {
                    &session.id
                } else {
                    &session.title
                };
                format!(
                    "    {marker} {title}  {} · {} · {} msgs",
                    session.provider.as_str(),
                    relative_time(now, session.last_activity),
                    session.message_count
                )
            }
            None => String::new(),
        },
        Row::More(index) => match switcher.nodes() {
            Some(nodes) => {
                let node = &nodes[*index];
                format!(
                    "      {} load more ({} of {})",
                    icons::MORE,
                    node.sessions.len(),
                    node.total
                )
            }
            None => String::new(),
        },
    };
    ListItem::new(Line::from(truncate(&line, width)))
}

fn draw_switcher(frame: &mut Frame, app: &App, switcher: &Switcher) {
    let full = frame.area();
    let area = centered(
        full,
        (full.width * 4 / 5).max(40),
        (full.height * 4 / 5).max(12),
    );
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Switch chat ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let [filter_area, list_area, hint_area] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(inner);

    let filter_line = if switcher.filter.is_empty() {
        Line::from("> type to filter").dim()
    } else {
        Line::from(format!("> {}", switcher.filter))
    };
    frame.render_widget(Paragraph::new(filter_line), filter_area);
    let x = filter_area.x + 2 + switcher.filter.width() as u16;
    frame.set_cursor_position((x.min(filter_area.right().saturating_sub(1)), filter_area.y));

    let rows = switcher.rows();
    let items: Vec<ListItem> = rows
        .iter()
        .map(|row| row_item(app, switcher, row, list_area.width as usize))
        .collect();
    let mut state = ListState::default();
    state.select(
        rows.get(switcher.cursor)
            .filter(|row| row.selectable())
            .map(|_| switcher.cursor),
    );
    frame.render_stateful_widget(
        List::new(items).highlight_style(Style::new().add_modifier(Modifier::REVERSED)),
        list_area,
        &mut state,
    );

    frame.render_widget(
        Paragraph::new(
            Line::from("↑↓ move · ←→ fold · Enter select · type to filter · Esc close").dim(),
        ),
        hint_area,
    );
}

/// The list a second Esc opens: earlier prompts, newest first.
fn draw_rewind(frame: &mut Frame, rewind: &Rewind) {
    let full = frame.area();
    let area = centered(
        full,
        (full.width * 4 / 5).max(40),
        (full.height * 3 / 5).max(10),
    );
    frame.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .title(" Rewind to an earlier prompt ");
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [note, list, hint] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(inner);

    frame.render_widget(
        Paragraph::new(
            "Starts a new chat from everything before the prompt you pick and puts that prompt in the box to edit. This chat stays as it is.",
        )
        .wrap(Wrap { trim: true })
        .dim(),
        note,
    );
    let items: Vec<ListItem> = rewind
        .prompts
        .iter()
        .map(|prompt| {
            let text = format!("  {}", prompt_summary(&prompt.text));
            ListItem::new(Line::from(truncate(&text, list.width as usize)))
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(rewind.cursor));
    frame.render_stateful_widget(
        List::new(items).highlight_style(Style::new().add_modifier(Modifier::REVERSED)),
        list,
        &mut state,
    );
    let hint_text = if rewind.busy {
        "Making the new chat…"
    } else {
        "↑/↓ move · Enter rewind to before it · Esc cancel"
    };
    frame.render_widget(Paragraph::new(Line::from(hint_text).dim()), hint);
}

#[cfg(test)]
mod tests {
    use chrono::Duration;
    use iowb_protocol::{
        InteractionKind, InteractionRequest, ProjectSessionsPage, ProjectSummary, Provider,
        SessionSummary, TerminalWorkspacePane, TerminalWorkspaceResponse, TerminalWorkspaceTab,
        WsServerEvent,
    };
    use ratatui::{
        Terminal,
        backend::TestBackend,
        crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    };
    use tokio::sync::mpsc::unbounded_channel;

    use super::*;
    use crate::{
        activity::Class,
        api::PinnedSession,
        app::{Msg, Screen},
        config::Config,
        headers::Header,
        switcher::ProjectNode,
    };

    fn key_with(code: KeyCode, modifiers: KeyModifiers) -> Msg {
        Msg::Key(KeyEvent::new(code, modifiers))
    }

    fn render(app: &App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn app() -> App {
        let (tx, _rx) = unbounded_channel();
        App::new(
            tx,
            Config::default(),
            Some("http://127.0.0.1:8100".into()),
            false,
        )
    }

    #[test]
    fn workspace_lists_are_keyboard_readable_at_narrow_and_normal_widths() {
        let mut app = open_chat();
        app.section = Section::Database;
        app.workspace.page_mut(Section::Database).loaded = true;
        app.workspace.page_mut(Section::Database).data = Some(serde_json::json!({
            "connections": [{
                "id": 9,
                "name": "fixture-db",
                "type": "sqlite",
                "filePath": "/tmp/workbench fixture.sqlite",
                "hasPassword": true
            }]
        }));
        for (width, height) in [(36, 12), (80, 24), (120, 40)] {
            let screen = render(&app, width, height);
            assert!(screen.contains("fixture-db"), "{width}x{height}: {screen}");
            assert!(screen.contains("sqlite"), "{width}x{height}: {screen}");
            assert!(
                screen
                    .lines()
                    .all(|line| line.chars().count() <= width as usize),
                "workspace content overflows {width} columns: {screen}"
            );
            assert!(
                !screen.contains("password"),
                "connection secret metadata leaked"
            );
        }
    }

    #[test]
    fn gateway_dashboard_catalog_stays_visible_when_a_response_is_open() {
        let mut app = open_chat();
        app.section = Section::IoGateway;
        let page = app.workspace.page_mut(Section::IoGateway);
        page.loaded = true;
        page.data = Some(serde_json::json!({
            "items": [
                {"name": "Usage overview", "path": "/usage/mobile.json"},
                {"name": "Filtered usage", "path": "/usage/filter-summary.json"}
            ]
        }));
        page.detail_title = Some("Usage overview".into());
        page.detail = Some(serde_json::json!({"total_requests": 1234}));

        let screen = render(&app, 100, 24);
        assert!(screen.contains("Usage overview"), "{screen}");
        assert!(screen.contains("Filtered usage"), "{screen}");
        assert!(screen.contains("1234"), "{screen}");
    }

    #[test]
    fn database_query_results_render_as_rows_at_wide_and_narrow_sizes() {
        let mut app = app();
        app.screen = Screen::Chat;
        app.section = Section::Database;
        let page = app.workspace.page_mut(Section::Database);
        page.loaded = true;
        page.detail_title = Some("Query result".into());
        page.detail = Some(serde_json::json!({
            "result": {
                "rowCount": 2,
                "returnedRowCount": 2,
                "durationMs": 3,
                "columns": [{"name":"id"}, {"name":"label"}],
                "rows": [{"id":1,"label":"alpha"}, {"id":2,"label":"beta"}]
            }
        }));
        for (width, height) in [(36, 12), (80, 24), (120, 40)] {
            let screen = render(&app, width, height);
            assert!(screen.contains("alpha"), "{width}x{height}: {screen}");
            if width >= 80 {
                assert!(screen.contains("beta"), "{width}x{height}: {screen}");
            }
            assert!(!screen.contains("\"columns\""), "{screen}");
            assert!(
                screen
                    .lines()
                    .all(|line| line.chars().count() <= width as usize),
                "database result overflows {width} columns: {screen}"
            );
        }
    }

    #[test]
    fn database_help_lists_connection_and_table_shortcuts_for_the_current_view() {
        let mut app = app();
        app.screen = Screen::Chat;
        app.section = Section::Database;
        app.help_open = true;

        let connections = render(&app, 80, 24);
        assert!(connections.contains("n new connection"), "{connections}");
        assert!(connections.contains("q SQL query"), "{connections}");
        assert!(connections.contains("j transfer jobs"), "{connections}");

        app.workspace.page_mut(Section::Database).detail_title =
            Some("Table data · fixture.items".into());
        let table = render(&app, 80, 24);
        assert!(table.contains("f filter/sort"), "{table}");
        assert!(table.contains("p paste rows"), "{table}");
        assert!(table.contains("T transfer"), "{table}");
        assert!(!table.contains("n new connection"), "{table}");
    }

    #[test]
    fn git_help_lists_branch_actions_and_operation_state_shortcut() {
        let mut app = app();
        app.screen = Screen::Chat;
        app.section = Section::Projects;
        app.help_open = true;
        app.workspace.page_mut(Section::Projects).detail_title = Some("Branches".into());

        let branches = render(&app, 80, 24);
        assert!(branches.contains("c check out"), "{branches}");
        assert!(branches.contains("n create and check out"), "{branches}");
        assert!(branches.contains("e rename local"), "{branches}");

        app.workspace.page_mut(Section::Projects).detail_title = Some("Git status".into());
        let status = render(&app, 80, 24);
        assert!(
            status.contains("O   ") || status.contains("· O"),
            "{status}"
        );
        assert!(status.contains("operation state"), "{status}");
    }

    #[test]
    fn narrow_help_overlay_can_scroll_to_terminal_shortcuts() {
        let mut app = app();
        app.screen = Screen::Chat;
        app.section = Section::Terminal;
        app.help_open = true;

        let top = render(&app, 50, 16);
        assert!(top.contains("Global navigation"), "{top}");
        assert!(!top.contains("F1 opens or closes help"), "{top}");

        app.help_scroll = 17;
        let bottom = render(&app, 50, 16);
        assert!(bottom.contains("Ctrl+Shift+F1 opens help"), "{bottom}");
    }

    #[test]
    fn terminal_pane_header_shows_a_short_name_and_status_instead_of_runtime_ids() {
        let mut app = app();
        app.screen = Screen::Chat;
        app.section = Section::Terminal;
        app.ws_connected = true;
        app.terminal.workspace = Some(TerminalWorkspaceResponse {
            revision: 1,
            tabs: vec![TerminalWorkspaceTab {
                id: "tab-runtime-id".into(),
                title: "fixture".into(),
                order: 0,
                layout: TerminalPaneLayout::Pane {
                    pane_id: "pane-runtime-id".into(),
                },
                panes: vec![TerminalWorkspacePane {
                    id: "pane-runtime-id".into(),
                    cwd: "/tmp/work/demo".into(),
                    cols: 80,
                    rows: 24,
                    process_id: None,
                    running: false,
                }],
            }],
        });
        let screen = render(&app, 80, 24);
        assert!(screen.contains("P1 · Stopped · demo"), "{screen}");
        assert!(!screen.contains("pane-runtime-id"), "{screen}");
    }

    #[test]
    fn compact_navigation_keeps_all_seven_sections_visible_with_unread_count() {
        let mut app = open_chat();
        app.section = Section::Settings;
        app.workspace.page_mut(Section::Notifications).data =
            Some(serde_json::json!({"notifications":[],"unread":2}));
        let screen = render(&app, 80, 16);
        for label in [
            "1Proj",
            "2Term",
            "3DB",
            "4Gateway",
            "5Settings",
            "6Sched",
            "7Inbox(2)",
        ] {
            assert!(screen.contains(label), "missing {label} from:\n{screen}");
        }
    }

    #[test]
    fn a_new_workbench_api_key_is_shown_once_without_unmasking_other_fields() {
        let mut app = open_chat();
        app.section = Section::Settings;
        let page = app.workspace.page_mut(Section::Settings);
        page.detail_title = Some("New API key · copy now".into());
        page.detail = Some(serde_json::json!({
            "apiKey": {"api_key":"iowb_key_fixture_once","keyName":"fixture"},
            "privateCredential":"must-not-be-shown"
        }));
        let screen = render(&app, 80, 20);
        assert!(screen.contains("iowb_key_fixture_once"), "{screen}");
        assert!(!screen.contains("must-not-be-shown"), "{screen}");
    }

    fn message(id: &str, role: MessageRole, content: &str) -> ChatMessage {
        ChatMessage {
            id: id.into(),
            role,
            content: content.into(),
            timestamp: Utc::now(),
            metadata: serde_json::Value::Null,
        }
    }

    fn open_chat() -> App {
        let mut app = app();
        app.screen = Screen::Chat;
        app.ws_connected = true;
        app.chat.current_id = Some("s1".into());
        app.chat.session = Some(SessionSummary {
            id: "s1".into(),
            title: "Fix login".into(),
            provider: Provider::Codex,
            model: Some("gpt-test".into()),
            ..Default::default()
        });
        app
    }

    #[test]
    fn completed_follow_up_statuses_are_hidden_above_the_input() {
        let mut app = open_chat();
        app.chat.queued_prompts = vec![
            QueuedPromptInfo {
                request_id: "delivered-1".into(),
                prompt: "completed follow up".into(),
                status: "delivered".into(),
                error: None,
                action: "queue".into(),
            },
            QueuedPromptInfo {
                request_id: "steered-1".into(),
                prompt: "completed steer".into(),
                status: "steered".into(),
                error: None,
                action: "steer".into(),
            },
            QueuedPromptInfo {
                request_id: "queued-1".into(),
                prompt: "pending follow up".into(),
                status: "queued".into(),
                error: None,
                action: "queue".into(),
            },
        ];

        let screen = render(&app, 100, 20);
        assert!(!screen.contains("completed follow up"), "{screen}");
        assert!(!screen.contains("completed steer"), "{screen}");

        let lines: Vec<_> = screen.lines().collect();
        let queued_line = lines
            .iter()
            .position(|line| line.contains("Queued · pending follow up"))
            .expect("an active queued prompt remains visible");
        let input_line = lines
            .iter()
            .position(|line| line.contains("message — Enter send"))
            .expect("the prompt input remains visible");
        assert!(queued_line < input_line, "{screen}");
    }

    #[test]
    fn relative_times_are_short() {
        let now = Utc::now();
        assert_eq!(relative_time(now, now - Duration::seconds(5)), "now");
        assert_eq!(relative_time(now, now - Duration::minutes(7)), "7m");
        assert_eq!(relative_time(now, now - Duration::hours(3)), "3h");
        assert_eq!(relative_time(now, now - Duration::days(2)), "2d");
    }

    #[test]
    fn the_login_form_masks_the_password() {
        let mut app = app();
        app.login.username = "ana".into();
        app.login.password = "hunter2".into();
        app.login.error = Some("Invalid credentials".into());
        let screen = render(&app, 80, 24);
        assert!(screen.contains("Sign in to your io-workbench server"));
        assert!(screen.contains("http://127.0.0.1:8100") && screen.contains("ana"));
        assert!(screen.contains("•••••••") && !screen.contains("hunter2"));
        assert!(screen.contains("Invalid credentials"));
    }

    #[test]
    fn the_provider_name_that_starts_a_stream_is_not_shown_twice() {
        assert_eq!(without_provider_header("claude\nStreaming "), "Streaming ");
        assert_eq!(without_provider_header("Codex\nhi"), "hi");
        assert_eq!(without_provider_header("claude"), "");
        assert_eq!(
            without_provider_header("Claude is great\nyes"),
            "Claude is great\nyes"
        );
        assert_eq!(without_provider_header("plain text"), "plain text");

        let mut app = open_chat();
        app.chat.running = true;
        app.chat.live = "codex\nStreaming".into();
        let screen = render(&app, 80, 14);
        assert!(screen.contains("Streaming"));
        // Only the top bar names the provider; a leaked header line would be a second.
        assert_eq!(screen.matches("codex").count(), 1);
    }

    #[test]
    fn the_login_form_lists_header_names_but_never_their_values() {
        let mut app = app();
        assert!(render(&app, 80, 24).contains("Headers   none"));

        app.login.headers = vec![
            Header {
                name: "CF-Access-Client-Id".into(),
                value: "id-value".into(),
            },
            Header {
                name: "CF-Access-Client-Secret".into(),
                value: "s3cret-value".into(),
            },
        ];
        let screen = render(&app, 80, 24);
        assert!(screen.contains("CF-Access-Client-Id, CF-Access-Client-Secret"));
        assert!(!screen.contains("id-value") && !screen.contains("s3cret-value"));

        app.login.focus = LoginForm::HEADERS;
        assert!(render(&app, 80, 24).contains("Enter edit headers"));
    }

    #[test]
    fn the_headers_editor_shows_rows_hints_and_errors() {
        let mut app = app();
        app.login.headers = vec![Header {
            name: "X-Team".into(),
            value: "blue".into(),
        }];
        app.login.focus = LoginForm::HEADERS;
        app.update(Msg::Key(ratatui::crossterm::event::KeyEvent::from(
            ratatui::crossterm::event::KeyCode::Enter,
        )));
        let editor = app.login.editor.as_mut().expect("the editor opens");
        editor.rows.push(Header::blank());
        editor.error = Some("Header 2 needs a name.".into());
        let screen = render(&app, 100, 30);
        assert!(screen.contains("Custom headers") && screen.contains("every request"));
        assert!(screen.contains("▸ X-Team") && screen.contains("blue"));
        assert!(screen.contains("Header name") && screen.contains("Header value"));
        assert!(screen.contains("Header 2 needs a name."));
        assert!(screen.contains("Ctrl+F Cloudflare Access") && screen.contains("Esc cancel"));
    }

    #[test]
    fn a_long_login_error_wraps_instead_of_being_cut_off() {
        let mut app = app();
        app.login.error = Some(
            "the server redirected to team.cloudflareaccess.com (HTTP 302); a sign-in page or proxy is in front of it. If it is Cloudflare Access, add its service token under Custom headers."
                .into(),
        );
        let screen = render(&app, 100, 24);
        assert!(screen.contains("team.cloudflareaccess.com"));
        assert!(screen.contains("under Custom headers."));
    }

    #[test]
    fn the_chat_shows_history_streaming_text_and_a_collapsed_tool_call() {
        let mut app = open_chat();
        app.chat.total_count = 5;
        app.chat.messages = vec![
            message("1", MessageRole::User, "please fix the login bug"),
            tool_message("2", "Bash", TOOL_CALL),
            message(
                "3",
                MessageRole::Assistant,
                "Done. The token was not saved.",
            ),
        ];
        app.chat.live = "Working on a second look".into();
        app.chat.running = true;
        let screen = render(&app, 100, 24);
        assert!(
            screen.contains("Fix login") && screen.contains("codex") && screen.contains("gpt-test")
        );
        assert!(screen.contains("please fix the login bug"));
        assert!(screen.contains("$ cargo test -p web"));
        assert!(
            !screen.contains("exec / Parameters"),
            "the raw heading is not shown"
        );
        assert!(screen.contains("Done. The token was not saved."));
        assert!(screen.contains("Working on a second look"));
        assert!(screen.contains("2 older messages — press o to load"));
        assert!(screen.contains(&format!("{} connected", icons::CONNECTED)));
    }

    #[test]
    fn scrolling_up_hides_the_newest_lines() {
        let mut app = open_chat();
        app.chat.total_count = 30;
        app.chat.messages = (0..30)
            .map(|i| {
                message(
                    &i.to_string(),
                    MessageRole::User,
                    &format!("line number {i}"),
                )
            })
            .collect();
        let bottom = render(&app, 60, 14);
        assert!(bottom.contains("line number 29") && !bottom.contains("line number 0\n"));
        app.chat.scroll = 1_000;
        let top = render(&app, 60, 14);
        assert!(top.contains("line number 0") && !top.contains("line number 29"));
        assert!(top.contains("scrolled"));
    }

    #[test]
    fn the_switcher_lists_pins_and_projects_with_paged_sessions() {
        let mut app = open_chat();
        let mut switcher = Switcher::new();
        switcher.pinned = Load::Ready(vec![PinnedSession {
            session_id: "p1".into(),
            title: "Pinned thing".into(),
            project: "web".into(),
            provider: "codex".into(),
        }]);
        let now = Utc::now();
        let mut node = ProjectNode::new(ProjectSummary {
            id: "p-web".into(),
            name: "web".into(),
            path: "/work/web".into(),
            repo_name: None,
            created_at: now,
            updated_at: now,
            sessions: Vec::new(),
        });
        node.expanded = true;
        node.absorb(
            0,
            ProjectSessionsPage {
                sessions: vec![SessionSummary {
                    id: "s1".into(),
                    title: "Fix login".into(),
                    provider: Provider::Codex,
                    message_count: 7,
                    last_activity: now - Duration::minutes(5),
                    ..Default::default()
                }],
                has_more: true,
                total_count: 120,
            },
        );
        switcher.projects = Load::Ready(vec![node]);
        switcher.clamp();
        app.switcher = Some(switcher);
        let screen = render(&app, 100, 30);
        assert!(screen.contains("Switch chat"));
        assert!(screen.contains(&format!("{} Pinned thing", icons::PIN)));
        assert!(!screen.contains('★'), "the pin icon replaced the star");
        assert!(
            !screen.contains('📌'),
            "the emoji draws an empty box without an emoji font"
        );
        assert!(screen.contains("web · codex"));
        assert!(screen.contains(&format!("{} web (120)", icons::FOLDER_OPEN)));
        assert!(
            screen.contains(&format!("{} Fix login", icons::CHAT_CURRENT))
                && screen.contains("5m · 7 msgs")
        );
        assert!(screen.contains("load more (1 of 120)"));
        assert!(screen.contains("Esc close"));
    }

    /// Tool sections exactly as the server writes them into chat text.
    const TOOL_CALL: &str = "exec / Parameters\n**Tool:** `Bash`\n- **ID:** `toolu_1`\n\n### Command\n```sh\ncargo test -p web\n```";
    const TOOL_RESULT: &str = "exec / Details\n**Tool:** `Bash`\n- **ID:** `toolu_1`\n- **Exit code:** `1`\n\n```text\nerror: test failed\nsecond line of output\nthird line of output\n```";

    fn tool_message(id: &str, name: &str, content: &str) -> ChatMessage {
        let mut message = message(id, MessageRole::Tool, content);
        message.metadata = serde_json::json!({"kind": "tool_output", "toolName": name});
        message
    }

    #[test]
    fn a_stored_command_and_its_failing_result_are_drawn_as_one_block() {
        let mut app = open_chat();
        app.chat.total_count = 3;
        app.chat.messages = vec![
            message("1", MessageRole::User, "run the tests"),
            tool_message("2", "Bash", TOOL_CALL),
            tool_message("3", "Bash", TOOL_RESULT),
        ];
        let screen = render(&app, 100, 24);
        let terminal = icons::tool(Class::Exec);
        assert!(
            screen.contains(&format!("{terminal} Bash  exit 1")),
            "{screen}"
        );
        assert!(screen.contains("$ cargo test -p web"), "{screen}");
        assert!(screen.contains("└ error: test failed"), "{screen}");
        assert!(
            screen.contains("second line of output") && screen.contains("third line of output")
        );
        assert!(
            !screen.contains("Parameters") && !screen.contains("Details"),
            "one block, not two"
        );
        assert!(!screen.contains("toolu_1"));
    }

    #[test]
    fn long_output_is_cut_after_three_lines_and_t_shows_all_of_it() {
        let result = "exec / Details\n**Tool:** `Bash`\n- **ID:** `toolu_1`\n\n```text\na1\na2\na3\na4\na5\na6\n```";
        let mut app = open_chat();
        app.chat.total_count = 2;
        app.chat.messages = vec![
            tool_message("1", "Bash", TOOL_CALL),
            tool_message("2", "Bash", result),
        ];
        let collapsed = render(&app, 100, 24);
        assert!(
            collapsed.contains("a3") && !collapsed.contains("a4"),
            "{collapsed}"
        );
        assert!(collapsed.contains("… +3 lines (t to expand)"));

        app.chat.show_tools = true;
        let expanded = render(&app, 100, 24);
        assert!(
            expanded.contains("a6") && !expanded.contains("t to expand"),
            "{expanded}"
        );
    }

    #[test]
    fn a_stored_file_edit_shows_its_diff_and_how_much_changed() {
        let edit = "tool / Parameters\n**Tool:** `Edit`\n- **ID:** `t9`\n\n```json\n{\"file_path\": \"src/main.rs\", \"old_string\": \"old line\", \"new_string\": \"new line\\nsecond\"}\n```";
        let mut app = open_chat();
        app.chat.total_count = 1;
        app.chat.messages = vec![tool_message("1", "Edit", edit)];
        let screen = render(&app, 100, 20);
        let pencil = icons::tool(Class::Edit);
        assert!(
            screen.contains(&format!("{pencil} Edit  src/main.rs  +2 -1")),
            "{screen}"
        );
        assert!(
            screen.contains("└ - old line")
                && screen.contains("+ new line")
                && screen.contains("+ second")
        );
    }

    #[test]
    fn a_streaming_reply_shows_tool_blocks_between_its_text() {
        let mut app = open_chat();
        app.chat.running = true;
        app.chat.live = format!(
            "claude\nLet me check the tests.\n\n{TOOL_CALL}\n\n{TOOL_RESULT}\n\nclaude\nThey fail on one assertion."
        );
        let screen = render(&app, 100, 24);
        let at = |needle: &str| {
            screen
                .find(needle)
                .unwrap_or_else(|| panic!("{needle:?} missing:\n{screen}"))
        };
        assert!(
            at("Let me check the tests.") < at("Bash")
                && at("Bash") < at("$ cargo test -p web")
                && at("$ cargo test -p web") < at("└ error: test failed")
                && at("└ error: test failed") < at("They fail on one assertion.")
        );
        assert!(!screen.contains("Tool: Bash") && !screen.contains("exec / Parameters"));
        assert!(
            !screen.contains(&format!("{} Bash", SPINNER[0])),
            "the call finished, so its icon does not spin"
        );
    }

    #[test]
    fn a_call_still_waiting_for_its_result_shows_a_spinner() {
        let mut app = open_chat();
        app.chat.running = true;
        app.chat.live = format!("claude\nWorking on it.\n\n{TOOL_CALL}");
        let screen = render(&app, 100, 20);
        assert!(
            screen.contains(&format!("{} Bash", SPINNER[0]))
                && screen.contains("$ cargo test -p web"),
            "{screen}"
        );
        app.chat.running = false;
        let stopped = render(&app, 100, 20);
        assert!(
            stopped.contains(&format!("{} Bash", icons::tool(Class::Exec))),
            "{stopped}"
        );
    }

    /// The colours of the cells of one screen row.
    fn row_backgrounds(app: &App, width: u16, height: u16, containing: &str) -> Vec<Color> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text_of = |y: u16| -> String {
            (0..width)
                .map(|x| buffer[(x, y)].symbol().to_string())
                .collect()
        };
        let y = (0..height)
            .find(|y| text_of(*y).contains(containing))
            .unwrap_or_else(|| panic!("no row contains {containing:?}"));
        (1..width - 1).map(|x| buffer[(x, y)].bg).collect()
    }

    #[test]
    fn what_you_send_sits_on_a_grey_band_and_nothing_carries_a_name_label() {
        let mut app = open_chat();
        app.chat.total_count = 2;
        app.chat.messages = vec![
            message("1", MessageRole::User, "please fix the login bug"),
            message("2", MessageRole::Assistant, "Done, the token is saved now."),
        ];
        let screen = render(&app, 80, 16);
        assert!(!screen.lines().any(|line| line.trim() == "you"), "{screen}");
        assert!(
            !screen.lines().any(|line| line.trim() == "codex"),
            "{screen}"
        );

        let band = row_backgrounds(&app, 80, 16, "please fix the login bug");
        assert!(
            band.iter().all(|bg| *bg == Color::Indexed(237)),
            "the band runs the width of the chat: {band:?}"
        );
        let reply = row_backgrounds(&app, 80, 16, "Done, the token");
        assert!(
            reply.iter().all(|bg| *bg == Color::Reset),
            "the reply has no band: {reply:?}"
        );
    }

    #[test]
    fn a_long_message_you_sent_wraps_inside_the_band() {
        let mut app = open_chat();
        app.chat.total_count = 1;
        app.chat.messages = vec![message("1", MessageRole::User, &"word ".repeat(30))];
        let band = row_backgrounds(&app, 40, 14, "word word");
        assert!(band.iter().all(|bg| *bg == Color::Indexed(237)));
        let screen = render(&app, 40, 14);
        assert!(screen.lines().all(|line| line.chars().count() <= 40));
        assert!(screen.matches("word").count() >= 30, "all of it is shown");
    }

    #[test]
    fn the_waiting_text_follows_the_phase_like_web_and_mobile() {
        let mut app = open_chat();
        app.chat.running = true;
        let sending = render(&app, 80, 14);
        assert!(
            sending.contains("Sending…") && sending.contains(" Sending "),
            "{sending}"
        );
        assert!(!sending.contains("working") && !sending.contains("running"));

        app.chat.started = true;
        let processing = render(&app, 80, 14);
        assert!(processing.contains("Processing…") && processing.contains(" Processing "));

        app.chat.stopping = true;
        let stopping = render(&app, 80, 14);
        assert!(stopping.contains("Stopping…") && stopping.contains(" Stopping "));
    }

    #[test]
    fn the_terminal_cursor_sits_where_the_text_cursor_is() {
        let mut app = open_chat();
        app.chat.input.set("hello world");
        for _ in 0..5 {
            app.chat.input.left();
        }
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal.draw(|frame| draw(frame, &app)).unwrap();
        let cursor = terminal.get_cursor_position().unwrap();
        let screen = render(&app, 80, 20);
        let row = screen
            .lines()
            .position(|line| line.contains("hello world"))
            .unwrap() as u16;
        assert_eq!((cursor.x, cursor.y), (1 + 6, row), "after \"hello \"");

        app.chat.input.set("one\ntwo three");
        app.chat.input.word_left();
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).unwrap();
        terminal.draw(|frame| draw(frame, &app)).unwrap();
        let cursor = terminal.get_cursor_position().unwrap();
        let screen = render(&app, 80, 20);
        let row = screen
            .lines()
            .position(|line| line.contains("two three"))
            .unwrap() as u16;
        assert_eq!(
            (cursor.x, cursor.y),
            (1 + 4, row),
            "before \"three\" on the second row"
        );
    }

    #[test]
    fn a_tall_prompt_keeps_the_cursor_row_visible() {
        let mut app = open_chat();
        app.chat.input.set(
            (1..=12)
                .map(|n| format!("row {n}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let screen = render(&app, 60, 24);
        assert!(
            screen.contains("row 12") && !screen.contains("row 1\n"),
            "{screen}"
        );
        app.chat.input.up(60);
        app.chat.input.up(60);
        let mut terminal = Terminal::new(TestBackend::new(60, 24)).unwrap();
        terminal.draw(|frame| draw(frame, &app)).unwrap();
        let cursor = terminal.get_cursor_position().unwrap();
        let screen = render(&app, 60, 24);
        let row = screen
            .lines()
            .position(|line| line.contains("row 10"))
            .unwrap() as u16;
        assert_eq!(cursor.y, row, "the cursor is on the row it edits");
    }

    #[test]
    fn the_footer_and_the_prompt_box_say_which_keys_do_what() {
        let mut app = open_chat();
        let idle = render(&app, 100, 14);
        assert!(idle.contains("F1 [?] Help") && idle.contains("Alt+1..7 Sections"));
        assert!(idle.contains("Enter send · Alt+Enter newline"));
        assert!(idle.contains("Esc Esc rewind") && idle.contains("Ctrl+O tools"));
        assert!(idle.contains("Write a message…"));
        assert!(!idle.contains("press i"), "there are no modes to explain");

        app.chat.running = true;
        let running = render(&app, 100, 14);
        assert!(running.contains("Esc stop") && !running.contains("Esc Esc rewind"));
    }

    #[test]
    fn the_rewind_list_shows_the_prompts_newest_first_and_what_choosing_does() {
        let mut app = open_chat();
        app.chat.messages = vec![
            message("m1", MessageRole::User, "first question"),
            message(
                "m2",
                MessageRole::User,
                "second question\nwith a second line",
            ),
        ];
        app.update(Msg::Key(ratatui::crossterm::event::KeyEvent::from(
            ratatui::crossterm::event::KeyCode::Esc,
        )));
        app.update(Msg::Key(ratatui::crossterm::event::KeyEvent::from(
            ratatui::crossterm::event::KeyCode::Esc,
        )));
        let screen = render(&app, 100, 24);
        assert!(screen.contains("Rewind to an earlier prompt"), "{screen}");
        assert!(screen.contains("new chat") && screen.contains("stays as it is"));
        // The chat behind the popup has the same words, so look inside the popup only.
        let popup = &screen[screen.find("Rewind to an earlier prompt").unwrap()..];
        let second = popup.find("second question …").expect("newest first");
        let first = popup.find("first question").expect("older prompt");
        assert!(second < first, "{screen}");
        assert!(screen.contains("Enter rewind to before it · Esc cancel"));
    }

    #[test]
    fn the_switcher_filters_as_you_type() {
        let mut app = open_chat();
        let mut switcher = Switcher::new();
        switcher.pinned = Load::Ready(Vec::new());
        switcher.projects = Load::Ready(Vec::new());
        app.switcher = Some(switcher);
        assert!(render(&app, 100, 24).contains("> type to filter"));
        app.switcher.as_mut().unwrap().filter = "login".into();
        assert!(render(&app, 100, 24).contains("> login"));
    }

    #[test]
    fn replies_are_formatted_as_markdown_and_prompts_are_shown_as_typed() {
        let mut app = open_chat();
        app.chat.total_count = 2;
        app.chat.messages = vec![
            message("1", MessageRole::User, "show me **everything**"),
            message(
                "2",
                MessageRole::Assistant,
                "# Plan\n\nUse **bold** and `code`.\n\n- one\n- two\n\n```mermaid\ngraph LR; A[Build] --> B[Test]\n```",
            ),
        ];
        let screen = render(&app, 80, 30);
        assert!(screen.contains("Plan") && !screen.contains("# Plan"));
        assert!(screen.contains("Use bold and code.") && !screen.contains("**bold**"));
        assert!(screen.contains("• one") && screen.contains("• two"));
        assert!(
            screen.contains("mermaid") && screen.contains("│ Build │"),
            "{screen}"
        );
        assert!(
            !screen.contains("graph LR"),
            "the diagram replaces its source"
        );
        assert!(screen.contains("show me **everything**"));
    }

    #[test]
    fn a_reply_that_is_still_streaming_is_formatted_and_keeps_an_open_diagram_as_source() {
        let mut app = open_chat();
        app.chat.running = true;
        app.chat.live = "claude\n**Streaming** answer\n\n```mermaid\ngraph TD; A --> B".into();
        let screen = render(&app, 80, 20);
        assert!(screen.contains("Streaming answer") && !screen.contains("**"));
        assert!(screen.contains("╭─ mermaid") && screen.contains("graph TD; A --> B"));
        assert!(
            !screen.contains('┌'),
            "an unfinished diagram is not drawn: {screen}"
        );
    }

    #[test]
    fn a_prompt_is_summarised_by_its_first_line() {
        assert_eq!(prompt_summary("  hello  \n\n"), "hello");
        assert_eq!(prompt_summary("fix it\n\nand then more"), "fix it …");
        assert_eq!(prompt_summary(""), "");
    }

    /// Two prompts, each answered by a reply too long to fit on the screen.
    fn two_turns() -> App {
        let mut app = open_chat();
        let reply = |tag: &str| {
            (1..=14)
                .map(|n| format!("- {tag} item {n}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        app.chat.total_count = 4;
        app.chat.messages = vec![
            message("1", MessageRole::User, "first question"),
            message("2", MessageRole::Assistant, &reply("alpha")),
            message("3", MessageRole::User, "second question\nwith more detail"),
            message("4", MessageRole::Assistant, &reply("beta")),
        ];
        app
    }

    /// The screen with the first visible chat line at `start` (a 14-row terminal
    /// shows 9 chat lines).
    fn screen_from(app: &mut App, start: usize) -> String {
        let total = chat_view(&app.chat, 78, 0).lines.len();
        app.chat.scroll = total - (start + 9);
        render(app, 80, 14)
    }

    #[test]
    fn the_latest_prompt_is_pinned_while_its_long_reply_is_on_screen() {
        let app = two_turns();
        let screen = render(&app, 80, 14);
        assert!(screen.contains("\u{f08d} second question …"), "{screen}");
        assert!(!screen.contains("first question"));
        assert!(screen.contains("beta item 14"));
    }

    #[test]
    fn scrolling_into_an_earlier_reply_pins_the_prompt_that_reply_answers() {
        let mut app = two_turns();
        let second = chat_view(&app.chat, 78, 0).prompts[1].line;
        let screen = screen_from(&mut app, second - 4);
        assert!(screen.contains("\u{f08d} first question"), "{screen}");
        assert!(!screen.contains("\u{f08d} second question"));
        assert!(screen.contains("alpha item"));
    }

    #[test]
    fn nothing_is_pinned_when_a_prompt_is_the_top_line_or_the_top_of_the_chat() {
        let mut app = two_turns();
        let second = chat_view(&app.chat, 78, 0).prompts[1].line;
        let at_prompt = screen_from(&mut app, second);
        assert!(!at_prompt.contains('\u{f08d}'), "{at_prompt}");
        assert!(at_prompt.contains("second question"));

        let top = screen_from(&mut app, 0);
        assert!(!top.contains('\u{f08d}'), "{top}");
        assert!(top.contains("first question"));
    }

    #[test]
    fn the_pinned_prompt_is_cut_to_the_terminal_width() {
        let mut app = two_turns();
        app.chat.messages[2].content = "an extremely long question ".repeat(10);
        let screen = render(&app, 30, 14);
        let bar = screen
            .lines()
            .find(|line| line.contains('\u{f08d}'))
            .expect("the prompt is pinned");
        assert!(bar.chars().count() <= 30 && bar.ends_with('…'), "{bar:?}");
    }

    #[test]
    fn long_text_never_overflows_the_terminal_width() {
        let mut app = open_chat();
        app.chat.total_count = 1;
        app.chat.messages = vec![message("1", MessageRole::User, &"x".repeat(500))];
        app.update(Msg::Tick);
        let screen = render(&app, 40, 12);
        assert!(screen.lines().all(|line| line.chars().count() <= 40));
    }

    #[test]
    fn long_approval_details_page_completely_before_tui_allows_once() {
        let mut app = open_chat();
        let command = (0..24)
            .map(|index| format!("fixture-step-{index:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        app.update(Msg::Ws(WsServerEvent::InteractionRequired {
            interaction: InteractionRequest {
                interaction_id: "long-approval".into(),
                session_id: "s1".into(),
                provider: Provider::Codex,
                kind: InteractionKind::CommandApproval,
                title: "Review all fixture steps".into(),
                detail: None,
                command: Some(command),
                cwd: Some("/synthetic/project".into()),
                diff: None,
                questions: Vec::new(),
                fields: Vec::new(),
                review_incomplete: false,
                actions: vec![InteractionAction::Allow, InteractionAction::Deny],
                revision: 1,
                created_at: Utc::now(),
            },
            owner_user_id: None,
        }));

        app.update(key_with(KeyCode::Char('i'), KeyModifiers::ALT));
        assert!(!app.selected_interaction_allow_is_displayable());
        let first_page = render(&app, 100, 40);
        assert!(first_page.contains("fixture-step-00"), "{first_page}");
        assert!(!first_page.contains("fixture-step-23"), "{first_page}");

        while !app.selected_interaction_allow_is_displayable() {
            app.update(key_with(KeyCode::Char('d'), KeyModifiers::ALT));
        }
        let final_page = render(&app, 100, 40);
        assert!(final_page.contains("fixture-step-23"), "{final_page}");
        assert!(final_page.contains("Details page"), "{final_page}");
    }

    #[test]
    fn claude_multi_select_question_displays_selection_and_other_answer_guidance() {
        let mut app = open_chat();
        app.update(Msg::Ws(WsServerEvent::InteractionRequired {
            interaction: InteractionRequest {
                interaction_id: "claude-question-multi".into(),
                session_id: "s1".into(),
                provider: Provider::Claude,
                kind: InteractionKind::UserInput,
                title: "Claude Code asks you a question".into(),
                detail: None,
                command: None,
                cwd: None,
                diff: None,
                questions: vec![iowb_protocol::InteractionQuestion {
                    id: "claude_question_0".into(),
                    header: "Scope".into(),
                    question: "Which fixtures should run?".into(),
                    secret: false,
                    allow_other: true,
                    multi_select: true,
                    options: vec![
                        iowb_protocol::InteractionChoice {
                            value: "Unit".into(),
                            label: "Unit".into(),
                            description: Some("Fast tests".into()),
                        },
                        iowb_protocol::InteractionChoice {
                            value: "Integration".into(),
                            label: "Integration".into(),
                            description: None,
                        },
                    ],
                }],
                fields: Vec::new(),
                review_incomplete: false,
                actions: vec![InteractionAction::Answer, InteractionAction::Cancel],
                revision: 1,
                created_at: Utc::now(),
            },
            owner_user_id: None,
        }));
        app.update(key_with(KeyCode::Char('i'), KeyModifiers::ALT));
        assert!(
            app.selected_interaction()
                .unwrap()
                .request
                .as_ref()
                .unwrap()
                .questions[0]
                .allow_other
        );

        let screen = render(&app, 100, 40);
        assert!(screen.contains("Which fixtures should run?"), "{screen}");
        assert!(screen.contains("Choose one or more options"), "{screen}");
        assert!(screen.contains("Other is available"), "{screen}");
        assert!(screen.contains("\"otherSelected\":true"), "{screen}");
    }
}
