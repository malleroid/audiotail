use std::path::{Path, PathBuf};

/// An app given with `--app`, and where Launch Services last found its `.app` bundles.
pub struct App {
    pub bundle_id: String,
    pub bundle_paths: Vec<PathBuf>,
}

impl App {
    pub fn new(bundle_id: String) -> Self {
        Self {
            bundle_id,
            bundle_paths: Vec::new(),
        }
    }

    /// Whether a process belongs to this app: its executable is inside one of the app's
    /// bundles, or its bundle ID is the app's or one nested under it (`<app>.helper`).
    pub fn owns(&self, bundle_id: &str, executable: Option<&Path>) -> bool {
        is_same_or_nested_bundle_id(bundle_id, &self.bundle_id)
            || executable.is_some_and(|exe| {
                self.bundle_paths
                    .iter()
                    .any(|bundle| exe.starts_with(bundle))
            })
    }
}

fn is_same_or_nested_bundle_id(bundle_id: &str, app_bundle_id: &str) -> bool {
    bundle_id
        .strip_prefix(app_bundle_id)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slack() -> App {
        App {
            bundle_id: "com.tinyspeck.slackmacgap".to_string(),
            bundle_paths: vec![PathBuf::from("/Applications/Slack.app")],
        }
    }

    #[test]
    fn same_bundle_id_matches() {
        assert!(slack().owns("com.tinyspeck.slackmacgap", None));
    }

    #[test]
    fn nested_bundle_id_matches() {
        assert!(slack().owns("com.tinyspeck.slackmacgap.helper", None));
        assert!(slack().owns("com.tinyspeck.slackmacgap.helper.Renderer", None));
    }

    #[test]
    fn bundle_id_sharing_only_a_string_prefix_does_not_match() {
        assert!(!slack().owns("com.tinyspeck.slackmacgapbeta", None));
        assert!(!slack().owns("com.tinyspeck", None));
        assert!(!slack().owns("", None));
    }

    #[test]
    fn executable_inside_the_bundle_matches() {
        let exe = Path::new(
            "/Applications/Slack.app/Contents/Frameworks/Slack Helper.app/Contents/MacOS/Slack Helper",
        );
        assert!(slack().owns("com.example.unrelated", Some(exe)));
    }

    #[test]
    fn executable_in_a_bundle_sharing_only_a_string_prefix_does_not_match() {
        let exe = Path::new("/Applications/Slack.app2/Contents/MacOS/Slack");
        assert!(!slack().owns("com.example.unrelated", Some(exe)));
    }

    #[test]
    fn app_not_found_by_launch_services_still_matches_by_bundle_id() {
        let app = App::new("us.zoom.xos".to_string());
        let exe = Path::new("/Applications/zoom.us.app/Contents/MacOS/zoom.us");
        assert!(app.owns("us.zoom.xos", Some(exe)));
        assert!(!app.owns("us.zoom.caphost", Some(exe)));
    }
}
