use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

/// Top-level destinations in the keyboard-first client. Chat remains the main
/// Projects view so existing session behavior keeps its state and shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Section {
    #[default]
    Projects,
    Terminal,
    Database,
    IoGateway,
    Settings,
    Schedule,
    Notifications,
}

impl Section {
    pub const ALL: [Self; 7] = [
        Self::Projects,
        Self::Terminal,
        Self::Database,
        Self::IoGateway,
        Self::Settings,
        Self::Schedule,
        Self::Notifications,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Projects => "Projects",
            Self::Terminal => "Terminal",
            Self::Database => "Database",
            Self::IoGateway => "IO-Gateway",
            Self::Settings => "Settings",
            Self::Schedule => "Schedule",
            Self::Notifications => "Notifications",
        }
    }

    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::Projects => "Alt+1",
            Self::Terminal => "Alt+2",
            Self::Database => "Alt+3",
            Self::IoGateway => "Alt+4",
            Self::Settings => "Alt+5",
            Self::Schedule => "Alt+6",
            Self::Notifications => "Alt+7",
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Projects => 0,
            Self::Terminal => 1,
            Self::Database => 2,
            Self::IoGateway => 3,
            Self::Settings => 4,
            Self::Schedule => 5,
            Self::Notifications => 6,
        }
    }

    pub fn from_key(key: KeyEvent) -> Option<Self> {
        if !key.modifiers.contains(KeyModifiers::ALT) {
            return None;
        }
        match key.code {
            KeyCode::Char('1') => Some(Self::Projects),
            KeyCode::Char('2') => Some(Self::Terminal),
            KeyCode::Char('3') => Some(Self::Database),
            KeyCode::Char('4') => Some(Self::IoGateway),
            KeyCode::Char('5') => Some(Self::Settings),
            KeyCode::Char('6') => Some(Self::Schedule),
            KeyCode::Char('7') => Some(Self::Notifications),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_shortcuts_match_the_mobile_navigation_order() {
        for (index, section) in Section::ALL.into_iter().enumerate() {
            let key = KeyEvent::new(
                KeyCode::Char(char::from_digit(index as u32 + 1, 10).unwrap()),
                KeyModifiers::ALT,
            );
            assert_eq!(Section::from_key(key), Some(section));
            assert_eq!(section.shortcut(), format!("Alt+{}", index + 1));
        }
        assert_eq!(
            Section::from_key(KeyEvent::new(KeyCode::Char('8'), KeyModifiers::ALT)),
            None
        );
        assert_eq!(
            Section::from_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE)),
            None
        );
    }
}
