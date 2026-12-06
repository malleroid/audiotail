use std::{ffi::c_void, path::PathBuf};

use cidre::{arc, cf};

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSCopyApplicationURLsForBundleIdentifier(
        bundle_id: &cf::String,
        out_error: *mut c_void,
    ) -> Option<arc::R<cf::ArrayOf<cf::Url>>>;
}

/// The `.app` bundles that Launch Services knows for `bundle_id`.
pub fn app_bundle_paths(bundle_id: &str) -> Vec<PathBuf> {
    let bundle_id = cf::String::from_str(bundle_id);
    let Some(urls) =
        (unsafe { LSCopyApplicationURLsForBundleIdentifier(&bundle_id, std::ptr::null_mut()) })
    else {
        return Vec::new();
    };
    urls.iter()
        .filter_map(|url| url.fs_path_posix())
        .map(|path| PathBuf::from(path.to_string()))
        .collect()
}
