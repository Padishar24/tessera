//! Lock, sign out, sleep, restart, shut down (the power menu of the task bar).
//!
//! TODO: logind over D-Bus (`loginctl lock-session`, `systemctl suspend`, …).

use crate::window::Surface;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Lock,
    SignOut,
    Sleep,
    Hibernate,
    Restart,
    ShutDown,
}

impl PowerAction {
    /// In the order of the menu.
    pub const ALL: [Self; 6] = [
        Self::Lock,
        Self::SignOut,
        Self::Sleep,
        Self::Hibernate,
        Self::Restart,
        Self::ShutDown,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Lock => "Lock",
            Self::SignOut => "Sign out",
            Self::Sleep => "Sleep",
            Self::Hibernate => "Hibernate",
            Self::Restart => "Restart",
            Self::ShutDown => "Shut down",
        }
    }

    /// The action at `index` in [`PowerAction::ALL`].
    pub fn at(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    /// Index in [`PowerAction::ALL`].
    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|a| *a == self)
            .expect("every action is listed")
    }

    /// A separator goes before this action in the menu.
    pub fn starts_group(self) -> bool {
        matches!(self, Self::Sleep | Self::Restart)
    }
}

pub fn available(_action: PowerAction) -> bool {
    false
}

pub fn perform(action: PowerAction, _owner: Surface) -> anyhow::Result<()> {
    anyhow::bail!(crate::unsupported(action.label()))
}
