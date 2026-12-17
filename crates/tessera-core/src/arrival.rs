//! Where a window that just opened is tiled.
//!
//! The first that applies:
//! 1. the monitor and zone a rule gives it,
//! 2. the monitor and zone a scene started it for,
//! 3. the zone under the mouse pointer (only with
//!    `general.new_windows_at_pointer`),
//! 4. the zone that has the focus,
//! 5. zone 1 of the main screen.
//!
//! A rule that names only a monitor takes the zone of steps 3 to 5 if that
//! is on its monitor; a rule that names only a zone takes the monitor of
//! steps 3 to 5.

/// A monitor (its identifier) and a zone of it (0-based). Without a zone,
/// the workspace there picks one (that of its last focused window).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub monitor: String,
    pub zone: Option<usize>,
}

impl Place {
    pub fn new(monitor: impl Into<String>, zone: Option<usize>) -> Self {
        Self {
            monitor: monitor.into(),
            zone,
        }
    }
}

/// What decides where a new window goes; see [`Arrival::place`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Arrival {
    /// The connected monitor a rule names.
    pub rule_monitor: Option<String>,
    /// The zone a rule names (0-based).
    pub rule_zone: Option<usize>,
    /// The place a scene started the window for.
    pub scene: Option<Place>,
    /// The zone under the mouse pointer, if new windows go there.
    pub pointer: Option<Place>,
    /// The zone that has the focus: that of the window that had it last,
    /// or of the empty workspace that was shown since.
    pub focus: Option<Place>,
    /// The main screen.
    pub primary: Option<String>,
}

/// Which step of [`Arrival::place`] decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Rule,
    Scene,
    Pointer,
    Focus,
    MainScreen,
}

impl Arrival {
    /// The place for the new window and what decided it; `None` only
    /// without any monitor.
    pub fn place(self) -> Option<(Place, By)> {
        let ruled = self.rule_monitor.is_some() || self.rule_zone.is_some();
        if !ruled && let Some(scene) = self.scene {
            return Some((scene, By::Scene));
        }
        let working = self
            .pointer
            .map(|p| (p, By::Pointer))
            .or(self.focus.map(|f| (f, By::Focus)))
            .or_else(|| {
                let main = Place::new(self.primary?, Some(0));
                Some((main, By::MainScreen))
            });
        match self.rule_monitor {
            Some(monitor) => {
                let zone = self.rule_zone.or_else(|| {
                    working
                        .filter(|(w, _)| w.monitor == monitor)
                        .and_then(|(w, _)| w.zone)
                });
                Some((Place { monitor, zone }, By::Rule))
            }
            None => working.map(|(w, by)| match self.rule_zone {
                Some(zone) => (
                    Place {
                        zone: Some(zone),
                        ..w
                    },
                    By::Rule,
                ),
                None => (w, by),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(monitor: &str, zone: usize) -> Option<Place> {
        Some(Place::new(monitor, Some(zone)))
    }

    fn place(arrival: Arrival) -> Option<Place> {
        arrival.place().map(|(place, _)| place)
    }

    fn base() -> Arrival {
        Arrival {
            pointer: at("pointer", 2),
            focus: at("focus", 1),
            primary: Some("main".into()),
            ..Arrival::default()
        }
    }

    #[test]
    fn the_pointer_comes_before_the_focus() {
        assert_eq!(place(base()), at("pointer", 2));
    }

    #[test]
    fn without_the_pointer_the_focus_counts() {
        let arrival = Arrival {
            pointer: None,
            ..base()
        };
        assert_eq!(place(arrival), at("focus", 1));
    }

    #[test]
    fn without_focus_zone_1_of_the_main_screen() {
        let arrival = Arrival {
            pointer: None,
            focus: None,
            ..base()
        };
        assert_eq!(place(arrival), at("main", 0));
    }

    #[test]
    fn says_what_decided() {
        let by = |arrival: Arrival| arrival.place().map(|(_, by)| by);
        assert_eq!(by(base()), Some(By::Pointer));
        let ruled = Arrival {
            rule_zone: Some(1),
            ..base()
        };
        assert_eq!(by(ruled), Some(By::Rule));
        let main = Arrival {
            pointer: None,
            focus: None,
            ..base()
        };
        assert_eq!(by(main), Some(By::MainScreen));
    }

    #[test]
    fn without_any_monitor_no_place() {
        assert_eq!(Arrival::default().place(), None);
    }

    #[test]
    fn a_scene_comes_before_pointer_and_focus() {
        let arrival = Arrival {
            scene: at("scene", 3),
            ..base()
        };
        assert_eq!(place(arrival), at("scene", 3));
    }

    #[test]
    fn a_rule_comes_before_a_scene() {
        let arrival = Arrival {
            rule_zone: Some(4),
            scene: at("scene", 3),
            ..base()
        };
        // Its zone on the monitor of the pointer.
        assert_eq!(place(arrival), at("pointer", 4));
    }

    #[test]
    fn a_rule_with_monitor_and_zone() {
        let arrival = Arrival {
            rule_monitor: Some("ruled".into()),
            rule_zone: Some(1),
            ..base()
        };
        assert_eq!(place(arrival), at("ruled", 1));
    }

    #[test]
    fn a_rule_monitor_takes_the_working_zone_only_if_it_is_there() {
        let elsewhere = Arrival {
            rule_monitor: Some("ruled".into()),
            ..base()
        };
        assert_eq!(place(elsewhere), Some(Place::new("ruled", None)));
        let there = Arrival {
            rule_monitor: Some("focus".into()),
            pointer: None,
            ..base()
        };
        assert_eq!(place(there), at("focus", 1));
    }

    #[test]
    fn a_focused_floating_window_leaves_the_zone_open() {
        let arrival = Arrival {
            pointer: None,
            focus: Some(Place::new("focus", None)),
            ..base()
        };
        assert_eq!(place(arrival), Some(Place::new("focus", None)));
    }
}
