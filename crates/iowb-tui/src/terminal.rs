use std::{collections::HashMap, num::NonZeroU16};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use iowb_protocol::{
    TerminalOutputChunk, TerminalPaneLayout, TerminalSnapshotResponse, TerminalSplitDirection,
    TerminalWorkspacePane, TerminalWorkspaceResponse, TerminalWorkspaceTab,
};

use crate::input::Input;

const SCROLLBACK_LINES: usize = 10_000;

pub struct TerminalPaneView {
    pub parser: vt100::Parser,
    pub last_sequence: Option<u64>,
    pub gap: bool,
    pub attach_pending: bool,
    pub error: Option<String>,
}

impl TerminalPaneView {
    fn new(rows: u16, cols: u16) -> Self {
        Self {
            parser: vt100::Parser::new(
                NonZeroU16::new(rows.max(2)).unwrap_or(NonZeroU16::MIN),
                NonZeroU16::new(cols.max(2)).unwrap_or(NonZeroU16::MIN),
                SCROLLBACK_LINES,
            ),
            last_sequence: None,
            gap: false,
            attach_pending: true,
            error: None,
        }
    }

    fn feed(&mut self, bytes: &[u8], sequence: Option<u64>) {
        if let Some(sequence) = sequence {
            if let Some(previous) = self.last_sequence {
                if sequence <= previous {
                    return;
                }
                if sequence > previous.saturating_add(1) {
                    self.gap = true;
                }
            } else if sequence > 1 {
                self.gap = true;
            }
            self.last_sequence = Some(sequence);
        }
        self.parser.process(bytes);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) {
        self.parser.set_size(
            NonZeroU16::new(rows.max(2)).unwrap_or(NonZeroU16::MIN),
            NonZeroU16::new(cols.max(2)).unwrap_or(NonZeroU16::MIN),
        );
    }

    pub fn apply_snapshot(&mut self, snapshot: &TerminalSnapshotResponse) {
        self.attach_pending = false;
        self.error = snapshot.error.clone();
        if self.last_sequence.is_none() && snapshot.first_sequence > 1 {
            // This VT state was reconstructed from a bounded replay tail, not a
            // full terminal checkpoint. Interactive screen state may be stale.
            self.gap = true;
        }
        let mut chunks = snapshot.chunks.iter().collect::<Vec<_>>();
        chunks.sort_by_key(|chunk| chunk.sequence);
        for chunk in chunks {
            self.feed_chunk(chunk);
        }
        if snapshot.last_sequence > 0
            && self
                .last_sequence
                .is_some_and(|last| last < snapshot.last_sequence)
        {
            self.gap = true;
        }
    }

    pub fn feed_chunk(&mut self, chunk: &TerminalOutputChunk) {
        let bytes = match chunk.data_base64.as_deref() {
            Some(encoded) => match STANDARD.decode(encoded) {
                Ok(bytes) => bytes,
                Err(error) => {
                    self.gap = true;
                    self.error = Some(format!("Terminal output bytes were invalid: {error}"));
                    return;
                }
            },
            None => chunk.data.as_bytes().to_vec(),
        };
        self.feed(&bytes, Some(chunk.sequence));
    }

    pub fn feed_event(&mut self, data: &str, data_base64: Option<&str>, sequence: Option<u64>) {
        let bytes = match data_base64 {
            Some(encoded) => match STANDARD.decode(encoded) {
                Ok(bytes) => bytes,
                Err(error) => {
                    self.gap = true;
                    self.error = Some(format!("Terminal output bytes were invalid: {error}"));
                    return;
                }
            },
            None => data.as_bytes().to_vec(),
        };
        self.feed(&bytes, sequence);
    }
}

#[derive(Debug, Clone)]
pub enum TerminalPromptKind {
    CreateTitle,
    CreateCwd { title: String },
    RenameTab { tab_id: String },
    SetCwd { pane_id: String },
    ConfirmCloseTab { tab_id: String },
    ConfirmClosePane { tab_id: String, pane_id: String },
}

#[derive(Debug, Clone)]
pub struct TerminalPrompt {
    pub kind: TerminalPromptKind,
    pub input: Input,
}

impl TerminalPrompt {
    pub fn label(&self) -> &'static str {
        match &self.kind {
            TerminalPromptKind::CreateTitle => "New terminal tab name",
            TerminalPromptKind::CreateCwd { .. } => "Working directory",
            TerminalPromptKind::RenameTab { .. } => "Rename terminal tab",
            TerminalPromptKind::SetCwd { .. } => "Working directory",
            TerminalPromptKind::ConfirmCloseTab { .. } => "Close tab? y/n",
            TerminalPromptKind::ConfirmClosePane { .. } => "Close pane? y/n",
        }
    }
}

pub struct TerminalUi {
    pub workspace: Option<TerminalWorkspaceResponse>,
    pub selected_tab: usize,
    pub selected_pane: usize,
    pub loading: bool,
    pub error: Option<String>,
    pub prompt: Option<TerminalPrompt>,
    panes: HashMap<String, TerminalPaneView>,
    pending_cwds: HashMap<String, String>,
}

impl Default for TerminalUi {
    fn default() -> Self {
        Self {
            workspace: None,
            selected_tab: 0,
            selected_pane: 0,
            loading: false,
            error: None,
            prompt: None,
            panes: HashMap::new(),
            pending_cwds: HashMap::new(),
        }
    }
}

impl TerminalUi {
    pub fn set_workspace(&mut self, workspace: TerminalWorkspaceResponse) {
        let prior_tab_id = self.active_tab().map(|tab| tab.id.clone());
        let prior_pane_id = self.active_pane().map(|pane| pane.id.clone());
        let valid_panes = workspace
            .tabs
            .iter()
            .flat_map(|tab| tab.panes.iter().map(|pane| pane.id.clone()))
            .collect::<std::collections::HashSet<_>>();
        self.panes
            .retain(|pane_id, _| valid_panes.contains(pane_id));
        for pane in workspace.tabs.iter().flat_map(|tab| tab.panes.iter()) {
            let view = self
                .panes
                .entry(pane.id.clone())
                .or_insert_with(|| TerminalPaneView::new(pane.rows, pane.cols));
            view.resize(pane.rows, pane.cols);
            view.attach_pending = pane.process_id.is_some();
        }
        self.selected_tab = prior_tab_id
            .as_ref()
            .and_then(|id| workspace.tabs.iter().position(|tab| &tab.id == id))
            .unwrap_or(0)
            .min(workspace.tabs.len().saturating_sub(1));
        self.workspace = Some(workspace);
        self.pending_cwds.clear();
        self.selected_pane = prior_pane_id
            .as_ref()
            .and_then(|id| {
                self.active_tab()?
                    .panes
                    .iter()
                    .position(|pane| &pane.id == id)
            })
            .unwrap_or(0)
            .min(
                self.active_tab()
                    .map_or(0, |tab| tab.panes.len().saturating_sub(1)),
            );
        self.loading = false;
        self.error = None;
    }

    pub fn active_tab(&self) -> Option<&TerminalWorkspaceTab> {
        self.workspace.as_ref()?.tabs.get(self.selected_tab)
    }

    pub fn active_pane(&self) -> Option<&TerminalWorkspacePane> {
        self.active_tab()?.panes.get(self.selected_pane)
    }

    pub fn view(&self, pane_id: &str) -> Option<&TerminalPaneView> {
        self.panes.get(pane_id)
    }

    pub fn view_mut(&mut self, pane_id: &str) -> Option<&mut TerminalPaneView> {
        self.panes.get_mut(pane_id)
    }

    pub fn process_ids(&self) -> Vec<String> {
        self.workspace
            .iter()
            .flat_map(|workspace| workspace.tabs.iter())
            .flat_map(|tab| tab.panes.iter())
            .filter(|pane| pane.running)
            .filter_map(|pane| pane.process_id.clone())
            .collect()
    }

    /// Dimensions to send to each host PTY after a frontend resize. These use
    /// the same border and outer layout margins as the terminal renderer.
    pub fn pane_sizes(&self, width: u16, height: u16) -> Vec<(String, u16, u16)> {
        let Some(tab) = self.active_tab() else {
            return Vec::new();
        };
        let mut sizes = Vec::new();
        collect_pane_sizes(&tab.layout, width, height.saturating_sub(3), &mut sizes);
        sizes
    }

    pub fn switch_tab(&mut self, delta: isize) {
        let count = self
            .workspace
            .as_ref()
            .map_or(0, |workspace| workspace.tabs.len());
        if count == 0 {
            return;
        }
        self.selected_tab =
            (self.selected_tab as isize + delta).rem_euclid(count as isize) as usize;
        self.selected_pane = 0;
    }

    pub fn focus_pane(&mut self, delta: isize) {
        let count = self.active_tab().map_or(0, |tab| tab.panes.len());
        if count == 0 {
            return;
        }
        self.selected_pane =
            (self.selected_pane as isize + delta).rem_euclid(count as isize) as usize;
    }

    pub fn all_tabs(&self) -> &[TerminalWorkspaceTab] {
        self.workspace
            .as_ref()
            .map_or(&[], |workspace| workspace.tabs.as_slice())
    }

    pub fn feed_event(
        &mut self,
        process_id: &str,
        data: &str,
        data_base64: Option<&str>,
        sequence: Option<u64>,
    ) {
        let Some(pane_id) = self.workspace.as_ref().and_then(|workspace| {
            workspace
                .tabs
                .iter()
                .flat_map(|tab| tab.panes.iter())
                .find_map(|pane| {
                    (pane.process_id.as_deref() == Some(process_id)).then(|| pane.id.clone())
                })
        }) else {
            return;
        };
        if let Some(view) = self.panes.get_mut(&pane_id) {
            view.attach_pending = false;
            view.feed_event(data, data_base64, sequence);
        }
    }

    pub fn apply_snapshot(&mut self, pane_id: &str, snapshot: &TerminalSnapshotResponse) {
        if let Some(view) = self.panes.get_mut(pane_id) {
            view.apply_snapshot(snapshot);
        }
        if let Some(pane) = self
            .workspace
            .as_mut()
            .into_iter()
            .flat_map(|workspace| workspace.tabs.iter_mut())
            .flat_map(|tab| tab.panes.iter_mut())
            .find(|pane| pane.id == pane_id)
        {
            pane.running = snapshot.running;
            if !snapshot.running {
                pane.process_id = None;
            }
        }
    }

    pub fn mark_exited(&mut self, process_id: &str) {
        for pane in self
            .workspace
            .as_mut()
            .into_iter()
            .flat_map(|workspace| workspace.tabs.iter_mut())
            .flat_map(|tab| tab.panes.iter_mut())
        {
            if pane.process_id.as_deref() == Some(process_id) {
                pane.running = false;
                pane.process_id = None;
            }
        }
    }

    pub fn cwd_update_for_process(&mut self, process_id: &str, cwd: &str) -> Option<String> {
        let pane = self
            .workspace
            .as_ref()?
            .tabs
            .iter()
            .flat_map(|tab| tab.panes.iter())
            .find(|pane| pane.process_id.as_deref() == Some(process_id))?;
        if pane.cwd == cwd
            || self
                .pending_cwds
                .get(&pane.id)
                .is_some_and(|pending| pending == cwd)
        {
            return None;
        }
        let pane_id = pane.id.clone();
        self.pending_cwds.insert(pane_id.clone(), cwd.to_string());
        Some(pane_id)
    }

    pub fn focused_parser_mut(&mut self) -> Option<&mut vt100::Parser> {
        let pane_id = self.active_pane()?.id.clone();
        Some(&mut self.panes.get_mut(&pane_id)?.parser)
    }
}

fn collect_pane_sizes(
    layout: &TerminalPaneLayout,
    width: u16,
    height: u16,
    sizes: &mut Vec<(String, u16, u16)>,
) {
    match layout {
        TerminalPaneLayout::Pane { pane_id } => {
            sizes.push((
                pane_id.clone(),
                width.saturating_sub(2).max(2),
                height.saturating_sub(2).max(2),
            ));
        }
        TerminalPaneLayout::Split {
            direction,
            ratio,
            first,
            second,
        } => {
            let first_ratio = ratio.clamp(0.15, 0.85);
            match direction {
                TerminalSplitDirection::Vertical => {
                    let first_width = ((width as f32 * first_ratio).round() as u16).min(width);
                    collect_pane_sizes(first, first_width, height, sizes);
                    collect_pane_sizes(second, width.saturating_sub(first_width), height, sizes);
                }
                TerminalSplitDirection::Horizontal => {
                    let first_height = ((height as f32 * first_ratio).round() as u16).min(height);
                    collect_pane_sizes(first, width, first_height, sizes);
                    collect_pane_sizes(second, width, height.saturating_sub(first_height), sizes);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iowb_protocol::{ProcessInfo, ProcessStream};

    fn pane(id: &str, process_id: Option<&str>) -> TerminalWorkspacePane {
        TerminalWorkspacePane {
            id: id.into(),
            cwd: "/tmp".into(),
            cols: 80,
            rows: 24,
            process_id: process_id.map(str::to_string),
            running: process_id.is_some(),
        }
    }

    fn snapshot(
        chunks: Vec<TerminalOutputChunk>,
        first: u64,
        last: u64,
    ) -> TerminalSnapshotResponse {
        TerminalSnapshotResponse {
            process: ProcessInfo {
                id: "process-1".into(),
                command: "sh".into(),
                args: Vec::new(),
                cwd: Some("/tmp".into()),
                started_at: chrono::Utc::now(),
                pty: true,
            },
            chunks,
            first_sequence: first,
            last_sequence: last,
            running: true,
            exit_code: None,
            error: None,
        }
    }

    #[test]
    fn terminal_parser_interprets_cursor_controls_and_alternate_screen() {
        let mut view = TerminalPaneView::new(4, 20);
        view.feed(b"first\r\nsecond\x1b[1A\r\x1b[2Kupdated", Some(1));
        let screen = view.parser.screen().contents();
        assert!(screen.contains("updated"));
        assert!(!screen.contains("first"));
        view.feed(b"\x1b[?1049hALT SCREEN", Some(2));
        assert!(view.parser.screen().alternate_screen());
        assert!(view.parser.screen().contents().contains("ALT SCREEN"));
    }

    #[test]
    fn replay_deduplicates_output_and_marks_sequence_gaps() {
        let mut view = TerminalPaneView::new(4, 20);
        let chunks = vec![
            TerminalOutputChunk {
                stream: ProcessStream::Stdout,
                data: "two".into(),
                data_base64: None,
                sequence: 2,
            },
            TerminalOutputChunk {
                stream: ProcessStream::Stdout,
                data: "duplicate".into(),
                data_base64: None,
                sequence: 2,
            },
            TerminalOutputChunk {
                stream: ProcessStream::Stdout,
                data: "four".into(),
                data_base64: None,
                sequence: 4,
            },
        ];
        view.apply_snapshot(&snapshot(chunks, 2, 4));
        let text = view.parser.screen().contents();
        assert!(text.contains("twofour"), "{text}");
        assert!(!text.contains("duplicate"));
        assert!(view.gap);
    }

    #[test]
    fn non_utf8_output_is_decoded_before_vt_parsing() {
        let mut view = TerminalPaneView::new(4, 20);
        view.feed_event("ignored", Some("QQD/"), Some(1));
        assert_eq!(view.parser.screen().cell(0, 0).unwrap().contents(), "A");
        assert!(!view.gap);
    }

    #[test]
    fn pane_dimensions_follow_the_rendered_terminal_area() {
        let mut ui = TerminalUi::default();
        ui.set_workspace(TerminalWorkspaceResponse {
            revision: 1,
            tabs: vec![TerminalWorkspaceTab {
                id: "tab-1".into(),
                title: "shell".into(),
                order: 0,
                layout: TerminalPaneLayout::Pane {
                    pane_id: "pane-1".into(),
                },
                panes: vec![pane("pane-1", Some("process-1"))],
            }],
        });

        assert_eq!(ui.pane_sizes(80, 24), vec![("pane-1".into(), 78, 19)]);
    }
}
