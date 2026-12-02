//! The connection chip (I11): this device's link to the TealTeam server.
//!
//! Not the server's internet -- that is `tt_official_data::connectivity`, shown to lead
//! scouts as the server's uplink. A scout's question is "did what I entered get
//! there", and the answer depends only on whether *their tablet* can reach the
//! Pi. Mixing the two up is what made the retired app's "offline mode" so
//! confusing (REBUILD_SPEC.md 6.4).
//!
//! Offline is a state the app observes and reports, never a mode anyone
//! switches on. There is no toggle.
//!
//! The browser does the observing (`static/js/link.js`); this holds the rule
//! and the words, so the page can render every state the script may switch to,
//! and the WASM client (L-items) can call [`Link::classify`] directly.

/// The three states the chip can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// Everything entered on this device is on the server.
    Synced,
    /// Connected, and something is on its way.
    Syncing,
    /// The server cannot be reached. `unsent` is what the page's outbox
    /// (C13, `static/js/outbox.js`) holds on this device until it can be.
    Offline { unsent: usize },
}

impl Link {
    /// Which state to show. Unreachable wins: nothing else can be acted on
    /// until the server answers. Then sending, then synced.
    pub fn classify(reachable: bool, sending: bool, unsent: usize) -> Link {
        if !reachable {
            Link::Offline { unsent }
        } else if sending || unsent > 0 {
            Link::Syncing
        } else {
            Link::Synced
        }
    }

    /// Stable name for the markup and the script.
    pub fn key(self) -> &'static str {
        match self {
            Link::Synced => "synced",
            Link::Syncing => "syncing",
            Link::Offline { .. } => "offline",
        }
    }

    /// The chip's text. "Offline" alone reads as "lost", and last season that
    /// sent scouts to writing on their hands, so it always says what is safe.
    pub fn label(self) -> String {
        match self {
            Link::Synced => "Synced".into(),
            Link::Syncing => "Syncing…".into(),
            Link::Offline { unsent: 0 } => "Offline · nothing unsent".into(),
            Link::Offline { unsent } => held_label(&unsent.to_string()),
        }
    }

    /// One sentence on what the state means to the person holding the device.
    pub fn meaning(self) -> String {
        match self {
            Link::Synced => "Everything you've entered is on the server.".into(),
            Link::Syncing => "Connected to the server, and sending what you entered.".into(),
            Link::Offline { unsent: 0 } => {
                "This device can't reach the TealTeam server. Everything you saved \
                 before is on it; a scouting form sent now is held here until it \
                 answers."
                    .into()
            }
            Link::Offline { unsent } => held_meaning(&unsent.to_string()),
        }
    }

    /// The label and meaning of [`Link::Offline`] with something held, with
    /// [`COUNT`] where the number goes, for the page's script to fill in: only
    /// the device knows what its outbox holds (C13).
    pub fn held_template() -> (String, String) {
        (held_label(COUNT), held_meaning(COUNT))
    }

    /// CSS modifier, so templates carry no state logic.
    pub fn css_class(self) -> &'static str {
        match self {
            Link::Synced => "badge-teal",
            Link::Syncing => "badge-blue",
            Link::Offline { .. } => "badge-amber",
        }
    }
}

/// Where the number goes in [`Link::held_template`].
pub const COUNT: &str = "{n}";

// "Held", never "saved": nothing is saved until the server has it.
fn held_label(count: &str) -> String {
    format!("Offline · {count} held")
}

fn held_meaning(count: &str) -> String {
    format!(
        "This device can't reach the TealTeam server. {count} held here, not saved \
         yet; they are sent when it answers."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreachable_wins_over_everything() {
        assert_eq!(Link::classify(false, true, 4), Link::Offline { unsent: 4 });
        assert_eq!(Link::classify(false, false, 0), Link::Offline { unsent: 0 });
    }

    #[test]
    fn connected_states_in_order() {
        assert_eq!(Link::classify(true, true, 0), Link::Syncing);
        assert_eq!(Link::classify(true, false, 2), Link::Syncing);
        assert_eq!(Link::classify(true, false, 0), Link::Synced);
    }

    #[test]
    fn offline_always_says_what_is_safe() {
        assert_eq!(Link::Offline { unsent: 4 }.label(), "Offline · 4 held");
        assert!(!Link::Offline { unsent: 4 }.label().contains("saved"));
        let (label, meaning) = Link::held_template();
        assert_eq!(
            label.replace(COUNT, "4"),
            Link::Offline { unsent: 4 }.label()
        );
        assert_eq!(
            meaning.replace(COUNT, "4"),
            Link::Offline { unsent: 4 }.meaning()
        );
        assert_eq!(
            Link::Offline { unsent: 0 }.label(),
            "Offline · nothing unsent"
        );
        for unsent in [0, 1, 4] {
            assert_ne!(Link::Offline { unsent }.label(), "Offline");
        }
    }

    #[test]
    fn nothing_calls_it_a_mode() {
        let all = [
            Link::Synced,
            Link::Syncing,
            Link::Offline { unsent: 0 },
            Link::Offline { unsent: 2 },
        ];
        for link in all {
            let words = format!("{} {}", link.label(), link.meaning()).to_lowercase();
            assert!(!words.contains("mode"), "{words}");
            assert!(!words.contains("internet"), "{words}");
        }
    }
}
