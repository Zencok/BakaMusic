//! Installed application metadata supplied by the platform bootstrap, never plugins.
use std::sync::RwLock;

static INSTALLED_APP_VERSION: RwLock<Option<String>> = RwLock::new(None);

/// Replace the process-wide installed version. Missing or invalid metadata clears
/// any previous value, so protocol calls cannot silently use a stale fallback.
pub fn set_installed_app_version(version: Option<&str>) -> Result<(), String> {
    set_version(&INSTALLED_APP_VERSION, version)
}

fn set_version(store: &RwLock<Option<String>>, version: Option<&str>) -> Result<(), String> {
    let validated = validate_version(version);
    *store.write().unwrap_or_else(|p| p.into_inner()) =
        validated.as_ref().ok().and_then(Clone::clone);
    validated.map(|_| ())
}

/// Fail closed until the installed application's package metadata is available.
pub fn installed_app_version() -> Result<String, String> {
    get_version(&INSTALLED_APP_VERSION)
}

fn get_version(store: &RwLock<Option<String>>) -> Result<String, String> {
    store
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
        .ok_or_else(|| "installed_app_version_unavailable".into())
}

fn validate_version(version: Option<&str>) -> Result<Option<String>, String> {
    let Some(version) = version else {
        return Ok(None);
    };
    if version.is_empty()
        || version.trim() != version
        || version.chars().count() > 32
        || version.contains('|')
        || version.chars().any(char::is_control)
    {
        return Err("installed_app_version_invalid".into());
    }
    Ok(Some(version.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn installed_metadata_propagates_and_missing_or_invalid_replaces_previous_value() {
        let store = RwLock::new(None);
        assert_eq!(
            get_version(&store).unwrap_err(),
            "installed_app_version_unavailable"
        );
        set_version(&store, Some("3.7.2+481")).unwrap();
        assert_eq!(get_version(&store).unwrap(), "3.7.2+481");
        set_version(&store, None).unwrap();
        assert!(get_version(&store).is_err());
        set_version(&store, Some("4.0+99")).unwrap();
        assert!(set_version(&store, Some("invalid\nversion")).is_err());
        assert!(get_version(&store).is_err());
    }

    #[test]
    fn desktop_platform_hint_cannot_spoof_the_runtime() {
        assert!(validate_platform(None, "windows").is_ok());
        assert!(validate_platform(Some("windows"), "windows").is_ok());
        for hint in ["android", "macos", "", " windows"] {
            assert!(validate_platform(Some(hint), "windows").is_err());
        }
    }

    #[test]
    fn package_versions_preserve_build_and_never_invent_a_fallback() {
        assert_eq!(validate_version(None).unwrap(), None);
        assert_eq!(
            validate_version(Some("3.7.2+481")).unwrap(),
            Some("3.7.2+481".into())
        );
        assert!(validate_version(Some(&"v".repeat(32))).is_ok());
        for invalid in ["", " ", " 1.0", "1.0\n", "1.0|2", &"v".repeat(33)] {
            assert!(validate_version(Some(invalid)).is_err());
        }
    }
}

/// Actual desktop platform; an embedding hint may confirm it but cannot spoof it.
pub fn installed_app_platform() -> Result<&'static str, String> {
    let actual = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "macos",
        "linux" => "linux",
        _ => return Err("installed_app_platform_unsupported".into()),
    };
    validate_platform(std::env::var("BAKA_APP_PLATFORM").ok().as_deref(), actual)?;
    Ok(actual)
}

fn validate_platform(hint: Option<&str>, actual: &str) -> Result<(), String> {
    if hint.is_some_and(|hint| hint != actual) {
        return Err("installed_app_platform_mismatch".into());
    }
    Ok(())
}

/// Initialize installed application metadata from the trusted parent process.
pub fn initialize_from_environment() -> Result<(), String> {
    set_installed_app_version(std::env::var("BAKA_APP_VERSION").ok().as_deref())?;
    installed_app_platform()?;
    installed_app_version().map(|_| ())
}
