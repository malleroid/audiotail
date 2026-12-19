use std::{
    ffi::c_void,
    path::{Path, PathBuf},
};

use cidre::{arc, cf};

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSCopyApplicationURLsForBundleIdentifier(
        bundle_id: &cf::String,
        out_error: *mut c_void,
    ) -> Option<arc::R<cf::ArrayOf<cf::Url>>>;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFBundleCreate(allocator: *const c_void, url: &cf::Url) -> Option<arc::R<cf::Bundle>>;
}

/// The bundle ID in the Info.plist of the `.app` at `path`.
pub fn app_bundle_id(path: &Path) -> Option<String> {
    let url = cf::Url::with_path(path, true)?;
    let bundle = unsafe { CFBundleCreate(std::ptr::null(), &url) }?;
    bundle.bundle_id().map(|id| id.to_string())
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
