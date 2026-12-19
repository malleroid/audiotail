//! The apps the interactive mode offers: the short names from the config file, then the apps
//! Core Audio sees, with helper processes folded into the `.app` they belong to.

use std::path::{Component, Path, PathBuf};

/// A process as Core Audio reports it.
pub struct SeenProcess {
    pub bundle_id: String,
    pub path: Option<String>,
    pub running_output: bool,
}

/// One line of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// The short name, or the `.app` name (else the bundle ID).
    pub name: String,
    pub bundle_ids: Vec<String>,
    /// Set when this is a short name from the config file.
    pub short_name: bool,
    pub playing: bool,
    /// The `.app` bundle, for naming files after it.
    pub app_path: Option<PathBuf>,
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mark = if self.playing { ">" } else { " " };
        let ids = self.bundle_ids.join(", ");
        if self.short_name {
            write!(f, "{mark} {}  (config: {ids})", self.name)
        } else if self.name == ids {
            write!(f, "{mark} {}", self.name)
        } else {
            write!(f, "{mark} {}  ({ids})", self.name)
        }
    }
}

/// The outermost `.app` bundle an executable is in:
/// `/Applications/Slack.app/Contents/Frameworks/Slack Helper.app/...` is in `/Applications/Slack.app`.
pub fn outermost_app(executable: &Path) -> Option<PathBuf> {
    let mut bundle = PathBuf::new();
    for component in executable.components() {
        bundle.push(component);
        if let Component::Normal(name) = component
            && Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            return Some(bundle);
        }
    }
    None
}

/// Builds the list: the short names first, then the apps behind the processes. Within each
/// part, playing ones come first, then by name.
///
/// `app_bundle_id` reads the bundle ID of an `.app`. A process is listed under the `.app` it is
/// in; processes outside any `.app`, and `.app`s under `/System/Library` (background parts of
/// macOS), are left out unless they are playing. An app that a short name stands for by itself
/// is left out too.
pub fn choices(
    short_names: &[(String, Vec<String>)],
    processes: &[SeenProcess],
    app_bundle_id: impl Fn(&Path) -> Option<String>,
) -> Vec<Choice> {
    let mut seen: Vec<Choice> = Vec::new();
    for p in processes {
        let app = p.path.as_deref().map(Path::new).and_then(outermost_app);
        let in_background = app
            .as_deref()
            .is_none_or(|app| app.starts_with("/System/Library"));
        if in_background && !p.running_output {
            continue;
        }
        let bundle_id = app
            .as_deref()
            .and_then(&app_bundle_id)
            .or_else(|| (!p.bundle_id.is_empty()).then(|| p.bundle_id.clone()));
        let Some(bundle_id) = bundle_id else {
            continue;
        };
        if let Some(existing) = seen.iter_mut().find(|c| c.bundle_ids[0] == bundle_id) {
            existing.playing |= p.running_output;
            continue;
        }
        let name = app
            .as_deref()
            .and_then(Path::file_stem)
            .and_then(|s| s.to_str())
            .map_or_else(|| bundle_id.clone(), str::to_string);
        seen.push(Choice {
            name,
            bundle_ids: vec![bundle_id],
            short_name: false,
            playing: p.running_output,
            app_path: app,
        });
    }

    let playing_ids: Vec<&str> = seen
        .iter()
        .filter(|c| c.playing)
        .map(|c| c.bundle_ids[0].as_str())
        .collect();
    let mut named: Vec<Choice> = short_names
        .iter()
        .map(|(name, ids)| Choice {
            name: name.clone(),
            bundle_ids: ids.clone(),
            short_name: true,
            playing: ids.iter().any(|id| playing_ids.contains(&id.as_str())),
            app_path: None,
        })
        .collect();
    seen.retain(|c| !short_names.iter().any(|(_, ids)| ids == &c.bundle_ids));

    let order = |a: &Choice, b: &Choice| {
        b.playing
            .cmp(&a.playing)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    };
    named.sort_by(order);
    seen.sort_by(order);
    named.extend(seen);
    named
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(bundle_id: &str, path: Option<&str>, playing: bool) -> SeenProcess {
        SeenProcess {
            bundle_id: bundle_id.to_string(),
            path: path.map(str::to_string),
            running_output: playing,
        }
    }

    /// Bundle IDs as Info.plist would give them.
    fn bundle_id(app: &Path) -> Option<String> {
        let id = match app.to_str()? {
            "/Applications/Slack.app" => "com.tinyspeck.slackmacgap",
            "/Applications/Google Chrome.app" => "com.google.Chrome",
            "/Applications/zoom.us.app" => "us.zoom.xos",
            "/System/Applications/FaceTime.app" => "com.apple.FaceTime",
            "/System/Library/CoreServices/ControlCenter.app" => "com.apple.controlcenter",
            _ => return None,
        };
        Some(id.to_string())
    }

    fn names(choices: &[Choice]) -> Vec<&str> {
        choices.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn outermost_app_skips_nested_helpers() {
        assert_eq!(
            outermost_app(Path::new(
                "/Applications/Slack.app/Contents/Frameworks/Slack Helper.app/Contents/MacOS/Slack Helper"
            )),
            Some(PathBuf::from("/Applications/Slack.app"))
        );
        assert_eq!(
            outermost_app(Path::new(
                "/Applications/zoom.us.app/Contents/MacOS/zoom.us"
            )),
            Some(PathBuf::from("/Applications/zoom.us.app"))
        );
        assert_eq!(outermost_app(Path::new("/usr/bin/afplay")), None);
        // Only a whole component ending in .app counts.
        assert_eq!(outermost_app(Path::new("/opt/myapp/bin/x")), None);
    }

    #[test]
    fn helpers_are_folded_into_their_app() {
        let processes = [
            process(
                "com.tinyspeck.slackmacgap.helper",
                Some(
                    "/Applications/Slack.app/Contents/Frameworks/Slack Helper.app/Contents/MacOS/Slack Helper",
                ),
                true,
            ),
            process(
                "com.tinyspeck.slackmacgap.helper",
                Some(
                    "/Applications/Slack.app/Contents/Frameworks/Slack Helper.app/Contents/MacOS/Slack Helper",
                ),
                false,
            ),
            // Zoom's helper has a bundle ID outside the app's, but lives inside it.
            process(
                "us.zoom.caphost",
                Some(
                    "/Applications/zoom.us.app/Contents/Frameworks/caphost.app/Contents/MacOS/caphost",
                ),
                false,
            ),
        ];
        let list = choices(&[], &processes, bundle_id);
        assert_eq!(names(&list), ["Slack", "zoom.us"]);
        assert_eq!(list[0].bundle_ids, ["com.tinyspeck.slackmacgap"]);
        assert!(list[0].playing);
        assert_eq!(
            list[0].app_path.as_deref(),
            Some(Path::new("/Applications/Slack.app"))
        );
        assert_eq!(list[1].bundle_ids, ["us.zoom.xos"]);
        assert!(!list[1].playing);
    }

    #[test]
    fn background_processes_are_left_out_unless_playing() {
        let processes = [
            process(
                "com.apple.controlcenter",
                Some("/System/Library/CoreServices/ControlCenter.app/Contents/MacOS/ControlCenter"),
                false,
            ),
            process("com.apple.something", Some("/usr/libexec/somed"), false),
            process("", Some("/usr/bin/afplay"), true),
            process("com.example.player", Some("/usr/local/bin/player"), true),
            process(
                "com.apple.FaceTime",
                Some("/System/Applications/FaceTime.app/Contents/MacOS/FaceTime"),
                false,
            ),
        ];
        let list = choices(&[], &processes, bundle_id);
        // afplay plays, but has no bundle ID to capture it by.
        assert_eq!(names(&list), ["com.example.player", "FaceTime"]);
    }

    #[test]
    fn app_without_a_readable_bundle_id_uses_the_process_one() {
        let processes = [process(
            "org.example.Tool",
            Some("/Applications/Tool.app/Contents/MacOS/Tool"),
            false,
        )];
        let list = choices(&[], &processes, bundle_id);
        assert_eq!(names(&list), ["Tool"]);
        assert_eq!(list[0].bundle_ids, ["org.example.Tool"]);
    }

    #[test]
    fn short_names_come_first_even_when_not_running() {
        let short_names = [
            ("zoom".to_string(), vec!["us.zoom.xos".to_string()]),
            (
                "meet".to_string(),
                vec![
                    "com.google.Chrome".to_string(),
                    "com.vivaldi.Vivaldi".to_string(),
                ],
            ),
            (
                "slack".to_string(),
                vec!["com.tinyspeck.slackmacgap".to_string()],
            ),
        ];
        let processes = [
            process(
                "com.google.Chrome.helper",
                Some(
                    "/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper",
                ),
                true,
            ),
            process(
                "com.tinyspeck.slackmacgap.helper",
                Some(
                    "/Applications/Slack.app/Contents/Frameworks/Slack Helper.app/Contents/MacOS/Slack Helper",
                ),
                false,
            ),
            process(
                "com.apple.FaceTime",
                Some("/System/Applications/FaceTime.app/Contents/MacOS/FaceTime"),
                true,
            ),
        ];
        let list = choices(&short_names, &processes, bundle_id);
        // Playing first in each part. Slack is left out below, as `slack` stands for it alone;
        // Chrome stays, as `meet` stands for more than Chrome.
        assert_eq!(
            names(&list),
            ["meet", "slack", "zoom", "FaceTime", "Google Chrome"]
        );
        assert!(list[0].playing && list[0].short_name);
        assert!(!list[1].playing);
        assert!(list[3].playing && !list[3].short_name);
    }

    #[test]
    fn display_marks_playing_apps_and_shows_the_bundle_ids() {
        let choice = Choice {
            name: "Slack".to_string(),
            bundle_ids: vec!["com.tinyspeck.slackmacgap".to_string()],
            short_name: false,
            playing: true,
            app_path: None,
        };
        assert_eq!(choice.to_string(), "> Slack  (com.tinyspeck.slackmacgap)");
        let choice = Choice {
            name: "meet".to_string(),
            bundle_ids: vec!["a.b".to_string(), "c.d".to_string()],
            short_name: true,
            playing: false,
            app_path: None,
        };
        assert_eq!(choice.to_string(), "  meet  (config: a.b, c.d)");
        let choice = Choice {
            name: "com.example.player".to_string(),
            bundle_ids: vec!["com.example.player".to_string()],
            short_name: false,
            playing: false,
            app_path: None,
        };
        assert_eq!(choice.to_string(), "  com.example.player");
    }
}
